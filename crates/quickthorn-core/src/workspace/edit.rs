//! External editor open (`file.edit`) on [`Workspace`].

use std::sync::Arc;

use quickthorn_platform::editor::{
    parse_editor_command, resolve_editor_command, EditorError, EditorLauncher, OsEditorLauncher,
};
use quickthorn_vfs::{FileType, VPath, VfsError};

use crate::error::{CoreError, Result};
use crate::find::FindHit;

use super::Workspace;

impl Workspace {
    /// Replace the editor launcher (tests inject [`quickthorn_platform::editor::FakeEditor`]).
    pub fn set_editor_launcher(&mut self, launcher: Arc<dyn EditorLauncher>) {
        self.editor_launcher = launcher;
    }

    /// Borrow the workspace editor launcher.
    pub fn editor_launcher(&self) -> &dyn EditorLauncher {
        self.editor_launcher.as_ref()
    }

    /// `file.edit`: open `path` (or the active cursor file) in the configured
    /// external editor.
    ///
    /// Writable non-local files open in a tracked private copy.
    pub fn edit_file(&mut self, path: Option<VPath>) -> Result<()> {
        self.edit_file_with_editor(path, None)
    }

    /// `file.edit` with an optional explicit editor command override.
    ///
    /// Resolution order:
    /// 1. Explicit `editor_override` when non-empty.
    /// 2. First matching `tools.editor_rules` entry for the target file's extension.
    /// 3. Configured `tools.editor`, then `VISUAL`, then `EDITOR`, then platform default.
    pub fn edit_file_with_editor(
        &mut self,
        path: Option<VPath>,
        editor_override: Option<&str>,
    ) -> Result<()> {
        self.edit_file_at(path, editor_override, None, None, None)
    }

    pub(super) fn edit_file_at(
        &mut self,
        path: Option<VPath>,
        editor_override: Option<&str>,
        line: Option<u64>,
        column: Option<u64>,
        find_hit: Option<FindHit>,
    ) -> Result<()> {
        self.active_tab().file()?;
        for (field, value) in [("line", line), ("column", column)] {
            if value == Some(0) {
                return Err(CoreError::InvalidArguments {
                    id: "file.edit".into(),
                    message: format!("{field} must be at least 1"),
                });
            }
        }
        let from_find_hit = find_hit.is_some();
        let (path, line, column) = match find_hit {
            Some(hit) => (
                Some(hit.path),
                line.or(hit.match_line),
                column.or(hit.match_column),
            ),
            None => (path, line, column),
        };
        let position = if let Some(line) = line {
            Some((line, column))
        } else if path.is_none() {
            self.active_find_cursor_hit()
                .flatten()
                .and_then(|hit| Some((hit.match_line?, column.or(hit.match_column))))
        } else {
            None
        };
        let path = match path {
            Some(p) => p,
            None => self.cursor_path()?,
        };
        self.refuse_git_revision_write(&path, "file.edit")?;
        let mounted = if from_find_hit || self.active_tab_in_find_mode() {
            self.ensure_archive_chain_mounted(&path)?
        } else {
            Vec::new()
        };
        let result = self.launch_editor_for_path(&path, editor_override, position);
        if result.is_err() {
            self.rollback_archive_mounts(&mounted);
        }
        result
    }

    /// `file.create`: create an empty file in the active folder under
    /// `ConflictPolicy::Fail`, optionally launching the external editor once
    /// the create job publishes cleanly.
    pub(crate) fn create_file(&mut self, args: &crate::command::FileCreateArgs) -> Result<()> {
        let mut path = self.active_tab_path()?;
        path.push(quickthorn_vfs::VfsName::from(args.name.as_str()));
        let open_in_editor = args
            .open_in_editor
            .unwrap_or_else(|| self.open_created_file_in_editor_setting());
        let job_id = self.submit_job_returning_id(
            quickthorn_ops::JobRequest::CreateFile { path: path.clone() },
            quickthorn_ops::ConflictPolicy::Fail,
        )?;
        if open_in_editor {
            const MAX_PENDING_CREATE_EDITS: usize = 16;
            while self.pending_create_edits.len() >= MAX_PENDING_CREATE_EDITS {
                self.pending_create_edits.pop_front();
            }
            self.pending_create_edits.push_back((job_id, path));
            self.pending_create_edits_count.store(
                self.pending_create_edits.len(),
                std::sync::atomic::Ordering::Release,
            );
        }
        Ok(())
    }

    /// Most recent non-fatal post-create editor notice (e.g. non-local path).
    pub fn last_create_editor_notice(&self) -> Option<&quickthorn_api::EditorNoticeSnapshot> {
        self.last_create_editor_notice.as_ref()
    }

    /// Poll pending create-and-open jobs and launch the external editor only
    /// after the create job settles in clean success.
    pub(crate) fn reconcile_pending_create_edits(&mut self) {
        if self.pending_create_edits.is_empty() {
            return;
        }
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let pending = std::mem::take(&mut self.pending_create_edits);
        let mut still_running = std::collections::VecDeque::new();
        for (job_id, path) in pending {
            match engine.job(job_id) {
                Some(summary) if !summary.state.is_terminal() => {
                    still_running.push_back((job_id, path));
                }
                Some(summary) if summary.state.is_clean_success() => {
                    if let Err(err) = self.launch_created_file(&path) {
                        let seq = self.next_editor_notice_seq;
                        self.next_editor_notice_seq = self.next_editor_notice_seq.saturating_add(1);
                        self.last_create_editor_notice =
                            Some(quickthorn_api::EditorNoticeSnapshot {
                                seq,
                                error: err.into(),
                            });
                    }
                }
                // Failed, cancelled, completed with errors, or evicted: never launch.
                Some(_) | None => {}
            }
        }
        self.pending_create_edits = still_running;
        self.pending_create_edits_count.store(
            self.pending_create_edits.len(),
            std::sync::atomic::Ordering::Release,
        );
    }

    fn open_created_file_in_editor_setting(&self) -> bool {
        self.settings_store()
            .and_then(|store| store.load().ok())
            .is_some_and(|settings| settings.tools.open_created_file_in_editor)
    }

    fn launch_created_file(&self, path: &VPath) -> Result<()> {
        let os_path = self.vfs_provider().to_os_path(path).map_err(|error| {
            if matches!(error, VfsError::Unsupported { .. }) {
                CoreError::EditorPathUnsupported {
                    path: path.display(),
                }
            } else {
                error.into()
            }
        })?;
        self.launch_editor_for_os_path(&os_path, None)
    }

    fn launch_editor_for_path(
        &mut self,
        path: &VPath,
        editor_override: Option<&str>,
        position: Option<(u64, Option<u64>)>,
    ) -> Result<()> {
        let provider = self.vfs_provider();
        let meta = provider.metadata(path)?;
        if matches!(meta.file_type, FileType::Dir) {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            }
            .into());
        }

        let os_path = match provider.to_os_path(path) {
            Ok(p) => p,
            Err(VfsError::Unsupported { .. }) => {
                return self.open_edit_session(path, &meta, editor_override, position);
            }
            Err(err) => return Err(err.into()),
        };

        self.launch_editor_for_os_path_at(&os_path, editor_override, position)
    }

    pub(super) fn launch_editor_for_os_path(
        &self,
        os_path: &std::path::Path,
        editor_override: Option<&str>,
    ) -> Result<()> {
        self.launch_editor_for_os_path_at(os_path, editor_override, None)
    }

    pub(super) fn launch_editor_for_os_path_at(
        &self,
        os_path: &std::path::Path,
        editor_override: Option<&str>,
        position: Option<(u64, Option<u64>)>,
    ) -> Result<()> {
        // Read from the workspace's ATTACHED store — never a global default
        // path (a corrupt/unreadable file soft-fails to "no configured
        // value", the same `.ok()` discipline `new_tab`'s `[panel]` read
        // uses, for the same reason: `file.edit` is not the surface that
        // exists to report a broken settings file, `Query::Settings` is).
        let has_settings_store = self.settings_store().is_some();
        let tools = self
            .settings_store()
            .and_then(|store| store.load().ok())
            .map(|settings| settings.tools)
            .unwrap_or_default();
        let editor = if let Some(explicit) = editor_override.filter(|s| !s.trim().is_empty()) {
            parse_editor_command(explicit)
                .map_err(|err| map_editor_resolve(err, has_settings_store))?
        } else {
            let file_ext = os_path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.to_ascii_lowercase());
            let matched_rule = file_ext.as_deref().and_then(|ext| {
                tools
                    .editor_rules
                    .iter()
                    .find(|rule| rule.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
            });
            if let Some(rule) = matched_rule {
                parse_editor_command(&rule.editor)
                    .map_err(|err| map_editor_resolve(err, has_settings_store))?
            } else {
                resolve_editor_command(&tools.editor)
                    .map_err(|err| map_editor_resolve(err, has_settings_store))?
            }
        };
        let launched = if let Some((line, column)) = position {
            let invocation = editor
                .for_line(os_path, line, column, tools.editor_line_args.as_deref())
                .map_err(crate::settings::invalid_editor_line_placeholder)?;
            self.editor_launcher.launch_invocation(invocation, os_path)
        } else {
            self.editor_launcher.launch(&editor, os_path)
        };
        launched.map_err(map_editor_launch)
    }
}

fn map_editor_resolve(err: EditorError, has_settings_store: bool) -> CoreError {
    match err {
        EditorError::NotConfigured { hint } => CoreError::EditorNotConfigured {
            hint: if has_settings_store {
                hint
            } else {
                "set VISUAL or EDITOR to a non-empty program path".to_owned()
            },
            has_settings_store,
        },
        other => CoreError::EditorLaunch {
            reason: other.to_string(),
        },
    }
}

fn map_editor_launch(err: EditorError) -> CoreError {
    CoreError::EditorLaunch {
        reason: err.to_string(),
    }
}

/// Default production launcher for new workspaces.
pub(super) fn default_editor_launcher() -> Arc<dyn EditorLauncher> {
    Arc::new(OsEditorLauncher::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::PaneSide;
    use crate::workspace::commands::build_registry;
    use quickthorn_platform::editor::{EditorInvocation, FakeEditor};
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{LocalProvider, MountTable, VfsProvider};
    use serde_json::json;
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    // Keep this test module on the exact Forge task filter.
    mod edit_session {
        use super::*;

        #[test]
        fn writable_non_local_file_opens_in_external_editor() {
            let vfs = FakeVfs::builder()
                .dir("/")
                .file_with_content("/notes.txt", "original")
                .build();
            let mut ws = workspace(vfs, "/", "/");
            let dir = tempfile::tempdir().unwrap();
            ws.set_edit_sessions_dir(dir.path().join("sessions"))
                .unwrap();
            let fake = Arc::new(FakeEditor::new());
            ws.set_editor_launcher(fake.clone());
            ws.edit_file_with_editor(Some(vp("/notes.txt")), Some("test-editor"))
                .expect("writable non-local file should open in the external editor");
            let launched = fake.launched();
            let path = PathBuf::from(&launched[0].args[0]);
            assert_eq!(path.file_name().unwrap(), "notes.txt");
            assert_eq!(std::fs::read(path).unwrap(), b"original");
        }
    }

    /// Env mutations are process-global; serialize tests that touch them.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[derive(Debug, Default)]
    struct RefusingEditor {
        attempts: Mutex<Vec<EditorInvocation>>,
    }

    impl RefusingEditor {
        fn attempts(&self) -> Vec<EditorInvocation> {
            self.attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }
    }

    impl EditorLauncher for RefusingEditor {
        fn launch_invocation(
            &self,
            invocation: EditorInvocation,
            file: &Path,
        ) -> std::result::Result<(), EditorError> {
            self.attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(invocation);
            Err(EditorError::Refused {
                file: file.display().to_string(),
                reason: "test launcher refusal".to_owned(),
            })
        }
    }

    fn invocation(program: impl Into<PathBuf>, args: Vec<OsString>) -> EditorInvocation {
        EditorInvocation {
            program: program.into(),
            args,
        }
    }

    #[cfg(target_os = "windows")]
    fn host_fallback_invocation(file: &Path) -> EditorInvocation {
        invocation("notepad.exe", vec![file.as_os_str().to_owned()])
    }

    #[cfg(target_os = "macos")]
    fn host_fallback_invocation(file: &Path) -> EditorInvocation {
        invocation(
            "open",
            vec![OsString::from("-e"), file.as_os_str().to_owned()],
        )
    }

    #[cfg(target_os = "linux")]
    fn host_fallback_invocation(file: &Path) -> EditorInvocation {
        invocation("xdg-open", vec![file.as_os_str().to_owned()])
    }

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    fn mounts(vfs: FakeVfs) -> MountTable {
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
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

    fn line_jump_fixture() -> (tempfile::TempDir, Workspace, u64, u64) {
        let dir = tempfile::tempdir().unwrap();
        let prefix = "first\nsecond\né ";
        std::fs::write(dir.path().join("my notes.txt"), format!("{prefix}needle\n")).unwrap();
        let mut table = MountTable::new();
        table.mount(vp("/"), Arc::new(LocalProvider::new(dir.path().to_owned())));
        let mut ws = Workspace::new(table, vp("/"), vp("/")).unwrap();
        let registry = build_registry().unwrap();
        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({
                    "root": "/", "name": "*.txt", "content": "needle", "index": "off"
                }),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ws.find_session().unwrap().is_complete() {
            assert!(Instant::now() < deadline, "find did not settle");
            std::thread::yield_now();
        }
        registry
            .dispatch(&mut ws, "find.feed_to_listbox", json!(null))
            .unwrap();
        let line = prefix.lines().count() as u64;
        let column = prefix.lines().last().unwrap().chars().count() as u64 + 1;
        (dir, ws, line, column)
    }

    #[test]
    fn line_jump_tests_viewer_opens_at_explicit_or_cursor_match() {
        let (_dir, mut ws, line, _) = line_jump_fixture();
        let registry = build_registry().unwrap();
        for args in [json!({"path": "/my notes.txt", "line": line}), json!(null)] {
            registry.dispatch(&mut ws, "view.open", args).unwrap();
            let navigation = ws.viewer_session().unwrap().navigation_state();
            assert_eq!(navigation.map(|state| state.target_line), Some(line - 1));
            assert_eq!(ws.viewer_offset(), line - 1);
            let window = ws.query_view_text_window(ws.viewer_offset(), 1).unwrap();
            assert_eq!(window.lines[0].text, "é needle");
        }
    }

    #[test]
    fn line_jump_tests_viewer_prefers_text_for_a_hit_with_hex_default() {
        let (dir, mut ws, line, _) = line_jump_fixture();
        let store = crate::SettingsStore::at(dir.path().join("settings.toml"));
        let mut settings = crate::Settings::default();
        settings.viewer.default_mode = crate::ViewerDefaultMode::Hex;
        store.save(&settings).unwrap();
        ws.set_settings_store(store);
        let registry = build_registry().unwrap();

        registry
            .dispatch(&mut ws, "view.open", json!({"path": "/my notes.txt"}))
            .unwrap();
        assert_eq!(
            ws.viewer_session().unwrap().mode(),
            crate::viewer::ResolvedMode::Hex
        );

        registry
            .dispatch(&mut ws, "view.open", json!(null))
            .unwrap();
        assert_eq!(ws.viewer_offset(), line - 1);
        let window = ws.query_view_text_window(ws.viewer_offset(), 1).unwrap();
        assert_eq!(window.lines[0].text, "é needle");
    }

    #[test]
    fn line_jump_tests_viewer_rejects_explicit_line_with_hex_mode() {
        let (_dir, mut ws, line, _) = line_jump_fixture();
        let registry = build_registry().unwrap();
        let error = registry
            .dispatch(&mut ws, "view.open", json!({"mode": "hex", "line": line}))
            .unwrap_err();
        assert!(matches!(error, CoreError::InvalidArguments { id, .. } if id == "view.open"));
    }

    #[test]
    fn line_jump_tests_viewer_rejects_explicit_zero_and_past_eof() {
        let (_dir, mut ws, line, _) = line_jump_fixture();
        let registry = build_registry().unwrap();
        for invalid in [0, line + 1] {
            let error = registry
                .dispatch(
                    &mut ws,
                    "view.open",
                    json!({"path": "/my notes.txt", "line": invalid}),
                )
                .unwrap_err();
            assert!(
                matches!(error, CoreError::ViewerLineOutOfRange { requested, .. } if requested == invalid)
            );
            assert!(ws.viewer_session().is_none());
        }
    }

    #[test]
    fn line_jump_tests_viewer_rolls_back_archive_mount_on_rejected_line_jump() {
        use std::io::Write as _;
        use zip::write::SimpleFileOptions;
        use zip::{CompressionMethod, ZipWriter};

        let mut zip_bytes = Vec::new();
        {
            let mut cursor = std::io::Cursor::new(&mut zip_bytes);
            let mut archive = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            archive.start_file("member.txt", opts).unwrap();
            archive.write_all(b"only line\n").unwrap();
            archive.finish().unwrap();
        }
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/a.zip", zip_bytes)
            .build();
        let mut mounts = MountTable::new();
        mounts.mount(VPath::parse("/").unwrap(), Arc::new(vfs));
        let root = VPath::parse("/").unwrap();
        let mut ws = Workspace::new(mounts, root.clone(), root).unwrap();
        let registry = build_registry().unwrap();

        let error = registry
            .dispatch(
                &mut ws,
                "view.open",
                json!({"path": "/a.zip/member.txt", "line": 99}),
            )
            .unwrap_err();
        assert!(matches!(
            error,
            CoreError::ViewerLineOutOfRange { requested: 99, .. }
        ));
        assert!(ws.viewer_session().is_none());

        let meta = ws
            .vfs_provider()
            .metadata(&VPath::parse("/a.zip").unwrap())
            .unwrap();
        assert_eq!(meta.file_type, FileType::File);
    }

    #[test]
    fn line_jump_tests_viewer_opens_at_first_line_after_find_hit_goes_stale() {
        let (dir, mut ws, _, _) = line_jump_fixture();
        let registry = build_registry().unwrap();
        std::fs::write(
            dir.path().join("my notes.txt"),
            "first surviving\nsecond surviving\n",
        )
        .unwrap();
        registry
            .dispatch(&mut ws, "view.open", json!(null))
            .unwrap();
        assert_eq!(ws.viewer_offset(), 0);
        let window = ws.query_view_text_window(ws.viewer_offset(), 2).unwrap();
        assert_eq!(window.lines[0].text, "first surviving");
        assert_eq!(window.lines[1].text, "second surviving");
    }

    #[test]
    fn line_jump_tests_editor_rejects_explicit_zero_coordinates_before_launch() {
        let (_dir, mut ws, line, _) = line_jump_fixture();
        let registry = build_registry().unwrap();
        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(fake.clone());
        for (args, field) in [
            (json!({"editor": "code", "line": 0}), "line"),
            (
                json!({"editor": "code", "line": line, "column": 0}),
                "column",
            ),
            (json!({"editor": "code", "column": 0}), "column"),
        ] {
            let error = registry.dispatch(&mut ws, "file.edit", args).unwrap_err();
            assert!(matches!(
                error,
                CoreError::InvalidArguments { id, message } if id == "file.edit" && message.contains(field)
            ));
        }
        assert!(fake.launched().is_empty());
    }

    #[test]
    fn line_jump_tests_editor_expands_explicit_and_cursor_match_argv() {
        let (dir, mut ws, line, column) = line_jump_fixture();
        let registry = build_registry().unwrap();
        let store = crate::SettingsStore::at(dir.path().join("settings.toml"));
        let mut settings = crate::Settings::default();
        settings.tools.editor = "code --reuse-window {file}".to_owned();
        store.save(&settings).unwrap();
        ws.set_settings_store(store);
        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(fake.clone());
        let path = ws.vfs_provider().to_os_path(&vp("/my notes.txt")).unwrap();
        let update = |args| {
            serde_json::from_value(json!({
                "UpdateSettings": { "editor_line_args": args }
            }))
            .unwrap()
        };
        let template = json!(["--goto", "{path}:{line}:{column}"]);
        crate::handle_command(&mut ws, &registry, update(template)).unwrap();

        for (args, expected_column) in [
            (json!({"path": "/my notes.txt", "line": line}), 1),
            (json!(null), column),
        ] {
            registry.dispatch(&mut ws, "file.edit", args).unwrap();
            let expected = format!("{}:{line}:{expected_column}", path.display());
            assert_eq!(
                fake.launched().last().unwrap().args,
                [
                    OsString::from("--reuse-window"),
                    OsString::from("--goto"),
                    expected.into(),
                ]
            );
        }
        crate::handle_command(&mut ws, &registry, update(json!(null))).unwrap();
        registry
            .dispatch(&mut ws, "file.edit", json!(null))
            .unwrap();
        assert_eq!(
            fake.launched().last().unwrap().args,
            [OsString::from("--reuse-window"), path.into_os_string(),]
        );
    }

    #[test]
    fn line_jump_tests_settings_preview_rejects_empty_or_control_arguments() {
        let tmp = tempfile::tempdir().unwrap();
        let store = crate::SettingsStore::at(tmp.path().join("settings.toml"));
        for args in [
            json!([]),
            json!([""]),
            json!(["a\0b"]),
            json!(["line\narg"]),
        ] {
            let command = serde_json::from_value(json!({
                "UpdateSettings": { "editor_line_args": args }
            }))
            .unwrap();
            assert!(store.preview_update(command).is_err());
        }
    }

    #[test]
    fn line_jump_tests_settings_reject_invalid_placeholders_on_save_and_dry_run() {
        let tmp = tempfile::tempdir().unwrap();
        let store = crate::SettingsStore::at(tmp.path().join("settings.toml"));
        for (template, token) in [
            ("{path}:{lien}:{column}", "{lien}"),
            ("{path}:{}", "{}"),
            ("{path}:{line", "{line"),
            ("{path}}", "}"),
            ("{{line}}", "{{line}"),
        ] {
            let args = ["--goto".to_owned(), template.to_owned()];
            let mut settings = crate::Settings::default();
            settings.tools.editor_line_args = Some(args.to_vec());
            let command = serde_json::from_value(json!({
                "UpdateSettings": { "editor_line_args": args }
            }))
            .unwrap();
            for error in [
                CoreError::from(store.save(&settings).unwrap_err()),
                store.preview_update(command).unwrap_err(),
            ] {
                assert!(
                    matches!(&error, CoreError::SettingsInvalidChoice { key, value, .. }
                    if key == "tools.editor_line_args" && value == token),
                    "{error}"
                );
                let message = error.to_string();
                for expected in [token, "{path}", "{line}", "{column}"] {
                    assert!(message.contains(expected), "{message}");
                }
            }
        }

        for args in [
            vec!["--goto", "{path}:{line}:{column}"],
            vec!["-n{line}", "-c{column}", "{path}"],
            vec!["+{line}", "{path}"],
        ] {
            let command = serde_json::from_value(json!({
                "UpdateSettings": { "editor_line_args": args }
            }))
            .unwrap();
            store.preview_update(command).unwrap();
        }
    }

    fn unsupported_platform_editor_error() -> EditorError {
        EditorError::NotConfigured {
            hint: "set the editor setting (tools.editor), or VISUAL/EDITOR, to a non-empty program path"
                .to_owned(),
        }
    }

    #[test]
    fn editor_not_configured_hint_with_settings_store_names_all_overrides() {
        let err = map_editor_resolve(unsupported_platform_editor_error(), true);

        assert_eq!(
            err.to_string(),
            "external editor not configured: set the editor setting (tools.editor), or VISUAL/EDITOR, to a non-empty program path"
        );
        let wire = quickthorn_api::ApiError::from(err);
        assert_eq!(
            wire.action.as_deref(),
            Some("set tools.editor, VISUAL, or EDITOR to a non-empty executable path or name")
        );
    }

    #[test]
    fn editor_not_configured_hint_without_settings_store_names_only_environment() {
        let err = map_editor_resolve(unsupported_platform_editor_error(), false);

        let reason = err.to_string();
        assert_eq!(
            reason,
            "external editor not configured: set VISUAL or EDITOR to a non-empty program path"
        );
        assert!(
            !reason.contains("tools.editor"),
            "a workspace without a settings store must not recommend tools.editor: {reason}"
        );

        let wire = quickthorn_api::ApiError::from(err);
        assert_eq!(
            wire.action.as_deref(),
            Some("set VISUAL or EDITOR to a non-empty executable path or name")
        );
        assert!(
            !wire
                .action
                .as_deref()
                .is_some_and(|action| action.contains("tools.editor")),
            "a workspace without a settings store must not expose tools.editor in its wire action"
        );
    }

    fn set_cursor_named(ws: &mut Workspace, name: &str) {
        let side = ws.active_side();
        let tab = ws.column(side).active();
        let total = tab
            .file()
            .expect("file fixture")
            .session()
            .query_window(0, u32::MAX)
            .total;
        let mut found = None;
        for i in 0..total {
            if let Some(id) = tab.file().expect("file fixture").session().id_at(i) {
                if tab
                    .file()
                    .expect("file fixture")
                    .session()
                    .entry(id)
                    .map(|r| r.name)
                    .as_deref()
                    == Some(name)
                {
                    found = Some(id);
                    break;
                }
            }
        }
        let id = found.unwrap_or_else(|| panic!("entry `{name}` not in listing"));
        ws.column_mut(side)
            .active_mut()
            .file_mut()
            .expect("file fixture")
            .set_cursor(Some(id));
    }

    fn with_editor_env<F, R>(visual: Option<&str>, editor: Option<&str>, f: F) -> R
    where
        F: FnOnce() -> R,
    {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let prev_visual = std::env::var_os("VISUAL");
        let prev_editor = std::env::var_os("EDITOR");

        match visual {
            Some(v) => std::env::set_var("VISUAL", v),
            None => std::env::remove_var("VISUAL"),
        }
        match editor {
            Some(v) => std::env::set_var("EDITOR", v),
            None => std::env::remove_var("EDITOR"),
        }

        let result = f();

        match prev_visual {
            Some(value) => std::env::set_var("VISUAL", value),
            None => std::env::remove_var("VISUAL"),
        }
        match prev_editor {
            Some(value) => std::env::set_var("EDITOR", value),
            None => std::env::remove_var("EDITOR"),
        }
        result
    }

    /// Read-only FakeVfs has no `to_os_path` — `file.edit` must refuse with an action hint
    /// and must not call the launcher.
    #[test]
    fn file_edit_refuses_unsupported_os_path_with_action_hint() {
        let vfs = FakeVfs::builder()
            .read_only()
            .dir("/")
            .file_with_content("/notes.txt", "hi\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");

        let err = with_editor_env(None, Some("/bin/ed"), || {
            registry
                .dispatch(&mut ws, "file.edit", json!({ "path": "/notes.txt" }))
                .expect_err("FakeVfs cannot map OS paths")
        });

        match &err {
            CoreError::EditorPathUnsupported { path } => {
                assert_eq!(path, "/notes.txt");
            }
            other => panic!("expected EditorPathUnsupported, got {other:?}"),
        }
        let api: quickthorn_api::ApiError = err.into();
        let action = api.action.as_deref().unwrap_or("");
        assert!(
            action.to_lowercase().contains("local") || action.to_lowercase().contains("copy"),
            "action hint must suggest local path / copy out, got: {action:?}"
        );
        assert!(
            fake.launched().is_empty(),
            "unsupported path must not spawn an editor"
        );
    }

    /// LocalProvider + FakeEditor: successful launch records editor + OS path.
    #[test]
    fn file_edit_launches_on_local_file_via_fake_editor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("notes.txt"), b"edit-me").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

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

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/notes.txt"))
            .expect("local OS path");

        with_editor_env(
            Some("/usr/bin/visual-ed"),
            Some("/usr/bin/editor-ed"),
            || {
                registry
                    .dispatch(&mut ws, "file.edit", json!({ "path": "/left/notes.txt" }))
                    .expect("file.edit on local file");
            },
        );

        assert_eq!(
            fake.launched(),
            vec![invocation(
                "/usr/bin/visual-ed",
                vec![expected_os.into_os_string()],
            )],
            "VISUAL must win and FakeEditor must record the OS path"
        );
    }

    /// The configured `tools.editor` setting wins over `VISUAL`/`EDITOR` —
    /// fixture picks three distinct program paths so a passing assertion
    /// proves the *configured* one won, not merely that resolution ran.
    #[test]
    fn file_edit_configured_setting_wins_over_environment() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("notes.txt"), b"edit-me").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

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

        let settings_dir = tempfile::tempdir().expect("settings dir");
        let settings_store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        let settings = crate::Settings {
            tools: crate::ToolsSettings {
                shell: None,
                terminal: None,
                editor: "/opt/configured-ed".to_owned(),
                editor_rules: Vec::new(),
                editor_line_args: None,
                open_created_file_in_editor: false,
                ..Default::default()
            },
            ..Default::default()
        };
        settings_store.save(&settings).expect("seed settings");
        ws.set_settings_store(settings_store);

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/notes.txt"))
            .expect("local OS path");

        with_editor_env(
            Some("/usr/bin/visual-ed"),
            Some("/usr/bin/editor-ed"),
            || {
                registry
                    .dispatch(&mut ws, "file.edit", json!({ "path": "/left/notes.txt" }))
                    .expect("file.edit on local file");
            },
        );

        assert_eq!(
            fake.launched(),
            vec![invocation(
                "/opt/configured-ed",
                vec![expected_os.into_os_string()],
            )],
            "the configured tools.editor setting must win over VISUAL and EDITOR"
        );
    }

    /// An empty configured setting (attached store, `tools.editor` at its
    /// default) falls through to the environment rather than failing or
    /// being treated as a configured-but-blank program.
    #[test]
    fn file_edit_empty_configured_setting_falls_through_to_environment() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("notes.txt"), b"edit-me").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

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

        let settings_dir = tempfile::tempdir().expect("settings dir");
        let settings_store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        // Default settings: tools.editor == "" — an attached store with
        // nothing configured, not the absence of a store.
        settings_store
            .save(&crate::Settings::default())
            .expect("seed settings");
        ws.set_settings_store(settings_store);

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/notes.txt"))
            .expect("local OS path");

        with_editor_env(
            Some("/usr/bin/visual-ed"),
            Some("/usr/bin/editor-ed"),
            || {
                registry
                    .dispatch(&mut ws, "file.edit", json!({ "path": "/left/notes.txt" }))
                    .expect("file.edit on local file");
            },
        );

        assert_eq!(
            fake.launched(),
            vec![invocation(
                "/usr/bin/visual-ed",
                vec![expected_os.into_os_string()],
            )],
            "an empty configured setting must fall through to VISUAL"
        );
    }

    /// Empty VISUAL falls through to EDITOR before the host fallback.
    #[test]
    fn file_edit_editor_is_used_when_visual_is_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("notes.txt"), b"edit-me").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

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

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/notes.txt"))
            .expect("local OS path");

        with_editor_env(Some(""), Some("/usr/bin/editor-ed"), || {
            registry
                .dispatch(&mut ws, "file.edit", json!({ "path": "/left/notes.txt" }))
                .expect("file.edit on local file");
        });

        assert_eq!(
            fake.launched(),
            vec![invocation(
                "/usr/bin/editor-ed",
                vec![expected_os.into_os_string()],
            )],
            "empty VISUAL must fall through to EDITOR"
        );
    }

    /// Omitted path uses the active cursor file.
    #[test]
    fn file_edit_without_path_uses_cursor_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("cursor.txt"), b"c").expect("seed");
        std::fs::write(left_os.join("other.txt"), b"o").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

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
        set_cursor_named(&mut ws, "cursor.txt");

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/cursor.txt"))
            .expect("local OS path");

        with_editor_env(None, Some("/bin/ed"), || {
            registry
                .dispatch(&mut ws, "file.edit", json!({}))
                .expect("file.edit from cursor");
        });

        assert_eq!(
            fake.launched(),
            vec![invocation("/bin/ed", vec![expected_os.into_os_string()],)]
        );
    }

    /// Directories are refused without spawning.
    #[test]
    fn file_edit_refuses_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::create_dir(left_os.join("docs")).expect("docs");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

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

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");

        let err = with_editor_env(None, Some("/bin/ed"), || {
            registry
                .dispatch(&mut ws, "file.edit", json!({ "path": "/left/docs" }))
                .expect_err("directory must be refused")
        });
        assert!(
            matches!(err, CoreError::Vfs(VfsError::IsADirectory { .. })),
            "got {err:?}"
        );
        assert!(fake.launched().is_empty());
    }

    /// Empty overrides use the supported host platform's typed command.
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    #[test]
    fn file_edit_empty_overrides_use_host_platform_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("notes.txt"), b"x").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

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

        let settings_dir = tempfile::tempdir().expect("settings dir");
        let settings_store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        settings_store
            .save(&crate::Settings::default())
            .expect("seed empty editor setting");
        ws.set_settings_store(settings_store);

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");

        with_editor_env(Some(""), Some(""), || {
            registry
                .dispatch(&mut ws, "file.edit", json!({ "path": "/left/notes.txt" }))
                .expect("supported host must resolve its platform editor")
        });

        let expected_os = provider
            .to_os_path(&vp("/left/notes.txt"))
            .expect("local OS path");
        assert_eq!(
            fake.launched(),
            vec![host_fallback_invocation(&expected_os)],
            "the host fallback must preserve fixed arguments and append the file last"
        );
    }

    /// A selected configured program's typed refusal is final: no fallback retry.
    #[test]
    fn file_edit_configured_launch_refusal_is_final() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("notes.txt"), b"edit-me").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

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

        let settings_dir = tempfile::tempdir().expect("settings dir");
        let settings_store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        let settings = crate::Settings {
            tools: crate::ToolsSettings {
                shell: None,
                terminal: None,
                editor: "/opt/refused-configured-ed".to_owned(),
                editor_rules: Vec::new(),
                editor_line_args: None,
                open_created_file_in_editor: false,
                ..Default::default()
            },
            ..Default::default()
        };
        settings_store.save(&settings).expect("seed settings");
        ws.set_settings_store(settings_store);

        let refusing = Arc::new(RefusingEditor::default());
        ws.set_editor_launcher(Arc::clone(&refusing) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/notes.txt"))
            .expect("local OS path");

        let err = with_editor_env(
            Some("/usr/bin/unused-visual-ed"),
            Some("/usr/bin/unused-editor-ed"),
            || {
                registry
                    .dispatch(&mut ws, "file.edit", json!({ "path": "/left/notes.txt" }))
                    .expect_err("configured launcher refusal must remain final")
            },
        );

        assert!(
            matches!(err, CoreError::EditorLaunch { .. }),
            "launcher refusal must remain a typed core launch error, got {err:?}"
        );
        assert_eq!(
            refusing.attempts(),
            vec![invocation(
                "/opt/refused-configured-ed",
                vec![expected_os.into_os_string()],
            )],
            "the selected configured editor must be attempted exactly once"
        );
    }

    /// A selected environment program's typed refusal is final: no fallback retry.
    #[test]
    fn file_edit_environment_launch_refusal_is_final() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("notes.txt"), b"edit-me").expect("seed");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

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

        let refusing = Arc::new(RefusingEditor::default());
        ws.set_editor_launcher(Arc::clone(&refusing) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");
        let expected_os = provider
            .to_os_path(&vp("/left/notes.txt"))
            .expect("local OS path");

        let err = with_editor_env(Some("/usr/bin/refused-visual-ed"), None, || {
            registry
                .dispatch(&mut ws, "file.edit", json!({ "path": "/left/notes.txt" }))
                .expect_err("environment launcher refusal must remain final")
        });

        assert!(
            matches!(err, CoreError::EditorLaunch { .. }),
            "launcher refusal must remain a typed core launch error, got {err:?}"
        );
        assert_eq!(
            refusing.attempts(),
            vec![invocation(
                "/usr/bin/refused-visual-ed",
                vec![expected_os.into_os_string()],
            )],
            "the selected environment editor must be attempted exactly once"
        );
    }

    #[test]
    fn file_edit_matches_extension_rule_before_default_and_explicit_override_wins() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("main.RS"), b"fn main() {}").expect("seed rs");
        std::fs::write(left_os.join("notes.txt"), b"hi").expect("seed txt");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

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

        let settings_dir = tempfile::tempdir().expect("settings dir");
        let settings_store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        let settings = crate::Settings {
            tools: crate::ToolsSettings {
                shell: None,
                terminal: None,
                editor: "/opt/default-ed".to_owned(),
                editor_rules: vec![crate::EditorRule {
                    extensions: vec!["rs".to_owned(), "toml".to_owned()],
                    editor: "/opt/rust-ed --reuse-window".to_owned(),
                }],
                editor_line_args: None,
                open_created_file_in_editor: false,
                ..Default::default()
            },
            ..Default::default()
        };
        settings_store.save(&settings).expect("seed settings");
        ws.set_settings_store(settings_store);

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");

        let rs_os = provider
            .to_os_path(&vp("/left/main.RS"))
            .expect("rs OS path");
        let txt_os = provider
            .to_os_path(&vp("/left/notes.txt"))
            .expect("txt OS path");

        // Case-insensitive rule match with fixed flags
        registry
            .dispatch(&mut ws, "file.edit", json!({ "path": "/left/main.RS" }))
            .expect("rule match");
        // Unmatched extension falls back to tools.editor
        registry
            .dispatch(&mut ws, "file.edit", json!({ "path": "/left/notes.txt" }))
            .expect("default fallback");
        // Explicit editor override wins over matching extension rule
        registry
            .dispatch(
                &mut ws,
                "file.edit",
                json!({ "path": "/left/main.RS", "editor": "/opt/explicit-ed --goto" }),
            )
            .expect("explicit override");

        assert_eq!(
            fake.launched(),
            vec![
                invocation(
                    "/opt/rust-ed",
                    vec![
                        OsString::from("--reuse-window"),
                        rs_os.clone().into_os_string()
                    ],
                ),
                invocation("/opt/default-ed", vec![txt_os.into_os_string()]),
                invocation(
                    "/opt/explicit-ed",
                    vec![OsString::from("--goto"), rs_os.into_os_string()],
                ),
            ]
        );
    }

    #[test]
    fn settings_editor_rules_normalize_and_validate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = crate::SettingsStore::at(dir.path().join("settings.toml"));
        let validated =
            crate::settings::validate_editor_rules(&[quickthorn_api::EditorRuleSnapshot {
                extensions: vec!["*.RS".into(), ".Md".into(), "rs".into()],
                editor: "code --reuse-window".into(),
            }])
            .expect("rules must normalize");
        assert_eq!(validated.len(), 1);
        assert_eq!(validated[0].extensions, vec!["rs", "md"]);

        let settings = crate::Settings {
            tools: crate::ToolsSettings {
                shell: None,
                terminal: None,
                editor: "notepad.exe".into(),
                editor_rules: validated,
                editor_line_args: None,
                open_created_file_in_editor: false,
                ..Default::default()
            },
            ..Default::default()
        };
        store.save(&settings).expect("save");
        let reloaded = store.load().expect("reload");
        assert_eq!(reloaded.tools, settings.tools);

        // Reject shell operators in rules and default editor
        assert!(crate::settings::validate_editor_setting("vim;rm").is_err());
        assert!(
            crate::settings::validate_editor_rules(&[quickthorn_api::EditorRuleSnapshot {
                extensions: vec!["rs".into()],
                editor: "code | sh".into(),
            }])
            .is_err()
        );
        assert!(
            crate::settings::validate_editor_rules(&[quickthorn_api::EditorRuleSnapshot {
                extensions: vec![],
                editor: "code".into(),
            }])
            .is_err()
        );
    }

    fn wait_job_terminal(
        engine: &quickthorn_ops::Engine,
        id: quickthorn_api::JobId,
    ) -> quickthorn_api::JobState {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(summary) = engine.job(id) {
                if summary.state.is_terminal() {
                    return summary.state;
                }
            }
            assert!(Instant::now() < deadline, "job {id:?} never settled");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn file_create_open_in_editor_launches_after_clean_local_publish() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

        let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
        let engine = Arc::new(quickthorn_ops::Engine::new(
            Arc::new(ws.mounted_provider()),
            ws.job_event_sink(),
        ));
        ws.attach_engine(Arc::clone(&engine));

        let settings_dir = tempfile::tempdir().expect("settings dir");
        let settings_store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        let mut settings = crate::Settings {
            tools: crate::ToolsSettings {
                shell: None,
                terminal: None,
                editor: "/opt/create-ed".to_owned(),
                editor_rules: Vec::new(),
                editor_line_args: None,
                open_created_file_in_editor: false,
                ..Default::default()
            },
            ..Default::default()
        };
        settings_store.save(&settings).expect("seed settings");
        ws.set_settings_store(settings_store.clone());

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");

        // 1. Default setting false + omitted open_in_editor: creates file, does not launch editor.
        registry
            .dispatch(&mut ws, "file.create", json!({ "name": "plain.txt" }))
            .expect("plain file.create");
        let plain_job = engine.jobs().last().expect("plain create job").id;
        assert_eq!(
            wait_job_terminal(&engine, plain_job),
            quickthorn_api::JobState::Completed
        );
        ws.reconcile_completed_operations();
        assert!(left_os.join("plain.txt").is_file());
        assert!(
            fake.launched().is_empty(),
            "default false must not launch editor"
        );

        // 2. Explicit open_in_editor: true overrides default false and launches after publish.
        registry
            .dispatch(
                &mut ws,
                "file.create",
                json!({ "name": "draft.txt", "open_in_editor": true }),
            )
            .expect("create-and-open file.create");
        let draft_job = engine.jobs().last().expect("draft create job").id;
        assert_eq!(
            wait_job_terminal(&engine, draft_job),
            quickthorn_api::JobState::Completed
        );
        ws.reconcile_completed_operations();
        let draft_os = provider
            .to_os_path(&vp("/left/draft.txt"))
            .expect("local os path");
        assert!(draft_os.is_file());
        assert_eq!(
            fake.launched(),
            vec![invocation(
                "/opt/create-ed",
                vec![draft_os.into_os_string()]
            )]
        );
        assert!(ws.last_create_editor_notice().is_none());

        // 3. Setting true + omitted arg launches; explicit false overrides setting true.
        settings.tools.open_created_file_in_editor = true;
        settings_store.save(&settings).expect("enable setting");
        registry
            .dispatch(
                &mut ws,
                "file.create",
                json!({ "name": "from_setting.txt" }),
            )
            .expect("setting-driven file.create");
        let setting_job = engine.jobs().last().expect("setting create job").id;
        assert_eq!(
            wait_job_terminal(&engine, setting_job),
            quickthorn_api::JobState::Completed
        );
        ws.reconcile_completed_operations();
        assert_eq!(fake.launched().len(), 2);

        registry
            .dispatch(
                &mut ws,
                "file.create",
                json!({ "name": "opt_out.txt", "open_in_editor": false }),
            )
            .expect("explicit opt-out file.create");
        let opt_out_job = engine.jobs().last().expect("opt-out create job").id;
        assert_eq!(
            wait_job_terminal(&engine, opt_out_job),
            quickthorn_api::JobState::Completed
        );
        ws.reconcile_completed_operations();
        assert!(left_os.join("opt_out.txt").is_file());
        assert_eq!(
            fake.launched().len(),
            2,
            "explicit false must suppress launch"
        );
    }

    #[test]
    fn file_create_open_in_editor_does_not_launch_on_existing_file_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let left_os = dir.path().join("left");
        let right_os = dir.path().join("right");
        std::fs::create_dir(&left_os).expect("left");
        std::fs::create_dir(&right_os).expect("right");
        std::fs::write(left_os.join("existing.txt"), b"keep").expect("seed existing");

        let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
        let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), provider_dyn);

        let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
        let engine = Arc::new(quickthorn_ops::Engine::new(
            Arc::new(ws.mounted_provider()),
            ws.job_event_sink(),
        ));
        ws.attach_engine(Arc::clone(&engine));

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "file.create",
                json!({ "name": "existing.txt", "open_in_editor": true }),
            )
            .expect("submit existing file create");
        let job = engine.jobs().last().expect("conflict job").id;
        let state = wait_job_terminal(&engine, job);
        assert!(
            !state.is_clean_success(),
            "existing file must fail creation, got {state:?}"
        );
        ws.reconcile_completed_operations();
        assert!(
            fake.launched().is_empty(),
            "failed create must never launch the editor"
        );
        assert!(ws.last_create_editor_notice().is_none());
    }

    #[test]
    fn file_create_open_in_editor_non_local_keeps_file_and_surfaces_typed_notice() {
        let vfs = FakeVfs::builder().dir("/remote").dir("/other").build();
        let mut ws = workspace(vfs, "/remote", "/other");
        let engine = Arc::new(quickthorn_ops::Engine::new(
            Arc::new(ws.mounted_provider()),
            ws.job_event_sink(),
        ));
        ws.attach_engine(Arc::clone(&engine));

        let fake = Arc::new(FakeEditor::new());
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "file.create",
                json!({ "name": "note.txt", "open_in_editor": true }),
            )
            .expect("non-local file.create submission");
        let job = engine.jobs().last().expect("non-local create job").id;
        assert_eq!(
            wait_job_terminal(&engine, job),
            quickthorn_api::JobState::Completed,
            "non-local creation itself must succeed"
        );
        ws.reconcile_completed_operations();
        assert!(
            ws.vfs_provider().metadata(&vp("/remote/note.txt")).is_ok(),
            "created non-local file must remain published"
        );
        assert!(
            fake.launched().is_empty(),
            "non-local file must not spawn the editor"
        );
        let notice = ws
            .last_create_editor_notice()
            .expect("non-local create-and-open must surface a typed editor notice");
        assert_eq!(
            notice.error.kind,
            quickthorn_api::ApiErrorKind::EditorPathUnsupported
        );
    }
}
