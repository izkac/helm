//! Tasks 3.4–3.5, `workspace-network-recovery`: a job's execution linked to
//! a provider-owned retry attempt.
//!
//! `tests/observation.rs` and `tests/sftp_cross_mount.rs` already exist and
//! are guarded against edits this session, so — same house rule those files
//! themselves note — this unit's tests live in a new file.
//!
//! These tests exercise the real `Engine`/`JobRecord` machinery (submit,
//! gate a real write mid-transfer, read `Observation` from a second thread)
//! against a small **fake** provider whose `recovery_attempt` /
//! `stop_recovery_attempt` are directly test-controlled, rather than a real
//! SFTP fixture: the retry *mechanism* itself (shared join, Stop, typed
//! outcomes, late-completion discard) is already proven against a real
//! fixture in `quickthorn-vfs`'s `sftp_conn` unit tests (task 3.3/3.4). What this
//! file proves is the *link* — does the engine read the provider's live
//! fact correctly, for the right job(s), only while genuinely blocked —
//! which needs a deterministic, injectable "is retrying" fact, not real
//! network timing.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Phase, WorkTotal};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, DeleteMode, ListOptions, ProviderRecoveryOutcome, ProviderRecoveryRef,
    ProviderRecoveryStage, RenameOptions, StagingTag, VPath, VfsError, VfsProvider,
};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn copy_one(source: &str, destination: &str) -> JobRequest {
    JobRequest::Copy {
        sources: vec![vp(source)],
        destination: vp(destination),
    }
}

fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

// ------------------------------------------------------ held+recovering ---
//
// Trimmed local copy of `tests/observation.rs`'s `Gate`/`GatedProvider`
// (each integration test file is its own crate, so this cannot be shared),
// extended with a directly test-settable `recovery_attempt` /
// `stop_recovery_attempt` — the fact this file's tests inject and read back.

struct Gate {
    state: Mutex<GateState>,
    changed: std::sync::Condvar,
}

#[derive(Default)]
struct GateState {
    arrivals: u64,
    open: bool,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(GateState::default()),
            changed: std::sync::Condvar::new(),
        })
    }

    /// Block the caller (the job's own worker thread) until `open()`.
    fn arrive(&self) {
        let mut state = self.state.lock().expect("lock");
        state.arrivals += 1;
        self.changed.notify_all();
        while !state.open {
            state = self.changed.wait(state).expect("wait");
        }
    }

    fn arrivals(&self) -> u64 {
        self.state.lock().expect("lock").arrivals
    }

    fn open(&self) {
        self.state.lock().expect("lock").open = true;
        self.changed.notify_all();
    }
}

/// Wraps a real [`FakeVfs`] so writes actually happen (so `progress`/
/// `current_item` are real), but holds the job's worker thread inside
/// `write`'s open until the test opens the gate — the same "make the job
/// genuinely still Transferring while I inspect it" trick
/// `tests/observation.rs` uses, here paired with an injectable, directly
/// test-controlled recovery fact standing in for a real provider's live
/// retry state.
struct RecoveringProvider {
    inner: Arc<FakeVfs>,
    gate: Arc<Gate>,
    recovery: Mutex<Option<ProviderRecoveryRef>>,
    stopped: Mutex<Vec<u64>>,
}

impl RecoveringProvider {
    fn new(inner: Arc<FakeVfs>, gate: Arc<Gate>) -> Self {
        Self {
            inner,
            gate,
            recovery: Mutex::new(None),
            stopped: Mutex::new(Vec::new()),
        }
    }

    fn set_recovery_attempt(&self, attempt: Option<ProviderRecoveryRef>) {
        *self.recovery.lock().expect("lock") = attempt;
    }

    fn stopped_attempts(&self) -> Vec<u64> {
        self.stopped.lock().expect("lock").clone()
    }
}

impl VfsProvider for RecoveringProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.inner.metadata(path)
    }

    fn list(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        self.inner.list(path, opts)
    }

    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
        self.inner.read(path)
    }

    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        self.gate.arrive();
        self.inner.write(path, opts)
    }

    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: DeleteMode) -> Result<(), VfsError> {
        self.inner.delete(path, mode)
    }

    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> Result<(), VfsError> {
        self.inner.rename(from, to, opts)
    }

    fn discard_incomplete(&self, path: &VPath, tag: &StagingTag) -> Result<(), VfsError> {
        self.inner.discard_incomplete(path, tag)
    }

    fn recovery_attempt(&self, path: &VPath) -> Option<ProviderRecoveryRef> {
        let _ = path;
        *self.recovery.lock().expect("lock")
    }

    fn stop_recovery_attempt(&self, path: &VPath, attempt_id: u64) -> ProviderRecoveryOutcome {
        let _ = path;
        let mut current = self.recovery.lock().expect("lock");
        if current.is_some_and(|ref_| ref_.attempt_id == attempt_id) {
            self.stopped.lock().expect("lock").push(attempt_id);
            *current = None;
            ProviderRecoveryOutcome::Stopped
        } else {
            ProviderRecoveryOutcome::UnknownOrStale
        }
    }
}

/// Like [`RecoveringProvider`], but gates and reports a retry keyed to the
/// item's SOURCE path rather than its destination — a download's shape
/// (SFTP source, local destination), where `CurrentItem::path` (always
/// `item.target()`) never names the mount that is actually retrying.
///
/// KF10 (group-4 review, round 2): `waiting_ref` originally read only
/// `CurrentItem::path`, so a job genuinely blocked reading its SFTP source
/// was never linked at all — not a timing gap, a real one (uploads always
/// linked because their *destination* is the SFTP mount; downloads never
/// could). This is the regression test for that fix, independent of the
/// CLI-level fixture test that first measured it as a real, not flaky, 0/6.
struct SourceRecoveringProvider {
    inner: Arc<FakeVfs>,
    gate: Arc<Gate>,
    source: VPath,
    recovery: Mutex<Option<ProviderRecoveryRef>>,
}

impl SourceRecoveringProvider {
    fn new(inner: Arc<FakeVfs>, gate: Arc<Gate>, source: VPath) -> Self {
        Self {
            inner,
            gate,
            source,
            recovery: Mutex::new(None),
        }
    }

    fn set_recovery_attempt(&self, attempt: Option<ProviderRecoveryRef>) {
        *self.recovery.lock().expect("lock") = attempt;
    }
}

impl VfsProvider for SourceRecoveringProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.inner.metadata(path)
    }

    fn list(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        self.inner.list(path, opts)
    }

    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
        // The read side is where a download genuinely blocks on its SFTP
        // source — the mirror image of `RecoveringProvider::write` above.
        self.gate.arrive();
        self.inner.read(path)
    }

    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        self.inner.write(path, opts)
    }

    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: DeleteMode) -> Result<(), VfsError> {
        self.inner.delete(path, mode)
    }

    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> Result<(), VfsError> {
        self.inner.rename(from, to, opts)
    }

    fn discard_incomplete(&self, path: &VPath, tag: &StagingTag) -> Result<(), VfsError> {
        self.inner.discard_incomplete(path, tag)
    }

    fn recovery_attempt(&self, path: &VPath) -> Option<ProviderRecoveryRef> {
        // Scoped to the source path only — unlike `RecoveringProvider`
        // (which answers for any path, matching the real per-mount SFTP
        // provider), this fake proves the link is genuinely keyed to the
        // source, not a coincidence of "answers for everything".
        if path == &self.source {
            *self.recovery.lock().expect("lock")
        } else {
            None
        }
    }

    fn stop_recovery_attempt(&self, path: &VPath, attempt_id: u64) -> ProviderRecoveryOutcome {
        let _ = (path, attempt_id);
        ProviderRecoveryOutcome::UnknownOrStale
    }
}

fn sample_attempt(attempt_id: u64) -> ProviderRecoveryRef {
    ProviderRecoveryRef {
        attempt_id,
        generation: attempt_id,
        stage: ProviderRecoveryStage::Waiting,
        next_retry_in: Some(Duration::from_millis(200)),
    }
}

/// Task 3.5: a job actually mid-transfer, with the provider reporting an
/// active retry, shows `Observation::waiting` linked to that exact attempt
/// id — and reports nothing while the provider is idle. Also proves metrics
/// stay honest while blocked: no advancing bytes, no fabricated rate/ETA
/// (`operation-engine` spec: "Waiting does not imply progress").
#[test]
fn observation_links_waiting_only_when_transferring_and_provider_is_retrying() {
    let bytes = payload(64);
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/dest")
            .file_with_content("/src.bin", bytes)
            .build(),
    );
    let gate = Gate::new();
    let provider = Arc::new(RecoveringProvider::new(fake, Arc::clone(&gate)));
    let engine = Engine::new(Arc::clone(&provider) as Arc<_>, |_| {});

    let id = engine
        .submit(JobSpec::new(
            copy_one("/src.bin", "/dest"),
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    until("job to reach the gated write", || gate.arrivals() >= 1);

    // Genuinely Transferring, but the provider is idle: no waiting yet.
    let idle = engine.observation(id).expect("observation");
    assert_eq!(idle.phase, Phase::Transferring);
    assert!(
        idle.waiting.is_none(),
        "an idle provider must never report waiting"
    );

    // The provider starts (really) retrying attempt 42.
    provider.set_recovery_attempt(Some(sample_attempt(42)));

    // Poll a few times over a short window: bytes/rate must never advance —
    // nothing confirms any new bytes while the write handle sits gated.
    let mut samples = Vec::new();
    for _ in 0..4 {
        let obs = engine.observation(id).expect("observation");
        samples.push(obs);
        std::thread::sleep(Duration::from_millis(15));
    }
    for obs in &samples {
        assert_eq!(
            obs.waiting,
            Some(sample_attempt(42)),
            "waiting must link the exact live attempt the provider reports"
        );
        let transferred = obs
            .current_item
            .as_ref()
            .expect("current item while transferring")
            .transferred;
        assert_eq!(
            transferred,
            WorkTotal::Known(0),
            "no bytes may be confirmed while genuinely blocked on the retry"
        );
        assert!(
            obs.timing.rate_bytes_per_sec.is_none(),
            "rate must never be fabricated while waiting"
        );
        assert!(
            obs.timing.eta.is_none(),
            "eta must never be fabricated while waiting"
        );
    }

    assert_eq!(
        engine.jobs_waiting_on(42),
        vec![id],
        "affected-job disclosure must name this job while it is genuinely waiting"
    );
    assert!(
        engine.jobs_waiting_on(999).is_empty(),
        "disclosure must never report a job against an attempt id it is not linked to"
    );

    gate.open();
    let state = engine.wait(id).expect("terminal");
    assert_eq!(state, JobState::Completed);
}

/// Task 3.5: "Terminal job stays terminal" — even though the provider keeps
/// claiming a retry is active (nothing ever clears it), a settled job's
/// observation never reports waiting, and its state is not revisited.
#[test]
fn terminal_job_never_reports_waiting_even_if_provider_still_claims_a_retry() {
    let bytes = payload(32);
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/dest")
            .file_with_content("/src.bin", bytes)
            .build(),
    );
    let gate = Gate::new();
    gate.open(); // never actually held — this job runs straight to completion
    let provider = Arc::new(RecoveringProvider::new(fake, Arc::clone(&gate)));
    let engine = Engine::new(Arc::clone(&provider) as Arc<_>, |_| {});

    let id = engine
        .submit(JobSpec::new(
            copy_one("/src.bin", "/dest"),
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    let state = engine.wait(id).expect("terminal");
    assert_eq!(state, JobState::Completed);

    // Only now does the provider start "claiming" a live retry — after the
    // job is already settled.
    provider.set_recovery_attempt(Some(sample_attempt(7)));

    let obs = engine.observation(id).expect("observation");
    assert_eq!(obs.phase, Phase::Settled);
    assert!(
        obs.waiting.is_none(),
        "a terminal job must never be relabelled waiting, regardless of what the provider reports"
    );
    assert!(
        engine.jobs_waiting_on(7).is_empty(),
        "disclosure must never include an already-terminal job"
    );
    assert_eq!(
        engine.job(id).expect("job").state,
        JobState::Completed,
        "a settled job must not be revisited just because a provider later claims a retry"
    );
}

/// Task 3.4: Cancel stays job-scoped — cancelling one job waiting on a
/// shared connection must not touch (let alone stop) the retry the other
/// job sharing that connection is still joined to.
#[test]
fn cancel_one_job_does_not_stop_the_shared_retry_for_the_other() {
    let bytes_a = payload(40);
    let bytes_b = payload(48);
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/dest_a")
            .dir("/dest_b")
            .file_with_content("/src_a.bin", bytes_a.clone())
            .file_with_content("/src_b.bin", bytes_b.clone())
            .build(),
    );
    let gate = Gate::new();
    let provider = Arc::new(RecoveringProvider::new(fake, Arc::clone(&gate)));
    let engine = Engine::new(Arc::clone(&provider) as Arc<_>, |_| {}).with_max_concurrent(2);

    let id_a = engine
        .submit(JobSpec::new(
            copy_one("/src_a.bin", "/dest_a"),
            ConflictPolicy::Fail,
        ))
        .expect("submit a");
    let id_b = engine
        .submit(JobSpec::new(
            copy_one("/src_b.bin", "/dest_b"),
            ConflictPolicy::Fail,
        ))
        .expect("submit b");

    until("both jobs to reach the gated write", || {
        gate.arrivals() >= 2
    });
    provider.set_recovery_attempt(Some(sample_attempt(42)));

    let affected_before = engine.jobs_waiting_on(42);
    assert!(
        affected_before.contains(&id_a) && affected_before.contains(&id_b),
        "both jobs sharing the connection must be disclosed before anything acts, got {affected_before:?}"
    );

    engine.cancel(id_a).expect("cancel a");

    // Job-scoped: Cancel must never itself reach into the provider's shared
    // retry — no `stop_recovery_attempt` call, and the retry the other job
    // is joined to is completely untouched.
    assert!(
        provider.stopped_attempts().is_empty(),
        "an ordinary job Cancel must never stop a shared connection's retry"
    );
    assert_eq!(
        provider.recovery_attempt(&vp("/dest_b")),
        Some(sample_attempt(42)),
        "the shared retry must be exactly as it was — Cancel is job-scoped"
    );

    gate.open();
    let state_a = engine.wait(id_a).expect("terminal a");
    let state_b = engine.wait(id_b).expect("terminal b");
    assert_eq!(
        state_a,
        JobState::Cancelled,
        "cancelled job must settle Cancelled"
    );
    assert_eq!(
        state_b,
        JobState::Completed,
        "the other job sharing the connection must complete normally, unaffected by A's cancel"
    );
}

/// Task 3.4: affected-job disclosure happens **before** Stop acts, and
/// Stop's typed settlement is what `stop_recovery_attempt` reports back —
/// the provider-facing half of "Stop retrying" (the retry mechanism itself,
/// including typed waiter outcomes and late-completion discard, is proven
/// against a real fixture in `quickthorn-vfs`'s `sftp_conn` unit tests).
#[test]
fn stop_recovery_attempt_discloses_then_clears_the_shared_retry() {
    let bytes = payload(40);
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/dest")
            .file_with_content("/src.bin", bytes)
            .build(),
    );
    let gate = Gate::new();
    let provider = Arc::new(RecoveringProvider::new(fake, Arc::clone(&gate)));
    let engine = Engine::new(Arc::clone(&provider) as Arc<_>, |_| {});

    let id = engine
        .submit(JobSpec::new(
            copy_one("/src.bin", "/dest"),
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    until("job to reach the gated write", || gate.arrivals() >= 1);
    provider.set_recovery_attempt(Some(sample_attempt(42)));

    // Disclose before acting.
    let affected = engine.jobs_waiting_on(42);
    assert_eq!(affected, vec![id]);

    // A stale/unknown id is a no-op — never reaches back to a different attempt.
    assert_eq!(
        provider.stop_recovery_attempt(&vp("/dest"), 41),
        ProviderRecoveryOutcome::UnknownOrStale
    );
    assert!(provider.stopped_attempts().is_empty());

    assert_eq!(
        provider.stop_recovery_attempt(&vp("/dest"), 42),
        ProviderRecoveryOutcome::Stopped
    );
    assert_eq!(provider.stopped_attempts(), vec![42]);
    assert!(
        engine.jobs_waiting_on(42).is_empty(),
        "after Stop, the attempt is no longer live and discloses no affected jobs"
    );

    gate.open();
    let _ = engine.wait(id);
}

/// Task 3.5 / KF10 (group-4 review, round 2): a job blocked reading its
/// SOURCE (a download's SFTP side) links `Observation::waiting` to that
/// retry, exactly like the write-side (upload) case already proven above —
/// `CurrentItem::path` alone (always the destination) cannot answer this,
/// since the destination here is a plain local path with no retry at all.
#[test]
fn observation_links_waiting_when_blocked_reading_the_source_not_only_the_destination() {
    let bytes = payload(64);
    let fake = Arc::new(
        FakeVfs::builder()
            .dir("/dest")
            .file_with_content("/src.bin", bytes)
            .build(),
    );
    let gate = Gate::new();
    let provider = Arc::new(SourceRecoveringProvider::new(
        fake,
        Arc::clone(&gate),
        vp("/src.bin"),
    ));
    let engine = Engine::new(Arc::clone(&provider) as Arc<_>, |_| {});

    let id = engine
        .submit(JobSpec::new(
            copy_one("/src.bin", "/dest"),
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    until("job to reach the gated read", || gate.arrivals() >= 1);

    let idle = engine.observation(id).expect("observation");
    assert_eq!(idle.phase, Phase::Transferring);
    assert!(
        idle.waiting.is_none(),
        "an idle provider must never report waiting"
    );

    // The provider starts (really) retrying attempt 77 — reported only for
    // the SOURCE path, never for `/dest`.
    provider.set_recovery_attempt(Some(sample_attempt(77)));

    let mut samples = Vec::new();
    for _ in 0..4 {
        let obs = engine.observation(id).expect("observation");
        samples.push(obs);
        std::thread::sleep(Duration::from_millis(15));
    }
    for obs in &samples {
        assert_eq!(
            obs.waiting,
            Some(sample_attempt(77)),
            "waiting must link the source-side retry even though \
             CurrentItem::path names the destination, not the source"
        );
    }

    assert_eq!(
        engine.jobs_waiting_on(77),
        vec![id],
        "affected-job disclosure must name this job while it is genuinely \
         waiting on its source"
    );

    gate.open();
    let state = engine.wait(id).expect("terminal");
    assert_eq!(state, JobState::Completed);
}
