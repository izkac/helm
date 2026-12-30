//! On-demand executable classification and launch (`file.activate`).
//!
//! Classification happens when the user activates an item, never during
//! listing or hover. Callers go through [`ExecutableLauncher`] and never
//! concatenate a shell command string.
//!
//! # Backends
//!
//! | Type | Role |
//! | ---- | ---- |
//! | [`OsExecutableLauncher`] | Production — native spawn / `open` / Windows APIs |
//! | [`FakeLauncher`] | Tests — records or refuses launch plans without spawning |

use std::ffi::{OsStr, OsString};
#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use thiserror::Error;

/// Failures from classifying or launching a runnable file.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum LaunchError {
    /// No launch route is defined for this build target.
    #[error("no executable launcher is available: {hint}")]
    NotConfigured {
        /// Human-readable hint naming why no launcher is available.
        hint: String,
    },

    /// The OS refused to spawn the process (ENOENT, permission, …).
    #[error("cannot spawn `{program}`: {reason}")]
    Spawn {
        /// Display form of the program path.
        program: String,
        /// Human-readable reason (e.g. an `io::Error` message).
        reason: String,
    },

    /// The launcher refused to start (Fake refuse mode, policy, …).
    #[error("executable launch refused for `{path}`: {reason}")]
    Refused {
        /// Display form of the path that was refused.
        path: String,
        /// Human-readable reason for the refusal.
        reason: String,
    },

    /// The file is not a supported runnable form on this platform.
    #[error("cannot execute `{path}`: {reason}")]
    Unsupported {
        /// Display form of the refused path.
        path: String,
        /// Human-readable reason.
        reason: String,
    },
}

/// Result of classifying an OS path at activation time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationClass {
    /// Not a platform-runnable executable; callers open with the association.
    NotRunnable,
    /// Direct launch with an exact argv and working directory.
    Launch(LaunchPlan),
    /// Recognized as an attempted runnable that this platform will not execute.
    Unsupported {
        /// Human-readable reason.
        reason: String,
    },
}

/// Exact program, arguments, and working directory for one launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    /// Executable path passed to the native spawn API.
    pub program: PathBuf,
    /// Full argument vector including argv0. Never a shell-joined string.
    pub argv: Vec<OsString>,
    /// Working directory. POSIX regular executables use the containing directory.
    pub cwd: PathBuf,
    /// Which platform runnable form this plan represents.
    pub kind: RunnableKind,
}

/// Recorded by [`FakeLauncher`] after a successful launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRecord {
    /// Program path.
    pub program: PathBuf,
    /// Exact argv, including argv0.
    pub argv: Vec<OsString>,
    /// Working directory supplied to the spawn.
    pub cwd: PathBuf,
    /// Classified runnable kind.
    pub kind: RunnableKind,
}

/// Platform runnable form, for docs and assertions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnableKind {
    /// POSIX regular file with execute permission (binary or supported shebang).
    PosixExecutable,
    /// macOS `.app` bundle.
    MacAppBundle,
    /// Windows executable / native runnable type.
    WindowsExecutable,
}

/// Injectable seam for classifying and launching a local OS path.
pub trait ExecutableLauncher: Send + Sync {
    /// Classify `path` now. Must not spawn.
    ///
    /// # Errors
    ///
    /// Typed [`LaunchError`] when the path cannot be inspected.
    fn classify(&self, path: &Path) -> Result<ActivationClass, LaunchError>;

    /// Start the process described by `plan`. Success means the OS accepted
    /// the handoff; implementations MUST NOT wait for a window to appear.
    ///
    /// # Errors
    ///
    /// Typed [`LaunchError`] for spawn failure, refusal, or unsupported target.
    fn launch(&self, plan: &LaunchPlan) -> Result<(), LaunchError>;
}

/// Production launcher: classify on this OS, then detached spawn.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsExecutableLauncher;

impl OsExecutableLauncher {
    /// Construct the native executable launcher.
    pub fn new() -> Self {
        Self
    }
}

impl ExecutableLauncher for OsExecutableLauncher {
    fn classify(&self, path: &Path) -> Result<ActivationClass, LaunchError> {
        classify_os_path(path)
    }

    fn launch(&self, plan: &LaunchPlan) -> Result<(), LaunchError> {
        let mut cmd = launch_command(plan).ok_or_else(|| LaunchError::NotConfigured {
            hint: "no executable launcher is defined for this platform".to_owned(),
        })?;
        cmd.spawn().map(|_| ()).map_err(|err| LaunchError::Spawn {
            program: plan.program.display().to_string(),
            reason: err.to_string(),
        })
    }
}

/// Classify `path` using this build's OS rules.
pub fn classify_os_path(path: &Path) -> Result<ActivationClass, LaunchError> {
    #[cfg(target_os = "macos")]
    {
        if is_macos_app_bundle(path) {
            return Ok(ActivationClass::Launch(macos_app_plan(path)));
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(plan) = windows_runnable_plan(path)? {
            return Ok(ActivationClass::Launch(plan));
        }
    }
    #[cfg(unix)]
    {
        classify_posix(path)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(ActivationClass::NotRunnable)
    }
}

#[cfg(unix)]
fn classify_posix(path: &Path) -> Result<ActivationClass, LaunchError> {
    use std::os::unix::fs::PermissionsExt;

    let meta = std::fs::metadata(path).map_err(|err| LaunchError::Spawn {
        program: path.display().to_string(),
        reason: err.to_string(),
    })?;
    if meta.is_dir() {
        if path
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("")
            .to_ascii_lowercase()
            .ends_with(".app")
        {
            return Ok(ActivationClass::Unsupported {
                reason: "macOS application bundles can only be launched on macOS".to_owned(),
            });
        }
        return Ok(ActivationClass::NotRunnable);
    }
    if !meta.is_file() {
        return Ok(ActivationClass::NotRunnable);
    }
    if meta.permissions().mode() & 0o111 == 0 {
        return Ok(ActivationClass::NotRunnable);
    }
    if let Some(reason) = unsupported_posix_extension(path) {
        return Ok(ActivationClass::Unsupported { reason });
    }
    if let Some(reason) = unsupported_shebang(path)? {
        return Ok(ActivationClass::Unsupported { reason });
    }
    Ok(ActivationClass::Launch(posix_plan(path)))
}

#[cfg(unix)]
fn unsupported_posix_extension(path: &Path) -> Option<String> {
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".bat")
        || name.ends_with(".cmd")
        || name.ends_with(".ps1")
        || name.ends_with(".vbs")
        || name.ends_with(".wsf")
    {
        return Some(
            "Windows script files are not executed on this platform; copy the file out or open it with its association"
                .to_owned(),
        );
    }
    if name.ends_with(".app") {
        return Some("macOS application bundles can only be launched on macOS".to_owned());
    }
    None
}

#[cfg(unix)]
fn unsupported_shebang(path: &Path) -> Result<Option<String>, LaunchError> {
    let mut file = File::open(path).map_err(|err| LaunchError::Spawn {
        program: path.display().to_string(),
        reason: err.to_string(),
    })?;
    let mut buf = [0u8; 256];
    let n = file.read(&mut buf).map_err(|err| LaunchError::Spawn {
        program: path.display().to_string(),
        reason: err.to_string(),
    })?;
    if n < 2 || buf[0] != b'#' || buf[1] != b'!' {
        return Ok(None);
    }
    let line = buf[2..n]
        .split(|b| *b == b'\n' || *b == b'\r')
        .next()
        .unwrap_or(&[]);
    let text = String::from_utf8_lossy(line);
    let interpreter = text.split_whitespace().next().unwrap_or("");
    if interpreter.is_empty() {
        return Ok(Some(
            "shebang names no interpreter; Quickthorn will not invent a shell command".to_owned(),
        ));
    }
    let lower = interpreter.to_ascii_lowercase();
    if lower.contains("cmd.exe")
        || lower.ends_with("cmd.exe")
        || lower.ends_with("wscript.exe")
        || lower.ends_with("powershell.exe")
        || lower.ends_with("powershell")
    {
        return Ok(Some(format!(
            "shebang interpreter `{interpreter}` is not supported on this platform"
        )));
    }
    Ok(None)
}

fn posix_plan(path: &Path) -> LaunchPlan {
    LaunchPlan {
        program: path.to_path_buf(),
        argv: vec![path.as_os_str().to_os_string()],
        cwd: containing_dir(path),
        kind: RunnableKind::PosixExecutable,
    }
}

fn containing_dir(path: &Path) -> PathBuf {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

#[cfg(target_os = "macos")]
fn is_macos_app_bundle(path: &Path) -> bool {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or("");
    name.ends_with(".app") && path.is_dir()
}

#[cfg(any(test, target_os = "macos"))]
fn macos_app_plan(path: &Path) -> LaunchPlan {
    LaunchPlan {
        program: PathBuf::from("open"),
        argv: vec![OsString::from("open"), path.as_os_str().to_os_string()],
        cwd: containing_dir(path),
        kind: RunnableKind::MacAppBundle,
    }
}

#[cfg(target_os = "windows")]
fn windows_runnable_plan(path: &Path) -> Result<Option<LaunchPlan>, LaunchError> {
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let runnable = name.ends_with(".exe")
        || name.ends_with(".com")
        || name.ends_with(".bat")
        || name.ends_with(".cmd")
        || name.ends_with(".msi");
    if !runnable {
        return Ok(None);
    }
    Ok(Some(LaunchPlan {
        program: path.to_path_buf(),
        argv: vec![path.as_os_str().to_os_string()],
        cwd: containing_dir(path),
        kind: RunnableKind::WindowsExecutable,
    }))
}

fn launch_command(plan: &LaunchPlan) -> Option<Command> {
    match plan.kind {
        RunnableKind::PosixExecutable => Some(posix_launch_command(plan)),
        RunnableKind::MacAppBundle => Some(macos_launch_command(plan)),
        RunnableKind::WindowsExecutable => Some(windows_launch_command(plan)),
    }
}

fn posix_launch_command(plan: &LaunchPlan) -> Command {
    let mut cmd = crate::host_env::host_command(&plan.program);
    if let Some(args) = plan.argv.get(1..) {
        cmd.args(args);
    }
    cmd.current_dir(&plan.cwd);
    cmd
}

fn macos_launch_command(plan: &LaunchPlan) -> Command {
    let mut cmd = Command::new("open");
    if let Some(target) = plan.argv.last() {
        cmd.arg(target);
    }
    cmd.current_dir(&plan.cwd);
    cmd
}

/// Build the Windows process image for `plan`. The program path is the
/// process image (CreateProcess), never a `cmd /C start` command string.
pub fn windows_launch_command(plan: &LaunchPlan) -> Command {
    let mut cmd = Command::new(&plan.program);
    if let Some(args) = plan.argv.get(1..) {
        cmd.args(args);
    }
    cmd.current_dir(&plan.cwd);
    cmd
}

/// In-memory launcher double for tests: records launches and can refuse
/// configured paths without spawning.
#[derive(Debug, Default)]
pub struct FakeLauncher {
    inner: Mutex<FakeLauncherState>,
}

#[derive(Debug, Default)]
struct FakeLauncherState {
    launched: Vec<LaunchRecord>,
    runnables: Vec<PathBuf>,
    unsupported: Vec<(PathBuf, String)>,
    refuse: Vec<PathBuf>,
}

impl FakeLauncher {
    /// Empty fake with no recorded launches.
    pub fn new() -> Self {
        Self::default()
    }

    /// Treat `path` as a POSIX-style direct executable on classify.
    pub fn treat_as_runnable(&self, path: impl Into<PathBuf>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.runnables.push(path.into());
    }

    /// Classify `path` as an unsupported runnable (typed refusal, no launch).
    pub fn treat_as_unsupported(&self, path: impl Into<PathBuf>, reason: impl Into<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.unsupported.push((path.into(), reason.into()));
    }

    /// Configure `path` to be refused on the next [`ExecutableLauncher::launch`].
    pub fn refuse_path(&self, path: impl Into<PathBuf>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.refuse.push(path.into());
    }

    /// Successful launches, in call order.
    pub fn launched(&self) -> Vec<LaunchRecord> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.launched.clone()
    }
}

impl ExecutableLauncher for FakeLauncher {
    fn classify(&self, path: &Path) -> Result<ActivationClass, LaunchError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, reason)) = guard.unsupported.iter().find(|(p, _)| p == path) {
            return Ok(ActivationClass::Unsupported {
                reason: reason.clone(),
            });
        }
        if guard.runnables.iter().any(|p| p == path) {
            return Ok(ActivationClass::Launch(posix_plan(path)));
        }
        Ok(ActivationClass::NotRunnable)
    }

    fn launch(&self, plan: &LaunchPlan) -> Result<(), LaunchError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.refuse.iter().any(|p| p == &plan.program) {
            return Err(LaunchError::Refused {
                path: plan.program.display().to_string(),
                reason: "FakeLauncher configured to refuse this path".to_owned(),
            });
        }
        guard.launched.push(LaunchRecord {
            program: plan.program.clone(),
            argv: plan.argv.clone(),
            cwd: plan.cwd.clone(),
            kind: plan.kind,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_launcher_records_one_launch_of_the_configured_path() {
        let fake = FakeLauncher::new();
        let path = PathBuf::from("/tmp/run me;$x");
        fake.treat_as_runnable(&path);
        let class = fake.classify(&path).expect("classify");
        let ActivationClass::Launch(plan) = class else {
            panic!("configured runnable must classify as Launch, got {class:?}");
        };
        fake.launch(&plan).expect("launch");
        let launched = fake.launched();
        assert_eq!(launched.len(), 1);
        assert_eq!(launched[0].program, path);
        assert_eq!(launched[0].argv, vec![path.as_os_str().to_os_string()]);
        assert_eq!(launched[0].cwd, PathBuf::from("/tmp"));
    }

    #[test]
    fn fake_launcher_unconfigured_path_is_not_runnable() {
        let fake = FakeLauncher::new();
        let class = fake
            .classify(Path::new("/tmp/notes.txt"))
            .expect("classify");
        assert_eq!(class, ActivationClass::NotRunnable);
        assert!(fake.launched().is_empty());
    }

    #[test]
    fn posix_launch_command_keeps_metacharacters_as_one_argv0() {
        let path = PathBuf::from("/tmp/my folder/run me;$x");
        let plan = posix_plan(&path);
        let cmd = posix_launch_command(&plan);
        assert_eq!(cmd.get_program(), path.as_os_str());
        let args: Vec<_> = cmd.get_args().collect();
        assert!(
            args.is_empty(),
            "program is argv0; extra args must not interpolate the path, got {args:?}"
        );
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/tmp/my folder")));
    }

    #[test]
    fn macos_launch_command_passes_the_bundle_as_one_argument() {
        let path = PathBuf::from("/Applications/My App.app");
        let plan = macos_app_plan(&path);
        let cmd = macos_launch_command(&plan);
        assert_eq!(cmd.get_program(), "open");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args, vec![path.as_os_str()]);
    }

    #[test]
    fn windows_launch_command_keeps_the_path_as_one_argument() {
        let path = PathBuf::from(r"C:\Program Files\run me.exe");
        let plan = LaunchPlan {
            program: path.clone(),
            argv: vec![path.as_os_str().to_os_string()],
            cwd: PathBuf::from(r"C:\Program Files"),
            kind: RunnableKind::WindowsExecutable,
        };
        let cmd = windows_launch_command(&plan);
        assert_eq!(cmd.get_program(), path.as_os_str());
        let args: Vec<_> = cmd.get_args().collect();
        assert!(
            args.is_empty(),
            "program is argv0; extra args must not interpolate the path, got {args:?}"
        );
    }
}
