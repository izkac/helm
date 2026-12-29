//! External terminal open (`shell.open_terminal`) on [`Workspace`].

use std::sync::Arc;

use quickthorn_platform::terminal::{
    resolve_terminal_program_with_setting, OsTerminalLauncher, TerminalError, TerminalLauncher,
};
use quickthorn_vfs::VfsError;

use crate::error::{CoreError, Result};

use super::Workspace;

impl Workspace {
    /// Replace the terminal launcher (tests inject [`quickthorn_platform::terminal::FakeTerminal`]).
    pub fn set_terminal_launcher(&mut self, launcher: Arc<dyn TerminalLauncher>) {
        self.terminal_launcher = launcher;
    }

    /// Borrow the workspace terminal launcher.
    pub fn terminal_launcher(&self) -> &dyn TerminalLauncher {
        self.terminal_launcher.as_ref()
    }

    pub(super) fn external_terminal_program(&self) -> Result<std::path::PathBuf> {
        let configured = self
            .settings_store()
            .and_then(|store| store.load().ok())
            .and_then(|settings| settings.tools.terminal);
        resolve_terminal_program_with_setting(configured.as_deref()).map_err(map_terminal_resolve)
    }

    pub(super) fn start_managed_auto_env(
        &self,
        cwd: &std::path::Path,
        producer: &str,
    ) -> Result<
        Option<(
            crate::managed::ManagedStore,
            quickthorn_api::ManagedSessionEnv,
        )>,
    > {
        let store = match self.managed_store() {
            Ok(store) => store,
            Err(_) if self.managed.is_default_store() => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(session) = store.start_auto_env_session(cwd, producer)? else {
            return Ok(None);
        };
        Ok(Some((store, session)))
    }

    /// `shell.open_terminal`: open a platform terminal with cwd = the active
    /// pane directory.
    ///
    /// Requires a local OS path via [`quickthorn_vfs::VfsProvider::to_os_path`].
    /// Non-OS-mapped paths (remote/archive/`FakeVfs`) are refused without
    /// spawning. Does not wait for the terminal process to exit.
    pub fn open_terminal(&mut self) -> Result<()> {
        let path = self.active_tab_path()?;
        let provider = self.vfs_provider();

        let os_path = match provider.to_os_path(&path) {
            Ok(p) => p,
            Err(VfsError::Unsupported { .. }) => {
                return Err(CoreError::TerminalPathUnsupported {
                    path: path.display(),
                });
            }
            Err(err) => return Err(err.into()),
        };

        let program = self.external_terminal_program()?;
        if let Some((store, session)) =
            self.start_managed_auto_env(&os_path, "quickthorn-terminal")?
        {
            let result = self
                .terminal_launcher
                .launch_with_env(&program, &os_path, &session.env)
                .map_err(map_terminal_launch);
            if result.is_err() {
                let _ = store.command(
                    quickthorn_api::ManagedFolderCommand::Close {
                        session: session.session,
                    },
                    false,
                );
            }
            result
        } else {
            self.terminal_launcher
                .launch(&program, &os_path)
                .map_err(map_terminal_launch)
        }
    }
}

pub(super) fn map_terminal_resolve(err: TerminalError) -> CoreError {
    match err {
        TerminalError::NotConfigured { hint } => CoreError::TerminalNotConfigured { hint },
        other => CoreError::TerminalLaunch {
            reason: other.to_string(),
        },
    }
}

pub(super) fn map_terminal_launch(err: TerminalError) -> CoreError {
    CoreError::TerminalLaunch {
        reason: err.to_string(),
    }
}

/// Default production launcher for new workspaces.
pub(super) fn default_terminal_launcher() -> Arc<dyn TerminalLauncher> {
    Arc::new(OsTerminalLauncher::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::PaneSide;
    use crate::workspace::commands::build_registry;
    use quickthorn_platform::terminal::FakeTerminal;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{LocalProvider, MountTable, VfsProvider};
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Env mutations are process-global; serialize tests that touch them.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn vp(s: &str) -> quickthorn_vfs::VPath {
        quickthorn_vfs::VPath::parse(s).expect("valid test path")
    }

    fn mounts(vfs: FakeVfs) -> MountTable {
        let mut table = MountTable::new();
        table.mount(
            quickthorn_vfs::VPath::from_segments(Vec::new()),
            Arc::new(vfs),
        );
        table
    }

    fn wait_listing(session: &crate::session::ListingSession) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "listing never completed");
    }

    fn workspace(vfs: FakeVfs, left: &str, right: &str) -> Workspace {
        let ws = Workspace::new(mounts(vfs), vp(left), vp(right)).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        ws
    }

    fn with_terminal_env<F, R>(quickthorn_terminal: Option<&str>, f: F) -> R
    where
        F: FnOnce() -> R,
    {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let prev = std::env::var_os("QUICKTHORN_TERMINAL");

        match quickthorn_terminal {
            Some(v) => std::env::set_var("QUICKTHORN_TERMINAL", v),
            None => std::env::remove_var("QUICKTHORN_TERMINAL"),
        }

        let result = f();

        match prev {
            Some(value) => std::env::set_var("QUICKTHORN_TERMINAL", value),
            None => std::env::remove_var("QUICKTHORN_TERMINAL"),
        }
        result
    }

    /// FakeVfs has no `to_os_path` — `shell.open_terminal` must refuse with
    /// an action hint and must not call the launcher.
    #[test]
    fn open_terminal_refuses_unsupported_os_path_with_action_hint() {
        let vfs = FakeVfs::builder().dir("/").dir("/docs").build();
        let mut ws = workspace(vfs, "/docs", "/");
        let fake = Arc::new(FakeTerminal::new());
        ws.set_terminal_launcher(Arc::clone(&fake) as Arc<dyn TerminalLauncher>);
        let registry = build_registry().expect("registry");

        let err = with_terminal_env(Some("/bin/xterm"), || {
            registry
                .dispatch(&mut ws, "shell.open_terminal", json!(null))
                .expect_err("FakeVfs cannot map OS paths")
        });

        match &err {
            CoreError::TerminalPathUnsupported { path } => {
                assert_eq!(path, "/docs");
            }
            other => panic!("expected TerminalPathUnsupported, got {other:?}"),
        }
        let api: quickthorn_api::ApiError = err.into();
        let action = api.action.as_deref().unwrap_or("");
        assert!(
            action.to_lowercase().contains("local"),
            "action hint must suggest a local Location, got: {action:?}"
        );
        assert!(
            fake.launched().is_empty(),
            "unsupported path must not spawn a terminal"
        );
    }

    /// LocalProvider + FakeTerminal: successful launch records program + OS cwd.
    #[test]
    fn open_terminal_launches_on_local_pane_via_fake_terminal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(
            quickthorn_vfs::VPath::from_segments(Vec::new()),
            provider_dyn,
        );

        let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        let fake = Arc::new(FakeTerminal::new());
        ws.set_terminal_launcher(Arc::clone(&fake) as Arc<dyn TerminalLauncher>);
        let registry = build_registry().expect("registry");
        let expected_os = provider.to_os_path(&vp("/left")).expect("local OS path");

        with_terminal_env(Some("/usr/bin/custom-term"), || {
            registry
                .dispatch(&mut ws, "shell.open_terminal", json!(null))
                .expect("shell.open_terminal on local pane");
            registry
                .dispatch(&mut ws, "panel.switch", json!(null))
                .expect("activate right pane");
            registry
                .dispatch(&mut ws, "shell.open_terminal", json!(null))
                .expect("terminal on right");
        });

        assert_eq!(
            fake.launched(),
            vec![
                (PathBuf::from("/usr/bin/custom-term"), expected_os),
                (
                    PathBuf::from("/usr/bin/custom-term"),
                    provider.to_os_path(&vp("/right")).unwrap()
                )
            ],
            "each F9 uses the active pane's own directory"
        );
    }

    /// QUICKTHORN_TERMINAL overrides the platform default when set.
    #[test]
    fn open_terminal_quickthorn_terminal_overrides_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("pane");
        let right_os = dir.path().join("other");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(
            quickthorn_vfs::VPath::from_segments(Vec::new()),
            provider_dyn,
        );

        let mut ws = Workspace::new(table, vp("/pane"), vp("/other")).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        let fake = Arc::new(FakeTerminal::new());
        ws.set_terminal_launcher(Arc::clone(&fake) as Arc<dyn TerminalLauncher>);
        let registry = build_registry().expect("registry");
        let expected_os = provider.to_os_path(&vp("/pane")).expect("local OS path");

        with_terminal_env(Some("/bin/override-term"), || {
            registry
                .dispatch(&mut ws, "shell.open_terminal", json!(null))
                .expect("shell.open_terminal");
        });

        assert_eq!(
            fake.launched(),
            vec![(PathBuf::from("/bin/override-term"), expected_os)]
        );
    }

    /// shell.open_terminal is listed in the catalog and dispatchable.
    #[test]
    fn open_terminal_is_enumerable_and_dispatchable() {
        let registry = build_registry().expect("registry");
        let meta = registry
            .enumerate()
            .into_iter()
            .find(|m| m.id.as_str() == "shell.open_terminal")
            .expect("shell.open_terminal must be in the catalog");
        assert_eq!(meta.title, "Open Terminal Here");
        assert_eq!(meta.default_binding, Some("F9"));
        let no_args =
            schemars::gen::SchemaGenerator::default().into_root_schema_for::<crate::NoArgs>();
        assert_eq!(meta.args_schema, no_args);

        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace(vfs, "/", "/");
        let fake = Arc::new(FakeTerminal::new());
        ws.set_terminal_launcher(Arc::clone(&fake) as Arc<dyn TerminalLauncher>);

        // Dispatch path is reachable (fails for FakeVfs, not UnknownCommand).
        let err = with_terminal_env(Some("/bin/xterm"), || {
            registry
                .dispatch(&mut ws, "shell.open_terminal", json!(null))
                .expect_err("FakeVfs unsupported")
        });
        assert!(
            matches!(err, CoreError::TerminalPathUnsupported { .. }),
            "dispatch must reach the handler, got {err:?}"
        );
    }
}
