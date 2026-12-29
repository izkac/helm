//! Scripted implementation of the platform name-index port for tests.

mod fixture;

use std::path::{Component, Components, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_platform::name_index::{
    Availability, BackendId, BackendQuery, CoverageReason, Freshness, IndexError, IndexProbe,
    NameIndex, Omissions, QueryEnd, QueryRequest, RootCoverage, UnavailableReason, BATCH_SIZE,
    CANDIDATE_LIMIT, FIRST_BATCH_TIMEOUT, PROBE_TIMEOUT,
};
use thiserror::Error;

use crate::FakeVfs;

#[derive(Debug, Error)]
pub enum FakeNameIndexError {
    #[error("invalid name-index JSON fixture: {0}")]
    Json(#[from] serde_json::Error),
    #[error("name-index paths must be absolute: {0:?}")]
    RelativePath(PathBuf),
    #[error("the FakeVfs path {0:?} has no exact native representation")]
    InvalidEntry(String),
    #[error("expected a single translatable name-index pattern: {0:?}")]
    InvalidPattern(String),
    #[error("name-index fixture timestamp is out of range")]
    InvalidTimestamp,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NameIndexCalls {
    pub probe: usize,
    pub coverage: usize,
    pub query: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryFault {
    /// Simulate a missed first-batch deadline without making the test wait for it.
    Timeout,
    /// Fail after delivering exactly this many candidates, if the query gets that far.
    FailAfter(usize),
}

#[derive(Debug)]
struct QueryScript {
    root: PathBuf,
    query: BackendQuery,
    candidates: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct FakeNameIndex {
    probe: IndexProbe,
    coverage: Vec<(PathBuf, RootCoverage)>,
    snapshot_root: Option<PathBuf>,
    indexed_paths: Vec<PathBuf>,
    scripts: Vec<QueryScript>,
    probe_delay: Duration,
    coverage_delay: Duration,
    batch_delay: Duration,
    query_fault: Option<QueryFault>,
    probe_calls: AtomicUsize,
    coverage_calls: AtomicUsize,
    query_calls: AtomicUsize,
}

impl FakeNameIndex {
    /// Start with a scripted probe and unknown coverage for all roots.
    pub fn new(probe: IndexProbe) -> Self {
        Self {
            probe,
            coverage: Vec::new(),
            snapshot_root: None,
            indexed_paths: Vec::new(),
            scripts: Vec::new(),
            probe_delay: Duration::ZERO,
            coverage_delay: Duration::ZERO,
            batch_delay: Duration::ZERO,
            query_fault: None,
            probe_calls: AtomicUsize::new(0),
            coverage_calls: AtomicUsize::new(0),
            query_calls: AtomicUsize::new(0),
        }
    }

    pub fn available(backend: BackendId) -> Self {
        Self::new(IndexProbe {
            backend: Some(backend),
            version: None,
            availability: Availability::Available {
                freshness: Freshness::Live,
                omissions: Omissions::default(),
            },
        })
    }

    /// Capture the current tree under an absolute native mount path. The fake
    /// stays at this snapshot until rebuilt, even if the VFS changes.
    pub fn from_fake_vfs(
        vfs: &FakeVfs,
        native_root: &Path,
        backend: BackendId,
    ) -> Result<Self, FakeNameIndexError> {
        require_absolute(native_root)?;
        let mut fake = Self::available(backend);
        fake.snapshot_root = Some(native_root.to_path_buf());
        for path in vfs.snapshot_paths() {
            let mut native = native_root.to_path_buf();
            for segment in path.segments() {
                let name = segment.as_os_str();
                let mut components = Path::new(name).components();
                if components.next() != Some(Component::Normal(name))
                    || components.next().is_some()
                    || name.as_encoded_bytes().contains(&0)
                {
                    return Err(FakeNameIndexError::InvalidEntry(path.display()));
                }
                native.push(name);
            }
            fake.indexed_paths.push(native);
        }
        Ok(fake)
    }

    /// Override coverage for one native root.
    pub fn with_coverage(mut self, root: impl Into<PathBuf>, coverage: RootCoverage) -> Self {
        self.coverage.push((root.into(), coverage));
        self
    }

    /// Override the candidates for one exact root and translated query. These
    /// paths go straight to the sink so tests can model stale or bad output.
    pub fn with_candidates(
        mut self,
        root: impl Into<PathBuf>,
        query: BackendQuery,
        candidates: Vec<PathBuf>,
    ) -> Self {
        self.scripts.push(QueryScript {
            root: root.into(),
            query,
            candidates,
        });
        self
    }

    pub fn with_probe_delay(mut self, delay: Duration) -> Self {
        self.probe_delay = delay;
        self
    }

    pub fn with_coverage_delay(mut self, delay: Duration) -> Self {
        self.coverage_delay = delay;
        self
    }

    pub fn with_batch_delay(mut self, delay: Duration) -> Self {
        self.batch_delay = delay;
        self
    }

    pub fn with_query_fault(mut self, fault: QueryFault) -> Self {
        self.query_fault = Some(fault);
        self
    }

    pub fn calls(&self) -> NameIndexCalls {
        NameIndexCalls {
            probe: self.probe_calls.load(Ordering::Relaxed),
            coverage: self.coverage_calls.load(Ordering::Relaxed),
            query: self.query_calls.load(Ordering::Relaxed),
        }
    }
}

impl NameIndex for FakeNameIndex {
    fn probe(&self, deadline: Instant) -> IndexProbe {
        self.probe_calls.fetch_add(1, Ordering::Relaxed);
        let mut probe = self.probe.clone();
        if !delay_within_deadline(self.probe_delay, deadline) {
            probe.availability = Availability::Unavailable {
                reason: UnavailableReason::Timeout,
            };
        }
        probe
    }

    fn coverage(&self, root: &Path, deadline: Instant) -> RootCoverage {
        self.coverage_calls.fetch_add(1, Ordering::Relaxed);
        if !delay_within_deadline(self.coverage_delay, deadline) {
            return RootCoverage::NotCovered {
                reason: CoverageReason::Timeout,
            };
        }
        if let Some((_, coverage)) = self
            .coverage
            .iter()
            .rev()
            .find(|(configured, _)| same_scope(root, configured))
        {
            return coverage.clone();
        }
        if self
            .snapshot_root
            .as_ref()
            .is_some_and(|base| strip_scope(root, base).is_some())
        {
            return RootCoverage::Covered;
        }
        RootCoverage::Unknown
    }

    fn query(
        &self,
        request: &QueryRequest<'_>,
        sink: &mut dyn FnMut(Vec<PathBuf>),
        cancel: &AtomicBool,
    ) -> Result<QueryEnd, IndexError> {
        self.query_calls.fetch_add(1, Ordering::Relaxed);
        if cancel.load(Ordering::Acquire) {
            return Ok(QueryEnd::Cancelled);
        }
        if let Availability::Unavailable { reason } = self.probe.availability {
            return Err(reason.into());
        }
        if self.probe.backend != Some(request.query.backend()) {
            return Err(IndexError::WrongBackend);
        }

        let fail_after = match self.query_fault {
            Some(QueryFault::Timeout) => return Err(IndexError::Timeout),
            Some(QueryFault::FailAfter(count)) => Some(count),
            None => None,
        };
        let scripted = self.scripts.iter().rev().find(|script| {
            same_scope(&script.root, request.root) && &script.query == request.query
        });
        let paths = scripted.map_or(&self.indexed_paths, |script| &script.candidates);
        let mut candidates = paths.iter().filter(|path| {
            scripted.is_some()
                || (strip_scope(path, request.root).is_some_and(|mut rest| rest.next().is_some())
                    && path
                        .file_name()
                        .is_some_and(|name| request.query.matches(&name.to_string_lossy())))
        });

        let first_deadline = Instant::now() + FIRST_BATCH_TIMEOUT;
        let limit = request
            .limit
            .min(CANDIDATE_LIMIT)
            .min(fail_after.unwrap_or(usize::MAX));
        let mut delivered = 0;
        while delivered < limit {
            let batch: Vec<_> = candidates
                .by_ref()
                .take(BATCH_SIZE.min(limit - delivered))
                .cloned()
                .collect();
            if batch.is_empty() {
                break;
            }
            let deadline = (delivered == 0).then_some(first_deadline);
            if !wait_for_batch(self.batch_delay, deadline, cancel)? {
                return Ok(QueryEnd::Cancelled);
            }
            delivered += batch.len();
            sink(batch);
            if cancel.load(Ordering::Acquire) {
                return Ok(QueryEnd::Cancelled);
            }
        }

        if fail_after == Some(delivered) {
            return Err(IndexError::ProcessFailed(
                "scripted name-index failure".into(),
            ));
        }
        Ok(if candidates.next().is_some() {
            QueryEnd::LimitReached
        } else {
            QueryEnd::Exhausted
        })
    }
}

fn same_scope(path: &Path, root: &Path) -> bool {
    strip_scope(path, root).is_some_and(|mut rest| rest.next().is_none())
}

fn strip_scope<'a>(path: &'a Path, root: &Path) -> Option<Components<'a>> {
    let mut remaining = path.components();
    for expected in root.components() {
        match (remaining.next()?, expected) {
            (Component::Prefix(path), Component::Prefix(root))
                if scope_prefix(path.kind()) == scope_prefix(root.kind()) => {}
            (actual, expected) if actual == expected => {}
            _ => return None,
        }
    }
    Some(remaining)
}

fn scope_prefix(prefix: Prefix<'_>) -> Prefix<'_> {
    match prefix {
        Prefix::VerbatimDisk(drive) => Prefix::Disk(drive),
        Prefix::VerbatimUNC(server, share) => Prefix::UNC(server, share),
        prefix => prefix,
    }
}

fn require_absolute(path: &Path) -> Result<(), FakeNameIndexError> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(FakeNameIndexError::RelativePath(path.to_path_buf()))
    }
}

fn delay_within_deadline(delay: Duration, deadline: Instant) -> bool {
    let now = Instant::now();
    let deadline = deadline.min(now + PROBE_TIMEOUT);
    let remaining = deadline.saturating_duration_since(now);
    let wait = delay.min(remaining);
    if !wait.is_zero() {
        thread::sleep(wait);
    }
    delay < remaining && Instant::now() < deadline
}

fn wait_for_batch(
    delay: Duration,
    deadline: Option<Instant>,
    cancel: &AtomicBool,
) -> Result<bool, IndexError> {
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(false);
        }
        let now = Instant::now();
        if deadline.is_some_and(|deadline| now >= deadline) {
            return Err(IndexError::Timeout);
        }
        let remaining = delay.saturating_sub(now - start);
        if remaining.is_zero() {
            return Ok(true);
        }
        let until_deadline = deadline.map_or(remaining, |deadline| deadline - now);
        thread::sleep(remaining.min(until_deadline).min(Duration::from_millis(5)));
    }
}
