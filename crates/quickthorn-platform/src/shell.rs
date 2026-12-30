//! Captured shell execution. Terminal handoff is a separate port.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::Duration;

use thiserror::Error;

mod process;

#[cfg(not(any(unix, windows)))]
pub use process::prevent_stdio_inheritance;
#[cfg(unix)]
pub use process::{
    prevent_stdio_inheritance, spawn as spawn_background_process,
    ProcessGroup as BackgroundProcessGroup,
};
#[cfg(windows)]
pub use process::{
    prevent_stdio_inheritance, spawn_hidden as spawn_background_process,
    ProcessGroup as BackgroundProcessGroup,
};
pub mod resolve;

pub use resolve::{resolve_shell, ResolvedShell, ShellNotFound};

#[cfg(test)]
mod tests;

// Test watchdog for starting native shells on loaded development hosts.
#[cfg(test)]
const SHELL_TEST_TIMEOUT: Duration = Duration::from_secs(90);

/// Syntax used to interpret the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellGrammar {
    PowerShell,
    Cmd,
    Posix,
}

/// The pipe on which the shell wrote a chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputChunk {
    pub stream: OutputStream,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunExit {
    Exited(i32),
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEvent {
    Chunk(OutputChunk),
    Finished(RunExit),
}

#[derive(Debug, Error)]
#[error("{}. Check [tools] shell or QUICKTHORN_SHELL", self.diagnosis())]
pub struct ShellSpawnError {
    pub shell: PathBuf,
    pub cwd: PathBuf,
    #[source]
    pub reason: io::Error,
}

impl ShellSpawnError {
    /// The launch context and OS reason, for callers that display advice separately.
    pub fn diagnosis(&self) -> String {
        format!(
            "cannot start shell {:?} in {:?}: {}",
            self.shell, self.cwd, self.reason
        )
    }

    fn new(shell: &Path, cwd: &Path, reason: io::Error) -> Self {
        Self {
            shell: shell.into(),
            cwd: cwd.into(),
            reason,
        }
    }
}

/// Start a command in a captured, non-interactive shell.
pub trait ShellRunner: Send + Sync {
    fn spawn(
        &self,
        shell: &Path,
        grammar: ShellGrammar,
        line: &str,
        cwd: &Path,
    ) -> Result<RunHandle, ShellSpawnError>;

    fn spawn_with_env(
        &self,
        shell: &Path,
        grammar: ShellGrammar,
        line: &str,
        cwd: &Path,
        _env: &BTreeMap<String, String>,
    ) -> Result<RunHandle, ShellSpawnError> {
        self.spawn(shell, grammar, line, cwd)
    }
}

enum Control {
    Stop,
    PipeClosed,
}

type Event = io::Result<RunEvent>;

/// Receive output from a run. Within each pipe, chunks arrive in read order.
/// Finished arrives after all pipe output. Dropping this handle leaves the
/// process running. Use a separate stop handle while a reader is blocked.
#[derive(Debug)]
pub struct RunHandle {
    events: mpsc::Receiver<Event>,
    stop: RunStop,
}

impl RunHandle {
    pub fn recv(&self) -> Result<Event, mpsc::RecvError> {
        self.events.recv()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Event, mpsc::RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    pub fn stop_handle(&self) -> RunStop {
        self.stop.clone()
    }

    pub fn stop(&self) {
        self.stop.stop();
    }
}

/// An idempotent, nonblocking request to stop a run. Observe the result on
/// the run's event stream.
#[derive(Debug, Clone)]
pub struct RunStop(mpsc::Sender<Control>);

impl RunStop {
    pub fn stop(&self) {
        let _ = self.0.send(Control::Stop);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct OsShellRunner;

impl OsShellRunner {
    pub fn new() -> Self {
        Self
    }
}

impl ShellRunner for OsShellRunner {
    fn spawn(
        &self,
        shell: &Path,
        grammar: ShellGrammar,
        line: &str,
        cwd: &Path,
    ) -> Result<RunHandle, ShellSpawnError> {
        self.spawn_with_env(shell, grammar, line, cwd, &BTreeMap::new())
    }

    fn spawn_with_env(
        &self,
        shell: &Path,
        grammar: ShellGrammar,
        line: &str,
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<RunHandle, ShellSpawnError> {
        spawn_captured(shell, grammar, line, cwd, env)
            .map_err(|error| ShellSpawnError::new(shell, cwd, error))
    }
}

fn spawn_captured(
    shell: &Path,
    grammar: ShellGrammar,
    line: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
) -> io::Result<RunHandle> {
    let mut command = crate::host_env::host_command(shell);
    resolve::captured_invocation(grammar, line).apply(&mut command)?;
    if !env.is_empty() {
        command.envs(env);
    }
    command.current_dir(cwd);
    spawn_captured_command(command, Vec::new())
}

/// Spawn any pre-configured `Command` with captured stdout/stderr pipes,
/// OS job-object/process-group isolation for process-tree `Stop`, and
/// automatic deletion of `cleanup_paths` once the supervised child exits
/// (or immediately if spawning fails).
pub(crate) fn spawn_captured_command(
    mut command: Command,
    cleanup_paths: Vec<PathBuf>,
) -> io::Result<RunHandle> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Allocate the supervisor before the process so thread allocation failure
    // cannot leave an unsupervised child.
    let (begin, process) = mpsc::channel::<(Child, process::ProcessGroup)>();
    let (output, events) = mpsc::sync_channel(16);
    let (control, requests) = mpsc::channel();
    let reporter = output.clone();
    let supervisor_cleanup = cleanup_paths.clone();
    if let Err(error) = thread::Builder::new()
        .name("quickthorn-shell-wait".into())
        .spawn(move || {
            if let Ok((child, group)) = process.recv() {
                let result = supervise(child, group, requests).map(RunEvent::Finished);
                for path in supervisor_cleanup {
                    let _ = std::fs::remove_file(path);
                }
                let _ = reporter.send(result);
            }
        })
    {
        for path in cleanup_paths {
            let _ = std::fs::remove_file(path);
        }
        return Err(error);
    }

    let (mut child, group) = match process::spawn(&mut command) {
        Ok(pair) => pair,
        Err(error) => {
            for path in cleanup_paths {
                let _ = std::fs::remove_file(path);
            }
            return Err(error);
        }
    };
    if let Err(error) = start_readers(&mut child, output, &control) {
        let _ = group.stop();
        let _ = child.wait();
        for path in cleanup_paths {
            let _ = std::fs::remove_file(path);
        }
        return Err(error);
    }
    if let Err(mpsc::SendError((mut child, group))) = begin.send((child, group)) {
        let _ = group.stop();
        let _ = child.wait();
        for path in cleanup_paths {
            let _ = std::fs::remove_file(path);
        }
        return Err(io::Error::other("shell supervisor closed during startup"));
    }
    Ok(RunHandle {
        events,
        stop: RunStop(control),
    })
}

fn start_readers(
    child: &mut Child,
    output: mpsc::SyncSender<Event>,
    control: &mpsc::Sender<Control>,
) -> io::Result<()> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout pipe"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing stderr pipe"))?;
    read_pipe(
        stdout,
        OutputStream::Stdout,
        output.clone(),
        control.clone(),
    )?;
    read_pipe(stderr, OutputStream::Stderr, output, control.clone())
}

fn read_pipe(
    mut pipe: impl Read + Send + 'static,
    stream: OutputStream,
    output: mpsc::SyncSender<Event>,
    control: mpsc::Sender<Control>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("quickthorn-shell-pipe".into())
        .spawn(move || {
            let mut buffer = [0; 4096];
            loop {
                let event = match pipe.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(len) => Ok(RunEvent::Chunk(OutputChunk {
                        stream,
                        bytes: buffer[..len].to_vec(),
                    })),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        let _ = output.send(Err(error));
                        break;
                    }
                };
                if output.send(event).is_err() {
                    // Keep the command's pipe usable if its last observer goes away.
                    let _ = io::copy(&mut pipe, &mut io::sink());
                    break;
                }
            }
            let _ = control.send(Control::PipeClosed);
        })?;
    Ok(())
}

fn supervise(
    mut child: Child,
    group: process::ProcessGroup,
    requests: mpsc::Receiver<Control>,
) -> io::Result<RunExit> {
    let mut open_pipes = 2;
    let mut stopped = false;
    loop {
        // Until EOF we still need to be able to stop descendants holding a
        // pipe, even if the shell itself has exited. On POSIX, retaining the
        // unreaped leader also prevents reuse of its process group ID.
        let request = if open_pipes > 0 {
            requests
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } else if let Ok(queued) = requests.try_recv() {
            // Honor a pending Stop before try_wait reaps the group leader.
            Ok(queued)
        } else {
            if let Some(status) = child.try_wait()? {
                return Ok(if stopped {
                    RunExit::Stopped
                } else {
                    RunExit::Exited(exit_code(status))
                });
            }
            requests.recv_timeout(Duration::from_millis(20))
        };
        match request {
            Ok(Control::Stop) if !stopped => {
                group.stop()?;
                stopped = true;
            }
            Ok(Control::PipeClosed) => open_pipes -= 1,
            Ok(Control::Stop) | Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let status = child.wait()?;
                return Ok(if stopped {
                    RunExit::Stopped
                } else {
                    RunExit::Exited(exit_code(status))
                });
            }
        }
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

/// One reply to a scripted spawn. A pending run ends when stopped.
#[derive(Debug)]
pub enum FakeShellRun {
    Output {
        chunks: Vec<OutputChunk>,
        exit_code: i32,
    },
    Pending {
        chunks: Vec<OutputChunk>,
    },
    SpawnFailure(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellRequest {
    pub shell: PathBuf,
    pub line: String,
    pub cwd: PathBuf,
}

#[derive(Debug, Default)]
pub struct FakeShellRunner(Mutex<FakeState>);

#[derive(Debug, Default)]
struct FakeState {
    runs: VecDeque<FakeShellRun>,
    requests: Vec<ShellRequest>,
    request_envs: Vec<BTreeMap<String, String>>,
}

impl FakeShellRunner {
    pub fn new(runs: impl IntoIterator<Item = FakeShellRun>) -> Self {
        Self(Mutex::new(FakeState {
            runs: runs.into_iter().collect(),
            requests: Vec::new(),
            request_envs: Vec::new(),
        }))
    }

    pub fn requests(&self) -> Vec<ShellRequest> {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .requests
            .clone()
    }

    pub fn request_envs(&self) -> Vec<BTreeMap<String, String>> {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .request_envs
            .clone()
    }
}

impl ShellRunner for FakeShellRunner {
    fn spawn(
        &self,
        shell: &Path,
        grammar: ShellGrammar,
        line: &str,
        cwd: &Path,
    ) -> Result<RunHandle, ShellSpawnError> {
        self.spawn_with_env(shell, grammar, line, cwd, &BTreeMap::new())
    }

    fn spawn_with_env(
        &self,
        shell: &Path,
        _grammar: ShellGrammar,
        line: &str,
        cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<RunHandle, ShellSpawnError> {
        let script = {
            let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
            state.requests.push(ShellRequest {
                shell: shell.into(),
                line: line.into(),
                cwd: cwd.into(),
            });
            state.request_envs.push(env.clone());
            state.runs.pop_front()
        };
        let error = |reason| ShellSpawnError::new(shell, cwd, reason);
        let script = script.ok_or_else(|| error(io::Error::other("no scripted shell run")))?;
        fake_run_handle(script).map_err(error)
    }
}

pub(crate) fn fake_run_handle(script: FakeShellRun) -> io::Result<RunHandle> {
    let (chunks, exit) = match script {
        FakeShellRun::Output { chunks, exit_code } => (chunks, Some(RunExit::Exited(exit_code))),
        FakeShellRun::Pending { chunks } => (chunks, None),
        FakeShellRun::SpawnFailure(reason) => return Err(io::Error::other(reason)),
    };
    let (output, events) = mpsc::channel();
    let (control, requests) = mpsc::channel();
    for chunk in chunks {
        let _ = output.send(Ok(RunEvent::Chunk(chunk)));
    }
    if let Some(exit) = exit {
        let _ = output.send(Ok(RunEvent::Finished(exit)));
    } else {
        thread::Builder::new()
            .name("quickthorn-fake-shell".into())
            .spawn(move || {
                if matches!(requests.recv(), Ok(Control::Stop)) {
                    let _ = output.send(Ok(RunEvent::Finished(RunExit::Stopped)));
                }
            })?;
    }
    Ok(RunHandle {
        events,
        stop: RunStop(control),
    })
}
