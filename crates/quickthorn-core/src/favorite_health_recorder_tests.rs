#![allow(clippy::expect_used)]
use super::*;
use crate::favorite_state_store::{FavoriteStateDay, FavoriteStateRuntime};
use crate::{favorite_local_target, FavoriteStore};
use quickthorn_api::{FavoriteFailureCause as Cause, FavoriteMutation, FavoriteRecord};
use quickthorn_vfs::VPath;
use std::fs::OpenOptions;
use std::sync::{atomic::AtomicUsize, Condvar};

pub(crate) struct GatedRuntime {
    entered: AtomicBool,
    gate: Mutex<bool>,
    changed: Condvar,
    sequence: AtomicUsize,
    base: Instant,
}
impl GatedRuntime {
    pub(crate) fn new() -> Self {
        Self {
            entered: AtomicBool::new(false),
            gate: Mutex::new(false),
            changed: Condvar::new(),
            sequence: AtomicUsize::new(0),
            base: Instant::now(),
        }
    }
    pub(crate) fn release(&self) {
        *self.gate.lock().expect("gate") = true;
        self.changed.notify_all();
    }
    pub(crate) fn rearm(&self) {
        *self.gate.lock().expect("gate") = false;
        self.entered.store(false, Ordering::Release);
    }
    pub(crate) fn wait(&self) {
        let until = Instant::now() + Duration::from_secs(5);
        while !self.entered.load(Ordering::Acquire) {
            assert!(
                Instant::now() < until,
                "writer must reach actual OS lock contention"
            );
            std::thread::yield_now();
        }
    }
}
impl FavoriteStateRuntime for GatedRuntime {
    fn now(&self) -> Instant {
        self.base
    }
    fn park(&self, _: Duration) {
        self.entered.store(true, Ordering::Release);
        let mut released = self.gate.lock().expect("gate");
        while !*released {
            released = self.changed.wait(released).expect("gate");
        }
    }
    fn unix_ns(&self) -> Result<u128, FavoriteStateDiagnostic> {
        Ok(100)
    }
    fn nonce(&self) -> Result<[u8; 16], FavoriteStateDiagnostic> {
        Ok((self.sequence.fetch_add(1, Ordering::Relaxed) as u128).to_le_bytes())
    }
}
fn setup() -> (
    tempfile::TempDir,
    FavoriteStateStore,
    FavoriteHealthFlushHandle,
    Arc<GatedRuntime>,
    FavoriteHealthUpdate,
) {
    let dir = tempfile::tempdir().expect("directory");
    let favorites = FavoriteStore::at(dir.path().join("fav.toml"));
    let record = FavoriteRecord::folder(
        "alpha",
        "Alpha",
        favorite_local_target(&VPath::parse("/alpha").expect("path")),
    );
    favorites
        .mutate(
            None,
            FavoriteMutation::Add {
                record: record.clone(),
            },
        )
        .expect("save");
    let runtime = Arc::new(GatedRuntime::new());
    let state = FavoriteStateStore::for_favorites(&favorites).with_runtime(runtime.clone());
    let writer = FavoriteHealthFlushHandle::spawn(state.clone()).expect("worker");
    writer.flush(Duration::from_secs(30)).expect("initial load");
    let update = FavoriteHealthUpdate {
        id: record.id.clone(),
        target_guard: FavoriteHealthTargetGuard::for_record(&record),
        day: FavoriteStateDay::parse("2026-11-13").expect("day"),
        epoch: 0,
        outcome: FavoriteHealthOutcome::Failure(Cause::IoError),
    };
    (dir, state, writer, runtime, update)
}
fn send(writer: &FavoriteHealthFlushHandle, update: &FavoriteHealthUpdate) -> Arc<AtomicBool> {
    let valid = Arc::new(AtomicBool::new(true));
    writer
        .enqueue(update.clone(), valid.clone())
        .expect("enqueue");
    valid
}
#[test]
fn coalesces_pending_successes_preserves_failure_cause_and_independent_admissions() {
    let (_dir, state, writer, runtime, mut update) = setup();
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.lock_path())
        .expect("lock file");
    lock.lock().expect("OS lock");
    send(&writer, &update);
    runtime.wait();
    update.outcome = FavoriteHealthOutcome::Success;
    let cancelled = send(&writer, &update);
    for _ in 0..4 {
        send(&writer, &update);
    }
    cancelled.store(false, Ordering::Release);
    update.outcome = FavoriteHealthOutcome::Failure(Cause::AccessDenied);
    send(&writer, &update);
    update.outcome = FavoriteHealthOutcome::Success;
    for _ in 0..5 {
        send(&writer, &update);
    }
    assert_eq!(writer.coalesced_updates(), 8);
    assert_eq!(
        writer
            .queue
            .try_lock()
            .expect("responsive in-memory queue")
            .events
            .len(),
        3
    );
    lock.unlock().expect("unlock");
    runtime.release();
    writer.flush(Duration::from_secs(30)).expect("flush");
    assert_eq!(writer.processed_updates(), 4);
    assert_eq!(state.io_counts().publications(), 4);
    let loaded = state.load().expect("durable state");
    let health = loaded.favorite[0].health.as_ref().expect("health");
    assert_eq!(health.last_failure_cause, Some(Cause::AccessDenied));
    assert_eq!(
        health.last_outcome,
        crate::favorite_state_store::FavoriteRecordedOutcome::Success
    );
}
#[test]
fn completed_listing_watches_coalesce_before_store_work_and_preserve_failure_barriers() {
    let (_dir, state, writer, runtime, mut update) = setup();
    let provider = Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/alpha").build());
    let listing = crate::ListingSession::open(provider, VPath::parse("/alpha").expect("path"))
        .expect("listing");
    let until = Instant::now() + Duration::from_secs(5);
    while !listing.is_complete() {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.lock_path())
        .expect("lock file");
    lock.lock().expect("OS lock");
    send(&writer, &update);
    runtime.wait();
    for wave in 0..2 {
        for _ in 0..5 {
            writer
                .watch(HealthWatch {
                    health_enabled: true,
                    health_permitted: Arc::new(AtomicBool::new(true)),
                    capture: None,
                    id: update.id.clone(),
                    guard: update.target_guard,
                    epoch: update.epoch,
                    valid: Arc::new(AtomicBool::new(true)),
                    listings: vec![listing.enumeration_observer()],
                    day: Arc::new(|| FavoriteStateDay::parse("2026-11-13")),
                })
                .expect("completed listing watch");
        }
        if wave == 0 {
            update.outcome = FavoriteHealthOutcome::Failure(Cause::AccessDenied);
            send(&writer, &update);
        }
    }
    {
        let queue = writer.queue.try_lock().expect("bounded pending queue");
        assert_eq!(queue.events.len(), 11);
        assert_eq!(queue.admissions, 11);
    }
    assert_eq!(writer.processed_updates(), 1);
    lock.unlock().expect("unlock");
    runtime.release();
    writer.flush(Duration::from_secs(30)).expect("flush");
    assert_eq!(writer.coalesced_updates(), 8);
    assert_eq!(writer.processed_updates(), 4);
    assert_eq!(state.io_counts().publications(), 4);
    let loaded = state.load().expect("durable state");
    let health = loaded.favorite[0].health.as_ref().expect("health");
    assert_eq!(health.last_failure_cause, Some(Cause::AccessDenied));
    assert_eq!(
        health.last_outcome,
        crate::favorite_state_store::FavoriteRecordedOutcome::Success
    );
}
#[test]
fn queue_pressure_is_bounded_and_cancelled_event_cannot_publish_after_os_lock_wait() {
    let (_dir, state, writer, runtime, update) = setup();
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.lock_path())
        .expect("lock file");
    lock.lock().expect("OS lock");
    let cancelled = send(&writer, &update);
    runtime.wait();
    for _ in 0..FAVORITE_HEALTH_QUEUE_EVENTS {
        send(&writer, &update);
    }
    assert!(writer
        .enqueue(update, Arc::new(AtomicBool::new(true)))
        .is_err());
    assert_eq!(writer.dropped_updates(), 1);
    let queue = writer
        .queue
        .try_lock()
        .expect("writer never holds queue while waiting for OS lock");
    assert_eq!(queue.events.len(), FAVORITE_HEALTH_QUEUE_EVENTS);
    assert_eq!(queue.admissions, FAVORITE_HEALTH_QUEUE_EVENTS);
    assert!(queue.admissions * 512 <= FAVORITE_HEALTH_QUEUE_BYTES);
    drop(queue);
    cancelled.store(false, Ordering::Release);
    lock.unlock().expect("unlock");
    runtime.release();
    writer.flush(Duration::from_secs(30)).expect("flush");
    assert_eq!(
        state.io_counts().publications(),
        FAVORITE_HEALTH_QUEUE_EVENTS as u64
    );
}

#[test]
fn health_admission_survives_queue_contention_while_sidecar_io_is_blocked() {
    let (_dir, state, writer, runtime, update) = setup();
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.lock_path())
        .expect("lock file");
    lock.lock().expect("OS lock");
    send(&writer, &update);
    runtime.wait();

    let (contended, result, unlocked) = std::thread::scope(|threads| {
        let queue = writer.queue.try_lock();
        if queue.is_err() {
            let _ = lock.unlock();
            runtime.release();
        }
        let queue = queue.expect("queue available during I/O");
        let previous_contentions = writer.counts.contended_admissions.load(Ordering::Acquire);
        let (completed, completion) = mpsc::sync_channel(1);
        let queued_writer = &writer;
        threads.spawn(move || {
            let result = queued_writer.enqueue(update, Arc::new(AtomicBool::new(true)));
            let _ = completed.send(result);
        });
        let until = Instant::now() + Duration::from_secs(5);
        while writer.counts.contended_admissions.load(Ordering::Acquire) == previous_contentions
            && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        let contended =
            writer.counts.contended_admissions.load(Ordering::Acquire) > previous_contentions;
        drop(queue);
        let result = completion.recv_timeout(Duration::from_secs(30));
        let unlocked = lock.unlock();
        runtime.release();
        (contended, result, unlocked)
    });

    unlocked.expect("unlock");
    assert!(contended, "the admission must encounter the held queue");
    result
        .expect("enqueue must finish while sidecar I/O is still blocked")
        .expect("health admission");
    writer.flush(Duration::from_secs(30)).expect("flush");
    assert_eq!(writer.dropped_updates(), 0);
    assert_eq!(writer.processed_updates(), 2);
}

/// A new favorite is captured once. Refusing it because the worker held the
/// queue for a moment left its identity unrecorded for good.
#[test]
fn identity_capture_survives_queue_contention() {
    let (_dir, _state, writer, _runtime, update) = setup();
    let mut mounts = quickthorn_vfs::MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    let route = crate::favorite_capture::CaptureRoute::new(
        quickthorn_vfs::MountedProvider::new(mounts),
        Arc::new(quickthorn_platform::folder_identity::FakeFolderIdentity::new()),
    );
    let (contended, result) = std::thread::scope(|threads| {
        let queue = writer.queue.lock().expect("queue");
        let previous = writer.counts.contended_admissions.load(Ordering::Acquire);
        let capture = threads.spawn(|| {
            writer.capture(CaptureJob {
                id: update.id.clone(),
                guard: update.target_guard,
                valid: Arc::new(AtomicBool::new(false)),
                route,
                health: None,
            })
        });
        let contentions = || writer.counts.contended_admissions.load(Ordering::Acquire);
        while contentions() == previous && !capture.is_finished() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let contended = contentions() > previous;
        drop(queue);
        (contended, capture.join().expect("capture thread"))
    });
    assert_eq!(result, Ok(()));
    assert!(contended, "the capture must encounter the held queue");
    assert_eq!(writer.dropped_updates(), 0);
}

#[test]
fn retained_listing_watch_has_no_unbounded_terminal_error_payload() {
    fn requires_copy<T: Copy>() {}
    requires_copy::<crate::session::EnumerationTerminal>();
    let terminal =
        std::mem::size_of::<std::sync::OnceLock<(u64, crate::session::EnumerationTerminal)>>();
    let retained = std::mem::size_of::<HealthWatch>()
        + 128
        + 2 * (std::mem::size_of::<crate::session::EnumerationObserver>() + terminal);
    assert!(retained <= FAVORITE_HEALTH_QUEUE_BYTES / FAVORITE_HEALTH_QUEUE_EVENTS);
    let evidence = crate::favorite_health::FavoriteFailureEvidence::from_vfs(
        &quickthorn_vfs::VfsError::Other {
            message: "large diagnostic".repeat(65_536),
        },
    );
    assert_eq!(
        crate::favorite_health::favorite_failure_evidence_cause(evidence),
        Some(Cause::IoError)
    );
}

#[test]
fn idle_publication_notifies_after_snapshot_without_holding_queue_or_cache_lock() {
    let (_dir, _state, writer, _runtime, mut update) = setup();
    let generation = writer.published_generation();
    let called = Arc::new(AtomicBool::new(false));
    let observed = called.clone();
    let queue = writer.queue.clone();
    let completion = writer.completion.clone();
    writer
        .set_notifier(Arc::new(move || {
            assert!(queue.try_lock().is_ok());
            assert!(completion
                .try_lock()
                .expect("published snapshot must be unlocked")
                .as_ref()
                .expect("published snapshot")
                .document
                .is_some());
            observed.store(true, Ordering::Release);
        }))
        .expect("notifier");
    update.outcome = FavoriteHealthOutcome::Success;
    send(&writer, &update);
    writer.flush(Duration::from_secs(30)).expect("drain");
    assert!(called.load(Ordering::Acquire));
    assert!(writer.published_generation() > generation);
}

#[test]
fn cancelled_favorite_watch_never_invokes_failure_classifier() {
    let (_dir, _state, _writer, _runtime, update) = setup();
    let provider = Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/alpha").build());
    provider.schedule(quickthorn_testkit::FaultRule::fail(
        quickthorn_testkit::OpKind::List,
        quickthorn_vfs::VfsError::AccessDenied {
            path: "/alpha".into(),
        },
    ));
    let listing = crate::ListingSession::open(provider, VPath::parse("/alpha").expect("path"))
        .expect("listing");
    let until = Instant::now() + Duration::from_secs(5);
    while !listing.is_complete() {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    let mut watches = vec![HealthWatch {
        health_enabled: true,
        health_permitted: Arc::new(AtomicBool::new(true)),
        capture: None,
        id: update.id,
        guard: update.target_guard,
        epoch: update.epoch,
        valid: Arc::new(AtomicBool::new(false)),
        listings: vec![listing.enumeration_observer()],
        day: Arc::new(|| FavoriteStateDay::parse("2026-11-13")),
    }];
    let counts = Counts::default();
    counts.watches.store(1, Ordering::Release);
    let before = crate::favorite_health::classifications_for_test();
    let mut ready = VecDeque::new();
    collect_ready(&mut watches, &mut ready, &counts);
    assert_eq!(
        crate::favorite_health::classifications_for_test() - before,
        0
    );
    assert!(watches.is_empty() && ready.is_empty());
}

#[test]
fn cancelled_listing_terminal_kind_is_excluded_before_any_failure_mapping() {
    let (_dir, _state, _writer, _runtime, update) = setup();
    let provider = Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/alpha").build());
    let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::List);
    provider.schedule(rule);
    let listing = crate::ListingSession::open(provider, VPath::parse("/alpha").expect("path"))
        .expect("listing");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    listing.cancel_enumeration();
    gate.release();
    let mut watches = vec![HealthWatch {
        health_enabled: true,
        health_permitted: Arc::new(AtomicBool::new(true)),
        capture: None,
        id: update.id,
        guard: update.target_guard,
        epoch: update.epoch,
        valid: Arc::new(AtomicBool::new(true)),
        listings: vec![listing.enumeration_observer()],
        day: Arc::new(|| FavoriteStateDay::parse("2026-11-13")),
    }];
    let counts = Counts::default();
    counts.watches.store(1, Ordering::Release);
    let before = crate::favorite_health::classifications_for_test();
    let mut ready = VecDeque::new();
    collect_ready(&mut watches, &mut ready, &counts);
    assert_eq!(
        crate::favorite_health::classifications_for_test() - before,
        0
    );
    assert!(watches.is_empty() && ready.is_empty());
}

#[test]
fn favorite_health_setting_queue_permission_cancels_only_health_after_actual_lock_wait() {
    let (_dir, state, writer, runtime, update) = setup();
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.lock_path())
        .expect("state lock");
    lock.lock().expect("own OS lock");
    let source = Arc::new(AtomicBool::new(true));
    let permission = Arc::new(AtomicBool::new(true));
    writer
        .enqueue_with_permission(update.clone(), source.clone(), permission.clone())
        .expect("first record");
    runtime.wait();
    writer
        .enqueue_with_permission(
            FavoriteHealthUpdate {
                outcome: FavoriteHealthOutcome::Success,
                ..update
            },
            source.clone(),
            permission.clone(),
        )
        .expect("queued record");
    permission.store(false, Ordering::Release);
    lock.unlock().expect("release state lock");
    runtime.release();
    let _ = writer.flush(Duration::from_secs(30));
    assert!(
        source.load(Ordering::Acquire),
        "Disable must retain the source token used by identity work"
    );
    assert!(
        state.load().expect("fresh state").favorite.is_empty(),
        "both lock-waiting and queued health are suppressed"
    );
    assert_eq!(state.io_counts().publications(), 0);
}
