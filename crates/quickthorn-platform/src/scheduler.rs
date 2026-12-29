//! User-level OS task scheduler integration for managed folders daily checks.
//!
//! Supports Windows Task Scheduler, macOS LaunchAgent (`launchd`), and Linux
//! `systemd --user` timers with a user `crontab` fallback. All backends run
//! strictly in the current user's scope (never elevated), forbid overlapping
//! runs, and manage only Quickthorn's own named task.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use thiserror::Error;
mod protection;
pub use protection::{ProtectionSchedule, ProtectionTask};

/// Windows Task Scheduler task name owned by Quickthorn.
pub const WINDOWS_TASK_NAME: &str = "QuickthornManagedFoldersCheck";
/// macOS LaunchAgent label owned by Quickthorn.
pub const LAUNCHD_LABEL: &str = "io.quickthorn.managed-folders-check";
/// Linux systemd user service unit filename owned by Quickthorn.
pub const SYSTEMD_SERVICE_NAME: &str = "quickthorn-managed-folders-check.service";
/// Linux systemd user timer unit filename owned by Quickthorn.
pub const SYSTEMD_TIMER_NAME: &str = "quickthorn-managed-folders-check.timer";
/// Marker comment tagging Quickthorn's single user crontab entry.
pub const CRON_MARKER: &str = "# quickthorn-managed-folders-check";

/// Default local-time hour for the daily check (09:00).
pub const DEFAULT_DAILY_HOUR: u8 = 9;
/// Default local-time minute for the daily check (09:00).
pub const DEFAULT_DAILY_MINUTE: u8 = 0;

/// Which operating system scheduler backend handles the daily check.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SchedulerBackend {
    WindowsTaskScheduler,
    MacOsLaunchd,
    LinuxSystemdUser,
    LinuxCron,
}

impl SchedulerBackend {
    /// Plain-language label for CLI output and diagnostics.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::WindowsTaskScheduler => "Windows Task Scheduler",
            Self::MacOsLaunchd => "macOS launchd (LaunchAgent)",
            Self::LinuxSystemdUser => "Linux systemd user timer",
            Self::LinuxCron => "Linux user crontab (fallback)",
        }
    }
}

/// Specification for Quickthorn's daily managed-folders scheduled task.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleSpec {
    /// Absolute path to the `quickthorn-cli` executable.
    pub executable: PathBuf,
    /// Optional explicit `--config-dir` to pass to `quickthorn-cli managed`.
    pub config_dir: Option<PathBuf>,
    /// Daily run hour in local time (`0..=23`).
    pub hour: u8,
    /// Daily run minute in local time (`0..=59`).
    pub minute: u8,
}

impl ScheduleSpec {
    /// Build a daily schedule specification at the default time (09:00 local).
    #[must_use]
    pub fn daily(executable: PathBuf, config_dir: Option<PathBuf>) -> Self {
        Self {
            executable,
            config_dir,
            hour: DEFAULT_DAILY_HOUR,
            minute: DEFAULT_DAILY_MINUTE,
        }
    }

    fn validate(&self) -> Result<(String, Option<String>), SchedulerError> {
        if self.hour >= 24 || self.minute >= 60 {
            return Err(SchedulerError::InvalidSpec(format!(
                "daily time {:02}:{:02} is outside 00:00–23:59",
                self.hour, self.minute
            )));
        }
        let exe = validate_path_text(&self.executable, "quickthorn-cli executable path")?;
        let config_dir = self
            .config_dir
            .as_deref()
            .map(|dir| validate_path_text(dir, "config directory path"))
            .transpose()?;
        Ok((exe, config_dir))
    }

    fn command_args(&self, config_dir: Option<&str>) -> Vec<String> {
        let mut args = vec!["managed".to_owned()];
        if let Some(dir) = config_dir {
            args.push("--config-dir".to_owned());
            args.push(dir.to_owned());
        }
        args.push("run-scheduled".to_owned());
        args
    }
}

fn validate_path_text(path: &Path, label: &str) -> Result<String, SchedulerError> {
    let text = path.to_str().ok_or_else(|| {
        SchedulerError::InvalidSpec(format!("{label} is not valid UTF-8: {}", path.display()))
    })?;
    if text.trim().is_empty() {
        return Err(SchedulerError::InvalidSpec(format!("{label} is empty")));
    }
    if text
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '\0' | '\r' | '\n'))
    {
        return Err(SchedulerError::InvalidSpec(format!(
            "{label} contains control characters"
        )));
    }
    Ok(text.to_owned())
}

/// Rendered scheduler definition returned by `print` without touching the OS.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleDefinition {
    pub backend: SchedulerBackend,
    pub task_name: String,
    pub target_paths: Vec<PathBuf>,
    pub definition: String,
    pub user_scope: bool,
    pub overlap_policy: String,
}

/// Current installation state reported by the OS scheduler.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleStatus {
    pub backend: SchedulerBackend,
    pub task_name: String,
    pub installed: bool,
}

/// Result of installing Quickthorn's scheduled task.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleInstallOutcome {
    pub backend: SchedulerBackend,
    pub task_name: String,
    pub target_paths: Vec<PathBuf>,
}

/// Result of removing Quickthorn's scheduled task.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRemoveOutcome {
    pub backend: SchedulerBackend,
    pub task_name: String,
    pub removed: bool,
}

/// Typed errors from scheduler rendering, installation, removal, or inspection.
#[derive(Debug, Error)]
pub enum SchedulerError {
    #[error("invalid schedule configuration: {0}")]
    InvalidSpec(String),

    #[error("scheduler is unavailable: {0}")]
    Unavailable(String),

    #[error("{} ({operation}): {source}", path.display())]
    Io {
        path: PathBuf,
        operation: &'static str,
        #[source]
        source: io::Error,
    },

    #[error("{program} failed (exit {status:?}): {stderr}")]
    CommandFailed {
        program: String,
        status: Option<i32>,
        stderr: String,
    },
}

/// Captured output of a scheduler CLI invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    #[must_use]
    pub const fn success(&self) -> bool {
        self.status == 0
    }
}

/// Low-level side-effect port allowing every OS scheduler backend to be tested
/// deterministically without touching the host's real scheduler.
pub trait SchedulerWriter {
    fn write_file(&self, path: &Path, bytes: &[u8]) -> Result<(), SchedulerError>;
    fn remove_file(&self, path: &Path) -> Result<bool, SchedulerError>;
    fn file_exists(&self, path: &Path) -> bool;
    fn run_command(
        &self,
        program: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
    ) -> Result<CommandOutput, SchedulerError>;
}

/// Production [`SchedulerWriter`] using the real filesystem and OS tools.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsSchedulerWriter;

impl SchedulerWriter for OsSchedulerWriter {
    fn write_file(&self, path: &Path, bytes: &[u8]) -> Result<(), SchedulerError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| SchedulerError::Io {
                    path: parent.to_path_buf(),
                    operation: "create scheduler directory",
                    source,
                })?;
            }
        }
        let temp_name = format!(
            ".{}.tmp-{}",
            path.file_name()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or("quickthorn-schedule"),
            std::process::id()
        );
        let temp_path = path.with_file_name(temp_name);
        let write_result = (|| -> io::Result<()> {
            let mut file = std::fs::File::create(&temp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temp_path, path)
        })();
        if let Err(source) = write_result {
            let _ = std::fs::remove_file(&temp_path);
            return Err(SchedulerError::Io {
                path: path.to_path_buf(),
                operation: "write scheduler file",
                source,
            });
        }
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> Result<bool, SchedulerError> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(SchedulerError::Io {
                path: path.to_path_buf(),
                operation: "remove scheduler file",
                source,
            }),
        }
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn run_command(
        &self,
        program: &str,
        args: &[&str],
        stdin_bytes: Option<&[u8]>,
    ) -> Result<CommandOutput, SchedulerError> {
        let mut command = Command::new(program);
        command.args(args);
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        command.stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW keeps GUI Settings toggles from flashing a console.
            command.creation_flags(0x0800_0000);
        }

        let mut child = command.spawn().map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                SchedulerError::Unavailable(format!("{program} is not available on this machine"))
            } else {
                SchedulerError::CommandFailed {
                    program: program.to_owned(),
                    status: None,
                    stderr: error.to_string(),
                }
            }
        })?;

        if let Some(bytes) = stdin_bytes {
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(bytes)
                    .map_err(|error| SchedulerError::CommandFailed {
                        program: program.to_owned(),
                        status: None,
                        stderr: error.to_string(),
                    })?;
            }
        }

        let output = child
            .wait_with_output()
            .map_err(|error| SchedulerError::CommandFailed {
                program: program.to_owned(),
                status: None,
                stderr: error.to_string(),
            })?;

        Ok(CommandOutput {
            status: output.status.code().unwrap_or(-1),
            stdout: if program == "schtasks" && args.contains(&"/XML") {
                protection::decode_xml(&output.stdout)
            } else {
                String::from_utf8_lossy(&output.stdout).into_owned()
            },
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// Recorded command invocation stored by [`FakeSchedulerWriter`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordedCommand {
    pub program: String,
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
}

#[derive(Default)]
struct FakeState {
    files: BTreeMap<PathBuf, Vec<u8>>,
    commands: Vec<RecordedCommand>,
    queued_outputs: BTreeMap<String, VecDeque<CommandOutput>>,
    unavailable_programs: BTreeMap<String, bool>,
    crontab: Option<String>,
}

/// In-memory [`SchedulerWriter`] for deterministic cross-platform tests.
#[derive(Clone, Default)]
pub struct FakeSchedulerWriter {
    state: Arc<Mutex<FakeState>>,
}

impl FakeSchedulerWriter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn seed_file(&self, path: &Path, bytes: &[u8]) {
        if let Ok(mut guard) = self.state.lock() {
            guard.files.insert(path.to_path_buf(), bytes.to_vec());
        }
    }

    #[must_use]
    pub fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        self.state
            .lock()
            .map(|guard| guard.files.clone())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn commands(&self) -> Vec<RecordedCommand> {
        self.state
            .lock()
            .map(|guard| guard.commands.clone())
            .unwrap_or_default()
    }

    pub fn clear_commands(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.commands.clear();
        }
    }

    pub fn set_next_command_exit(&self, program: &str, status: i32, stdout: &str, stderr: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard
                .queued_outputs
                .entry(program.to_owned())
                .or_default()
                .push_back(CommandOutput {
                    status,
                    stdout: stdout.to_owned(),
                    stderr: stderr.to_owned(),
                });
        }
    }

    pub fn set_program_available(&self, program: &str, available: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard
                .unavailable_programs
                .insert(program.to_owned(), !available);
        }
    }

    pub fn set_crontab(&self, content: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard.crontab = Some(content.to_owned());
        }
    }

    #[must_use]
    pub fn crontab(&self) -> String {
        self.state
            .lock()
            .ok()
            .and_then(|guard| guard.crontab.clone())
            .unwrap_or_default()
    }
}

impl SchedulerWriter for FakeSchedulerWriter {
    fn write_file(&self, path: &Path, bytes: &[u8]) -> Result<(), SchedulerError> {
        let mut guard = self.state.lock().map_err(|_| {
            SchedulerError::Unavailable("fake scheduler state lock poisoned".into())
        })?;
        guard.files.insert(path.to_path_buf(), bytes.to_vec());
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> Result<bool, SchedulerError> {
        let mut guard = self.state.lock().map_err(|_| {
            SchedulerError::Unavailable("fake scheduler state lock poisoned".into())
        })?;
        Ok(guard.files.remove(path).is_some())
    }

    fn file_exists(&self, path: &Path) -> bool {
        self.state
            .lock()
            .map(|guard| guard.files.contains_key(path))
            .unwrap_or(false)
    }

    fn run_command(
        &self,
        program: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
    ) -> Result<CommandOutput, SchedulerError> {
        let mut guard = self.state.lock().map_err(|_| {
            SchedulerError::Unavailable("fake scheduler state lock poisoned".into())
        })?;
        if guard
            .unavailable_programs
            .get(program)
            .copied()
            .unwrap_or(false)
        {
            return Err(SchedulerError::Unavailable(format!(
                "{program} is not available"
            )));
        }
        guard.commands.push(RecordedCommand {
            program: program.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            stdin: stdin.map(<[u8]>::to_vec),
        });
        if let Some(queue) = guard.queued_outputs.get_mut(program) {
            if let Some(next) = queue.pop_front() {
                return Ok(next);
            }
        }
        if program == "crontab" {
            if args == ["-l"] {
                return match &guard.crontab {
                    Some(content) => Ok(CommandOutput {
                        status: 0,
                        stdout: content.clone(),
                        stderr: String::new(),
                    }),
                    None => Ok(CommandOutput {
                        status: 1,
                        stdout: String::new(),
                        stderr: "no crontab for user".to_owned(),
                    }),
                };
            }
            if args == ["-"] {
                let text = stdin
                    .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                    .unwrap_or_default();
                guard.crontab = Some(text);
                return Ok(CommandOutput {
                    status: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
        }
        Ok(CommandOutput {
            status: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

/// High-level portable OS scheduler port.
pub trait TaskScheduler {
    fn backend(&self) -> SchedulerBackend;
    fn render(&self, spec: &ScheduleSpec) -> Result<ScheduleDefinition, SchedulerError>;
    fn status(&self) -> Result<ScheduleStatus, SchedulerError>;
    fn install(&self, spec: &ScheduleSpec) -> Result<ScheduleInstallOutcome, SchedulerError>;
    fn remove(&self) -> Result<ScheduleRemoveOutcome, SchedulerError>;
}

/// Windows Task Scheduler backend (`schtasks` + Task XML v1.2, `LeastPrivilege`, `IgnoreNew`).
pub struct WindowsTaskScheduler<W: SchedulerWriter> {
    writer: W,
    temp_dir: PathBuf,
    task_name: String,
    replace_existing: bool,
}

impl<W: SchedulerWriter> WindowsTaskScheduler<W> {
    #[must_use]
    pub fn with_writer(writer: W, temp_dir: PathBuf) -> Self {
        Self {
            writer,
            temp_dir,
            task_name: WINDOWS_TASK_NAME.to_owned(),
            replace_existing: true,
        }
    }

    #[must_use]
    pub fn with_task_name(mut self, task_name: impl Into<String>) -> Self {
        self.task_name = task_name.into();
        self
    }

    fn render_xml(&self, spec: &ScheduleSpec) -> Result<String, SchedulerError> {
        let (exe, config_dir) = spec.validate()?;
        let protection = self.task_name == protection::PROTECTION_TASK;
        let args = if protection {
            protection::protection_args(config_dir.as_deref())
        } else {
            spec.command_args(config_dir.as_deref())
                .into_iter()
                .map(|arg| quote_windows_arg(&arg))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let start_boundary = format!("2026-01-01T{:02}:{:02}:00", spec.hour, spec.minute);
        Ok(format!(
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n",
                "<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n",
                "  <RegistrationInfo>\r\n",
                "    <Description>{description}</Description>\r\n",
                "  </RegistrationInfo>\r\n",
                "  <Triggers>\r\n",
                "    <CalendarTrigger>\r\n",
                "{repetition}",
                "      <StartBoundary>{start}</StartBoundary>\r\n",
                "      <Enabled>true</Enabled>\r\n",
                "      <ScheduleByDay>\r\n",
                "        <DaysInterval>1</DaysInterval>\r\n",
                "      </ScheduleByDay>\r\n",
                "    </CalendarTrigger>\r\n",
                "  </Triggers>\r\n",
                "  <Principals>\r\n",
                "    <Principal id=\"Author\">\r\n",
                "      <LogonType>InteractiveToken</LogonType>\r\n",
                "      <RunLevel>LeastPrivilege</RunLevel>\r\n",
                "    </Principal>\r\n",
                "  </Principals>\r\n",
                "  <Settings>\r\n",
                "    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n",
                "    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n",
                "    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n",
                "    <AllowHardTerminate>true</AllowHardTerminate>\r\n",
                "    <StartWhenAvailable>true</StartWhenAvailable>\r\n",
                "    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n",
                "    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n",
                "    <Enabled>true</Enabled>\r\n",
                "    <Hidden>false</Hidden>\r\n",
                "    <RunOnlyIfIdle>false</RunOnlyIfIdle>\r\n",
                "    <WakeToRun>false</WakeToRun>\r\n",
                "    <ExecutionTimeLimit>{limit}</ExecutionTimeLimit>\r\n",
                "  </Settings>\r\n",
                "  <Actions Context=\"Author\">\r\n",
                "    <Exec>\r\n",
                "      <Command>{command}</Command>\r\n",
                "      <Arguments>{arguments}</Arguments>\r\n",
                "    </Exec>\r\n",
                "  </Actions>\r\n",
                "</Task>\r\n"
            ),
            start = start_boundary,
            limit=if protection{"PT30M"}else{"PT1H"},
            description = if protection { "Quickthorn Developer Storage" } else { "Quickthorn managed folders daily check" },
            repetition = if protection { "      <Repetition><Interval>PT5M</Interval><Duration>P1D</Duration></Repetition>\r\n" } else { "" },
            command = escape_xml(&exe),
            arguments = escape_xml(&args),
        ))
    }
}

impl<W: SchedulerWriter> TaskScheduler for WindowsTaskScheduler<W> {
    fn backend(&self) -> SchedulerBackend {
        SchedulerBackend::WindowsTaskScheduler
    }

    fn render(&self, spec: &ScheduleSpec) -> Result<ScheduleDefinition, SchedulerError> {
        let definition = self.render_xml(spec)?;
        Ok(ScheduleDefinition {
            backend: SchedulerBackend::WindowsTaskScheduler,
            task_name: self.task_name.clone(),
            target_paths: Vec::new(),
            definition,
            user_scope: true,
            overlap_policy: "Task Scheduler IgnoreNew + Quickthorn lock file".to_owned(),
        })
    }

    fn status(&self) -> Result<ScheduleStatus, SchedulerError> {
        let out = self
            .writer
            .run_command("schtasks", &["/Query", "/TN", &self.task_name], None)?;
        Ok(ScheduleStatus {
            backend: SchedulerBackend::WindowsTaskScheduler,
            task_name: self.task_name.clone(),
            installed: out.success(),
        })
    }

    fn install(&self, spec: &ScheduleSpec) -> Result<ScheduleInstallOutcome, SchedulerError> {
        let xml = self.render_xml(spec)?;
        let xml_path = self
            .temp_dir
            .join(format!("quickthorn-schedule-{}.xml", std::process::id()));
        let utf16 = encode_utf16le_with_bom(&xml);
        self.writer.write_file(&xml_path, &utf16)?;
        let xml_path_text = xml_path.to_string_lossy().into_owned();
        let mut args = vec!["/Create", "/TN", &self.task_name, "/XML", &xml_path_text];
        if self.replace_existing {
            args.push("/F");
        }
        let command_result = self.writer.run_command("schtasks", &args, None);
        let _ = self.writer.remove_file(&xml_path);
        let out = command_result?;
        if !out.success() {
            return Err(SchedulerError::CommandFailed {
                program: "schtasks".to_owned(),
                status: Some(out.status),
                stderr: out.stderr.trim().to_owned(),
            });
        }
        Ok(ScheduleInstallOutcome {
            backend: SchedulerBackend::WindowsTaskScheduler,
            task_name: self.task_name.clone(),
            target_paths: Vec::new(),
        })
    }

    fn remove(&self) -> Result<ScheduleRemoveOutcome, SchedulerError> {
        let out = self.writer.run_command(
            "schtasks",
            &["/Delete", "/TN", &self.task_name, "/F"],
            None,
        )?;
        if out.success() {
            return Ok(ScheduleRemoveOutcome {
                backend: SchedulerBackend::WindowsTaskScheduler,
                task_name: self.task_name.clone(),
                removed: true,
            });
        }
        let lower = out.stderr.to_lowercase();
        if lower.contains("cannot find") || lower.contains("does not exist") {
            return Ok(ScheduleRemoveOutcome {
                backend: SchedulerBackend::WindowsTaskScheduler,
                task_name: self.task_name.clone(),
                removed: false,
            });
        }
        // On non-English Windows locales, verify whether the task is actually absent.
        let query =
            self.writer
                .run_command("schtasks", &["/Query", "/TN", &self.task_name], None)?;
        if !query.success() {
            return Ok(ScheduleRemoveOutcome {
                backend: SchedulerBackend::WindowsTaskScheduler,
                task_name: self.task_name.clone(),
                removed: false,
            });
        }
        Err(SchedulerError::CommandFailed {
            program: "schtasks".to_owned(),
            status: Some(out.status),
            stderr: out.stderr.trim().to_owned(),
        })
    }
}

/// macOS user LaunchAgent backend (`~/Library/LaunchAgents/io.quickthorn.managed-folders-check.plist`).
pub struct MacOsLaunchAgent<W: SchedulerWriter> {
    writer: W,
    agents_dir: PathBuf,
    uid: u32,
}

impl<W: SchedulerWriter> MacOsLaunchAgent<W> {
    #[must_use]
    pub fn with_writer(writer: W, agents_dir: PathBuf, uid: u32) -> Self {
        Self {
            writer,
            agents_dir,
            uid,
        }
    }

    fn plist_path(&self) -> PathBuf {
        self.agents_dir.join(format!("{LAUNCHD_LABEL}.plist"))
    }

    fn render_plist(&self, spec: &ScheduleSpec) -> Result<String, SchedulerError> {
        let (exe, config_dir) = spec.validate()?;
        let mut program_args = vec![exe];
        program_args.extend(spec.command_args(config_dir.as_deref()));
        let rendered_args = program_args
            .iter()
            .map(|arg| format!("        <string>{}</string>", escape_xml(arg)))
            .collect::<Vec<_>>()
            .join("\n");
        Ok(format!(
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
                "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
                "<plist version=\"1.0\">\n",
                "<dict>\n",
                "    <key>Label</key>\n",
                "    <string>{label}</string>\n",
                "    <key>ProgramArguments</key>\n",
                "    <array>\n",
                "{args}\n",
                "    </array>\n",
                "    <key>StartCalendarInterval</key>\n",
                "    <dict>\n",
                "        <key>Hour</key>\n",
                "        <integer>{hour}</integer>\n",
                "        <key>Minute</key>\n",
                "        <integer>{minute}</integer>\n",
                "    </dict>\n",
                "    <key>ProcessType</key>\n",
                "    <string>Background</string>\n",
                "    <key>KeepAlive</key>\n",
                "    <false/>\n",
                "    <key>RunAtLoad</key>\n",
                "    <false/>\n",
                "</dict>\n",
                "</plist>\n"
            ),
            label = LAUNCHD_LABEL,
            args = rendered_args,
            hour = spec.hour,
            minute = spec.minute,
        ))
    }
}

impl<W: SchedulerWriter> TaskScheduler for MacOsLaunchAgent<W> {
    fn backend(&self) -> SchedulerBackend {
        SchedulerBackend::MacOsLaunchd
    }

    fn render(&self, spec: &ScheduleSpec) -> Result<ScheduleDefinition, SchedulerError> {
        let definition = self.render_plist(spec)?;
        Ok(ScheduleDefinition {
            backend: SchedulerBackend::MacOsLaunchd,
            task_name: LAUNCHD_LABEL.to_owned(),
            target_paths: vec![self.plist_path()],
            definition,
            user_scope: true,
            overlap_policy: "launchd single instance per label + Quickthorn lock file".to_owned(),
        })
    }

    fn status(&self) -> Result<ScheduleStatus, SchedulerError> {
        Ok(ScheduleStatus {
            backend: SchedulerBackend::MacOsLaunchd,
            task_name: LAUNCHD_LABEL.to_owned(),
            installed: self.writer.file_exists(&self.plist_path()),
        })
    }

    fn install(&self, spec: &ScheduleSpec) -> Result<ScheduleInstallOutcome, SchedulerError> {
        let plist = self.render_plist(spec)?;
        let path = self.plist_path();
        self.writer.write_file(&path, plist.as_bytes())?;
        let domain = format!("gui/{}", self.uid);
        let service_target = format!("{domain}/{LAUNCHD_LABEL}");
        let path_text = path.to_string_lossy().into_owned();
        // Best-effort unload of any previous version of Quickthorn's own LaunchAgent.
        let _ = self
            .writer
            .run_command("launchctl", &["bootout", &service_target], None);
        let out =
            self.writer
                .run_command("launchctl", &["bootstrap", &domain, &path_text], None)?;
        if !out.success() {
            return Err(SchedulerError::CommandFailed {
                program: "launchctl".to_owned(),
                status: Some(out.status),
                stderr: out.stderr.trim().to_owned(),
            });
        }
        Ok(ScheduleInstallOutcome {
            backend: SchedulerBackend::MacOsLaunchd,
            task_name: LAUNCHD_LABEL.to_owned(),
            target_paths: vec![path],
        })
    }

    fn remove(&self) -> Result<ScheduleRemoveOutcome, SchedulerError> {
        let path = self.plist_path();
        let service_target = format!("gui/{}/{LAUNCHD_LABEL}", self.uid);
        let _ = self
            .writer
            .run_command("launchctl", &["bootout", &service_target], None);
        let removed = self.writer.remove_file(&path)?;
        Ok(ScheduleRemoveOutcome {
            backend: SchedulerBackend::MacOsLaunchd,
            task_name: LAUNCHD_LABEL.to_owned(),
            removed,
        })
    }
}

/// Linux `systemd --user` timer backend (`Persistent=true`, `Type=oneshot`).
pub struct LinuxSystemdScheduler<W: SchedulerWriter> {
    writer: W,
    unit_dir: PathBuf,
}

impl<W: SchedulerWriter> LinuxSystemdScheduler<W> {
    #[must_use]
    pub fn with_writer(writer: W, unit_dir: PathBuf) -> Self {
        Self { writer, unit_dir }
    }

    fn service_path(&self) -> PathBuf {
        self.unit_dir.join(SYSTEMD_SERVICE_NAME)
    }

    fn timer_path(&self) -> PathBuf {
        self.unit_dir.join(SYSTEMD_TIMER_NAME)
    }

    fn render_units(&self, spec: &ScheduleSpec) -> Result<(String, String), SchedulerError> {
        let (exe, config_dir) = spec.validate()?;
        let mut tokens = vec![quote_systemd_arg(&exe)];
        tokens.extend(
            spec.command_args(config_dir.as_deref())
                .into_iter()
                .map(|arg| quote_systemd_arg(&arg)),
        );
        let exec_start = tokens.join(" ");
        let service = format!(
            concat!(
                "[Unit]\n",
                "Description=Quickthorn managed folders daily check\n\n",
                "[Service]\n",
                "Type=oneshot\n",
                "ExecStart={exec_start}\n"
            ),
            exec_start = exec_start
        );
        let timer = format!(
            concat!(
                "[Unit]\n",
                "Description=Run Quickthorn managed folders check daily\n\n",
                "[Timer]\n",
                "OnCalendar=*-*-* {hour:02}:{minute:02}:00\n",
                "Persistent=true\n",
                "Unit={service_name}\n\n",
                "[Install]\n",
                "WantedBy=timers.target\n"
            ),
            hour = spec.hour,
            minute = spec.minute,
            service_name = SYSTEMD_SERVICE_NAME,
        );
        Ok((service, timer))
    }

    fn is_available(&self) -> bool {
        self.writer
            .run_command("systemctl", &["--user", "show-environment"], None)
            .is_ok_and(|out| out.success())
    }
}

impl<W: SchedulerWriter> TaskScheduler for LinuxSystemdScheduler<W> {
    fn backend(&self) -> SchedulerBackend {
        SchedulerBackend::LinuxSystemdUser
    }

    fn render(&self, spec: &ScheduleSpec) -> Result<ScheduleDefinition, SchedulerError> {
        let (service, timer) = self.render_units(spec)?;
        let definition = format!(
            "# {service_name}\n{service}\n# {timer_name}\n{timer}",
            service_name = SYSTEMD_SERVICE_NAME,
            timer_name = SYSTEMD_TIMER_NAME,
        );
        Ok(ScheduleDefinition {
            backend: SchedulerBackend::LinuxSystemdUser,
            task_name: SYSTEMD_TIMER_NAME.to_owned(),
            target_paths: vec![self.service_path(), self.timer_path()],
            definition,
            user_scope: true,
            overlap_policy: "systemd Type=oneshot + Persistent=true + Quickthorn lock file"
                .to_owned(),
        })
    }

    fn status(&self) -> Result<ScheduleStatus, SchedulerError> {
        Ok(ScheduleStatus {
            backend: SchedulerBackend::LinuxSystemdUser,
            task_name: SYSTEMD_TIMER_NAME.to_owned(),
            installed: self.writer.file_exists(&self.timer_path()),
        })
    }

    fn install(&self, spec: &ScheduleSpec) -> Result<ScheduleInstallOutcome, SchedulerError> {
        let (service, timer) = self.render_units(spec)?;
        let service_path = self.service_path();
        let timer_path = self.timer_path();
        self.writer.write_file(&service_path, service.as_bytes())?;
        self.writer.write_file(&timer_path, timer.as_bytes())?;
        let reload = self
            .writer
            .run_command("systemctl", &["--user", "daemon-reload"], None)?;
        if !reload.success() {
            return Err(SchedulerError::CommandFailed {
                program: "systemctl".to_owned(),
                status: Some(reload.status),
                stderr: reload.stderr.trim().to_owned(),
            });
        }
        let enable = self.writer.run_command(
            "systemctl",
            &["--user", "enable", "--now", SYSTEMD_TIMER_NAME],
            None,
        )?;
        if !enable.success() {
            return Err(SchedulerError::CommandFailed {
                program: "systemctl".to_owned(),
                status: Some(enable.status),
                stderr: enable.stderr.trim().to_owned(),
            });
        }
        Ok(ScheduleInstallOutcome {
            backend: SchedulerBackend::LinuxSystemdUser,
            task_name: SYSTEMD_TIMER_NAME.to_owned(),
            target_paths: vec![service_path, timer_path],
        })
    }

    fn remove(&self) -> Result<ScheduleRemoveOutcome, SchedulerError> {
        let _ = self.writer.run_command(
            "systemctl",
            &["--user", "disable", "--now", SYSTEMD_TIMER_NAME],
            None,
        );
        let removed_timer = self.writer.remove_file(&self.timer_path())?;
        let removed_service = self.writer.remove_file(&self.service_path())?;
        let _ = self
            .writer
            .run_command("systemctl", &["--user", "daemon-reload"], None);
        Ok(ScheduleRemoveOutcome {
            backend: SchedulerBackend::LinuxSystemdUser,
            task_name: SYSTEMD_TIMER_NAME.to_owned(),
            removed: removed_timer || removed_service,
        })
    }
}

/// Linux user `crontab` fallback backend. Touches only Quickthorn's own marked line.
pub struct LinuxCronScheduler<W: SchedulerWriter> {
    writer: W,
}

impl<W: SchedulerWriter> LinuxCronScheduler<W> {
    #[must_use]
    pub fn with_writer(writer: W) -> Self {
        Self { writer }
    }

    fn render_line(&self, spec: &ScheduleSpec) -> Result<String, SchedulerError> {
        let (exe, config_dir) = spec.validate()?;
        let mut parts = vec![quote_posix_arg(&exe)];
        parts.extend(
            spec.command_args(config_dir.as_deref())
                .into_iter()
                .map(|arg| quote_posix_arg(&arg)),
        );
        Ok(format!(
            "{} {} * * * {} {CRON_MARKER}",
            spec.minute,
            spec.hour,
            parts.join(" ")
        ))
    }

    fn read_crontab(&self) -> Result<String, SchedulerError> {
        let out = self.writer.run_command("crontab", &["-l"], None)?;
        if out.success() {
            return Ok(out.stdout);
        }
        let lower = out.stderr.to_lowercase();
        if lower.contains("no crontab") {
            return Ok(String::new());
        }
        Err(SchedulerError::CommandFailed {
            program: "crontab".to_owned(),
            status: Some(out.status),
            stderr: out.stderr.trim().to_owned(),
        })
    }

    fn write_crontab(&self, content: &str) -> Result<(), SchedulerError> {
        let out = self
            .writer
            .run_command("crontab", &["-"], Some(content.as_bytes()))?;
        if !out.success() {
            return Err(SchedulerError::CommandFailed {
                program: "crontab".to_owned(),
                status: Some(out.status),
                stderr: out.stderr.trim().to_owned(),
            });
        }
        Ok(())
    }
}

impl<W: SchedulerWriter> TaskScheduler for LinuxCronScheduler<W> {
    fn backend(&self) -> SchedulerBackend {
        SchedulerBackend::LinuxCron
    }

    fn render(&self, spec: &ScheduleSpec) -> Result<ScheduleDefinition, SchedulerError> {
        let line = self.render_line(spec)?;
        Ok(ScheduleDefinition {
            backend: SchedulerBackend::LinuxCron,
            task_name: CRON_MARKER.to_owned(),
            target_paths: Vec::new(),
            definition: format!("{line}\n"),
            user_scope: true,
            overlap_policy: "Quickthorn lock file in data directory".to_owned(),
        })
    }

    fn status(&self) -> Result<ScheduleStatus, SchedulerError> {
        let tab = self.read_crontab()?;
        let installed = tab.lines().any(is_quickthorn_cron_line);
        Ok(ScheduleStatus {
            backend: SchedulerBackend::LinuxCron,
            task_name: CRON_MARKER.to_owned(),
            installed,
        })
    }

    fn install(&self, spec: &ScheduleSpec) -> Result<ScheduleInstallOutcome, SchedulerError> {
        let line = self.render_line(spec)?;
        let existing = self.read_crontab()?;
        let mut lines: Vec<String> = existing
            .lines()
            .filter(|entry| !is_quickthorn_cron_line(entry))
            .map(str::to_owned)
            .collect();
        lines.push(line);
        let mut updated = lines.join("\n");
        updated.push('\n');
        self.write_crontab(&updated)?;
        Ok(ScheduleInstallOutcome {
            backend: SchedulerBackend::LinuxCron,
            task_name: CRON_MARKER.to_owned(),
            target_paths: Vec::new(),
        })
    }

    fn remove(&self) -> Result<ScheduleRemoveOutcome, SchedulerError> {
        let existing = self.read_crontab()?;
        let mut removed = false;
        let mut kept = Vec::new();
        for line in existing.lines() {
            if is_quickthorn_cron_line(line) {
                removed = true;
            } else {
                kept.push(line);
            }
        }
        if removed {
            let mut updated = kept.join("\n");
            if !updated.is_empty() {
                updated.push('\n');
            }
            self.write_crontab(&updated)?;
        }
        Ok(ScheduleRemoveOutcome {
            backend: SchedulerBackend::LinuxCron,
            task_name: CRON_MARKER.to_owned(),
            removed,
        })
    }
}

fn is_quickthorn_cron_line(line: &str) -> bool {
    line.trim_end().ends_with(CRON_MARKER)
}

/// Linux scheduler selecting `systemd --user` when available, falling back to user `crontab`.
pub enum LinuxScheduler<W: SchedulerWriter> {
    Systemd(LinuxSystemdScheduler<W>),
    Cron(LinuxCronScheduler<W>),
}

impl<W: SchedulerWriter + Clone> LinuxScheduler<W> {
    #[must_use]
    pub fn with_writer(writer: W, unit_dir: PathBuf) -> Self {
        let systemd = LinuxSystemdScheduler::with_writer(writer.clone(), unit_dir);
        if systemd.is_available() {
            Self::Systemd(systemd)
        } else {
            Self::Cron(LinuxCronScheduler::with_writer(writer))
        }
    }
}

impl<W: SchedulerWriter> TaskScheduler for LinuxScheduler<W> {
    fn backend(&self) -> SchedulerBackend {
        match self {
            Self::Systemd(inner) => inner.backend(),
            Self::Cron(inner) => inner.backend(),
        }
    }

    fn render(&self, spec: &ScheduleSpec) -> Result<ScheduleDefinition, SchedulerError> {
        match self {
            Self::Systemd(inner) => inner.render(spec),
            Self::Cron(inner) => inner.render(spec),
        }
    }

    fn status(&self) -> Result<ScheduleStatus, SchedulerError> {
        match self {
            Self::Systemd(inner) => inner.status(),
            Self::Cron(inner) => inner.status(),
        }
    }

    fn install(&self, spec: &ScheduleSpec) -> Result<ScheduleInstallOutcome, SchedulerError> {
        match self {
            Self::Systemd(inner) => inner.install(spec),
            Self::Cron(inner) => inner.install(spec),
        }
    }

    fn remove(&self) -> Result<ScheduleRemoveOutcome, SchedulerError> {
        match self {
            Self::Systemd(inner) => inner.remove(),
            Self::Cron(inner) => inner.remove(),
        }
    }
}

/// Host operating system scheduler wired to [`OsSchedulerWriter`].
pub struct OsTaskScheduler {
    #[cfg(windows)]
    inner: WindowsTaskScheduler<OsSchedulerWriter>,
    #[cfg(target_os = "macos")]
    inner: MacOsLaunchAgent<OsSchedulerWriter>,
    #[cfg(target_os = "linux")]
    inner: LinuxScheduler<OsSchedulerWriter>,
}

impl OsTaskScheduler {
    /// Construct the host OS scheduler using standard user-level locations.
    pub fn current() -> Result<Self, SchedulerError> {
        #[cfg(windows)]
        {
            let temp_dir = crate::paths::data_dir().unwrap_or_else(|_| std::env::temp_dir());
            Ok(Self {
                inner: WindowsTaskScheduler::with_writer(OsSchedulerWriter, temp_dir),
            })
        }
        #[cfg(target_os = "macos")]
        {
            let home = std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .ok_or_else(|| SchedulerError::Unavailable("HOME is unset".to_owned()))?;
            let agents_dir = PathBuf::from(home).join("Library").join("LaunchAgents");
            // SAFETY: geteuid has no preconditions and returns the current user's effective UID.
            let uid = unsafe { libc::geteuid() };
            Ok(Self {
                inner: MacOsLaunchAgent::with_writer(OsSchedulerWriter, agents_dir, uid),
            })
        }
        #[cfg(target_os = "linux")]
        {
            let unit_dir = if let Some(xdg) =
                std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty())
            {
                PathBuf::from(xdg).join("systemd").join("user")
            } else {
                let home = std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| SchedulerError::Unavailable("HOME is unset".to_owned()))?;
                PathBuf::from(home)
                    .join(".config")
                    .join("systemd")
                    .join("user")
            };
            Ok(Self {
                inner: LinuxScheduler::with_writer(OsSchedulerWriter, unit_dir),
            })
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            Err(SchedulerError::Unavailable(
                "no user scheduler integration is available for this operating system".to_owned(),
            ))
        }
    }
}

impl TaskScheduler for OsTaskScheduler {
    fn backend(&self) -> SchedulerBackend {
        self.inner.backend()
    }

    fn render(&self, spec: &ScheduleSpec) -> Result<ScheduleDefinition, SchedulerError> {
        self.inner.render(spec)
    }

    fn status(&self) -> Result<ScheduleStatus, SchedulerError> {
        self.inner.status()
    }

    fn install(&self, spec: &ScheduleSpec) -> Result<ScheduleInstallOutcome, SchedulerError> {
        self.inner.install(spec)
    }

    fn remove(&self) -> Result<ScheduleRemoveOutcome, SchedulerError> {
        self.inner.remove()
    }
}

/// Resolve the `quickthorn-cli` executable path for scheduling from the current binary
/// (if already `quickthorn-cli`), a sibling binary in the same directory, or `PATH`.
pub fn resolve_cli_executable() -> Result<PathBuf, SchedulerError> {
    let exe_name = if cfg!(windows) {
        "quickthorn-cli.exe"
    } else {
        "quickthorn-cli"
    };
    if let Ok(current) = std::env::current_exe() {
        let is_cli = current
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|name| name.eq_ignore_ascii_case(exe_name));
        if is_cli {
            return Ok(current);
        }
        if let Some(dir) = current.parent() {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(SchedulerError::Unavailable(format!(
        "could not locate {exe_name} beside this executable or on PATH"
    )))
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|ch| ch.is_whitespace() || ch == '"') {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                backslashes = 0;
                out.push('"');
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

fn quote_systemd_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | '=' | ':'))
    {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        if matches!(ch, '\\' | '"') {
            out.push('\\');
            out.push(ch);
        } else if ch == '%' {
            out.push_str("%%");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
    out
}

fn quote_posix_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | '=' | ':'))
    {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn encode_utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}
