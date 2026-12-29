use std::io::{self, BufRead, BufReader, Write};
use std::path::{Component, Path};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_platform::shell::{spawn_background_process, BackgroundProcessGroup};

const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

type Batch = (
    Vec<Vec<u8>>,
    Arc<AtomicU64>,
    SyncSender<io::Result<Vec<bool>>>,
);

/// A persistent `git check-ignore` session for one local worktree.
pub struct IgnoreQuery {
    process: Option<IgnoreProcess>,
}

struct IgnoreProcess {
    child: Child,
    group: BackgroundProcessGroup,
    requests: Option<SyncSender<Batch>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for IgnoreProcess {
    fn drop(&mut self) {
        self.requests.take();
        let _ = self.group.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl IgnoreQuery {
    pub fn open(root: &Path) -> io::Result<Self> {
        let mut command = super::git_command(root, &["check-ignore", "-v", "-n", "--stdin", "-z"])?;
        command
            .env("GIT_FLUSH", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (child, group) = spawn_background_process(&mut command)?;
        let mut process = IgnoreProcess {
            child,
            group,
            requests: None,
            worker: None,
        };
        let mut stdin = process.child.stdin.take().ok_or_else(invalid_reply)?;
        let mut stdout = BufReader::new(process.child.stdout.take().ok_or_else(invalid_reply)?);
        let (send, receive) = mpsc::sync_channel::<Batch>(1);
        process.worker = Some(
            std::thread::Builder::new()
                .name("quickthorn-git-ignore".into())
                .spawn(move || {
                    for (paths, progress, reply) in receive {
                        let result =
                            exchange_batch_pipelined(&mut stdin, &mut stdout, &paths, &progress);
                        let failed = result.is_err();
                        if reply.send(result).is_err() || failed {
                            break;
                        }
                    }
                })?,
        );
        process.requests = Some(send);
        Ok(Self {
            process: Some(process),
        })
    }

    /// Return one decision per worktree-relative path, in input order. A
    /// cancelled or failed exchange closes the session.
    pub fn check(&mut self, paths: &[&Path], cancel: &AtomicBool) -> io::Result<Vec<bool>> {
        let result = self.check_batch(paths, cancel);
        if result.is_err() {
            self.process.take();
        }
        result
    }

    fn check_batch(&self, paths: &[&Path], cancel: &AtomicBool) -> io::Result<Vec<bool>> {
        check_cancel(cancel)?;
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let requests = self
            .process
            .as_ref()
            .and_then(|process| process.requests.as_ref())
            .ok_or_else(closed_session)?;
        let paths = paths
            .iter()
            .map(|path| encode_path(path))
            .collect::<io::Result<_>>()?;
        let progress = Arc::new(AtomicU64::new(0));
        let (reply, receive) = mpsc::sync_channel(1);
        requests
            .send((paths, Arc::clone(&progress), reply))
            .map_err(|_| closed_session())?;
        await_batch(receive, &progress, cancel)
    }
}

pub(super) fn await_batch<T>(
    reply: Receiver<io::Result<T>>,
    progress: &AtomicU64,
    cancel: &AtomicBool,
) -> io::Result<T> {
    await_batch_with_clock(reply, progress, cancel, IDLE_TIMEOUT, Instant::now)
}

pub(super) fn await_batch_with_clock<T, C>(
    reply: Receiver<io::Result<T>>,
    progress: &AtomicU64,
    cancel: &AtomicBool,
    idle_timeout: Duration,
    mut now: impl FnMut() -> C,
) -> io::Result<T>
where
    C: Copy + std::ops::Add<Duration, Output = C> + Ord,
{
    let mut last_progress = progress.load(Ordering::Acquire);
    let mut deadline = now() + idle_timeout;
    loop {
        check_cancel(cancel)?;
        match reply.try_recv() {
            Ok(result) => return result,
            Err(mpsc::TryRecvError::Disconnected) => return Err(invalid_reply()),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let current = progress.load(Ordering::Acquire);
        let current_time = now();
        if current != last_progress {
            last_progress = current;
            deadline = current_time + idle_timeout;
        } else if current_time >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Git ignore query timed out",
            ));
        }
        match reply.recv_timeout(POLL_INTERVAL) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(invalid_reply()),
        }
    }
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Git ignore query cancelled",
        ));
    }
    Ok(())
}

fn encode_path(path: &Path) -> io::Result<Vec<u8>> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a worktree-relative Git path",
        )
    };
    let mut encoded = vec![b'.'];
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(invalid());
        };
        #[cfg(unix)]
        let bytes = std::os::unix::ffi::OsStrExt::as_bytes(name);
        #[cfg(not(unix))]
        let bytes = name.to_str().ok_or_else(invalid)?.as_bytes();
        if bytes.contains(&0) {
            return Err(invalid());
        }
        encoded.push(b'/');
        encoded.extend_from_slice(bytes);
    }
    if encoded.len() == 1 {
        return Err(invalid());
    }
    Ok(encoded)
}

/// Pipeline a batch of pathnames across `stdin` and `stdout` concurrently
/// using a scoped writer thread so large batches never deadlock on full OS
/// pipes and avoid per-path flush/context-switch latency.
fn exchange_batch_pipelined(
    stdin: &mut (impl Write + Send),
    stdout: &mut impl BufRead,
    paths: &[Vec<u8>],
    progress: &AtomicU64,
) -> io::Result<Vec<bool>> {
    if paths.len() <= 1 {
        return exchange_batch(stdin, stdout, paths, progress);
    }
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || -> io::Result<()> {
            let mut buffered = io::BufWriter::with_capacity(16 * 1024, stdin);
            for path in paths {
                buffered.write_all(path)?;
                buffered.write_all(&[0])?;
            }
            buffered.flush()
        });

        let mut decisions = Vec::with_capacity(paths.len());
        let mut field = Vec::new();
        let read_res: io::Result<()> = (|| {
            for path in paths {
                read_field(stdout, &mut field)?; // source
                read_field(stdout, &mut field)?; // line number
                read_field(stdout, &mut field)?; // pattern
                let ignored = field.len() > 1 && field[0] != b'!';
                read_field(stdout, &mut field)?; // echoed path
                if field.strip_suffix(&[0]) != Some(path.as_slice()) {
                    return Err(invalid_reply());
                }
                decisions.push(ignored);
                progress.fetch_add(1, Ordering::Release);
            }
            Ok(())
        })();

        let write_res = writer.join().unwrap_or_else(|_| Err(invalid_reply()));
        read_res?;
        write_res?;
        Ok(decisions)
    })
}

pub(super) fn exchange_batch(
    stdin: &mut impl Write,
    stdout: &mut impl BufRead,
    paths: &[Vec<u8>],
    progress: &AtomicU64,
) -> io::Result<Vec<bool>> {
    let mut decisions = Vec::with_capacity(paths.len());
    let mut field = Vec::new();
    for path in paths {
        // Git flushes one response per pathname. Consume it before writing
        // the next request so neither OS pipe can fill behind the other.
        stdin.write_all(path)?;
        stdin.write_all(&[0])?;
        stdin.flush()?;
        read_field(stdout, &mut field)?; // source
        read_field(stdout, &mut field)?; // line number
        read_field(stdout, &mut field)?; // pattern
        let ignored = field.len() > 1 && field[0] != b'!';
        read_field(stdout, &mut field)?; // echoed path
        if field.strip_suffix(&[0]) != Some(path.as_slice()) {
            return Err(invalid_reply());
        }
        decisions.push(ignored);
        progress.fetch_add(1, Ordering::Release);
    }
    Ok(decisions)
}

fn read_field(stdout: &mut impl BufRead, field: &mut Vec<u8>) -> io::Result<()> {
    field.clear();
    stdout.read_until(0, field)?;
    if field.last() != Some(&0) {
        return Err(invalid_reply());
    }
    Ok(())
}

fn invalid_reply() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Incomplete or invalid Git ignore reply",
    )
}

fn closed_session() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "Git ignore query is closed")
}
