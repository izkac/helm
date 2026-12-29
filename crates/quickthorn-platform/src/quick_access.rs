//! Explicit, bounded Explorer Quick Access enumeration. Never validates targets.
use std::{
    collections::VecDeque,
    ffi::OsString,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub const MAX_ITEMS: usize = 500;
pub const MAX_BUDGET: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum QuickAccessError {
    #[error("Explorer Quick Access is available only on Windows with a working Shell namespace")]
    Unavailable,
    #[error("The previous Quick Access request is still finishing")]
    Busy,
    #[error("Quick Access enumeration timed out")]
    TimedOut,
    #[error("Quick Access enumeration cancelled")]
    Cancelled,
    #[error("The Shell returned invalid Quick Access data")]
    InvalidData,
    #[error("Quick Access enumeration failed")]
    Failed,
}

#[derive(Debug, Clone)]
pub struct QuickAccessRequest {
    pub budget: Duration,
    pub max_items: usize,
    cancelled: Arc<AtomicBool>,
}
impl Default for QuickAccessRequest {
    fn default() -> Self {
        Self::new(MAX_BUDGET, MAX_ITEMS)
    }
}
impl QuickAccessRequest {
    pub fn new(budget: Duration, max_items: usize) -> Self {
        Self {
            budget: budget.min(MAX_BUDGET),
            max_items: max_items.clamp(1, MAX_ITEMS),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    fn check(&self, start: Instant) -> Result<(), QuickAccessError> {
        if self.is_cancelled() {
            Err(QuickAccessError::Cancelled)
        } else if start.elapsed() >= self.budget.min(MAX_BUDGET) {
            Err(QuickAccessError::TimedOut)
        } else {
            Ok(())
        }
    }
    fn limit(&self) -> usize {
        self.max_items.clamp(1, MAX_ITEMS)
    }
}

/// Shell facts, also used by the fake. A path never substitutes for attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickAccessItem {
    pub display_name: OsString,
    pub path: Option<PathBuf>,
    pub folder: bool,
    pub filesystem: bool,
    pub stream: bool,
}
impl QuickAccessItem {
    fn is_filesystem_folder(&self) -> bool {
        self.folder && self.filesystem && !self.stream
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickAccessEntry {
    pub display_name: OsString,
    /// None is an unsupported row, still counted against the item bound.
    pub path: Option<PathBuf>,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuickAccessSnapshot {
    pub entries: Vec<QuickAccessEntry>,
    /// The cap was reached; no extra Shell call was made to establish EOF.
    pub limit_reached: bool,
}

pub trait QuickAccessProbe: Send + Sync {
    fn enumerate(
        &self,
        request: &QuickAccessRequest,
    ) -> Result<QuickAccessSnapshot, QuickAccessError>;
}

/// Construction is lazy; Shell calls happen only in `enumerate`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsQuickAccess;

#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedQuickAccess;
impl QuickAccessProbe for UnsupportedQuickAccess {
    fn enumerate(&self, _: &QuickAccessRequest) -> Result<QuickAccessSnapshot, QuickAccessError> {
        Err(QuickAccessError::Unavailable)
    }
}

#[cfg(not(windows))]
impl QuickAccessProbe for OsQuickAccess {
    fn enumerate(
        &self,
        request: &QuickAccessRequest,
    ) -> Result<QuickAccessSnapshot, QuickAccessError> {
        UnsupportedQuickAccess.enumerate(request)
    }
}

#[cfg(windows)]
mod windows;

type ScriptedResult = Result<Vec<QuickAccessItem>, QuickAccessError>;
type FakeHandler =
    dyn Fn(&QuickAccessRequest) -> Result<Vec<QuickAccessItem>, QuickAccessError> + Send + Sync;
#[derive(Clone, Default)]
pub struct FakeQuickAccess {
    results: Arc<Mutex<VecDeque<ScriptedResult>>>,
    handler: Arc<Mutex<Option<Arc<FakeHandler>>>>,
    gate: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
}
impl FakeQuickAccess {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&self, result: Result<Vec<QuickAccessItem>, QuickAccessError>) {
        self.results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(result);
    }
    pub fn set_handler(&self, handler: Arc<FakeHandler>) {
        *self.handler.lock().unwrap_or_else(|p| p.into_inner()) = Some(handler);
    }
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::Acquire)
    }
}
impl QuickAccessProbe for FakeQuickAccess {
    fn enumerate(
        &self,
        request: &QuickAccessRequest,
    ) -> Result<QuickAccessSnapshot, QuickAccessError> {
        let fake = self.clone();
        bounded(self.gate.clone(), request, move |request, start| {
            fake.calls.fetch_add(1, Ordering::AcqRel);
            let handler = fake
                .handler
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            let items = if let Some(handler) = handler {
                handler(request)
            } else {
                fake.results
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .pop_front()
                    .unwrap_or(Err(QuickAccessError::Unavailable))
            }?;
            let mut items = items.into_iter();
            collect_items(request, start, || Ok(items.next()))
        })
    }
}

fn collect_items(
    request: &QuickAccessRequest,
    start: Instant,
    mut next: impl FnMut() -> Result<Option<QuickAccessItem>, QuickAccessError>,
) -> Result<QuickAccessSnapshot, QuickAccessError> {
    let mut snapshot = QuickAccessSnapshot::default();
    loop {
        request.check(start)?;
        let item = next()?;
        request.check(start)?;
        let Some(item) = item else {
            break;
        };
        let path = item
            .is_filesystem_folder()
            .then_some(item.path)
            .flatten()
            .filter(|path| !path.as_os_str().is_empty());
        snapshot.entries.push(QuickAccessEntry {
            display_name: item.display_name,
            path,
        });
        if snapshot.entries.len() == request.limit() {
            snapshot.limit_reached = true;
            break;
        }
    }
    Ok(snapshot)
}

fn bounded<T: Send + 'static>(
    gate: Arc<AtomicBool>,
    request: &QuickAccessRequest,
    work: impl FnOnce(&QuickAccessRequest, Instant) -> Result<T, QuickAccessError> + Send + 'static,
) -> Result<T, QuickAccessError> {
    let start = Instant::now();
    request.check(start)?;
    if gate
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(QuickAccessError::Busy);
    }
    struct Permit(Arc<AtomicBool>);
    impl Drop for Permit {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let permit = Permit(gate);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let worker_request = request.clone();
    std::thread::Builder::new()
        .name("quickthorn-quick-access".into())
        .spawn(move || {
            let _permit = permit;
            // Work owns and drops all native resources before the result is sent.
            let result = worker_request
                .check(start)
                .and_then(|()| work(&worker_request, start));
            let _ = tx.send(result);
        })
        .map_err(|_| QuickAccessError::Failed)?;
    loop {
        request.check(start)?;
        let remaining = request
            .budget
            .min(MAX_BUDGET)
            .saturating_sub(start.elapsed());
        match rx.recv_timeout(remaining.min(Duration::from_millis(10))) {
            Ok(result) => {
                request.check(start)?;
                return result;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return Err(QuickAccessError::Failed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(folder: bool, filesystem: bool, stream: bool) -> QuickAccessItem {
        QuickAccessItem {
            display_name: "fixture".into(),
            path: Some(PathBuf::from("C:/fixture")),
            folder,
            filesystem,
            stream,
        }
    }
    #[test]
    fn quick_access_filters_by_attributes_including_file_backed_archives() {
        let fake = FakeQuickAccess::new();
        let items = vec![
            item(true, true, false),
            item(true, true, true),
            item(false, true, true),
            item(true, false, false),
            item(false, true, false),
        ];
        let expected: Vec<bool> = items
            .iter()
            .map(|i| i.folder && i.filesystem && !i.stream)
            .collect();
        fake.push(Ok(items));
        let snapshot = fake.enumerate(&QuickAccessRequest::default()).unwrap();
        assert_eq!(
            snapshot
                .entries
                .iter()
                .map(|e| e.path.is_some())
                .collect::<Vec<_>>(),
            expected
        );
    }
    #[test]
    fn quick_access_missing_or_empty_native_path_is_unsupported_in_the_fake_too() {
        let fake = FakeQuickAccess::new();
        let mut empty = item(true, true, false);
        empty.path = Some(PathBuf::new());
        let mut missing = item(true, true, false);
        missing.path = None;
        fake.push(Ok(vec![empty, missing, item(true, true, false)]));
        let snapshot = fake.enumerate(&QuickAccessRequest::default()).unwrap();
        assert_eq!(
            snapshot
                .entries
                .iter()
                .map(|e| e.path.is_some())
                .collect::<Vec<_>>(),
            vec![false, false, true]
        );
    }
    #[test]
    fn quick_access_cap_counts_unsupported_without_an_extra_next_call() {
        let request = QuickAccessRequest::default();
        let mut calls = 0;
        let snapshot = collect_items(&request, Instant::now(), || {
            calls += 1;
            Ok((calls <= MAX_ITEMS + 1).then(|| item(false, false, false)))
        })
        .unwrap();
        assert_eq!(snapshot.entries.len(), request.limit());
        assert_eq!(calls, request.limit());
        assert!(snapshot.limit_reached);
    }
    #[test]
    fn quick_access_unsupported_is_a_typed_windows_requirement() {
        assert_eq!(
            UnsupportedQuickAccess.enumerate(&QuickAccessRequest::default()),
            Err(QuickAccessError::Unavailable)
        );
        assert!(QuickAccessError::Unavailable
            .to_string()
            .contains("Windows"));
    }
    #[test]
    fn quick_access_cancelled_or_expired_before_entry_performs_no_work() {
        for cancelled in [true, false] {
            let fake = FakeQuickAccess::new();
            fake.push(Ok(vec![item(true, true, false)]));
            let request = QuickAccessRequest::new(
                if cancelled {
                    MAX_BUDGET
                } else {
                    Duration::ZERO
                },
                MAX_ITEMS,
            );
            if cancelled {
                request.cancel();
            }
            assert_eq!(
                fake.enumerate(&request),
                Err(if cancelled {
                    QuickAccessError::Cancelled
                } else {
                    QuickAccessError::TimedOut
                })
            );
            assert_eq!(fake.calls(), 0);
        }
    }
    #[test]
    fn quick_access_cancellation_after_native_success_discards_the_result() {
        let fake = FakeQuickAccess::new();
        fake.set_handler(Arc::new(|request| {
            request.cancel();
            Ok(vec![item(true, true, false)])
        }));
        assert_eq!(
            fake.enumerate(&QuickAccessRequest::default()),
            Err(QuickAccessError::Cancelled)
        );
    }
    #[test]
    fn quick_access_timeout_or_cancel_retains_physical_lane_until_worker_exits() {
        for cancelled in [true, false] {
            let fake = FakeQuickAccess::new();
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let release_rx = Mutex::new(release_rx);
            let invocations = AtomicUsize::new(0);
            fake.set_handler(Arc::new(move |_| {
                if invocations.fetch_add(1, Ordering::AcqRel) == 0 {
                    entered_tx.send(()).unwrap();
                    release_rx.lock().unwrap().recv().unwrap();
                }
                Ok(vec![item(true, true, false)])
            }));
            let request = QuickAccessRequest::new(
                if cancelled {
                    MAX_BUDGET
                } else {
                    Duration::from_millis(100)
                },
                MAX_ITEMS,
            );
            let worker = fake.clone();
            let worker_request = request.clone();
            let (result_tx, result_rx) = std::sync::mpsc::channel();
            let caller = std::thread::spawn(move || {
                result_tx.send(worker.enumerate(&worker_request)).unwrap()
            });
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if cancelled {
                request.cancel();
            }
            // A harness timeout only prevents a broken synchronous implementation
            // hanging the test. Lane assertions use controlled work, not timing.
            struct Release(Option<std::sync::mpsc::Sender<()>>);
            impl Drop for Release {
                fn drop(&mut self) {
                    if let Some(tx) = self.0.take() {
                        let _ = tx.send(());
                    }
                }
            }
            let release = Release(Some(release_tx));
            assert_eq!(
                result_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                Err(if cancelled {
                    QuickAccessError::Cancelled
                } else {
                    QuickAccessError::TimedOut
                })
            );
            assert_eq!(
                fake.enumerate(&QuickAccessRequest::default()),
                Err(QuickAccessError::Busy)
            );
            assert_eq!(fake.calls(), 1);
            drop(release);
            caller.join().unwrap();
            while fake.gate.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            fake.set_handler(Arc::new(|_| Ok(vec![item(true, true, false)])));
            assert_eq!(
                fake.enumerate(&QuickAccessRequest::default())
                    .unwrap()
                    .entries
                    .len(),
                1
            );
        }
    }
}
