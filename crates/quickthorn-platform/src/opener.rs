//! Portable "open with the OS default handler" port (`file.open_system`).
//!
//! `quickthorn-platform` owns OS process spawn for handing a local path or URL to
//! the platform's default handler — the `xdg-open` family. Callers go
//! through [`SystemOpener`] and never call `std::process` directly.
//!
//! # Backends
//!
//! | Type | Role |
//! | ---- | ---- |
//! | [`OsSystemOpener`] | Production — detached `Command::spawn` of the platform opener |
//! | [`FakeOpener`] | Tests — records or refuses paths and URLs independently |
//!
//! # Platform openers
//!
//! There is no environment override (unlike [`crate::editor`] /
//! [`crate::terminal`]) — the opener program is the platform's own default
//! handler, fixed per OS (the binary may still be missing at spawn time —
//! that surfaces as a typed [`OpenerError`]):
//!
//! | OS | Path opener | URL opener |
//! | -- | ----------- | ---------- |
//! | Linux | `xdg-open <path>` | `xdg-open <url>` |
//! | macOS | `open <path>` | `open <url>` |
//! | Windows | `explorer.exe <path>` | `explorer.exe <url>` |
//! | other | none → [`OpenerError::NotConfigured`] |
//!
//! Inject either behind `dyn SystemOpener` (or a generic bound). Prefer
//! `quickthorn_platform::opener::…` imports — same module-path style as
//! [`crate::editor`].

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::host_env::host_command;

/// Bound for SMB URL-handler waits and startup remount. Success does not mean
/// the share is mounted. Short enough that a hung child detaches instead of
/// blocking workspace open.
pub const SMB_URL_WAIT_BUDGET: Duration = Duration::from_secs(2);

/// Bound for interactive SMB mount (`gio mount` waits on the OS auth dialog).
pub const SMB_INTERACTIVE_MOUNT_WAIT: Duration = Duration::from_secs(300);

/// Failures from launching the system opener.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum OpenerError {
    /// No platform default opener is defined for this build target.
    #[error("no system opener is available: {hint}")]
    NotConfigured {
        /// Human-readable hint naming why no opener is available.
        hint: String,
    },

    /// The OS refused to spawn the opener process (ENOENT, permission, …).
    #[error("cannot spawn system opener `{opener}` for `{path}`: {reason}")]
    Spawn {
        /// Display form of the opener program.
        opener: String,
        /// Display form of the target OS path.
        path: String,
        /// Human-readable reason (e.g. an `io::Error` message).
        reason: String,
    },

    /// The launcher refused to start (Fake refuse mode, policy, …).
    #[error("system-open launch refused for `{path}`: {reason}")]
    Refused {
        /// Display form of the path that was refused.
        path: String,
        /// Human-readable reason for the refusal.
        reason: String,
    },

    /// No platform default opener is defined for URL handoffs on this target.
    #[error("no system URL opener is available for `{url}`: {hint}")]
    UrlNotConfigured { url: String, hint: String },

    /// The OS refused to spawn the opener process for a URL.
    #[error("cannot spawn system opener `{opener}` for URL `{url}`: {reason}")]
    UrlSpawn {
        opener: String,
        url: String,
        reason: String,
    },

    /// The launcher refused a URL without recording a successful open.
    #[error("system-open URL launch refused for `{url}`: {reason}")]
    UrlRefused { url: String, reason: String },

    /// The URL handler started, then exited non-zero or printed an error.
    #[error("system opener `{opener}` failed for URL `{url}`: {reason}")]
    UrlFailed {
        /// Display form of the opener program.
        opener: String,
        /// URL that was handed to the opener.
        url: String,
        /// Human-readable failure from exit status or captured stderr.
        reason: String,
    },
}

/// Injectable seam for handing a local OS path to the platform's default
/// handler.
///
/// Production code uses [`OsSystemOpener`]. Tests substitute [`FakeOpener`]
/// so opens can be asserted without spawning a real process.
pub trait SystemOpener: Send + Sync {
    /// Start the platform opener as a detached child with `path` as its
    /// single argument.
    ///
    /// Success means the process was started; implementations MUST NOT wait
    /// for it to exit.
    ///
    /// # Errors
    ///
    /// Typed [`OpenerError`] variants for spawn failure, refusal, or an
    /// unsupported build target.
    fn open(&self, path: &Path) -> Result<(), OpenerError>;

    /// Start the platform opener as a detached child with `url` as one exact
    /// argument. Success reports only that the handler started.
    fn open_url(&self, url: &str) -> Result<(), OpenerError>;

    /// Open `url` with a bounded wait. Production captures stderr; a test
    /// double must not spawn. The default delegates to [`Self::open_url`].
    fn open_url_wait(&self, url: &str, budget: Duration) -> Result<(), OpenerError> {
        let _ = budget;
        self.open_url(url)
    }

    /// Invoke the platform SMB mount argv for `url` with the same wait rules
    /// as [`Self::open_url_wait`]. The default delegates to that method.
    fn mount_smb_url(&self, url: &str, budget: Duration) -> Result<(), OpenerError> {
        self.open_url_wait(url, budget)
    }

    /// Spawn a planner `SmbMountPlan.invoke` argv with the same wait bound as
    /// [`Self::open_url_wait`]. Callers MUST pass structured argv, never a
    /// shell-parsed display command. The default reports an empty argv as
    /// not configured; production and test doubles override this.
    fn invoke_wait(&self, argv: &[String], budget: Duration) -> Result<(), OpenerError> {
        let _ = budget;
        Err(OpenerError::UrlNotConfigured {
            url: argv.last().cloned().unwrap_or_default(),
            hint: "SMB mount invoke is not implemented".to_owned(),
        })
    }

    /// When `invoke_wait` mounted a device-less OS share directly (such as a
    /// Windows UNC share `\\host\share` without a drive letter) and verified
    /// it is readable, return its OS root path so core can mount a
    /// `LocalProvider` for it in-process.
    fn direct_smb_mount_root(&self, _argv: &[String]) -> Option<PathBuf> {
        None
    }
}

/// Production system opener: detached `std::process::Command` spawn of the
/// platform default handler.
///
/// Does not wait for the child to exit. Spawn failures map to
/// [`OpenerError::Spawn`].
#[derive(Debug, Default, Clone, Copy)]
pub struct OsSystemOpener;

impl OsSystemOpener {
    /// Construct the native OS system opener.
    pub fn new() -> Self {
        Self
    }
}

impl SystemOpener for OsSystemOpener {
    fn open(&self, path: &Path) -> Result<(), OpenerError> {
        let mut cmd = opener_command(path).ok_or_else(|| OpenerError::NotConfigured {
            hint: "no system opener is defined for this platform".to_string(),
        })?;
        // Drop the Child on success — do not wait for the opener to exit.
        cmd.spawn().map(|_| ()).map_err(|err| OpenerError::Spawn {
            opener: opener_program_name().to_string(),
            path: path.display().to_string(),
            reason: err.to_string(),
        })
    }

    fn open_url(&self, url: &str) -> Result<(), OpenerError> {
        let mut cmd = url_opener_command(url).ok_or_else(|| OpenerError::UrlNotConfigured {
            url: url.to_owned(),
            hint: "no system URL opener is defined for this platform".to_owned(),
        })?;
        cmd.spawn()
            .map(|_| ())
            .map_err(|err| OpenerError::UrlSpawn {
                opener: url_opener_program_name().to_owned(),
                url: url.to_owned(),
                reason: err.to_string(),
            })
    }

    fn open_url_wait(&self, url: &str, budget: Duration) -> Result<(), OpenerError> {
        let cmd = url_opener_command(url).ok_or_else(|| OpenerError::UrlNotConfigured {
            url: url.to_owned(),
            hint: "no system URL opener is defined for this platform".to_owned(),
        })?;
        wait_spawned_command(cmd, budget, url_opener_program_name(), url, false)
    }

    fn mount_smb_url(&self, url: &str, budget: Duration) -> Result<(), OpenerError> {
        let cmd = smb_mount_command(url).ok_or_else(|| OpenerError::UrlNotConfigured {
            url: url.to_owned(),
            hint: "no SMB mount opener is defined for this platform".to_owned(),
        })?;
        wait_spawned_command(cmd, budget, smb_mount_program_name(), url, false)
    }

    fn invoke_wait(&self, argv: &[String], budget: Duration) -> Result<(), OpenerError> {
        #[cfg(target_os = "windows")]
        if let Some(unc) = windows_smb_unc_from_argv(argv) {
            return crate::smb_network::connect_share(unc, budget >= SMB_INTERACTIVE_MOUNT_WAIT, 0)
                .map_err(|err| OpenerError::UrlFailed {
                    opener: "windows-smb".to_owned(),
                    url: unc.to_owned(),
                    reason: err.to_string(),
                });
        }
        if budget >= SMB_INTERACTIVE_MOUNT_WAIT {
            invoke_wait_stdio(argv, budget, true)
        } else {
            spawn_invoke_wait(argv, budget)
        }
    }

    fn direct_smb_mount_root(&self, argv: &[String]) -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        {
            windows_smb_unc_from_argv(argv).map(PathBuf::from)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = argv;
            None
        }
    }
}

#[cfg(target_os = "windows")]
fn windows_smb_unc_from_argv(argv: &[String]) -> Option<&str> {
    if argv.len() == 2 && argv[0].eq_ignore_ascii_case("explorer.exe") && argv[1].starts_with(r"\\")
    {
        Some(argv[1].as_str())
    } else {
        None
    }
}

/// Spawn planner argv and wait with stdin/stdout discarded (no TTY prompt).
///
/// Desktop auto-reconnect and short-budget `OsSystemOpener::invoke_wait`
/// use this silent path. Interactive Linux desktop Open must not call this
/// — it uses GTK `MountOperation` instead. CLI `--open` inherits stdio via
/// `OsSystemOpener::invoke_wait` only when `budget >= SMB_INTERACTIVE_MOUNT_WAIT`.
pub fn spawn_invoke_wait(argv: &[String], budget: Duration) -> Result<(), OpenerError> {
    invoke_wait_stdio(argv, budget, false)
}

fn invoke_wait_stdio(
    argv: &[String],
    budget: Duration,
    inherit_stdio: bool,
) -> Result<(), OpenerError> {
    let Some((program, args)) = argv.split_first() else {
        return Err(OpenerError::UrlNotConfigured {
            url: String::new(),
            hint: "SMB mount invoke argv is empty".to_owned(),
        });
    };
    let mut cmd = host_command(program);
    cmd.args(args);
    let target = args.last().map(String::as_str).unwrap_or(program.as_str());
    wait_spawned_command(cmd, budget, program, target, inherit_stdio)
}

/// Build the platform opener [`Command`] for `path`, or `None` on a build
/// target with no documented default. `path` is always passed via a single
/// [`Command::arg`] call (never shell-joined), so paths containing spaces
/// survive as one argument.
fn opener_command(path: &Path) -> Option<Command> {
    opener_command_arg(path.as_os_str())
}

fn url_opener_command(url: &str) -> Option<Command> {
    #[cfg(target_os = "linux")]
    {
        Some(url_opener_command_with("xdg-open", url))
    }
    #[cfg(target_os = "macos")]
    {
        Some(url_opener_command_with("open", url))
    }
    #[cfg(target_os = "windows")]
    {
        Some(windows_url_opener_command(url))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = url;
        None
    }
}

fn url_opener_command_with(program: &str, url: &str) -> Command {
    let mut command = host_command(program);
    command.arg(url);
    command
}

#[cfg(any(test, target_os = "windows"))]
fn windows_url_opener_command(url: &str) -> Command {
    url_opener_command_with("explorer.exe", url)
}

fn opener_command_arg(target: &OsStr) -> Option<Command> {
    #[cfg(target_os = "linux")]
    {
        let mut cmd = host_command("xdg-open");
        cmd.arg(target);
        Some(cmd)
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.arg(target);
        Some(cmd)
    }
    #[cfg(target_os = "windows")]
    {
        // Let Explorer resolve the association without flashing a console
        // or interpreting filename characters as cmd syntax.
        let mut cmd = Command::new(opener_program_name());
        cmd.arg(target);
        Some(cmd)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = target;
        None
    }
}

/// Display name of the platform opener program, for error messages.
fn opener_program_name() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "xdg-open"
    }
    #[cfg(target_os = "macos")]
    {
        "open"
    }
    #[cfg(target_os = "windows")]
    {
        "explorer.exe"
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        "system-opener"
    }
}

fn url_opener_program_name() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "xdg-open"
    }
    #[cfg(target_os = "macos")]
    {
        "open"
    }
    #[cfg(target_os = "windows")]
    {
        "explorer.exe"
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        "system-opener"
    }
}

fn smb_mount_command(url: &str) -> Option<Command> {
    #[cfg(target_os = "linux")]
    {
        let mut command = host_command("gio");
        command.arg("mount").arg(url);
        Some(command)
    }
    #[cfg(target_os = "macos")]
    {
        Some(url_opener_command_with("open", url))
    }
    #[cfg(target_os = "windows")]
    {
        Some(windows_url_opener_command(url))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = url;
        None
    }
}

fn smb_mount_program_name() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "gio"
    }
    #[cfg(target_os = "macos")]
    {
        "open"
    }
    #[cfg(target_os = "windows")]
    {
        "explorer.exe"
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        "system-opener"
    }
}

fn wait_spawned_command(
    mut cmd: Command,
    budget: Duration,
    opener: &str,
    url: &str,
    inherit_stdio: bool,
) -> Result<(), OpenerError> {
    if inherit_stdio {
        cmd.stdin(Stdio::inherit());
        cmd.stdout(Stdio::inherit());
        cmd.stderr(Stdio::inherit());
    } else {
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(|err| OpenerError::UrlSpawn {
        opener: opener.to_owned(),
        url: url.to_owned(),
        reason: err.to_string(),
    })?;

    let stderr_reader = if inherit_stdio {
        None
    } else {
        child.stderr.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut buf = String::new();
                let _ = pipe.read_to_string(&mut buf);
                buf
            })
        })
    };

    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stderr = stderr_reader
                    .map(|handle| handle.join().unwrap_or_default())
                    .unwrap_or_default();
                return map_waited_child(status, stderr, opener, url);
            }
            Ok(None) => {
                if started.elapsed() >= budget {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                return Err(OpenerError::UrlFailed {
                    opener: opener.to_owned(),
                    url: url.to_owned(),
                    reason: err.to_string(),
                });
            }
        }
    }
}

fn map_waited_child(
    status: ExitStatus,
    stderr: String,
    opener: &str,
    url: &str,
) -> Result<(), OpenerError> {
    let error_text = stderr_looks_like_error(&stderr);
    if status.success() && !error_text {
        return Ok(());
    }
    let trimmed = stderr.trim();
    let reason = if !trimmed.is_empty() {
        trimmed.to_owned()
    } else if let Some(code) = status.code() {
        format!("exit status {code}")
    } else {
        "terminated by signal".to_owned()
    };
    if already_mounted_reason(&reason) {
        return Ok(());
    }
    Err(OpenerError::UrlFailed {
        opener: opener.to_owned(),
        url: url.to_owned(),
        reason,
    })
}

/// `gio mount` / GVfs exits non-zero when the share is already mounted.
fn already_mounted_reason(reason: &str) -> bool {
    reason.to_ascii_lowercase().contains("already mounted")
}

fn stderr_looks_like_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    let trimmed = lower.trim();
    if trimmed.is_empty() {
        return false;
    }
    ["error", "fail", "unable", "denied", "cannot", "couldn't"]
        .iter()
        .any(|marker| trimmed.contains(marker))
}

/// In-memory opener double for tests: records opened paths and can refuse
/// configured paths without spawning.
#[derive(Debug, Default)]
pub struct FakeOpener {
    inner: Mutex<FakeOpenerState>,
}

#[derive(Debug, Default)]
struct FakeOpenerState {
    /// Successfully opened paths, in call order.
    opened: Vec<PathBuf>,
    /// Paths that return [`OpenerError::Refused`] without recording.
    refuse: Vec<PathBuf>,
    /// Successfully opened URLs, in call order.
    opened_urls: Vec<String>,
    /// URLs that return [`OpenerError::UrlRefused`] without recording.
    refuse_urls: Vec<String>,
    /// URLs that return [`OpenerError::UrlFailed`] on wait/mount.
    fail_urls: Vec<(String, String)>,
    /// Successfully invoked mount URLs, in call order.
    mounted_urls: Vec<String>,
    /// Successfully invoked mount argv vectors, in call order.
    mounted_invokes: Vec<Vec<String>>,
    /// Mount argv vectors from failed [`SystemOpener::invoke_wait`] calls.
    failed_invokes: Vec<Vec<String>>,
}

impl FakeOpener {
    /// Empty fake with no refused paths and no recorded opens.
    pub fn new() -> Self {
        Self::default()
    }

    /// Configure `path` to be refused on the next [`SystemOpener::open`].
    ///
    /// Refusal does not record a successful open.
    pub fn refuse_path(&self, path: impl Into<PathBuf>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.refuse.push(path.into());
    }

    /// Paths from successful opens, in call order.
    pub fn opened(&self) -> Vec<PathBuf> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.opened.clone()
    }

    /// Configure `url` to be refused without affecting path opens.
    pub fn refuse_url(&self, url: impl Into<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.refuse_urls.push(url.into());
    }

    /// URLs from successful opens, in call order.
    pub fn opened_urls(&self) -> Vec<String> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.opened_urls.clone()
    }

    /// Configure `url` to fail wait/mount with `reason` without spawning.
    pub fn fail_url_with(&self, url: impl Into<String>, reason: impl Into<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.fail_urls.push((url.into(), reason.into()));
    }

    /// URLs from successful mount-argv invokes, in call order.
    pub fn mounted_urls(&self) -> Vec<String> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.mounted_urls.clone()
    }

    /// Structured mount argv vectors from successful [`SystemOpener::invoke_wait`]
    /// calls, in call order.
    pub fn mounted_invokes(&self) -> Vec<Vec<String>> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.mounted_invokes.clone()
    }

    /// Mount argv vectors from failed [`SystemOpener::invoke_wait`] calls, in
    /// call order. Successful invokes are not included.
    pub fn failed_invokes(&self) -> Vec<Vec<String>> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.failed_invokes.clone()
    }
}

impl SystemOpener for FakeOpener {
    fn open(&self, path: &Path) -> Result<(), OpenerError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if guard.refuse.iter().any(|p| p == path) {
            return Err(OpenerError::Refused {
                path: path.display().to_string(),
                reason: "FakeOpener configured to refuse this path".to_string(),
            });
        }

        guard.opened.push(path.to_path_buf());
        Ok(())
    }

    fn open_url(&self, url: &str) -> Result<(), OpenerError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.refuse_urls.iter().any(|refused| refused == url) {
            return Err(OpenerError::UrlRefused {
                url: url.to_owned(),
                reason: "FakeOpener configured to refuse this URL".to_owned(),
            });
        }
        guard.opened_urls.push(url.to_owned());
        Ok(())
    }

    fn open_url_wait(&self, url: &str, _budget: Duration) -> Result<(), OpenerError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(reason) = fake_url_failure(&guard, url) {
            return Err(reason);
        }
        guard.opened_urls.push(url.to_owned());
        Ok(())
    }

    fn mount_smb_url(&self, url: &str, _budget: Duration) -> Result<(), OpenerError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(reason) = fake_url_failure(&guard, url) {
            return Err(reason);
        }
        guard.mounted_urls.push(url.to_owned());
        Ok(())
    }

    fn invoke_wait(&self, argv: &[String], _budget: Duration) -> Result<(), OpenerError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(reason) = argv.iter().find_map(|part| fake_url_failure(&guard, part)) {
            guard.failed_invokes.push(argv.to_vec());
            return Err(reason);
        }
        guard.mounted_invokes.push(argv.to_vec());
        if let Some(url) = mounted_url_from_argv(argv) {
            guard.mounted_urls.push(url);
        }
        Ok(())
    }
}

fn mounted_url_from_argv(argv: &[String]) -> Option<String> {
    argv.iter()
        .find(|part| part.starts_with("smb://"))
        .cloned()
        .or_else(|| argv.last().cloned())
}

fn fake_url_failure(guard: &FakeOpenerState, url: &str) -> Option<OpenerError> {
    if let Some((_, reason)) = guard.fail_urls.iter().find(|(failed, _)| failed == url) {
        return Some(OpenerError::UrlFailed {
            opener: "FakeOpener".to_owned(),
            url: url.to_owned(),
            reason: reason.clone(),
        });
    }
    if guard.refuse_urls.iter().any(|refused| refused == url) {
        return Some(OpenerError::UrlRefused {
            url: url.to_owned(),
            reason: "FakeOpener configured to refuse this URL".to_owned(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Successful Fake open must record the path.
    #[test]
    fn fake_opener_records_open_invocation() {
        let fake = FakeOpener::new();
        let path = PathBuf::from("/tmp/report.pdf");

        fake.open(&path)
            .expect("unconfigured FakeOpener should accept opens");

        assert_eq!(
            fake.opened(),
            vec![path],
            "FakeOpener must record the successful open"
        );
    }

    /// Refused paths return a typed Refused error and are not recorded.
    #[test]
    fn fake_opener_refused_path_does_not_record_open() {
        let fake = FakeOpener::new();
        let path = PathBuf::from("/tmp/secret.pdf");
        fake.refuse_path(&path);

        let err = fake.open(&path).expect_err("configured refuse must fail");
        match err {
            OpenerError::Refused {
                path: err_path,
                reason,
            } => {
                assert_eq!(err_path, path.display().to_string());
                assert!(
                    reason.to_lowercase().contains("refuse"),
                    "reason should name the refusal, got: {reason}"
                );
            }
            other => panic!("expected OpenerError::Refused, got {other:?}"),
        }
        assert!(
            fake.opened().is_empty(),
            "refused path must not be recorded as a successful open"
        );
    }

    /// Multiple successful opens preserve call order.
    #[test]
    fn fake_opener_records_opens_in_call_order() {
        let fake = FakeOpener::new();
        let a = PathBuf::from("/tmp/a.pdf");
        let b = PathBuf::from("/tmp/b.pdf");

        fake.open(&a).expect("first open");
        fake.open(&b).expect("second open");

        assert_eq!(fake.opened(), vec![a, b]);
    }

    #[test]
    fn fake_opener_records_and_refuses_urls_separately_from_paths() {
        let fake = FakeOpener::new();
        let path = PathBuf::from("/tmp/report.pdf");
        let accepted = "smb://nas.local/Public";
        let refused = "smb://nas.local/Private";

        fake.refuse_url(refused);
        fake.open(&path).expect("path remains accepted");
        fake.open_url(accepted)
            .expect("unconfigured URL is accepted");
        let error = fake.open_url(refused).expect_err("configured URL refusal");

        assert!(matches!(
            error,
            OpenerError::UrlRefused { url, .. } if url == refused
        ));
        assert_eq!(fake.opened(), vec![path]);
        assert_eq!(fake.opened_urls(), vec![accepted.to_owned()]);
    }

    #[test]
    fn fake_opener_fail_url_with_wait_returns_configured_reason_and_does_not_record() {
        let fake = FakeOpener::new();
        let url = "smb://nas.local/Broken";
        let reason = "Error mounting location: volume doesn't exist";
        fake.fail_url_with(url, reason);

        let err = fake
            .open_url_wait(url, Duration::from_secs(2))
            .expect_err("configured URL failure must fail the wait");
        match err {
            OpenerError::UrlFailed {
                url: err_url,
                reason: err_reason,
                ..
            } => {
                assert_eq!(err_url, url);
                assert_eq!(err_reason, reason);
            }
            other => panic!("expected OpenerError::UrlFailed, got {other:?}"),
        }
        assert!(
            fake.opened_urls().is_empty(),
            "failed wait must not record a successful URL open"
        );
        assert!(
            fake.mounted_urls().is_empty(),
            "failed wait must not record a mount invoke"
        );
    }

    #[test]
    fn fake_opener_fail_url_with_invoke_wait_returns_configured_reason_and_does_not_record() {
        let fake = FakeOpener::new();
        let url = "smb://nas.local/Offline";
        let reason = "gio: smb://nas.local/Offline: Location is already mounted";
        fake.fail_url_with(url, reason);
        let invoke = vec!["gio".to_owned(), "mount".to_owned(), url.to_owned()];

        let err = fake
            .invoke_wait(&invoke, Duration::from_millis(5))
            .expect_err("configured URL failure must fail the mount argv");
        match err {
            OpenerError::UrlFailed {
                url: err_url,
                reason: err_reason,
                ..
            } => {
                assert_eq!(err_url, url);
                assert_eq!(err_reason, reason);
            }
            other => panic!("expected OpenerError::UrlFailed, got {other:?}"),
        }
        assert!(fake.mounted_invokes().is_empty());
        assert_eq!(fake.failed_invokes(), vec![invoke.clone()]);
        assert!(fake.mounted_urls().is_empty());
        assert!(fake.opened_urls().is_empty());
    }

    #[test]
    fn fake_opener_fail_url_with_mount_returns_configured_reason_and_does_not_record() {
        let fake = FakeOpener::new();
        let url = "smb://nas.local/Offline";
        let reason = "gio: smb://nas.local/Offline: Location is already mounted";
        fake.fail_url_with(url, reason);

        let err = fake
            .mount_smb_url(url, Duration::from_millis(5))
            .expect_err("configured URL failure must fail the mount invoke");
        match err {
            OpenerError::UrlFailed {
                url: err_url,
                reason: err_reason,
                ..
            } => {
                assert_eq!(err_url, url);
                assert_eq!(
                    err_reason, reason,
                    "mount failure must keep the wait reason, not a generic refuse"
                );
            }
            other => panic!("expected OpenerError::UrlFailed, got {other:?}"),
        }
        assert!(
            fake.mounted_urls().is_empty(),
            "failed mount must not record a successful invoke"
        );
        assert!(
            fake.opened_urls().is_empty(),
            "failed mount must not record a handler open"
        );
    }

    #[test]
    fn fake_opener_records_waited_urls_and_mount_invokes_separately() {
        let fake = FakeOpener::new();
        let waited = "smb://nas.local/Public";
        let mounted = "smb://nas.local/Media";

        fake.open_url_wait(waited, Duration::from_secs(2))
            .expect("unconfigured wait should succeed");
        fake.mount_smb_url(mounted, Duration::from_secs(2))
            .expect("unconfigured mount should succeed");

        assert_eq!(fake.opened_urls(), vec![waited.to_owned()]);
        assert_eq!(fake.mounted_urls(), vec![mounted.to_owned()]);
    }

    #[test]
    fn fake_opener_invoke_wait_records_argv_and_url_separately_from_handler() {
        let fake = FakeOpener::new();
        let waited = "smb://nas.local/Public";
        let invoke = vec![
            "gio".to_owned(),
            "mount".to_owned(),
            "smb://nas.local/Media".to_owned(),
        ];

        fake.open_url_wait(waited, Duration::from_secs(2))
            .expect("handler wait");
        fake.invoke_wait(&invoke, Duration::from_secs(2))
            .expect("mount argv");

        assert_eq!(fake.opened_urls(), vec![waited.to_owned()]);
        assert_eq!(fake.mounted_invokes(), vec![invoke.clone()]);
        assert_eq!(fake.mounted_urls(), vec![invoke[2].clone()]);
    }

    #[test]
    fn fake_opener_url_fail_is_distinct_from_refuse_and_does_not_affect_other_urls() {
        let fake = FakeOpener::new();
        let refused = "smb://nas.local/Private";
        let failed = "smb://nas.local/Missing";
        let ok = "smb://nas.local/Public";
        fake.refuse_url(refused);
        fake.fail_url_with(failed, "gvfsd: timeout");

        assert!(matches!(
            fake.open_url(refused),
            Err(OpenerError::UrlRefused { url, .. }) if url == refused
        ));
        assert!(matches!(
            fake.open_url_wait(failed, Duration::from_millis(1)),
            Err(OpenerError::UrlFailed { reason, .. }) if reason == "gvfsd: timeout"
        ));
        fake.open_url_wait(ok, Duration::from_millis(1))
            .expect("unrelated URL must still succeed");
        fake.mount_smb_url(ok, Duration::from_millis(1))
            .expect("unrelated URL must still mount");

        assert_eq!(fake.opened_urls(), vec![ok.to_owned()]);
        assert_eq!(fake.mounted_urls(), vec![ok.to_owned()]);
    }

    #[test]
    fn fake_opener_fire_and_forget_open_url_does_not_count_as_mount() {
        let fake = FakeOpener::new();
        let url = "smb://nas.local/Public";
        fake.open_url(url).expect("fire-and-forget URL open");
        assert_eq!(fake.opened_urls(), vec![url.to_owned()]);
        assert!(
            fake.mounted_urls().is_empty(),
            "open_url must not record a mount-argv invoke"
        );
    }

    /// Compile-time + runtime proof that [`SystemOpener`] is object-safe and
    /// `Send + Sync`, via a tiny refuse-all double.
    #[test]
    fn system_opener_trait_is_injectable_as_dyn_send_sync() {
        struct RefuseAll;

        impl SystemOpener for RefuseAll {
            fn open(&self, path: &Path) -> Result<(), OpenerError> {
                Err(OpenerError::Refused {
                    path: path.display().to_string(),
                    reason: "test double refuses all opens".to_string(),
                })
            }

            fn open_url(&self, url: &str) -> Result<(), OpenerError> {
                Err(OpenerError::UrlRefused {
                    url: url.to_owned(),
                    reason: "test double refuses all opens".to_owned(),
                })
            }
        }

        let opener: Box<dyn SystemOpener> = Box::new(RefuseAll);
        let handle =
            std::thread::spawn(move || opener.open(Path::new("/tmp/fixture-open-system.pdf")));
        let result = handle.join().expect("thread should not panic");
        let err = result.expect_err("RefuseAll must refuse");
        match err {
            OpenerError::Refused { path, reason } => {
                assert_eq!(path, "/tmp/fixture-open-system.pdf");
                assert!(
                    reason.contains("refuses"),
                    "reason should come from the double, got: {reason}"
                );
            }
            other => panic!("expected Refused from test double, got {other:?}"),
        }
    }

    /// A path with spaces survives as exactly one argument to the platform
    /// opener command, never shell-joined or split.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn opener_command_keeps_path_with_spaces_as_one_argument() {
        let path = Path::new("/tmp/my folder/my file.pdf");
        let cmd = opener_command(path).expect("this platform has a documented opener");
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.iter().any(|a| a == "/tmp/my folder/my file.pdf"),
            "the path must appear as a single whole argument, got {args:?}"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn opener_command_keeps_smb_url_as_one_argument() {
        let url = "smb://nas.local/Team%20Files";
        let cmd = url_opener_command(url).expect("this platform has a documented opener");
        let matching: Vec<_> = cmd
            .get_args()
            .filter(|arg| arg.to_string_lossy() == url)
            .collect();
        assert_eq!(matching.len(), 1, "URL must be one exact argv value");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn opening_html_bypasses_the_console_and_preserves_the_exact_path() {
        let path = Path::new(r"C:\My files\č & 100%\index.html");
        let cmd = opener_command(path).expect("Windows has a system opener");
        assert_eq!(cmd.get_program(), "explorer.exe");
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), [path.as_os_str()]);
    }

    #[test]
    fn windows_url_opener_bypasses_cmd_and_preserves_the_exact_url_argument() {
        let url = "smb://nas.local/Team%20Files%25Q";
        let cmd = windows_url_opener_command(url);
        assert_eq!(cmd.get_program(), "explorer.exe");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args, vec![OsStr::new(url)]);
    }

    #[test]
    fn smb_url_wait_budget_is_two_seconds() {
        assert_eq!(SMB_URL_WAIT_BUDGET, Duration::from_secs(2));
    }

    #[test]
    fn smb_interactive_mount_wait_is_five_minutes() {
        assert_eq!(SMB_INTERACTIVE_MOUNT_WAIT, Duration::from_secs(300));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn smb_mount_command_is_gio_mount_with_url_as_one_argument() {
        let url = "smb://nas.local/Team%20Files";
        let cmd = smb_mount_command(url).expect("linux has a documented SMB mount argv");
        assert_eq!(cmd.get_program(), "gio");
        let args: Vec<String> = cmd
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, vec!["mount".to_owned(), url.to_owned()]);
    }

    #[cfg(unix)]
    #[test]
    fn wait_spawned_command_fails_on_nonzero_exit_with_typed_url_failed() {
        let err = wait_spawned_command(
            Command::new("false"),
            Duration::from_secs(2),
            "false",
            "smb://nas.local/Missing",
            false,
        )
        .expect_err("nonzero exit must be UrlFailed, not spawn success");
        match err {
            OpenerError::UrlFailed {
                opener,
                url,
                reason,
            } => {
                assert_eq!(opener, "false");
                assert_eq!(url, "smb://nas.local/Missing");
                assert!(
                    reason.contains('1') || reason.to_ascii_lowercase().contains("exit"),
                    "reason must name the exit status, got: {reason}"
                );
            }
            other => panic!("expected UrlFailed, got {other:?}"),
        }
    }

    /// `gio mount` exits 2 with this text when the share is already mounted.
    #[cfg(unix)]
    #[test]
    fn wait_spawned_command_treats_already_mounted_as_success() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("echo 'gio: smb://nas.local/Share: Location is already mounted' >&2; exit 2");
        wait_spawned_command(
            cmd,
            Duration::from_secs(2),
            "gio",
            "smb://nas.local/Share",
            false,
        )
        .expect("already mounted must not fail Open or auto-reconnect");
    }

    #[cfg(unix)]
    #[test]
    fn wait_spawned_command_fails_on_error_stderr_even_when_exit_is_zero() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("echo 'Error mounting location: volume does not exist' >&2; exit 0");
        let err = wait_spawned_command(
            cmd,
            Duration::from_secs(2),
            "sh",
            "smb://nas.local/Broken",
            false,
        )
        .expect_err("error-looking stderr must fail even on exit 0");
        match err {
            OpenerError::UrlFailed { reason, url, .. } => {
                assert_eq!(url, "smb://nas.local/Broken");
                assert!(
                    reason.contains("Error mounting location: volume does not exist"),
                    "reason must carry the captured stderr, got: {reason}"
                );
            }
            other => panic!("expected UrlFailed, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn wait_spawned_command_ignores_benign_stderr_when_exit_is_zero() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("echo 'gtk: loaded theme' >&2; exit 0");
        wait_spawned_command(
            cmd,
            Duration::from_secs(2),
            "sh",
            "smb://nas.local/Public",
            false,
        )
        .expect("benign stderr must not be treated as an opener failure");
    }

    #[cfg(unix)]
    #[test]
    fn wait_spawned_command_succeeds_on_zero_exit_and_empty_stderr() {
        wait_spawned_command(
            Command::new("true"),
            Duration::from_secs(2),
            "true",
            "smb://nas.local/Public",
            false,
        )
        .expect("clean success must not be UrlFailed");
    }

    #[cfg(unix)]
    #[test]
    fn wait_spawned_command_maps_missing_binary_to_url_spawn_not_url_failed() {
        let err = wait_spawned_command(
            Command::new("quickthorn-opener-no-such-binary-9f3a2c"),
            Duration::from_secs(2),
            "quickthorn-opener-no-such-binary-9f3a2c",
            "smb://nas.local/Public",
            false,
        )
        .expect_err("missing binary is a spawn failure");
        match err {
            OpenerError::UrlSpawn { opener, url, .. } => {
                assert_eq!(opener, "quickthorn-opener-no-such-binary-9f3a2c");
                assert_eq!(url, "smb://nas.local/Public");
            }
            other => panic!("expected UrlSpawn, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn wait_spawned_command_detaches_when_child_outlives_the_budget() {
        let dir = tempfile::tempdir().expect("tempdir");
        let done = dir.path().join("done");
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(format!("sleep 30; touch '{}'", done.display()));
        wait_spawned_command(
            cmd,
            Duration::from_millis(80),
            "sh",
            "smb://nas.local/Slow",
            false,
        )
        .expect("timeout must detach, not fail");
        assert!(
            !done.exists(),
            "caller must return before the child writes its completion marker"
        );
    }

    /// Interactive CLI Open (`OsSystemOpener::invoke_wait` with
    /// [`SMB_INTERACTIVE_MOUNT_WAIT`]) must inherit stdin so a TTY can prompt.
    /// Short-budget auto-reconnect (`SMB_URL_WAIT_BUDGET`) and
    /// [`spawn_invoke_wait`] must keep stdin on `/dev/null` even when the
    /// parent has a real stdin (otherwise `gio mount` can prompt).
    #[cfg(target_os = "linux")]
    #[test]
    fn os_invoke_wait_inherits_stdin_spawn_invoke_wait_stays_null() {
        use std::os::unix::io::AsRawFd;

        struct RestoreStdin {
            saved_fd: libc::c_int,
        }

        impl Drop for RestoreStdin {
            fn drop(&mut self) {
                unsafe {
                    libc::dup2(self.saved_fd, 0);
                    libc::close(self.saved_fd);
                }
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let stdin_standin = dir.path().join("stdin-standin");
        std::fs::write(&stdin_standin, b"cli-tty-standin").expect("write stdin stand-in");
        let inherit_marker = dir.path().join("inherit-stdin");
        let short_marker = dir.path().join("short-stdin");
        let silent_marker = dir.path().join("silent-stdin");

        let standin = std::fs::File::open(&stdin_standin).expect("open stdin stand-in");
        let saved_fd = unsafe { libc::dup(0) };
        assert!(saved_fd >= 0, "dup current stdin");
        let rc = unsafe { libc::dup2(standin.as_raw_fd(), 0) };
        assert!(rc >= 0, "point stdin at the stand-in file");
        let _restore = RestoreStdin { saved_fd };

        let inherit_argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            format!("readlink /proc/self/fd/0 > '{}'", inherit_marker.display()),
        ];
        let short_argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            format!("readlink /proc/self/fd/0 > '{}'", short_marker.display()),
        ];
        let silent_argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            format!("readlink /proc/self/fd/0 > '{}'", silent_marker.display()),
        ];

        OsSystemOpener
            .invoke_wait(&inherit_argv, SMB_INTERACTIVE_MOUNT_WAIT)
            .expect("inherit helper must exit 0");
        OsSystemOpener
            .invoke_wait(&short_argv, SMB_URL_WAIT_BUDGET)
            .expect("short-budget helper must exit 0");
        spawn_invoke_wait(&silent_argv, SMB_URL_WAIT_BUDGET).expect("silent helper must exit 0");

        drop(_restore);
        drop(standin);

        let inherited = std::fs::read_to_string(&inherit_marker)
            .expect("inherit helper must record stdin")
            .trim()
            .to_owned();
        let short = std::fs::read_to_string(&short_marker)
            .expect("short-budget helper must record stdin")
            .trim()
            .to_owned();
        let silent = std::fs::read_to_string(&silent_marker)
            .expect("silent helper must record stdin")
            .trim()
            .to_owned();

        assert_ne!(
            inherited, "/dev/null",
            "OsSystemOpener::invoke_wait with SMB_INTERACTIVE_MOUNT_WAIT must inherit stdin so CLI --open can prompt"
        );
        assert_eq!(
            short, "/dev/null",
            "OsSystemOpener::invoke_wait with SMB_URL_WAIT_BUDGET must discard stdin so auto-reconnect stays silent"
        );
        assert_eq!(
            silent, "/dev/null",
            "spawn_invoke_wait must keep stdin discarded so desktop auto-reconnect stays silent"
        );
    }
}
