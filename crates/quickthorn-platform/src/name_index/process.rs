//! Shared plumbing for the two NUL-delimited command line indexers.

use super::{IndexError, QueryEnd, BATCH_SIZE, CANDIDATE_LIMIT};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(10);
const PIPE_CHUNK: usize = 16 * 1024;
const MAX_RECORD: usize = 64 * 1024;

#[cfg(any(target_os = "linux", target_os = "macos"))]
static NOT_CANCELLED: AtomicBool = AtomicBool::new(false);

pub(super) struct PipedChild {
    child: Child,
    stdout: Receiver<io::Result<Vec<u8>>>,
    stderr: Receiver<io::Result<Vec<u8>>>,
    reaped: Option<ExitStatus>,
}

impl PipedChild {
    pub(super) fn spawn(command: &mut Command) -> io::Result<Self> {
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (out_tx, stdout) = mpsc::sync_channel(1);
        let (err_tx, stderr) = mpsc::sync_channel(1);
        let mut process = Self {
            child,
            stdout,
            stderr,
            reaped: None,
        };
        if let Some(mut out) = process.child.stdout.take() {
            thread::Builder::new().spawn(move || {
                let mut chunk = [0; PIPE_CHUNK];
                loop {
                    match out.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(len) => {
                            if out_tx.send(Ok(chunk[..len].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                        Err(err) => {
                            let _ = out_tx.send(Err(err));
                            break;
                        }
                    }
                }
            })?;
        }
        if let Some(mut err) = process.child.stderr.take() {
            thread::Builder::new().spawn(move || {
                let mut prefix = Vec::new();
                let result = (&mut err)
                    .take(PIPE_CHUNK as u64)
                    .read_to_end(&mut prefix)
                    .and_then(|_| io::copy(&mut err, &mut io::sink()));
                let _ = err_tx.send(result.map(|_| prefix));
            })?;
        }
        Ok(process)
    }

    fn stop(&mut self) -> io::Result<()> {
        if self.reaped.is_none() {
            // The child may already have exited; either way collect its status.
            let _ = self.child.kill();
            self.reaped = Some(self.child.wait()?);
        }
        Ok(())
    }

    fn exit(
        &mut self,
        deadline: Option<Instant>,
        cancel: &AtomicBool,
    ) -> Result<ExitStatus, IndexError> {
        loop {
            check_running(deadline, cancel)?;
            if let Some(status) = self.child.try_wait()? {
                self.reaped = Some(status);
                return Ok(status);
            }
            thread::sleep(wait_time(deadline));
        }
    }

    #[cfg(test)]
    pub(super) fn reaped_status(&self) -> Option<ExitStatus> {
        self.reaped
    }
}

impl Drop for PipedChild {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn check_running(deadline: Option<Instant>, cancel: &AtomicBool) -> Result<(), IndexError> {
    if cancel.load(Ordering::Acquire) {
        return Err(IndexError::Cancelled);
    }
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        return Err(IndexError::Timeout);
    }
    Ok(())
}

fn wait_time(deadline: Option<Instant>) -> Duration {
    deadline.map_or(POLL, |deadline| {
        POLL.min(deadline.saturating_duration_since(Instant::now()))
    })
}

fn receive(
    receiver: &Receiver<io::Result<Vec<u8>>>,
    deadline: Option<Instant>,
    cancel: &AtomicBool,
) -> Result<Option<Vec<u8>>, IndexError> {
    loop {
        check_running(deadline, cancel)?;
        match receiver.recv_timeout(wait_time(deadline)) {
            Ok(chunk) => return Ok(Some(chunk?)),
            Err(RecvTimeoutError::Disconnected) => return Ok(None),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

pub(super) struct CandidateStream<'a> {
    root: &'a Path,
    limit: usize,
    sink: &'a mut dyn FnMut(Vec<PathBuf>),
    cancel: &'a AtomicBool,
    record: Vec<u8>,
    batch: Vec<PathBuf>,
    seen: usize,
    delivered: bool,
}

impl<'a> CandidateStream<'a> {
    pub(super) fn new(
        root: &'a Path,
        limit: usize,
        sink: &'a mut dyn FnMut(Vec<PathBuf>),
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            root,
            limit: limit.min(CANDIDATE_LIMIT),
            sink,
            cancel,
            record: Vec::new(),
            batch: Vec::new(),
            seen: 0,
            delivered: false,
        }
    }

    pub(super) fn push(&mut self, mut chunk: &[u8]) -> Result<Option<QueryEnd>, IndexError> {
        while let Some(end) = chunk.iter().position(|byte| *byte == 0) {
            if self.cancel.load(Ordering::Acquire) {
                return Ok(Some(QueryEnd::Cancelled));
            }
            self.extend_record(&chunk[..end])?;
            let path = unix_path(std::mem::take(&mut self.record))?;
            if path.starts_with(self.root) {
                if self.seen == self.limit {
                    self.flush();
                    return Ok(Some(QueryEnd::LimitReached));
                }
                self.seen += 1;
                self.batch.push(path);
                if self.batch.len() == BATCH_SIZE {
                    self.flush();
                }
            }
            chunk = &chunk[end + 1..];
        }
        self.extend_record(chunk)?;
        self.flush();
        Ok(self
            .cancel
            .load(Ordering::Acquire)
            .then_some(QueryEnd::Cancelled))
    }

    fn extend_record(&mut self, bytes: &[u8]) -> Result<(), IndexError> {
        if self.record.len() + bytes.len() > MAX_RECORD {
            return Err(IndexError::InvalidOutput("path record is too long"));
        }
        self.record.extend_from_slice(bytes);
        Ok(())
    }

    fn flush(&mut self) {
        if !self.batch.is_empty() && !self.cancel.load(Ordering::Acquire) {
            (self.sink)(std::mem::take(&mut self.batch));
            self.delivered = true;
        }
    }

    pub(super) fn finish(&self) -> Result<(), IndexError> {
        if !self.record.is_empty() {
            return Err(IndexError::InvalidOutput("missing NUL after the last path"));
        }
        Ok(())
    }
}

fn unix_path(bytes: Vec<u8>) -> Result<PathBuf, IndexError> {
    if bytes.first() != Some(&b'/') {
        return Err(IndexError::InvalidOutput("expected an absolute path"));
    }
    // Keep raw path bytes on Unix, including names with invalid UTF-8.
    #[cfg(unix)]
    {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        Ok(PathBuf::from(OsString::from_vec(bytes)))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(bytes)
            .map(PathBuf::from)
            .map_err(|_| IndexError::InvalidOutput("path is not UTF-8"))
    }
}

pub(super) fn stream_query(
    process: &mut PipedChild,
    mut stream: CandidateStream<'_>,
    first_batch_deadline: Instant,
    locate_exit: bool,
) -> Result<QueryEnd, IndexError> {
    let result = (|| loop {
        let deadline = (!stream.delivered).then_some(first_batch_deadline);
        match receive(&process.stdout, deadline, stream.cancel)? {
            Some(chunk) => {
                if let Some(end) = stream.push(&chunk)? {
                    return Ok(end);
                }
            }
            None => {
                stream.finish()?;
                let stderr = receive(&process.stderr, deadline, stream.cancel)?.unwrap_or_default();
                let status = process.exit(deadline, stream.cancel)?;
                check_exit(status, &stderr, locate_exit && stream.seen == 0)?;
                return Ok(QueryEnd::Exhausted);
            }
        }
    })();
    if !matches!(result, Ok(QueryEnd::Exhausted)) {
        process.stop()?;
    }
    match result {
        Err(IndexError::Cancelled) => Ok(QueryEnd::Cancelled),
        result => result,
    }
}

fn check_exit(
    status: ExitStatus,
    stderr: &[u8],
    locate_no_matches: bool,
) -> Result<(), IndexError> {
    if status.success() || (locate_no_matches && status.code() == Some(1) && stderr.is_empty()) {
        return Ok(());
    }
    let error = String::from_utf8_lossy(stderr);
    let error = error.trim();
    Err(IndexError::ProcessFailed(if error.is_empty() {
        status.to_string()
    } else {
        error.to_owned()
    }))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn capture(
    command: &mut Command,
    deadline: Instant,
    cancel: &AtomicBool,
    locate_exit: bool,
) -> Result<Vec<u8>, IndexError> {
    check_running(Some(deadline), cancel)?;
    let mut process = PipedChild::spawn(command)?;
    let mut output = Vec::new();
    while let Some(chunk) = receive(&process.stdout, Some(deadline), cancel)? {
        if output.len() + chunk.len() > MAX_RECORD {
            return Err(IndexError::InvalidOutput("diagnostic output is too long"));
        }
        output.extend(chunk);
    }
    let stderr = receive(&process.stderr, Some(deadline), cancel)?.unwrap_or_default();
    let status = process.exit(Some(deadline), cancel)?;
    check_exit(status, &stderr, locate_exit && output.is_empty())?;
    Ok(output)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn bounded<T: Send + 'static>(
    deadline: Instant,
    work: impl FnOnce(Instant) -> Result<T, IndexError> + Send + 'static,
) -> Result<T, IndexError> {
    use super::PROBE_TIMEOUT;
    // Filesystem calls can block (for example on a disconnected mount).
    // Only the worker incurs that wait. It shares the caller's deadline.
    let deadline = deadline.min(Instant::now() + PROBE_TIMEOUT);
    check_running(Some(deadline), &NOT_CANCELLED)?;
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new().spawn(move || {
        let _ = sender.send(work(deadline));
    })?;
    match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => Err(IndexError::Timeout),
        Err(RecvTimeoutError::Disconnected) => Err(IndexError::InvalidOutput(
            "index inspection ended without a result",
        )),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn no_cancel() -> &'static AtomicBool {
    &NOT_CANCELLED
}
