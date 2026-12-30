//! Portable external-terminal launch port.
//!
//! `quickthorn-platform` owns OS process spawn for opening a terminal with a given
//! working directory. Callers (core `shell.open_terminal` in a later task) go
//! through [`TerminalLauncher`] and never call `std::process` directly.
//!
//! # Backends
//!
//! | Type | Role |
//! | ---- | ---- |
//! | [`OsTerminalLauncher`] | Production — detached `Command::spawn` with `current_dir` |
//! | [`FakeTerminal`] | Tests — records `(program, cwd)` invocations; can refuse |
//!
//! Terminal program resolution lives in [`resolve_terminal_program`]
//! (`QUICKTHORN_TERMINAL`, then [`default_terminal_program`]). Missing both →
//! [`TerminalError::NotConfigured`] naming `QUICKTHORN_TERMINAL`.
//!
//! # Platform defaults
//!
//! When `QUICKTHORN_TERMINAL` is unset or empty, resolution falls through to a
//! documented platform default path string (the binary may be missing at
//! spawn time — that surfaces as [`TerminalError::Spawn`]):
//!
//! | OS | Default |
//! | -- | ------- |
//! | Linux | `x-terminal-emulator` |
//! | macOS | `/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal` |
//! | Windows | `cmd.exe` (new console) |
//! | other | none → [`TerminalError::NotConfigured`] |
//!
//! E2E and CI should set `QUICKTHORN_TERMINAL` to a stub that records cwd.
//!
//! Inject either behind `dyn TerminalLauncher` (or a generic bound). Prefer
//! `quickthorn_platform::terminal::…` imports — same module-path style as
//! [`crate::editor`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use thiserror::Error;

use crate::shell::ResolvedShell;

mod attached;
mod command;

pub use attached::{run_attached, AttachedExit};

/// Shell and line to hand off to an external terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalCommand {
    pub shell: ResolvedShell,
    pub line: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalLaunchOutcome {
    /// The terminal started with the command in its launch arguments.
    CommandPassed,
    /// The terminal started at the folder, but this launcher could not pass
    /// the command to it.
    OpenedWithoutCommand,
}

/// Failures from resolving or launching an external terminal.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TerminalError {
    /// Neither `QUICKTHORN_TERMINAL` nor a usable platform default is available.
    #[error("external terminal not configured: {hint}")]
    NotConfigured {
        /// Human-readable hint naming `QUICKTHORN_TERMINAL` and what to set.
        hint: String,
    },

    /// The OS refused to spawn the terminal process (ENOENT, permission, …).
    #[error("cannot spawn terminal `{program}` in `{cwd}`: {reason}")]
    Spawn {
        /// Display form of the terminal program path.
        program: String,
        /// Display form of the working-directory OS path.
        cwd: String,
        /// Human-readable reason (e.g. an `io::Error` message).
        reason: String,
    },

    /// The launcher refused to start (Fake refuse mode, policy, …).
    #[error("terminal launch refused for `{cwd}`: {reason}")]
    Refused {
        /// Display form of the cwd that was refused.
        cwd: String,
        /// Human-readable reason for the refusal.
        reason: String,
    },
}

/// Injectable seam for launching an external terminal with a local OS cwd.
///
/// Production code uses [`OsTerminalLauncher`]. Tests substitute [`FakeTerminal`]
/// so launches can be asserted without spawning a real process.
pub trait TerminalLauncher: Send + Sync {
    /// Start `program` as a detached child with process `current_dir` set to `cwd`.
    ///
    /// Success means the process was started; implementations MUST NOT wait
    /// for the terminal to exit. Callers MUST NOT pass cwd as argv — only via
    /// the process working directory.
    ///
    /// # Errors
    ///
    /// Typed [`TerminalError`] variants for spawn failure or refusal.
    fn launch(&self, program: &Path, cwd: &Path) -> Result<(), TerminalError>;

    /// Hand off a line interactively in cwd. External launchers return when
    /// the terminal starts. An attached launcher waits until it can return
    /// the current terminal to its caller.
    fn launch_with_command(
        &self,
        program: &Path,
        cwd: &Path,
        _command: &TerminalCommand,
    ) -> Result<TerminalLaunchOutcome, TerminalError> {
        self.launch(program, cwd)?;
        Ok(TerminalLaunchOutcome::OpenedWithoutCommand)
    }

    /// Start `program` in `cwd` with extra environment variables applied.
    fn launch_with_env(
        &self,
        program: &Path,
        cwd: &Path,
        _env: &BTreeMap<String, String>,
    ) -> Result<(), TerminalError> {
        self.launch(program, cwd)
    }

    /// Hand off a line interactively in `cwd` with extra environment variables applied.
    fn launch_with_command_and_env(
        &self,
        program: &Path,
        cwd: &Path,
        command: &TerminalCommand,
        _env: &BTreeMap<String, String>,
    ) -> Result<TerminalLaunchOutcome, TerminalError> {
        self.launch_with_command(program, cwd, command)
    }
}

/// Production terminal launcher: detached `std::process::Command` spawn.
///
/// Sets [`Command::current_dir`] to `cwd`. Does not wait for the child to
/// exit. Spawn failures map to [`TerminalError::Spawn`].
#[derive(Debug, Default, Clone, Copy)]
pub struct OsTerminalLauncher;

impl OsTerminalLauncher {
    /// Construct the native OS terminal launcher.
    pub fn new() -> Self {
        Self
    }
}

impl TerminalLauncher for OsTerminalLauncher {
    fn launch(&self, program: &Path, cwd: &Path) -> Result<(), TerminalError> {
        self.launch_with_env(program, cwd, &BTreeMap::new())
    }

    fn launch_with_command(
        &self,
        program: &Path,
        cwd: &Path,
        command: &TerminalCommand,
    ) -> Result<TerminalLaunchOutcome, TerminalError> {
        self.launch_with_command_and_env(program, cwd, command, &BTreeMap::new())
    }

    fn launch_with_env(
        &self,
        program: &Path,
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<(), TerminalError> {
        #[cfg(any(windows, target_os = "macos"))]
        let invocation = command::folder_invocation_with_env(program, cwd, env);
        #[cfg(not(any(windows, target_os = "macos")))]
        let invocation = crate::host_env::host_command(program);
        spawn_terminal(invocation, program, cwd, env)
    }

    fn launch_with_command_and_env(
        &self,
        program: &Path,
        cwd: &Path,
        command: &TerminalCommand,
        env: &BTreeMap<String, String>,
    ) -> Result<TerminalLaunchOutcome, TerminalError> {
        if let Some(invocation) = command::invocation_with_env(program, cwd, command, env) {
            spawn_terminal(invocation, program, cwd, env)?;
            Ok(TerminalLaunchOutcome::CommandPassed)
        } else {
            self.launch_with_env(program, cwd, env)?;
            Ok(TerminalLaunchOutcome::OpenedWithoutCommand)
        }
    }
}

fn spawn_terminal(
    mut command: Command,
    program: &Path,
    cwd: &Path,
    env: &BTreeMap<String, String>,
) -> Result<(), TerminalError> {
    #[cfg(windows)]
    let cwd = dunce::simplified(cwd);
    if !env.is_empty() {
        command.envs(env);
    }
    // Drop the Child on success — do not wait for terminal exit.
    command
        .current_dir(cwd)
        .spawn()
        .map(|_| ())
        .map_err(|err| TerminalError::Spawn {
            program: program.display().to_string(),
            cwd: cwd.display().to_string(),
            reason: err.to_string(),
        })
}

/// In-memory terminal double for tests: records launch invocations and can
/// refuse configured cwds without spawning.
#[derive(Debug, Default)]
pub struct FakeTerminal {
    inner: Mutex<FakeTerminalState>,
}

#[derive(Debug, Default)]
struct FakeTerminalState {
    /// Successful `(program, cwd)` launches, in call order.
    launched: Vec<(PathBuf, PathBuf)>,
    launched_commands: Vec<(PathBuf, PathBuf, TerminalCommand)>,
    launched_envs: Vec<BTreeMap<String, String>>,
    /// Cwd paths that return [`TerminalError::Refused`] without recording.
    refuse: Vec<PathBuf>,
}

impl FakeTerminal {
    /// Empty fake with no refused paths and no recorded launches.
    pub fn new() -> Self {
        Self::default()
    }

    /// Configure `cwd` to be refused on the next [`TerminalLauncher::launch`].
    ///
    /// Refusal does not record a successful launch.
    pub fn refuse_path(&self, cwd: impl Into<PathBuf>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.refuse.push(cwd.into());
    }

    /// `(program, cwd)` pairs from successful launches, in call order.
    pub fn launched(&self) -> Vec<(PathBuf, PathBuf)> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.launched.clone()
    }

    /// Successful command handoffs in call order.
    pub fn launched_commands(&self) -> Vec<(PathBuf, PathBuf, TerminalCommand)> {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .launched_commands
            .clone()
    }

    /// Environment maps passed to successful launches, in call order.
    pub fn launched_envs(&self) -> Vec<BTreeMap<String, String>> {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .launched_envs
            .clone()
    }

    fn record_launch(
        &self,
        program: &Path,
        cwd: &Path,
        command: Option<&TerminalCommand>,
        env: &BTreeMap<String, String>,
    ) -> Result<(), TerminalError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if guard.refuse.iter().any(|p| p == cwd) {
            return Err(TerminalError::Refused {
                cwd: cwd.display().to_string(),
                reason: "FakeTerminal configured to refuse this path".to_string(),
            });
        }

        guard
            .launched
            .push((program.to_path_buf(), cwd.to_path_buf()));
        guard.launched_envs.push(env.clone());
        if let Some(command) = command {
            guard
                .launched_commands
                .push((program.into(), cwd.into(), command.clone()));
        }
        Ok(())
    }
}

impl TerminalLauncher for FakeTerminal {
    fn launch(&self, program: &Path, cwd: &Path) -> Result<(), TerminalError> {
        self.record_launch(program, cwd, None, &BTreeMap::new())
    }

    fn launch_with_command(
        &self,
        program: &Path,
        cwd: &Path,
        command: &TerminalCommand,
    ) -> Result<TerminalLaunchOutcome, TerminalError> {
        self.record_launch(program, cwd, Some(command), &BTreeMap::new())?;
        Ok(TerminalLaunchOutcome::CommandPassed)
    }

    fn launch_with_env(
        &self,
        program: &Path,
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<(), TerminalError> {
        self.record_launch(program, cwd, None, env)
    }

    fn launch_with_command_and_env(
        &self,
        program: &Path,
        cwd: &Path,
        command: &TerminalCommand,
        env: &BTreeMap<String, String>,
    ) -> Result<TerminalLaunchOutcome, TerminalError> {
        self.record_launch(program, cwd, Some(command), env)?;
        Ok(TerminalLaunchOutcome::CommandPassed)
    }
}

/// Documented platform default terminal program path, if one is defined.
///
/// Returns a path *string* suitable for spawn; does not check that the binary
/// exists on disk (missing binaries surface later as [`TerminalError::Spawn`]).
pub fn default_terminal_program() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        Some(PathBuf::from("x-terminal-emulator"))
    }
    #[cfg(target_os = "macos")]
    {
        Some(PathBuf::from(
            "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
        ))
    }
    #[cfg(target_os = "windows")]
    {
        Some(PathBuf::from("cmd.exe"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Resolve the external terminal program from the process environment, then
/// the platform default.
///
/// Prefers `QUICKTHORN_TERMINAL` when set and non-empty; otherwise
/// [`default_terminal_program`]. When neither yields a program, returns
/// [`TerminalError::NotConfigured`] with a hint that names `QUICKTHORN_TERMINAL`.
///
/// # Errors
///
/// [`TerminalError::NotConfigured`] when env is missing/empty and no platform
/// default is available.
pub fn resolve_terminal_program() -> Result<PathBuf, TerminalError> {
    resolve_terminal_program_with_setting(None)
}

/// Prefer the saved executable over the environment and platform defaults.
pub fn resolve_terminal_program_with_setting(
    setting: Option<&str>,
) -> Result<PathBuf, TerminalError> {
    if let Some(program) = setting.filter(|value| !value.trim().is_empty()) {
        return Ok(PathBuf::from(program));
    }
    resolve_terminal_program_from(
        std::env::var("QUICKTHORN_TERMINAL").ok().as_deref(),
        default_terminal_program(),
    )
}

/// Core resolution used by [`resolve_terminal_program`] and unit tests.
fn resolve_terminal_program_from(
    quickthorn_terminal: Option<&str>,
    platform_default: Option<PathBuf>,
) -> Result<PathBuf, TerminalError> {
    if let Some(terminal) = quickthorn_terminal {
        if !terminal.is_empty() {
            return Ok(PathBuf::from(terminal));
        }
    }
    if let Some(default) = platform_default {
        return Ok(default);
    }
    Err(TerminalError::NotConfigured {
        hint: "set QUICKTHORN_TERMINAL to a non-empty program path".to_string(),
    })
}

#[cfg(test)]
mod command_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// Env mutations are process-global; serialize tests that touch them.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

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

    /// Successful Fake launch must record the program and cwd path.
    #[test]
    fn fake_terminal_records_launch_invocation() {
        let fake = FakeTerminal::new();
        let program = PathBuf::from("/usr/bin/x-terminal-emulator");
        let cwd = PathBuf::from("/tmp/pane");

        fake.launch(&program, &cwd)
            .expect("unconfigured FakeTerminal should accept launches");

        assert_eq!(
            fake.launched(),
            vec![(program, cwd)],
            "FakeTerminal must record the successful (program, cwd) launch"
        );
    }

    /// Refused cwds return a typed Refused error and are not recorded.
    #[test]
    fn fake_terminal_refused_path_does_not_record_launch() {
        let fake = FakeTerminal::new();
        let program = PathBuf::from("/usr/bin/xterm");
        let cwd = PathBuf::from("/tmp/secret");
        fake.refuse_path(&cwd);

        let err = fake
            .launch(&program, &cwd)
            .expect_err("configured refuse must fail");
        match err {
            TerminalError::Refused {
                cwd: err_cwd,
                reason,
            } => {
                assert_eq!(err_cwd, cwd.display().to_string());
                assert!(
                    reason.to_lowercase().contains("refuse"),
                    "reason should name the refusal, got: {reason}"
                );
            }
            other => panic!("expected TerminalError::Refused, got {other:?}"),
        }

        assert!(
            fake.launched().is_empty(),
            "refused cwd must not be recorded as a successful launch"
        );
    }

    /// Multiple successful launches preserve call order.
    #[test]
    fn fake_terminal_records_launches_in_call_order() {
        let fake = FakeTerminal::new();
        let prog = PathBuf::from("xterm");
        let a = PathBuf::from("/tmp/a");
        let b = PathBuf::from("/tmp/b");

        fake.launch(&prog, &a).expect("first launch");
        fake.launch(&prog, &b).expect("second launch");

        assert_eq!(
            fake.launched(),
            vec![(prog.clone(), a), (prog, b)],
            "launches must be recorded in call order"
        );
    }

    /// Compile-time + runtime proof that [`TerminalLauncher`] is object-safe and
    /// `Send + Sync`, via a tiny refuse-all double.
    #[test]
    fn terminal_launcher_trait_is_injectable_as_dyn_send_sync() {
        struct RefuseAll;

        impl TerminalLauncher for RefuseAll {
            fn launch(&self, _program: &Path, cwd: &Path) -> Result<(), TerminalError> {
                Err(TerminalError::Refused {
                    cwd: cwd.display().to_string(),
                    reason: "test double refuses all launches".to_string(),
                })
            }
        }

        let launcher: Box<dyn TerminalLauncher> = Box::new(RefuseAll);
        let handle = std::thread::spawn(move || {
            launcher.launch(Path::new("xterm"), Path::new("/tmp/fixture"))
        });
        let result = handle.join().expect("thread should not panic");
        let err = result.expect_err("RefuseAll must refuse");
        match err {
            TerminalError::Refused { cwd, reason } => {
                assert_eq!(cwd, "/tmp/fixture");
                assert!(
                    reason.contains("refuses"),
                    "reason should come from the double, got: {reason}"
                );
            }
            other => panic!("expected Refused from test double, got {other:?}"),
        }
    }

    /// QUICKTHORN_TERMINAL wins when set to a non-empty value (over platform default).
    #[test]
    fn resolve_prefers_quickthorn_terminal_over_default() {
        with_terminal_env(Some("/bin/custom-term"), || {
            let resolved = resolve_terminal_program().expect("QUICKTHORN_TERMINAL set");
            assert_eq!(
                resolved,
                PathBuf::from("/bin/custom-term"),
                "QUICKTHORN_TERMINAL must win over platform default"
            );
        });
    }

    /// Empty QUICKTHORN_TERMINAL falls through to the platform default when available.
    #[test]
    fn resolve_empty_quickthorn_terminal_falls_through_to_default() {
        with_terminal_env(Some(""), || {
            let default = default_terminal_program();
            match default {
                Some(expected) => {
                    let resolved = resolve_terminal_program().expect("platform default");
                    assert_eq!(
                        resolved, expected,
                        "empty QUICKTHORN_TERMINAL must fall through to platform default"
                    );
                }
                None => {
                    let err = resolve_terminal_program().expect_err("no default");
                    assert!(
                        matches!(err, TerminalError::NotConfigured { .. }),
                        "expected NotConfigured when no default, got {err:?}"
                    );
                }
            }
        });
    }

    /// Unset QUICKTHORN_TERMINAL uses the platform default when one exists.
    #[test]
    fn resolve_unset_uses_platform_default_when_available() {
        with_terminal_env(None, || {
            let default = default_terminal_program();
            match default {
                Some(expected) => {
                    let resolved = resolve_terminal_program().expect("platform default");
                    assert_eq!(resolved, expected);
                }
                None => {
                    let err = resolve_terminal_program().expect_err("no default");
                    assert!(matches!(err, TerminalError::NotConfigured { .. }));
                }
            }
        });
    }

    /// Missing env and no platform default → typed NotConfigured naming QUICKTHORN_TERMINAL.
    #[test]
    fn resolve_missing_both_returns_not_configured_naming_quickthorn_terminal() {
        let err = resolve_terminal_program_from(None, None)
            .expect_err("must fail when unset and no default");
        match err {
            TerminalError::NotConfigured { hint } => {
                assert!(
                    hint.contains("QUICKTHORN_TERMINAL"),
                    "hint must name QUICKTHORN_TERMINAL, got: {hint}"
                );
            }
            other => panic!("expected NotConfigured, got {other:?}"),
        }
    }

    /// Empty QUICKTHORN_TERMINAL and no platform default → same NotConfigured.
    #[test]
    fn resolve_empty_env_and_no_default_returns_not_configured() {
        let err = resolve_terminal_program_from(Some(""), None)
            .expect_err("empty must fail without default");
        assert!(
            matches!(err, TerminalError::NotConfigured { .. }),
            "expected NotConfigured, got {err:?}"
        );
        let msg = err.to_string();
        assert!(
            msg.to_lowercase().contains("not configured") || msg.contains("QUICKTHORN_TERMINAL"),
            "display should signal not-configured, got: {msg}"
        );
    }

    /// NotConfigured display carries the hint (actionable).
    #[test]
    fn not_configured_display_includes_hint() {
        let hint = "set QUICKTHORN_TERMINAL to a non-empty program path";
        let err = TerminalError::NotConfigured {
            hint: hint.to_string(),
        };
        let msg = err.to_string();
        assert!(
            msg.contains(hint),
            "NotConfigured display should carry the hint, got: {msg}"
        );
        assert!(
            msg.contains("QUICKTHORN_TERMINAL") || hint.contains("QUICKTHORN_TERMINAL"),
            "hint/display must name QUICKTHORN_TERMINAL"
        );
    }

    /// Linux default is the documented `x-terminal-emulator` path string.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_default_terminal_is_x_terminal_emulator() {
        assert_eq!(
            default_terminal_program(),
            Some(PathBuf::from("x-terminal-emulator"))
        );
    }

    /// Spawn failure for a missing terminal binary returns typed Spawn.
    #[test]
    fn os_launcher_missing_program_returns_spawn_error() {
        let launcher = OsTerminalLauncher::new();
        let missing = PathBuf::from("/nonexistent/quickthorn-terminal-does-not-exist-xyz");
        let cwd = PathBuf::from("/tmp");

        let err = launcher
            .launch(&missing, &cwd)
            .expect_err("missing program must not succeed");

        match err {
            TerminalError::Spawn {
                program,
                cwd: err_cwd,
                reason,
            } => {
                assert_eq!(program, missing.display().to_string());
                assert_eq!(err_cwd, cwd.display().to_string());
                assert!(
                    !reason.is_empty(),
                    "spawn reason must be actionable, got empty"
                );
            }
            other => panic!("expected TerminalError::Spawn, got {other:?}"),
        }
    }
}
