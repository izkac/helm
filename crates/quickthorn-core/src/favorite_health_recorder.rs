//! A single bounded writer. Health admissions synchronize only on its in-memory queue.
use crate::favorite_capture::{CaptureHealth, CaptureJob, CaptureRoute};
use crate::favorite_identity::FavoriteHealthTargetGuard;
use crate::favorite_state_store::{
    FavoriteHealthOutcome, FavoriteHealthUpdate, FavoriteStateDiagnostic, FavoriteStateDocument,
    FavoriteStateStore,
};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{self, SyncSender},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
pub type FavoriteHealthDaySource = Arc<
    dyn Fn() -> Result<crate::favorite_state_store::FavoriteStateDay, FavoriteStateDiagnostic>
        + Send
        + Sync,
>;
pub type FavoriteHealthNotifier = Arc<dyn Fn() + Send + Sync>;
pub(crate) struct HealthWatch {
    pub id: String,
    pub guard: FavoriteHealthTargetGuard,
    pub epoch: u64,
    pub valid: Arc<AtomicBool>,
    pub listings: Vec<crate::session::EnumerationObserver>,
    pub day: FavoriteHealthDaySource,
    pub health_enabled: bool,
    pub health_permitted: Arc<AtomicBool>,
    pub capture: Option<Arc<CaptureRoute>>,
}
#[cfg(test)]
#[path = "favorite_health_initial_publication_tests.rs"]
mod initial_publication_tests;
#[cfg(test)]
#[path = "favorite_health_recorder_tests.rs"]
pub(crate) mod tests;

pub const FAVORITE_HEALTH_QUEUE_EVENTS: usize = 64;
// A validated ID is <=128 bytes, a checked day is ten bytes, and all other
// update fields are fixed-size. Includes each coalesced admission's Arc.
pub const FAVORITE_HEALTH_QUEUE_BYTES: usize = FAVORITE_HEALTH_QUEUE_EVENTS * 512;
#[derive(Clone)]
struct RecordAdmission {
    source: Arc<AtomicBool>,
    health: Arc<AtomicBool>,
}
impl RecordAdmission {
    fn valid(&self) -> bool {
        self.source.load(Ordering::Acquire) && self.health.load(Ordering::Acquire)
    }
}
enum Message {
    Record(FavoriteHealthUpdate, Vec<RecordAdmission>),
    Capture(CaptureJob),
    Flush(SyncSender<Option<FavoriteStateDiagnostic>>),
    Refresh(SyncSender<Completion>),
    Recording(
        bool,
        bool,
        SyncSender<Result<Completion, FavoriteStateDiagnostic>>,
    ),
    Watch(HealthWatch),
    Diagnostic(FavoriteStateDiagnostic),
}
#[derive(Default)]
struct Queue {
    events: VecDeque<Message>,
    admissions: usize,
}
#[derive(Clone)]
pub(crate) struct Completion {
    pub sequence: u64,
    pub document: Option<FavoriteStateDocument>,
    pub diagnostic: Option<FavoriteStateDiagnostic>,
    pub guards: Vec<(String, FavoriteHealthTargetGuard)>,
}
#[derive(Default)]
struct Counts {
    dropped: AtomicU64,
    processed: AtomicU64,
    coalesced: AtomicU64,
    watches: AtomicU64,
    published: AtomicU64,
    #[cfg(test)]
    contended_admissions: AtomicU64,
}
/// Clone under the workspace lock; flush only after releasing that lock.
/// Dropping a handle never joins or waits for a worker.
#[derive(Clone)]
pub struct FavoriteHealthFlushHandle {
    wake: SyncSender<()>,
    queue: Arc<Mutex<Queue>>,
    pub(crate) completion: Arc<Mutex<Option<Completion>>>,
    counts: Arc<Counts>,
    alive: Arc<AtomicBool>,
    notifier: Arc<Mutex<Option<FavoriteHealthNotifier>>>,
}
impl FavoriteHealthFlushHandle {
    pub(crate) fn spawn(store: FavoriteStateStore) -> Result<Self, FavoriteStateDiagnostic> {
        let (wake, rx) = mpsc::sync_channel(1);
        let queue = Arc::new(Mutex::new(Queue::default()));
        let pending = queue.clone();
        let completion = Arc::new(Mutex::new(None::<Completion>));
        let published = completion.clone();
        let alive = Arc::new(AtomicBool::new(true));
        let running = alive.clone();
        let counts = Arc::new(Counts::default());
        let measured = counts.clone();
        let notifier = Arc::new(Mutex::new(None::<FavoriteHealthNotifier>));
        let notify = notifier.clone();
        std::thread::Builder::new()
            .name("quickthorn-favorite-health".into())
            .spawn(move || {
                let mut sequence = 1;
                let initial = match store.load_observed() {
                    Ok(load) => Completion {
                        sequence,
                        document: Some(load.document),
                        diagnostic: load.diagnostic,
                        guards: Vec::new(),
                    },
                    Err(error) => Completion {
                        sequence,
                        document: None,
                        diagnostic: Some(error),
                        guards: Vec::new(),
                    },
                };
                let mut diagnostic = initial.diagnostic.clone();
                let mut capture_diagnostic = None;
                *published.lock().unwrap_or_else(|p| p.into_inner()) = Some(initial);
                measured.published.store(sequence, Ordering::Release);
                let callback = notify.lock().unwrap_or_else(|p| p.into_inner()).clone();
                if let Some(callback) = callback {
                    callback();
                }
                let mut watches = Vec::new();
                let mut ready = VecDeque::new();
                loop {
                    if let Err(mpsc::RecvTimeoutError::Disconnected) =
                        rx.recv_timeout(Duration::from_millis(10))
                    {
                        break;
                    }
                    loop {
                        collect_ready(&mut watches, &mut ready, &measured);
                        let message = ready.pop_front().or_else(|| {
                            let mut queue = pending.lock().unwrap_or_else(|p| p.into_inner());
                            let message = queue.events.pop_front();
                            if let Some(Message::Record(_, admissions)) = &message {
                                queue.admissions -= admissions.len();
                            }
                            if matches!(message, Some(Message::Watch(_))) {
                                queue.admissions -= 1;
                            }
                            if matches!(message, Some(Message::Capture(_))) {
                                queue.admissions -= 1;
                            }
                            message
                        });
                        let Some(message) = message else {
                            break;
                        };
                        match message {
                            Message::Capture(job) => {
                                if job.health.is_some() && job.health_admitted() {
                                    measured.processed.fetch_add(1, Ordering::Relaxed);
                                }
                                let mut result = job.perform(&store);
                                if !job.health_admitted() {
                                    continue;
                                }
                                let capture_cancelled = !job.admitted();
                                if !capture_cancelled
                                    && matches!(
                                        &result,
                                        Ok(None) | Err(FavoriteStateDiagnostic::StaleTarget { .. })
                                    )
                                {
                                    continue;
                                }
                                if !capture_cancelled {
                                    capture_diagnostic = result.as_ref().err().cloned();
                                }
                                if result.is_err()
                                    || (capture_cancelled && matches!(result, Ok(None)))
                                {
                                    if let Some(update) = job.health_update() {
                                        let capture_error = capture_diagnostic.clone();
                                        result = store
                                            .record_health_if(update, || job.health_admitted())
                                            .map(|mut write| {
                                                write.diagnostic =
                                                    write.diagnostic.or(capture_error);
                                                Some(write)
                                            });
                                    } else if capture_cancelled {
                                        continue;
                                    }
                                }
                                if matches!(
                                    &result,
                                    Err(FavoriteStateDiagnostic::StaleTarget { .. })
                                ) {
                                    continue;
                                }
                                sequence += 1;
                                let next = match result {
                                    Ok(Some(write)) => Completion {
                                        sequence,
                                        document: Some(write.document),
                                        diagnostic: write.diagnostic,
                                        guards: vec![(job.id, job.guard)],
                                    },
                                    Err(error) => Completion {
                                        sequence,
                                        document: None,
                                        diagnostic: Some(error),
                                        guards: Vec::new(),
                                    },
                                    Ok(None) => continue,
                                };
                                diagnostic = next.diagnostic.clone();
                                *published.lock().unwrap_or_else(|p| p.into_inner()) = Some(next);
                                measured.published.store(sequence, Ordering::Release);
                                let callback =
                                    notify.lock().unwrap_or_else(|p| p.into_inner()).clone();
                                if let Some(callback) = callback {
                                    callback();
                                }
                            }
                            Message::Record(update, admissions) => {
                                let valid = || admissions.iter().any(RecordAdmission::valid);
                                if !valid() {
                                    continue;
                                }
                                measured.processed.fetch_add(1, Ordering::Relaxed);
                                sequence += 1;
                                let guard = (update.id.clone(), update.target_guard);
                                let next = match store.record_health_if(update, valid) {
                                    Ok(write) => Completion {
                                        sequence,
                                        document: Some(write.document),
                                        diagnostic: write
                                            .diagnostic
                                            .or_else(|| capture_diagnostic.clone()),
                                        guards: vec![guard],
                                    },
                                    Err(error) => Completion {
                                        sequence,
                                        document: None,
                                        diagnostic: Some(error),
                                        guards: Vec::new(),
                                    },
                                };
                                diagnostic = next.diagnostic.clone();
                                *published.lock().unwrap_or_else(|p| p.into_inner()) = Some(next);
                                measured.published.store(sequence, Ordering::Release);
                                let callback =
                                    notify.lock().unwrap_or_else(|p| p.into_inner()).clone();
                                if let Some(callback) = callback {
                                    callback();
                                }
                            }
                            Message::Flush(reply) => {
                                let _ = reply.try_send(diagnostic.clone());
                            }
                            Message::Recording(enabled, reset, reply) => {
                                sequence += 1;
                                let result =
                                    store.set_health_recording(enabled, reset).map(|write| {
                                        let recovery = if write.published {
                                            None
                                        } else {
                                            diagnostic.clone().filter(|error| {
                                                matches!(
                                                    error,
                                                    FavoriteStateDiagnostic::Invalid { .. }
                                                        | FavoriteStateDiagnostic::Limit { .. }
                                                )
                                            })
                                        };
                                        Completion {
                                            sequence,
                                            document: Some(write.document),
                                            diagnostic: write
                                                .diagnostic
                                                .or_else(|| capture_diagnostic.clone())
                                                .or(recovery),
                                            guards: Vec::new(),
                                        }
                                    });
                                let completion = match &result {
                                    Ok(completion) => completion.clone(),
                                    Err(error) => {
                                        let previous = published
                                            .lock()
                                            .unwrap_or_else(|p| p.into_inner())
                                            .take();
                                        let (document, guards) = previous
                                            .map_or((None, Vec::new()), |previous| {
                                                (previous.document, previous.guards)
                                            });
                                        Completion {
                                            sequence,
                                            document,
                                            diagnostic: Some(error.clone()),
                                            guards,
                                        }
                                    }
                                };
                                diagnostic = completion.diagnostic.clone();
                                *published.lock().unwrap_or_else(|p| p.into_inner()) =
                                    Some(completion);
                                measured.published.store(sequence, Ordering::Release);
                                let callback =
                                    notify.lock().unwrap_or_else(|p| p.into_inner()).clone();
                                if let Some(callback) = callback {
                                    callback();
                                }
                                let _ = reply.try_send(result);
                            }
                            Message::Refresh(reply) => {
                                sequence += 1;
                                let completion = match store.load_observed() {
                                    Ok(load) => Completion {
                                        sequence,
                                        document: Some(load.document),
                                        diagnostic: load
                                            .diagnostic
                                            .or_else(|| capture_diagnostic.clone()),
                                        guards: Vec::new(),
                                    },
                                    Err(error) => Completion {
                                        sequence,
                                        document: None,
                                        diagnostic: Some(error),
                                        guards: Vec::new(),
                                    },
                                };
                                diagnostic = completion.diagnostic.clone();
                                let _ = reply.try_send(completion);
                            }
                            Message::Watch(watch) => {
                                watches.push(watch);
                                // Batch adjacent listing admissions before observing
                                // readiness. A queued failure/control is a barrier.
                                let mut queue = pending.lock().unwrap_or_else(|p| p.into_inner());
                                while matches!(queue.events.front(), Some(Message::Watch(_))) {
                                    if let Some(Message::Watch(watch)) = queue.events.pop_front() {
                                        queue.admissions -= 1;
                                        watches.push(watch);
                                    }
                                }
                            }
                            Message::Diagnostic(error) => {
                                sequence += 1;
                                diagnostic = Some(error.clone());
                                *published.lock().unwrap_or_else(|p| p.into_inner()) =
                                    Some(Completion {
                                        sequence,
                                        document: None,
                                        diagnostic: Some(error),
                                        guards: Vec::new(),
                                    });
                                measured.published.store(sequence, Ordering::Release);
                                let callback =
                                    notify.lock().unwrap_or_else(|p| p.into_inner()).clone();
                                if let Some(callback) = callback {
                                    callback();
                                }
                            }
                        }
                    }
                }
                running.store(false, Ordering::Release);
            })
            .map_err(|error| FavoriteStateDiagnostic::Io {
                path: "<favorite health worker>".into(),
                reason: error.to_string(),
            })?;
        Ok(Self {
            wake,
            queue,
            completion,
            counts,
            alive,
            notifier,
        })
    }
    #[cfg(test)]
    pub(crate) fn enqueue(
        &self,
        update: FavoriteHealthUpdate,
        admission: Arc<AtomicBool>,
    ) -> Result<(), FavoriteStateDiagnostic> {
        self.enqueue_with_permission(update, admission, Arc::new(AtomicBool::new(true)))
    }
    pub(crate) fn enqueue_with_permission(
        &self,
        update: FavoriteHealthUpdate,
        admission: Arc<AtomicBool>,
        health: Arc<AtomicBool>,
    ) -> Result<(), FavoriteStateDiagnostic> {
        let admission = RecordAdmission {
            source: admission,
            health,
        };
        crate::favorites::validate_id(&update.id).map_err(|_| FavoriteStateDiagnostic::Limit {
            field: "health event ID",
            max: 128,
        })?;
        let result = (|| {
            let mut queue = self.health_admission_queue()?;
            if queue.admissions == FAVORITE_HEALTH_QUEUE_EVENTS
                || queue.events.len() == FAVORITE_HEALTH_QUEUE_EVENTS
            {
                return Err(FavoriteStateDiagnostic::Limit {
                    field: "health queue",
                    max: FAVORITE_HEALTH_QUEUE_EVENTS,
                });
            }
            if coalesce_success(&mut queue.events, &update, &admission) {
                queue.admissions += 1;
                self.counts.coalesced.fetch_add(1, Ordering::Relaxed);
                return Ok(());
            }
            queue
                .events
                .push_back(Message::Record(update, vec![admission]));
            queue.admissions += 1;
            Ok(())
        })();
        if result.is_err() {
            self.counts.dropped.fetch_add(1, Ordering::Relaxed);
        } else {
            let _ = self.wake.try_send(());
        }
        result
    }

    fn health_admission_queue(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, Queue>, FavoriteStateDiagnostic> {
        // The worker releases the queue before processing a message, so even
        // a blocked sidecar read, write, or notification cannot hold this lock.
        #[cfg(test)]
        if matches!(
            self.queue.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ) {
            self.counts
                .contended_admissions
                .fetch_add(1, Ordering::Release);
        }
        self.queue.lock().map_err(|_| FavoriteStateDiagnostic::Busy)
    }

    pub fn dropped_updates(&self) -> u64 {
        self.counts.dropped.load(Ordering::Relaxed)
    }
    pub(crate) fn capture(&self, job: CaptureJob) -> Result<(), FavoriteStateDiagnostic> {
        let result = (|| {
            crate::favorites::validate_id(&job.id).map_err(|_| FavoriteStateDiagnostic::Limit {
                field: "capture event ID",
                max: 128,
            })?;
            let mut queue = self
                .queue
                .try_lock()
                .map_err(|_| FavoriteStateDiagnostic::Busy)?;
            if queue.admissions == FAVORITE_HEALTH_QUEUE_EVENTS
                || queue.events.len() == FAVORITE_HEALTH_QUEUE_EVENTS
            {
                return Err(FavoriteStateDiagnostic::Limit {
                    field: "capture queue",
                    max: FAVORITE_HEALTH_QUEUE_EVENTS,
                });
            }
            queue.events.push_back(Message::Capture(job));
            queue.admissions += 1;
            Ok(())
        })();
        if result.is_err() {
            self.counts.dropped.fetch_add(1, Ordering::Relaxed);
        } else {
            let _ = self.wake.try_send(());
        }
        result
    }
    /// Health update attempts, including health carried by capture jobs.
    /// Validation/epoch rejection still counts; capture-only jobs do not.
    pub fn processed_updates(&self) -> u64 {
        self.counts.processed.load(Ordering::Relaxed)
    }
    pub fn coalesced_updates(&self) -> u64 {
        self.counts.coalesced.load(Ordering::Relaxed)
    }
    pub fn worker_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }
    /// Advances when an off-lock snapshot is ready. Hosts consume the cache
    /// before emitting their UI invalidation; callbacks run outside all locks.
    pub fn published_generation(&self) -> u64 {
        self.counts.published.load(Ordering::Acquire)
    }
    /// Install off the workspace lock. The worker holds this mutex only to
    /// clone the callback, and invokes it after releasing every writer lock.
    pub fn set_notifier(
        &self,
        callback: FavoriteHealthNotifier,
    ) -> Result<(), FavoriteStateDiagnostic> {
        *self
            .notifier
            .lock()
            .map_err(|_| FavoriteStateDiagnostic::Busy)? = Some(callback);
        Ok(())
    }
    pub(crate) fn watch(&self, watch: HealthWatch) -> Result<(), FavoriteStateDiagnostic> {
        if watch.listings.is_empty()
            || watch.listings.len() > 2
            || crate::favorites::validate_id(&watch.id).is_err()
        {
            self.counts.dropped.fetch_add(1, Ordering::Relaxed);
            return Err(FavoriteStateDiagnostic::Limit {
                field: "health watch payload",
                max: FAVORITE_HEALTH_QUEUE_BYTES / FAVORITE_HEALTH_QUEUE_EVENTS,
            });
        }
        let mut watches = self.counts.watches.load(Ordering::Acquire);
        loop {
            if watches >= FAVORITE_HEALTH_QUEUE_EVENTS as u64 {
                self.counts.dropped.fetch_add(1, Ordering::Relaxed);
                return Err(FavoriteStateDiagnostic::Limit {
                    field: "health listing watches",
                    max: FAVORITE_HEALTH_QUEUE_EVENTS,
                });
            }
            match self.counts.watches.compare_exchange_weak(
                watches,
                watches + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(current) => watches = current,
            }
        }
        let result = (|| {
            let mut queue = self.health_admission_queue()?;
            if queue.admissions == FAVORITE_HEALTH_QUEUE_EVENTS
                || queue.events.len() == FAVORITE_HEALTH_QUEUE_EVENTS
            {
                return Err(FavoriteStateDiagnostic::Limit {
                    field: "health queue",
                    max: FAVORITE_HEALTH_QUEUE_EVENTS,
                });
            }
            queue.events.push_back(Message::Watch(watch));
            queue.admissions += 1;
            Ok(())
        })();
        if result.is_err() {
            self.counts.watches.fetch_sub(1, Ordering::AcqRel);
            self.counts.dropped.fetch_add(1, Ordering::Relaxed);
        } else {
            let _ = self.wake.try_send(());
        }
        result
    }
    fn send_control(
        &self,
        message: Message,
        budget: Duration,
    ) -> Result<Duration, FavoriteStateDiagnostic> {
        let until = Instant::now()
            .checked_add(budget)
            .ok_or(FavoriteStateDiagnostic::Busy)?;
        loop {
            if let Ok(mut queue) = self.queue.try_lock() {
                if queue.events.len() < FAVORITE_HEALTH_QUEUE_EVENTS {
                    queue.events.push_back(message);
                    let _ = self.wake.try_send(());
                    return Ok(until.saturating_duration_since(Instant::now()));
                }
            }
            if Instant::now() >= until {
                return Err(FavoriteStateDiagnostic::Busy);
            }
            std::thread::yield_now();
        }
    }
    pub(crate) fn refresh(&self, budget: Duration) -> Result<Completion, FavoriteStateDiagnostic> {
        let (tx, rx) = mpsc::sync_channel(1);
        let remaining = self.send_control(Message::Refresh(tx), budget)?;
        rx.recv_timeout(remaining)
            .map_err(|_| FavoriteStateDiagnostic::Busy)
    }
    pub(crate) fn request_recording(
        &self,
        enabled: bool,
        reset: bool,
    ) -> Result<(), FavoriteStateDiagnostic> {
        let (tx, _rx) = mpsc::sync_channel(1);
        let mut queue = self
            .queue
            .try_lock()
            .map_err(|_| FavoriteStateDiagnostic::Busy)?;
        if queue.events.len() >= FAVORITE_HEALTH_QUEUE_EVENTS {
            return Err(FavoriteStateDiagnostic::Busy);
        }
        queue
            .events
            .push_back(Message::Recording(enabled, reset, tx));
        let _ = self.wake.try_send(());
        Ok(())
    }
    pub(crate) fn set_recording(
        &self,
        enabled: bool,
        reset: bool,
        budget: Duration,
    ) -> Result<Completion, FavoriteStateDiagnostic> {
        let (tx, rx) = mpsc::sync_channel(1);
        let remaining = self.send_control(Message::Recording(enabled, reset, tx), budget)?;
        rx.recv_timeout(remaining)
            .map_err(|_| FavoriteStateDiagnostic::Busy)?
    }
    pub fn flush(&self, budget: Duration) -> Result<(), FavoriteStateDiagnostic> {
        let (tx, rx) = mpsc::sync_channel(1);
        let remaining = self.send_control(Message::Flush(tx), budget)?;
        match rx.recv_timeout(remaining) {
            Ok(None) => Ok(()),
            Ok(Some(error)) => Err(error),
            Err(_) => Err(FavoriteStateDiagnostic::Busy),
        }
    }
}

fn collect_ready(watches: &mut Vec<HealthWatch>, ready: &mut VecDeque<Message>, counts: &Counts) {
    for watch in std::mem::take(watches) {
        if !watch.valid.load(Ordering::Acquire) {
            counts.watches.fetch_sub(1, Ordering::AcqRel);
            continue;
        }
        let results: Vec<_> = watch
            .listings
            .iter()
            .map(|listing| listing.terminal())
            .collect();
        if results.iter().any(|result| {
            matches!(
                result,
                Some(Err(
                    crate::favorite_health::FavoriteFailureEvidence::Cancelled
                        | crate::favorite_health::FavoriteFailureEvidence::Unclassified
                ))
            )
        }) {
            counts.watches.fetch_sub(1, Ordering::AcqRel);
            continue;
        }
        let failure = results.iter().find_map(|result| {
            result
                .as_ref()
                .and_then(|result| result.as_ref().err())
                .and_then(|evidence| {
                    crate::favorite_health::favorite_failure_evidence_cause(*evidence)
                })
        });
        let outcome = failure.map(FavoriteHealthOutcome::Failure).or_else(|| {
            results
                .iter()
                .all(|result| matches!(result, Some(Ok(()))))
                .then_some(FavoriteHealthOutcome::Success)
        });
        if outcome.is_none() {
            watches.push(watch);
            continue;
        }
        counts.watches.fetch_sub(1, Ordering::AcqRel);
        let Some(outcome) = outcome else {
            continue;
        };
        let update = if watch.health_enabled && watch.health_permitted.load(Ordering::Acquire) {
            match (watch.day)() {
                Ok(day) => Some(FavoriteHealthUpdate {
                    id: watch.id.clone(),
                    target_guard: watch.guard,
                    day,
                    epoch: watch.epoch,
                    outcome,
                }),
                Err(error) => {
                    ready.push_back(Message::Diagnostic(error));
                    None
                }
            }
        } else {
            None
        };
        if outcome == FavoriteHealthOutcome::Success {
            if let Some(route) = watch.capture {
                ready.push_back(Message::Capture(CaptureJob {
                    id: watch.id,
                    guard: watch.guard,
                    valid: watch.valid,
                    route,
                    health: update.map(|update| CaptureHealth {
                        day: update.day,
                        epoch: update.epoch,
                        permitted: watch.health_permitted.clone(),
                    }),
                }));
                continue;
            }
        }
        if let Some(update) = update {
            let admission = RecordAdmission {
                source: watch.valid,
                health: watch.health_permitted,
            };
            if coalesce_success(ready, &update, &admission) {
                counts.coalesced.fetch_add(1, Ordering::Relaxed);
            } else {
                ready.push_back(Message::Record(update, vec![admission]));
            }
        }
    }
}

fn coalesce_success(
    events: &mut VecDeque<Message>,
    update: &FavoriteHealthUpdate,
    admission: &RecordAdmission,
) -> bool {
    if update.outcome != FavoriteHealthOutcome::Success {
        return false;
    }
    for message in events.iter_mut().rev() {
        match message {
            Message::Record(previous, admissions) if previous.id == update.id => {
                if previous.target_guard == update.target_guard
                    && previous.epoch == update.epoch
                    && previous.day == update.day
                    && previous.outcome == FavoriteHealthOutcome::Success
                {
                    admissions.push(admission.clone());
                    return true;
                }
                break;
            }
            Message::Record(..) => {}
            Message::Capture(..) => {}
            _ => break,
        }
    }
    false
}
