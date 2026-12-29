use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use crate::{Change, Status};

#[cfg(test)]
#[path = "scans/svn_tests.rs"]
mod svn_tests;

#[cfg(test)]
#[path = "scans/git_rescan_tests.rs"]
mod git_rescan_tests;

type Completion<T> = (PathBuf, u64, io::Result<T>);
const MAX_CACHED_WORKTREES: usize = 4;

#[derive(Debug)]
pub enum Page<'a> {
    Pending,
    Unavailable(&'a str),
    Ready {
        branch: Option<&'a str>,
        total: usize,
        rows: &'a [Change],
        refreshing: bool,
        error: Option<&'a str>,
    },
}

struct Entry<T> {
    generation: u64,
    successful_generation: u64,
    status: Option<T>,
    error: Option<String>,
    observed_refreshing: bool,
}

impl<T> Default for Entry<T> {
    fn default() -> Self {
        Self {
            generation: 0,
            successful_generation: 0,
            status: None,
            error: None,
            observed_refreshing: false,
        }
    }
}

pub enum ScanState<'a, T> {
    Pending,
    Unavailable(&'a str),
    Ready {
        status: &'a T,
        refreshing: bool,
        error: Option<&'a str>,
    },
}

pub struct Scans<T = Status> {
    entries: HashMap<PathBuf, Entry<T>>,
    recent: VecDeque<PathBuf>,
    running: Option<(PathBuf, u64)>,
    queued: VecDeque<PathBuf>,
    next_generation: u64,
    cancel: Arc<AtomicBool>,
    send: Sender<Completion<T>>,
    receive: Receiver<Completion<T>>,
    scan: fn(&Path, &AtomicBool) -> io::Result<T>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    workers: Vec<std::thread::JoinHandle<()>>,
}

impl Default for Scans {
    fn default() -> Self {
        Self::new(crate::scan_with_cancel)
    }
}

impl<T> Drop for Scans<T> {
    fn drop(&mut self) {
        let workers = self.cancel_and_take_workers();
        let current = std::thread::current().id();
        for handle in workers {
            if handle.thread().id() != current {
                let _ = handle.join();
            }
        }
    }
}

impl<T> Scans<T> {
    /// Cancel any active scan, discard queued work, and return the worker
    /// handles so a caller holding a lock that `wake` acquires can join them
    /// after releasing that lock.
    pub fn cancel_and_take_workers(&mut self) -> Vec<std::thread::JoinHandle<()>> {
        self.cancel.store(true, Ordering::Release);
        self.queued.clear();
        std::mem::take(&mut self.workers)
    }
}

impl<T: PartialEq + Send + 'static> Scans<T> {
    pub fn new(scan: fn(&Path, &AtomicBool) -> io::Result<T>) -> Self {
        let (send, receive) = mpsc::channel();
        Self {
            entries: HashMap::new(),
            recent: VecDeque::new(),
            running: None,
            queued: VecDeque::new(),
            next_generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            send,
            receive,
            scan,
            wake: None,
            workers: Vec::new(),
        }
    }

    /// Drive completions from a worker wakeup instead of a view poll.
    /// The callback must arrange to call [`Self::settle`] on this cache.
    pub fn with_waker(mut self, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.wake = Some(wake);
        self
    }

    pub fn request(&mut self, root: &Path, refresh: bool) {
        self.recent.retain(|path| path != root);
        self.recent.push_back(root.to_owned());
        if self.recent.len() > MAX_CACHED_WORKTREES {
            if let Some(old) = self.recent.pop_front() {
                self.entries.remove(&old);
                self.queued.retain(|root| root != &old);
            }
        }
        let entry = self.entries.entry(root.to_owned()).or_default();
        let pending = self
            .running
            .as_ref()
            .is_some_and(|(path, version)| path == root && *version == entry.generation)
            || (entry.generation != 0 && self.queued.iter().any(|queued| queued == root));
        if refresh || (!pending && entry.status.is_none() && entry.error.is_none()) {
            self.next_generation += 1;
            entry.generation = self.next_generation;
            if entry.error.take().is_some() {
                entry.observed_refreshing = true;
            }
            if !self.queued.iter().any(|queued| queued == root) {
                self.queued.push_back(root.to_owned());
            }
        }
        self.poll();
    }

    pub fn reset(&mut self) {
        let wake = self.wake.take();
        *self = Self::new(self.scan);
        self.wake = wake;
    }

    fn poll(&mut self) {
        if self.wake.is_none() {
            self.settle();
        } else {
            self.start_next();
        }
    }

    /// Apply completed scans and return the worktrees whose current result
    /// changed. Superseded completions only release the worker slot.
    pub fn settle(&mut self) -> Vec<PathBuf> {
        let mut changed = Vec::new();
        while let Ok(completion) = self.receive.try_recv() {
            changed.extend(self.complete(completion));
        }
        changed.extend(self.start_next());
        changed
    }

    pub fn successful_generation(&self, root: &Path) -> u64 {
        self.entries
            .get(root)
            .map_or(0, |entry| entry.successful_generation)
    }

    fn start_next(&mut self) -> Vec<PathBuf> {
        let mut failed = Vec::new();
        while self.running.is_none() {
            let Some(root) = self.queued.pop_front() else {
                break;
            };
            failed.extend(self.start(root));
        }
        failed
    }

    fn start(&mut self, root: PathBuf) -> Option<PathBuf> {
        let entry = self.entries.get_mut(&root)?;
        let generation = entry.generation;
        let send = self.send.clone();
        let scan = self.scan;
        let cancel = Arc::clone(&self.cancel);
        let wake = self.wake.clone();
        self.workers.retain(|handle| !handle.is_finished());
        self.running = Some((root.clone(), generation));
        let worker_root = root.clone();
        match std::thread::Builder::new()
            .name("quickthorn-vcs-status".into())
            .spawn(move || {
                let result = scan(&worker_root, &cancel);
                if send.send((worker_root, generation, result)).is_ok() {
                    if let Some(wake) = wake {
                        wake();
                    }
                }
            }) {
            Ok(handle) => {
                self.workers.push(handle);
                None
            }
            Err(error) => {
                self.running = None;
                entry.error = Some(error.to_string());
                Some(root)
            }
        }
    }

    fn complete(&mut self, (root, generation, result): Completion<T>) -> Option<PathBuf> {
        if self
            .running
            .as_ref()
            .is_some_and(|(path, version)| *path == root && *version == generation)
        {
            self.running = None;
        }
        if let Some(entry) = self.entries.get_mut(&root) {
            if entry.generation == generation {
                let notify_refresh_end = std::mem::take(&mut entry.observed_refreshing);
                match result {
                    Ok(status) => {
                        let status_changed = entry.status.as_ref() != Some(&status);
                        let had_error = entry.error.take().is_some();
                        if status_changed {
                            entry.status = Some(status);
                            entry.successful_generation = generation;
                            return Some(root);
                        }
                        if had_error || notify_refresh_end {
                            return Some(root);
                        }
                    }
                    Err(error) => {
                        let message = error.to_string();
                        let error_changed = entry.error.as_deref() != Some(message.as_str());
                        entry.error = Some(message);
                        if error_changed || notify_refresh_end {
                            return Some(root);
                        }
                    }
                }
            }
        }
        None
    }

    pub fn state(&mut self, root: &Path) -> ScanState<'_, T> {
        self.poll();
        let refreshing = self.queued.iter().any(|queued| queued == root)
            || self.running.as_ref().is_some_and(|(path, _)| path == root);
        let Some(entry) = self.entries.get_mut(root) else {
            return ScanState::Pending;
        };
        if refreshing && entry.status.is_some() {
            entry.observed_refreshing = true;
        }
        let Some(status) = &entry.status else {
            return entry
                .error
                .as_deref()
                .map_or(ScanState::Pending, ScanState::Unavailable);
        };
        ScanState::Ready {
            status,
            refreshing,
            error: entry.error.as_deref(),
        }
    }
}

impl Scans {
    pub fn page(&mut self, root: &Path, offset: usize, limit: usize) -> Page<'_> {
        let (status, refreshing, error) = match self.state(root) {
            ScanState::Pending => return Page::Pending,
            ScanState::Unavailable(error) => return Page::Unavailable(error),
            ScanState::Ready {
                status,
                refreshing,
                error,
            } => (status, refreshing, error),
        };
        let total = status.changes.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        Page::Ready {
            branch: status.branch.as_deref(),
            total,
            rows: &status.changes[start..end],
            refreshing,
            error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    static CALLS: AtomicUsize = AtomicUsize::new(0);

    fn fake_scan(_: &Path, _: &AtomicBool) -> io::Result<Status> {
        if CALLS.fetch_add(1, Ordering::SeqCst) == 2 {
            return Err(io::Error::other("scan failed"));
        }
        crate::parse(b"# branch.head current\0? first\0? second\0? third\0")
    }

    #[test]
    fn dropping_the_cache_cancels_the_active_worker_and_discards_the_queue() {
        fn wait_for_cancel(_: &Path, cancel: &AtomicBool) -> io::Result<Status> {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !cancel.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                std::thread::park_timeout(Duration::from_millis(5));
            }
            assert!(cancel.load(Ordering::Acquire));
            Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"))
        }

        let mut scans = Scans::new(wait_for_cancel);
        scans.request(Path::new("active"), false);
        for root in ["one", "two", "three", "four", "latest"] {
            scans.request(Path::new(root), true);
        }
        assert_eq!(scans.entries.len(), MAX_CACHED_WORKTREES);
        assert_eq!(scans.queued.len(), MAX_CACHED_WORKTREES);
        assert_eq!(
            scans.queued.back().map(PathBuf::as_path),
            Some(Path::new("latest"))
        );
        let (_, dummy) = mpsc::channel();
        let receive = std::mem::replace(&mut scans.receive, dummy);
        drop(scans);
        let (root, _, result) = receive.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(root, Path::new("active"));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(matches!(
            receive.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn dropping_scans_joins_active_worker_before_returning() {
        static WORKER_EXITED: AtomicBool = AtomicBool::new(false);

        fn slow_cancel(_: &Path, cancel: &AtomicBool) -> io::Result<Status> {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !cancel.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(25));
            WORKER_EXITED.store(true, Ordering::Release);
            Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"))
        }

        WORKER_EXITED.store(false, Ordering::Release);
        let mut scans = Scans::new(slow_cancel);
        scans.request(Path::new("join-check"), false);
        drop(scans);
        assert!(
            WORKER_EXITED.load(Ordering::Acquire),
            "Scans::drop must join its worker thread before returning"
        );
    }

    #[test]
    fn refresh_intent_survives_requests_for_other_retained_worktrees() {
        fn scan(root: &Path, _: &AtomicBool) -> io::Result<Status> {
            Ok(Status {
                branch: Some(root.display().to_string()),
                ..Status::default()
            })
        }
        let mut scans = Scans::new(scan);
        let a = Path::new("a");
        scans.request(a, false);
        let initial = scans.receive.recv_timeout(Duration::from_secs(5)).unwrap();
        scans.complete(initial);
        scans.request(a, true);
        let superseded = scans.receive.recv_timeout(Duration::from_secs(5)).unwrap();
        scans.request(a, true);
        scans.request(Path::new("b"), false);
        scans.request(Path::new("c"), false);
        scans.request(a, false);
        scans.complete(superseded);
        assert!(matches!(
            scans.page(a, 0, 0),
            Page::Ready {
                refreshing: true,
                ..
            }
        ));
        for root in ["a", "b", "c"] {
            let completion = scans.receive.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(completion.0, Path::new(root));
            scans.complete(completion);
            scans.page(a, 0, 0);
        }
        assert!(matches!(
            scans.page(a, 0, 0),
            Page::Ready {
                refreshing: false,
                ..
            }
        ));
    }

    #[test]
    fn pages_keep_last_success_and_coalesce_refresh_while_a_scan_is_running() {
        let root = Path::new("root");
        let mut scans = Scans::new(fake_scan);
        scans.request(root, false);
        scans.request(root, false);
        let first = scans.receive.recv_timeout(Duration::from_secs(5)).unwrap();
        scans.complete(first);
        assert!(
            matches!(scans.page(root, 0, 2), Page::Ready { total: 3, rows, .. } if rows.len() == 2)
        );

        scans.request(root, true);
        let superseded = scans.receive.recv_timeout(Duration::from_secs(5)).unwrap();
        scans.request(root, true);
        scans.request(root, true);
        assert!(
            matches!(scans.page(root, 2, 2), Page::Ready { refreshing: true, rows, .. } if rows[0].path == Path::new("third"))
        );
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
        scans.complete((superseded.0, superseded.1, Ok(Status::default())));
        assert!(matches!(
            scans.page(root, 0, 2),
            Page::Ready { total: 3, .. }
        ));
        let failed = scans.receive.recv_timeout(Duration::from_secs(5)).unwrap();
        scans.complete(failed);
        assert!(
            matches!(scans.page(root, 2, 2), Page::Ready { refreshing: false, error: Some("scan failed"), rows, .. } if rows.len() == 1)
        );
        assert_eq!(CALLS.load(Ordering::SeqCst), 3);
    }
}
