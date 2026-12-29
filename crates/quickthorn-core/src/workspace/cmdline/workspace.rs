use std::collections::VecDeque;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quickthorn_api::{
    CmdlineDockState, CmdlineInsertProblem, CmdlineInsertSource, CmdlineLineMode,
    CmdlineOutputLine, CmdlineOutputStream, CmdlineOutputWindow, CmdlineRunId, CmdlineRunState,
    CmdlineRunSummary, CmdlineRunsSnapshot, CmdlineShellGrammar, CmdlineShellState,
    CmdlineSubmitOutcome, CmdlineTerminalOutcome, PaneRoute, PaneSide, MAX_CMDLINE_OUTPUT_LINES,
    MAX_CMDLINE_RUNS,
};
use quickthorn_platform::shell::{
    self, OsShellRunner, OutputChunk, OutputStream, ResolvedShell, RunEvent, RunExit, RunHandle,
    RunStop, ShellGrammar, ShellRunner,
};
use quickthorn_platform::terminal::{TerminalCommand, TerminalLaunchOutcome};
use quickthorn_vfs::{FileType, TargetKind, VPath, VfsError, VfsName};

use super::classify::{self, LineKind, Navigation};
use super::history::History;
use super::output::OutputBuffer;
use super::quote::{self, InsertError, InsertSource};
use crate::workspace::{TaggedEvent, Workspace};
use crate::{Clock, CoreError, Result, SettingsStore};

const UPDATE_INTERVAL: Duration = Duration::from_millis(100);
const MAX_BATCH: usize = 16;
type ShellResolution = std::result::Result<ResolvedShell, shell::ShellNotFound>;

pub(in crate::workspace) struct CmdlineRuns {
    runs: VecDeque<Arc<Run>>,
    next_id: u64,
    runner: Arc<dyn ShellRunner>,
    shell: Mutex<(Option<String>, ShellResolution)>,
    pub(super) history: Arc<History>,
}

struct Run {
    origin: VPath,
    data: Mutex<RunData>,
}

struct RunData {
    summary: CmdlineRunSummary,
    output: OutputBuffer,
    stopper: Option<RunStop>,
    stop_requested: bool,
    refresh_pending: bool,
}

impl Run {
    fn data(&self) -> MutexGuard<'_, RunData> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl CmdlineRuns {
    pub(in crate::workspace) fn new(store: Option<&SettingsStore>) -> Self {
        let mut runs = Self {
            runs: VecDeque::new(),
            next_id: 1,
            runner: Arc::new(OsShellRunner::new()),
            shell: Mutex::new((None, shell::resolve_shell(None))),
            history: Arc::new(History::default()),
        };
        if let Some(store) = store {
            runs.attach_history(store);
        }
        runs
    }

    pub(in crate::workspace) fn attach_history(&mut self, store: &SettingsStore) {
        self.history = Arc::new(History::open(
            store.path().with_file_name("cmdline_history.json"),
        ));
    }

    pub(in crate::workspace) fn configure_shell(&self, setting: Option<&str>) {
        let setting = setting.filter(|setting| !setting.is_empty());
        let mut shell = self.shell.lock().unwrap_or_else(PoisonError::into_inner);
        if shell.0.as_deref() != setting {
            *shell = (
                setting.map(str::to_owned),
                shell::resolve_shell(setting.map(Path::new)),
            );
        }
    }

    pub(super) fn grammar(&self) -> ShellGrammar {
        self.shell().map_or_else(
            |error| {
                error.program.as_deref().map_or(
                    if cfg!(windows) {
                        ShellGrammar::PowerShell
                    } else {
                        ShellGrammar::Posix
                    },
                    |path| shell::resolve::detect_grammar(path, cfg!(windows)),
                )
            },
            |shell| shell.grammar,
        )
    }

    fn shell(&self) -> ShellResolution {
        self.shell
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .1
            .clone()
    }

    fn get(&self, id: CmdlineRunId) -> Result<&Run> {
        self.runs
            .iter()
            .find(|run| run.data().summary.run == id)
            .map(Arc::as_ref)
            .ok_or(CoreError::CmdlineRunNotFound { run: id })
    }

    fn evict_if_needed(&mut self) -> Result<Option<Arc<Run>>> {
        if self.runs.len() == MAX_CMDLINE_RUNS {
            let finished = self
                .runs
                .iter()
                .rposition(|run| run.data().summary.state != CmdlineRunState::Running)
                .ok_or(CoreError::CmdlineTooManyRuns)?;
            return Ok(self.runs.remove(finished));
        }
        Ok(None)
    }
}

impl Workspace {
    /// Replace the captured shell process port.
    pub fn set_shell_runner(&mut self, runner: Arc<dyn ShellRunner>) {
        self.cmdline.runner = runner;
    }

    pub(crate) fn submit_cmdline(
        &mut self,
        pane: PaneSide,
        line: String,
        confirmed: bool,
    ) -> Result<CmdlineSubmitOutcome> {
        self.submit_cmdline_inner(pane, line, confirmed, None)
    }

    /// Submit through the dock and subscribe to the shell's original output bytes.
    ///
    /// The bounded stream applies backpressure to this run's pump. Consume it
    /// until it closes, then read the final run state. The dock's display
    /// window remains bounded independently.
    pub fn submit_cmdline_with_output(
        &mut self,
        pane: PaneSide,
        line: String,
        confirmed: bool,
    ) -> Result<(CmdlineSubmitOutcome, Receiver<OutputChunk>)> {
        let (sender, receiver) = mpsc::sync_channel(MAX_BATCH);
        let outcome = self.submit_cmdline_inner(pane, line, confirmed, Some(sender))?;
        Ok((outcome, receiver))
    }

    fn submit_cmdline_inner(
        &mut self,
        pane: PaneSide,
        line: String,
        confirmed: bool,
        output: Option<SyncSender<OutputChunk>>,
    ) -> Result<CmdlineSubmitOutcome> {
        match classify::classify(&line, self.cmdline.grammar()) {
            LineKind::Empty => Ok(CmdlineSubmitOutcome::Empty),
            LineKind::Palette(query) => Ok(CmdlineSubmitOutcome::PaletteHandoff {
                query: query.to_owned(),
            }),
            LineKind::Navigate(target) => self.navigate_cmdline(pane, target),
            LineKind::Shell => self.start_cmdline(pane, line, confirmed, output),
        }
    }

    fn navigate_cmdline(
        &mut self,
        pane: PaneSide,
        target: Navigation,
    ) -> Result<CmdlineSubmitOutcome> {
        let tab = self.column(pane).active();
        let folder = tab.file()?.path().clone();
        match target {
            Navigation::Back => {
                if let Some(route) = tab.peek_history_back() {
                    let PaneRoute::File { path, .. } = route else {
                        return Err(CoreError::CmdlineNotFound { target: "-".into() });
                    };
                    let path = VPath::parse(path.as_str())?;
                    self.validate_cmdline_folder(&path, &path.display())?;
                    self.history_back_on(pane)
                        .map_err(|error| nav_error(error, "-"))?;
                }
            }
            Navigation::Drive(letter) => {
                let name = letter.to_ascii_uppercase().to_string();
                let path = VPath::from_segments(vec![VfsName::from(name.as_str())]);
                self.navigate_cmdline_folder(pane, &folder, path, &format!("{letter}:"))?;
            }
            Navigation::Path(text) => {
                if text.is_empty() {
                    return Err(CoreError::CmdlineNotFound { target: text });
                }
                let path = self.cmdline_target(&folder, &text);
                self.navigate_cmdline_folder(pane, &folder, path, &text)?;
            }
        }

        let path = self.column(pane).active().file()?.path().display().into();
        Ok(CmdlineSubmitOutcome::Navigated { path })
    }

    fn navigate_cmdline_folder(
        &mut self,
        pane: PaneSide,
        folder: &VPath,
        target: VPath,
        label: &str,
    ) -> Result<()> {
        if folder != &target {
            self.validate_cmdline_folder(&target, label)?;
            self.navigate(pane, target)
                .map_err(|error| nav_error(error, label))?;
        }
        Ok(())
    }

    fn validate_cmdline_folder(&self, path: &VPath, label: &str) -> Result<()> {
        let metadata = self
            .vfs_provider()
            .metadata(path)
            .map_err(|error| nav_error(error.into(), label))?;
        match metadata.file_type {
            FileType::Dir
            | FileType::Symlink {
                target: Some(TargetKind::Dir),
            } => Ok(()),
            _ => Err(CoreError::CmdlineNotFound {
                target: label.into(),
            }),
        }
    }

    fn cmdline_target(&self, folder: &VPath, text: &str) -> VPath {
        let windows_local = cfg!(windows) && self.vfs_provider().to_os_path(folder).is_ok();
        let text = if windows_local {
            text.replace('\\', "/")
        } else {
            text.to_owned()
        };
        let mut parts = text.split('/');
        let mut path = folder.clone();
        if text.starts_with('/') {
            path = VPath::root();
        } else if windows_local {
            if let Some([drive, b':']) = parts.clone().next().map(str::as_bytes) {
                if drive.is_ascii_alphabetic() && text.as_bytes().get(2) == Some(&b'/') {
                    parts.next();
                    path = VPath::from_segments(vec![VfsName::from(
                        char::from(drive.to_ascii_uppercase()).to_string().as_str(),
                    )]);
                }
            }
        }
        for part in parts {
            match part {
                "" | "." => (),
                ".." => {
                    if let Some(parent) = self.parent_target(&path) {
                        path = parent;
                    }
                }
                name => path.push(VfsName::from(name)),
            }
        }
        path
    }

    fn shell_cwd(&self, folder: &VPath) -> Result<PathBuf> {
        self.vfs_provider()
            .to_os_path(folder)
            .map_err(|error| match error {
                VfsError::Unsupported { .. } => CoreError::CmdlineNoLocalFolder {
                    path: folder.display(),
                },
                other => other.into(),
            })
    }

    fn check_shell_line(&self, line: &str, confirmed: bool) -> Result<()> {
        if !confirmed {
            if let Some(pattern) = classify::destructive_pattern(line, self.cmdline.grammar()) {
                return Err(CoreError::CmdlineConfirmation { pattern });
            }
        }
        Ok(())
    }

    fn start_cmdline(
        &mut self,
        pane: PaneSide,
        line: String,
        confirmed: bool,
        output: Option<SyncSender<OutputChunk>>,
    ) -> Result<CmdlineSubmitOutcome> {
        let tab = self.column(pane).active();
        let file = tab.file()?;
        let origin = file.path().clone();
        let refresh = file.session().rescan_request();
        let tab = tab.id();
        let cwd = self.shell_cwd(&origin)?;
        self.check_shell_line(&line, confirmed)?;
        let shell = self.cmdline.shell()?;
        let managed_session = self
            .start_managed_auto_env(&cwd, "quickthorn-cmdline")?
            .map(|(store, session)| ManagedAutoEnvGuard { store, session });
        if let Some(evicted) = self.cmdline.evict_if_needed()? {
            self.cmdline_refresh(&evicted);
        }
        let id = CmdlineRunId::new(self.cmdline.next_id);
        self.cmdline.next_id += 1;
        let summary = CmdlineRunSummary {
            run: id,
            generation: 1,
            pane,
            tab,
            line: line.clone(),
            cwd: origin.display().into(),
            started_at_unix_ms: unix_ms(),
            state: CmdlineRunState::Running,
            output_lines: 0,
        };
        let record = Arc::new(Run {
            origin,
            data: Mutex::new(RunData {
                summary: summary.clone(),
                output: OutputBuffer::default(),
                stopper: None,
                stop_requested: false,
                refresh_pending: false,
            }),
        });
        let sender = self.bus.global_sender();
        self.cmdline.runs.push_front(record.clone());
        notify(&sender, &summary);
        let pump = Pump {
            run: Arc::downgrade(&record),
            sender: sender.clone(),
            clock: self.clock.clone(),
            history: self.cmdline.history.clone(),
            output,
            managed_session,
        };
        let runner = self.cmdline.runner.clone();
        if let Err(error) = thread::Builder::new()
            .name("quickthorn-cmdline-run".into())
            .spawn(move || {
                pump.run(runner.as_ref(), shell, &cwd, &summary, refresh);
            })
        {
            finish(&record, &sender, shell_failed(error), false);
        }
        Ok(CmdlineSubmitOutcome::RunStarted { run: id })
    }

    /// Register a shell-free captured external process (`user_command.run` with
    /// `run_mode = "capture"`) directly in the workspace's Command Dock run
    /// manager (`CmdlineRuns`) so Desktop, TUI, and CLI share one bounded output
    /// drawer with Stop, exit status, and active-pane refresh on exit.
    pub(crate) fn start_external_capture(
        &mut self,
        pane: PaneSide,
        label: String,
        cwd_display: String,
        handle: RunHandle,
    ) -> Result<CmdlineRunId> {
        let tab_ref = self.column(pane).active();
        let file = tab_ref.file()?;
        let origin = file.path().clone();
        let refresh = file.session().rescan_request();
        let tab = tab_ref.id();
        if let Some(evicted) = self.cmdline.evict_if_needed()? {
            self.cmdline_refresh(&evicted);
        }
        let id = CmdlineRunId::new(self.cmdline.next_id);
        self.cmdline.next_id += 1;
        let summary = CmdlineRunSummary {
            run: id,
            generation: 1,
            pane,
            tab,
            line: label,
            cwd: cwd_display.into(),
            started_at_unix_ms: unix_ms(),
            state: CmdlineRunState::Running,
            output_lines: 0,
        };
        let record = Arc::new(Run {
            origin,
            data: Mutex::new(RunData {
                summary: summary.clone(),
                output: OutputBuffer::default(),
                stopper: None,
                stop_requested: false,
                refresh_pending: false,
            }),
        });
        let sender = self.bus.global_sender();
        self.cmdline.runs.push_front(record.clone());
        notify(&sender, &summary);
        let pump = Pump {
            run: Arc::downgrade(&record),
            sender: sender.clone(),
            clock: self.clock.clone(),
            history: self.cmdline.history.clone(),
            output: None,
            managed_session: None,
        };
        if let Err(error) = thread::Builder::new()
            .name("quickthorn-user-cmd-run".into())
            .spawn(move || {
                let state = pump.drain(handle);
                if let Some(run) = pump.run.upgrade() {
                    finish(&run, &pump.sender, state, !refresh());
                }
            })
        {
            finish(&record, &sender, shell_failed(error), false);
        }
        Ok(id)
    }

    /// Hand off a pre-formatted command line to the user's configured external
    /// terminal (`user_command.run` with `run_mode = "terminal"`).
    pub(crate) fn launch_external_terminal_command(
        &self,
        cwd: &Path,
        program: &str,
        args: &[std::ffi::OsString],
    ) -> Result<()> {
        let shell = self.cmdline.shell()?;
        let line = crate::user_commands::format_terminal_command_line(program, args, shell.grammar)
            .map_err(|err| CoreError::InvalidArguments {
                id: "user_command.run".to_owned(),
                message: err.to_string(),
            })?;
        let terminal_program = self.external_terminal_program()?;
        let command = TerminalCommand { shell, line };
        let _ = self
            .terminal_launcher()
            .launch_with_command(&terminal_program, cwd, &command)
            .map_err(crate::workspace::terminal::map_terminal_launch)?;
        Ok(())
    }

    pub(crate) fn terminal_cmdline(
        &self,
        pane: PaneSide,
        line: String,
        confirmed: bool,
    ) -> Result<CmdlineTerminalOutcome> {
        if !matches!(
            classify::classify(&line, self.cmdline.grammar()),
            LineKind::Shell
        ) {
            return Err(CoreError::InvalidArguments {
                id: "cmdline.run_in_terminal".into(),
                message: "Enter a shell command to run in the terminal".into(),
            });
        }
        let origin = self.column(pane).active().file()?.path();
        let cwd = self.shell_cwd(origin)?;
        self.check_shell_line(&line, confirmed)?;
        let shell = self.cmdline.shell()?;
        let program = self.external_terminal_program()?;
        let command = TerminalCommand { shell, line };
        let result = if let Some((store, session)) =
            self.start_managed_auto_env(&cwd, "quickthorn-terminal")?
        {
            let outcome = self
                .terminal_launcher()
                .launch_with_command_and_env(&program, &cwd, &command, &session.env)
                .map_err(crate::workspace::terminal::map_terminal_launch);
            if outcome.is_err() {
                let _ = store.command(
                    quickthorn_api::ManagedFolderCommand::Close {
                        session: session.session,
                    },
                    false,
                );
            }
            outcome?
        } else {
            self.terminal_launcher()
                .launch_with_command(&program, &cwd, &command)
                .map_err(crate::workspace::terminal::map_terminal_launch)?
        };
        Ok(match result {
            TerminalLaunchOutcome::CommandPassed => {
                self.cmdline
                    .history
                    .record(&command.line, origin.display().into(), unix_ms());
                CmdlineTerminalOutcome::CommandPassed
            }
            TerminalLaunchOutcome::OpenedWithoutCommand => {
                CmdlineTerminalOutcome::OpenedWithoutCommand
            }
        })
    }

    pub(crate) fn stop_cmdline(&self, run: CmdlineRunId) -> Result<()> {
        let mut data = self.cmdline.get(run)?.data();
        if data.summary.state == CmdlineRunState::Running && !data.stop_requested {
            data.stop_requested = true;
            if let Some(stopper) = &data.stopper {
                stopper.stop();
            }
        }
        Ok(())
    }

    pub(crate) fn poll_cmdline_refresh(&self) {
        for run in &self.cmdline.runs {
            self.cmdline_refresh(run);
        }
    }

    fn cmdline_refresh(&self, run: &Run) {
        let tab = {
            let mut data = run.data();
            if !std::mem::take(&mut data.refresh_pending) {
                return;
            }
            data.summary.tab
        };
        if let Some(file) = self.find_tab(tab).and_then(|tab| tab.file().ok()) {
            if file.path() == &run.origin {
                file.session().request_rescan();
            }
        }
    }

    pub(crate) fn cmdline_runs(&self) -> CmdlineRunsSnapshot {
        CmdlineRunsSnapshot {
            runs: self
                .cmdline
                .runs
                .iter()
                .map(|run| run.data().summary.clone())
                .collect(),
        }
    }

    pub(crate) fn cmdline_output(
        &self,
        run: CmdlineRunId,
        offset: u64,
        limit: u32,
    ) -> Result<CmdlineOutputWindow> {
        let data = self.cmdline.get(run)?.data();
        let output = &data.output;
        let first = output.first_retained();
        let total = output.len();
        let offset = offset.clamp(first, first + total as u64);
        Ok(CmdlineOutputWindow {
            run,
            generation: data.summary.generation,
            offset,
            first_retained_offset: first,
            completed_until: output.completed_until(),
            total: total as u32,
            dropped_earlier: output.dropped_earlier(),
            lines: output
                .window(
                    (offset - first) as usize,
                    limit.min(MAX_CMDLINE_OUTPUT_LINES) as usize,
                )
                .into_iter()
                .map(|line| CmdlineOutputLine {
                    stream: match line.stream {
                        OutputStream::Stdout => CmdlineOutputStream::Stdout,
                        OutputStream::Stderr => CmdlineOutputStream::Stderr,
                    },
                    text: line.text,
                })
                .collect(),
        })
    }

    pub(crate) fn cmdline_dock_state(
        &self,
        pane: PaneSide,
        line: Option<&str>,
    ) -> Result<CmdlineDockState> {
        let tab = self.column(pane).active();
        let path = tab.file()?.path();
        let shell = match self.cmdline.shell() {
            Ok(shell) => CmdlineShellState::Resolved {
                program: shell.program.display().to_string(),
                grammar: match shell.grammar {
                    ShellGrammar::Cmd => CmdlineShellGrammar::Cmd,
                    ShellGrammar::PowerShell => CmdlineShellGrammar::PowerShell,
                    ShellGrammar::Posix => CmdlineShellGrammar::Posix,
                },
            },
            Err(error) => CmdlineShellState::Unavailable {
                error: CoreError::from(error).into(),
            },
        };
        let current_run = self.cmdline.runs.iter().find_map(|run| {
            let data = run.data();
            (data.summary.tab == tab.id()).then(|| data.summary.clone())
        });
        Ok(CmdlineDockState {
            tab: tab.id(),
            folder_display: path.display(),
            is_local: self.shell_cwd(path).is_ok(),
            shell,
            mode: line.map(
                |line| match classify::classify(line, self.cmdline.grammar()) {
                    LineKind::Empty => CmdlineLineMode::Empty,
                    LineKind::Palette(_) => CmdlineLineMode::Palette,
                    LineKind::Navigate(_) => CmdlineLineMode::Navigate,
                    LineKind::Shell => CmdlineLineMode::Shell,
                },
            ),
            current_run,
        })
    }

    pub(crate) fn cmdline_insert_text(
        &self,
        pane: PaneSide,
        source: CmdlineInsertSource,
    ) -> Result<String> {
        let file = self.column(pane).active().file()?;
        let row = file.cursor_row_within_epoch();
        let name = if file.on_parent() {
            Some("..")
        } else {
            row.as_ref().map(|row| row.name.as_str())
        };
        let grammar = self.cmdline.shell()?.grammar;
        let mut path = file.path().clone();
        let local = match (source, name) {
            (CmdlineInsertSource::Path, Some(name)) if name != ".." => {
                path.push(VfsName::from(name));
                Some(self.shell_cwd(&path)?)
            }
            (CmdlineInsertSource::Directory, name) if name != Some("..") => {
                Some(self.shell_cwd(&path)?)
            }
            _ => None,
        };
        let input = match source {
            CmdlineInsertSource::Name => InsertSource::Name(name),
            CmdlineInsertSource::Path => InsertSource::Path {
                name,
                local_path: local.as_deref(),
            },
            CmdlineInsertSource::Directory => InsertSource::Directory {
                cursor_name: name,
                local_path: local.as_deref(),
            },
        };
        quote::insert_text(grammar, input).map_err(|error| CoreError::CmdlineInsert {
            cause: match error {
                InsertError::NoCursor => CmdlineInsertProblem::NoCursor,
                InsertError::ParentRow => CmdlineInsertProblem::ParentRow,
                InsertError::NonUnicodePath | InsertError::NoLocalPath => {
                    CmdlineInsertProblem::NonUnicodePath
                }
                InsertError::CmdLineBreak => CmdlineInsertProblem::CmdLineBreak,
            },
            reason: error.to_string(),
        })
    }
}

fn nav_error(error: CoreError, label: &str) -> CoreError {
    match error {
        CoreError::Vfs(VfsError::NotFound { .. } | VfsError::NoMount { .. }) => {
            CoreError::CmdlineNotFound {
                target: label.into(),
            }
        }
        other => other,
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

fn shell_failed(error: impl std::fmt::Display) -> CmdlineRunState {
    CmdlineRunState::FailedToStart {
        error: CoreError::CmdlineShellFailed {
            reason: error.to_string(),
        }
        .into(),
    }
}

struct ManagedAutoEnvGuard {
    store: crate::managed::ManagedStore,
    session: quickthorn_api::ManagedSessionEnv,
}

impl Drop for ManagedAutoEnvGuard {
    fn drop(&mut self) {
        let _ = self.store.command(
            quickthorn_api::ManagedFolderCommand::Close {
                session: self.session.session.clone(),
            },
            false,
        );
    }
}

struct Pump {
    run: Weak<Run>,
    sender: Sender<TaggedEvent>,
    clock: Arc<dyn Clock>,
    history: Arc<History>,
    output: Option<SyncSender<OutputChunk>>,
    managed_session: Option<ManagedAutoEnvGuard>,
}

impl Pump {
    fn run(
        self,
        runner: &dyn ShellRunner,
        shell: ResolvedShell,
        cwd: &Path,
        summary: &CmdlineRunSummary,
        refresh: impl FnOnce() -> bool,
    ) {
        let ticket = self.history.record(
            &summary.line,
            summary.cwd.clone(),
            summary.started_at_unix_ms,
        );
        if self.run.strong_count() == 0 {
            return;
        }
        let spawned_handle = match self.managed_session.as_ref() {
            Some(guard) => runner.spawn_with_env(
                &shell.program,
                shell.grammar,
                &summary.line,
                cwd,
                &guard.session.env,
            ),
            None => runner.spawn(&shell.program, shell.grammar, &summary.line, cwd),
        };
        let (state, spawned) = match spawned_handle {
            Ok(handle) => (self.drain(handle), true),
            Err(error) if error.reason.kind() == ErrorKind::NotFound => (
                CmdlineRunState::FailedToStart {
                    error: CoreError::CmdlineShellNotFound(shell::ShellNotFound {
                        program: Some(shell.program),
                    })
                    .into(),
                },
                false,
            ),
            Err(error) => (shell_failed(error.diagnosis()), false),
        };
        if let CmdlineRunState::Exited { code } = state {
            if let Some(ticket) = ticket {
                self.history.finish(ticket, code);
            }
        }
        if let Some(run) = self.run.upgrade() {
            finish(&run, &self.sender, state, spawned && !refresh());
        }
    }

    fn drain(&self, handle: RunHandle) -> CmdlineRunState {
        if let Some(run) = self.run.upgrade() {
            let mut data = run.data();
            let stopper = handle.stop_handle();
            if data.stop_requested {
                stopper.stop();
            }
            data.stopper = Some(stopper);
        }
        let mut last_update: Option<Instant> = None;
        let mut dirty = false;
        let mut runner_error = None;
        let mut chunks = Vec::with_capacity(MAX_BATCH);
        let mut output = self.output.as_ref();
        loop {
            let mut event = handle.recv_timeout(UPDATE_INTERVAL);
            let finished = loop {
                match event {
                    Ok(Ok(RunEvent::Chunk(chunk))) => {
                        chunks.push(chunk);
                        if chunks.len() == MAX_BATCH {
                            break None;
                        }
                        event = handle.recv_timeout(Duration::ZERO);
                    }
                    Ok(Ok(RunEvent::Finished(RunExit::Exited(code)))) => {
                        break Some(CmdlineRunState::Exited { code })
                    }
                    Ok(Ok(RunEvent::Finished(RunExit::Stopped))) => {
                        break Some(CmdlineRunState::Stopped)
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        break Some(shell_failed(
                            runner_error
                                .as_deref()
                                .unwrap_or("shell supervisor disconnected"),
                        ))
                    }
                    // A pipe error can precede a valid process exit.
                    Ok(Err(error)) => {
                        runner_error = Some(error.to_string());
                        break None;
                    }
                    Err(RecvTimeoutError::Timeout) => break None,
                }
            };
            let Some(run) = self.run.upgrade() else {
                return CmdlineRunState::Stopped;
            };
            // Forward bytes before updating the display buffer. A slow reader
            // can hold up the pump, so send outside the run-state lock.
            if let Some(sender) = output {
                for chunk in &chunks {
                    if sender.send(chunk.clone()).is_err() {
                        output = None;
                        break;
                    }
                }
            }
            let mut data = run.data();
            dirty |= !chunks.is_empty();
            for chunk in chunks.drain(..) {
                data.output.push(chunk);
            }
            if let Some(state) = finished {
                return state;
            }
            let now = self.clock.now();
            if dirty && last_update.is_none_or(|last| now.duration_since(last) >= UPDATE_INTERVAL) {
                dirty = false;
                last_update = Some(now);
                advance(&self.sender, &mut data);
            }
        }
    }
}

fn finish(run: &Run, sender: &Sender<TaggedEvent>, state: CmdlineRunState, refresh: bool) {
    let mut data = run.data();
    data.output.finish();
    data.summary.state = state;
    data.stopper = None;
    data.refresh_pending = refresh;
    advance(sender, &mut data);
}

fn advance(sender: &Sender<TaggedEvent>, data: &mut RunData) {
    data.summary.generation += 1;
    data.summary.output_lines = data.output.len() as u32;
    notify(sender, &data.summary);
}

fn notify(sender: &Sender<TaggedEvent>, summary: &CmdlineRunSummary) {
    let _ = sender.send(TaggedEvent::CmdlineRunUpdated {
        run: summary.run,
        generation: summary.generation,
    });
}
