//! The engine-owned observation snapshot: route, phase and work-total facts
//! about one job — task 2.2 of `workspace-operations-redesign`.
//!
//! `tests/queue.rs` already exists and is guarded against edits this
//! session, so — like `tests/queue_views.rs` for task 2.1 — this unit's
//! tests live in a new file. Same house rule: assert work, not wall-clock.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_ops::{
    Clock, ConflictDecision, ConflictPolicy, ElapsedTime, Engine, FileOutcomeResult,
    FileOutcomeRow, JobRequest, JobSpec, JobState, Journal, Observation, Phase, RouteSummary,
    WorkTotal, WorkUnit, MAX_FILE_OUTCOMES_PER_ENGINE, MAX_FILE_OUTCOMES_PER_JOB,
    MAX_FILE_OUTCOME_WINDOW, PROGRESS_STEP,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{ListOptions, VPath, VfsError, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn engine(vfs: &Arc<FakeVfs>) -> Engine {
    Engine::new(Arc::clone(vfs) as Arc<_>, |_| {})
}

fn copy_one(source: &str, destination: &str) -> JobRequest {
    JobRequest::Copy {
        sources: vec![vp(source)],
        destination: vp(destination),
    }
}

fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

// -------------------------------------------------------- held provider ---
//
// Trimmed local copy of `tests/queue.rs`'s `Gate`/`GatedProvider` (each
// integration test file is its own crate, so this cannot be shared). This
// file only needs two hold points: a write (a pack job's archive publish)
// and a metadata read (a deferred plan's very first scan call,
// `plan::require_directory`).

struct Gate {
    state: Mutex<GateState>,
    changed: std::sync::Condvar,
}

#[derive(Default)]
struct GateState {
    arrivals: u64,
    allow: u64,
    open: bool,
}

impl Gate {
    fn new(allow: u64) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(GateState {
                allow,
                ..GateState::default()
            }),
            changed: std::sync::Condvar::new(),
        })
    }

    fn arrive(&self) {
        let mut state = self.state.lock().expect("lock");
        state.arrivals += 1;
        self.changed.notify_all();
        while !state.open && state.arrivals > state.allow {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    Write,
    Metadata,
}

struct GatedProvider {
    inner: Arc<FakeVfs>,
    gate: Arc<Gate>,
    held: Held,
}

impl VfsProvider for GatedProvider {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        if self.held == Held::Metadata {
            self.gate.arrive();
        }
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
        if self.held == Held::Write {
            self.gate.arrive();
        }
        self.inner.write(path, opts)
    }

    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> Result<(), VfsError> {
        self.inner.delete(path, mode)
    }

    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> Result<(), VfsError> {
        self.inner.rename(from, to, opts)
    }

    fn discard_incomplete(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::StagingTag,
    ) -> Result<(), VfsError> {
        self.inner.discard_incomplete(path, tag)
    }
}

fn gated_engine(vfs: &Arc<FakeVfs>, held: Held, allow: u64) -> (Engine, Arc<Gate>) {
    let gate = Gate::new(allow);
    let provider = Arc::new(GatedProvider {
        inner: Arc::clone(vfs),
        gate: Arc::clone(&gate),
        held,
    });
    (Engine::new(provider as Arc<_>, |_| {}), gate)
}

fn route(obs: &Observation) -> &RouteSummary {
    &obs.route
}

// ------------------------------------------------------------ the tests ---

/// The route describes the accepted request, and nothing later can rewrite
/// it — proven by comparing the same job's observation before, during and
/// after it runs. `quickthorn-ops` has no pane concept to "navigate" away from;
/// this is the whole claim that survives translation into this crate.
#[test]
fn route_survives_navigation_running_and_completion() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(16))
            .dir("/dst")
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            copy_one("/a.bin", "/dst"),
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    let before = engine.observation(id).expect("observation");
    match route(&before) {
        RouteSummary::Transfer {
            sources,
            destination,
        } => {
            assert_eq!(sources.count, 1);
            assert_eq!(sources.representative, "/a.bin");
            assert_eq!(destination, "/dst");
        }
        other => panic!("unexpected route: {other:?}"),
    }

    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let after = engine.observation(id).expect("observation");
    assert_eq!(
        after.route, before.route,
        "querying after the job ran and completed must still describe the \
         accepted copy — nothing in the engine may rewrite `spec.request`"
    );
}

/// A multi-source request's route names the count and one representative —
/// never the whole list. `SourceSummary` has no `Vec` field, so its payload
/// cannot grow with the source count by construction; this also checks that
/// structurally, not just by type.
#[test]
fn multi_source_route_is_bounded_and_names_one_representative() {
    for &n in &[3usize, 300] {
        let mut builder = FakeVfs::builder().dir("/dst");
        let mut sources = Vec::with_capacity(n);
        for i in 0..n {
            let path = format!("/src{i}.bin");
            builder = builder.file_with_content(&path, payload(4));
            sources.push(vp(&path));
        }
        let vfs = Arc::new(builder.build());
        let engine = engine(&vfs);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources,
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit");

        let obs = engine.observation(id).expect("observation");
        match route(&obs) {
            RouteSummary::Transfer {
                sources,
                destination,
            } => {
                assert_eq!(sources.count, n as u64, "n={n}");
                assert_eq!(sources.representative, "/src0.bin", "n={n}");
                assert_eq!(destination, "/dst", "n={n}");
            }
            other => panic!("n={n}: unexpected route: {other:?}"),
        }
        // The type itself proves the bound: no `Vec`, so its stack shape is
        // identical whether `n` is 3 or 300.
        assert_eq!(
            std::mem::size_of_val(&obs.route),
            std::mem::size_of::<RouteSummary>(),
            "n={n}"
        );
    }
}

/// A job copying known empty files reports known work, not an unknown total,
/// and completes cleanly. With no bytes to count it counts items: a byte
/// total of zero left the band an endless indeterminate "0 B of 0 B" while a
/// 135k-file move of empty files ran.
#[test]
fn known_zero_byte_files_report_a_known_total_and_complete_cleanly() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/empty.bin", Vec::new())
            .dir("/dst")
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            copy_one("/empty.bin", "/dst"),
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    let before = engine.observation(id).expect("observation");
    assert_eq!(before.unit, WorkUnit::Items);
    assert_eq!(
        before.total,
        WorkTotal::Known(1),
        "a known-empty source is known work, not an unknown total"
    );

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert_eq!(
        (after.unit, after.total),
        (WorkUnit::Items, WorkTotal::Known(1))
    );
}

/// A deferred plan that has not been scanned yet reports an unknown total —
/// which is not the same claim as a known zero. Held at
/// `plan::require_directory`'s first `metadata` call, before any item
/// exists.
#[test]
fn a_plan_not_yet_scanned_reports_an_unknown_total_not_a_known_zero() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(40))
            .dir("/dst")
            .build(),
    );
    let (engine, gate) = gated_engine(&vfs, Held::Metadata, 0);
    let id = engine
        .submit_deferred(JobSpec::new(
            copy_one("/a.bin", "/dst"),
            ConflictPolicy::Fail,
        ))
        .expect("submit deferred");
    until("the scan to be held at its first metadata call", || {
        gate.arrivals() == 1
    });

    let mid = engine.observation(id).expect("observation");
    assert_eq!(mid.phase, Phase::Preparing);
    assert_eq!(
        mid.total,
        WorkTotal::Unknown,
        "not yet scanned must not be reported as a known zero"
    );

    gate.open();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert_eq!(after.total, WorkTotal::Known(40));
}

/// A pack job whose members are all read but whose archive has not yet been
/// published reports the Finalizing phase, and is not reported complete.
/// Held at the one `write` call `execute_pack_members` makes — the final
/// blob publish; members are read, never written.
///
/// This fixture's members (`"alpha"`/`"bravo!"`) are a handful of bytes each,
/// so both are already read the instant this job starts, regardless of
/// whether `Phase::Finalizing` correctly waits for reads to finish or (the
/// regression this file also guards) starts true from the item's first byte.
/// This test alone cannot tell those two apart — it only ever observes the
/// write-hold, by which point both are equally `Finalizing`.
/// `a_pack_job_reports_transferring_while_reading_and_finalizing_only_after_reads_are_done`
/// below is the one that holds mid-read and actually distinguishes them.
#[test]
fn a_pack_job_reports_finalizing_while_publishing_and_is_not_reported_complete() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/a.txt", b"alpha".to_vec())
            .file_with_content("/src/b.txt", b"bravo!".to_vec())
            .dir("/dst")
            .build(),
    );
    let (engine, gate) = gated_engine(&vfs, Held::Write, 0);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt"), vp("/src/b.txt")],
                destination: vp("/dst/backup.zip"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit pack");
    until("the archive publish to be held", || gate.arrivals() == 1);

    let mid = engine.observation(id).expect("observation");
    assert_eq!(
        mid.phase,
        Phase::Finalizing,
        "held at the archive write, which only ever runs once every member \
         has been read — this fixture is too small to show a read still in \
         progress, only that publishing has not finished"
    );
    assert_ne!(
        engine.job(id).expect("job").state,
        JobState::Completed,
        "must not be reported complete while still publishing"
    );

    gate.open();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert_eq!(after.phase, Phase::Settled);
}

/// The regression Important-1 finding: `Phase::Finalizing` must not become
/// true until every pack member has actually been read. Two members, the
/// first (`a.bin`) hung at `read`-open until the test advances the clock,
/// the second (`b.bin`) hung the same way right after — so the observation
/// taken between the two releases falls squarely inside "reading, not yet
/// finalizing", and the rate assertion proves task 2.6's timing feature
/// still works on the Pack route (before this fix, `Phase::Finalizing` was
/// true for the job's entire life, `Phase::Transferring` was unreachable,
/// and `timing_snapshot` never computed a rate for it — see this file's
/// `MAX_TIMING_SAMPLES`-driven tests for the same feature on Copy).
#[test]
fn a_pack_job_reports_transferring_while_reading_and_finalizing_only_after_reads_are_done() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/a.bin", payload(200_000))
            .file_with_content("/src/b.bin", payload(64))
            .dir("/dst")
            .build(),
    );
    let src_a = vp("/src/a.bin");
    let src_b = vp("/src/b.bin");
    let dst = vp("/dst/backup.zip");

    let (a_hang, a_gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(a_hang.on_path(&src_a));
    let (b_hang, b_gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(b_hang.on_path(&src_b));
    let (publish_hang, publish_gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(publish_hang.on_path(&dst));

    let clock = SteppedClock::new();
    let engine = clocked_engine(&vfs, &clock);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![src_a, src_b],
                destination: dst,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit pack");

    assert!(
        a_gate.wait_until_entered(Duration::from_secs(10)),
        "must hang before a.bin's read starts — nothing has been read yet"
    );
    clock.advance(Duration::from_millis(300));
    a_gate.release();

    assert!(
        b_gate.wait_until_entered(Duration::from_secs(10)),
        "must hang before b.bin's read starts, right after a.bin's finished"
    );
    let mid_read = engine.observation(id).expect("observation");
    assert_eq!(
        mid_read.phase,
        Phase::Transferring,
        "a.bin is read but b.bin is not — reading is not the archive publish"
    );
    assert!(
        mid_read.timing.rate_bytes_per_sec.is_some(),
        "a.bin's completed read is a real sample 300ms after the item's \
         start sample — a pack job's read phase must be able to report a \
         rate: {:?}",
        mid_read.timing
    );

    b_gate.release();
    assert!(
        publish_gate.wait_until_entered(Duration::from_secs(10)),
        "must hang at the archive publish, after every member is read"
    );
    let mid_publish = engine.observation(id).expect("observation");
    assert_eq!(
        mid_publish.phase,
        Phase::Finalizing,
        "every member is read; the only write left is the archive publish"
    );

    publish_gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert_eq!(after.phase, Phase::Settled);
}

/// A rename has no bytes to stream — its unit is Items, not Bytes, and its
/// route names `from`/`to` with no destination directory and no invented
/// throughput (`operation-engine` spec's own scenario).
#[test]
fn a_rename_reports_items_unit_and_its_route_without_invented_throughput() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/old.txt", b"data".to_vec())
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Rename {
                from: vp("/old.txt"),
                to: vp("/new.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit rename");

    let before = engine.observation(id).expect("observation");
    assert_eq!(
        before.unit,
        WorkUnit::Items,
        "a rename has no bytes to stream"
    );
    match route(&before) {
        RouteSummary::Rename { from, to } => {
            assert_eq!(from, "/old.txt");
            assert_eq!(to, "/new.txt");
        }
        other => panic!("unexpected route: {other:?}"),
    }

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert_eq!(
        after.total,
        WorkTotal::Known(1),
        "one entry renamed, counted as one item — never a fabricated byte total"
    );
    assert_eq!(after.route, before.route);
}

/// A delete's route names its targets and no destination — the other
/// no-destination shape besides Trash.
#[test]
fn a_delete_route_has_targets_and_no_destination() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/gone.txt", b"bye".to_vec())
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![vp("/gone.txt")],
                recursive: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit delete");

    let obs = engine.observation(id).expect("observation");
    assert_eq!(obs.unit, WorkUnit::Items);
    match route(&obs) {
        RouteSummary::Remove { targets } => {
            assert_eq!(targets.count, 1);
            assert_eq!(targets.representative, "/gone.txt");
        }
        other => panic!("unexpected route: {other:?}"),
    }
}

// ------------------------------------------------------- task 2.3 tests ---
//
// Current-item counters and file-outcome tallies at the generic-copy
// accounting points. `FaultRule::hang` (`OpKind::WriteChunk`/`Rename`/
// `Delete`) holds a job deterministically at an exact byte/call boundary —
// same house rule as `tests/queue.rs` and `tests/multi_rename.rs`: block on
// `HangGate::wait_until_entered`/`Engine::wait`, never a sleep.

/// Mid-copy, the job's own byte fraction and the current item's byte
/// fraction are two different numbers, neither derived from the other: the
/// job total includes the first (already-finished) file, the current item
/// does not. Held at an exact byte offset inside the second file's write via
/// `FaultRule::hang(OpKind::WriteChunk)`.
#[test]
fn overall_and_current_file_progress_are_independent_mid_copy() {
    let a = payload(5_000_000);
    let b = payload(1_800_000);
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src/a.bin", a.clone())
            .file_with_content("/src/b.bin", b.clone())
            .dir("/dst")
            .build(),
    );
    // Past one `PROGRESS_STEP` crossing (so the sink has already announced
    // something for `b.bin`), short of `b`'s full length (so it is genuinely
    // mid-file, not done).
    let hold_at = PROGRESS_STEP + 251_424;
    assert!(hold_at < b.len() as u64, "fixture must hang mid-file");
    let (hang, gate) = FaultRule::hang(OpKind::WriteChunk);
    vfs.schedule(hang.on_path(&vp("/dst/b.bin")).after_bytes(hold_at));

    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/a.bin"), vp("/src/b.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");

    assert!(
        gate.wait_until_entered(Duration::from_secs(10)),
        "b.bin's write must hang mid-copy"
    );

    let obs = engine.observation(id).expect("observation");
    let current = obs
        .current_item
        .clone()
        .expect("a current item while a copy is in flight");
    assert!(
        current.path.ends_with("b.bin"),
        "current item must be the file actually being written, got {}",
        current.path
    );
    let (current_transferred, current_total) = match (current.transferred, current.total) {
        (WorkTotal::Known(transferred), WorkTotal::Known(total)) => (transferred, total),
        other => panic!("a copy has known byte facts throughout: {other:?}"),
    };
    assert_eq!(current_total, b.len() as u64);
    assert!(
        current_transferred > 0,
        "at least one PROGRESS_STEP must already be announced for b.bin"
    );
    assert!(
        current_transferred < current_total,
        "must be genuinely mid-file, not finished: {current_transferred}/{current_total}"
    );

    let job = engine.job(id).expect("job");
    let a_len = a.len() as u64;
    let b_len = b.len() as u64;
    assert!(
        job.progress.bytes_done > a_len,
        "the job total already includes a.bin's full bytes plus some of b.bin's"
    );
    assert!(
        job.progress.bytes_done < a_len + b_len,
        "the job must not be finished while b.bin's write is still hung"
    );

    let job_fraction = job.progress.bytes_done as f64 / job.progress.bytes_total as f64;
    let current_fraction = current_transferred as f64 / current_total as f64;
    assert_ne!(
        job_fraction, current_fraction,
        "job ({job_fraction}) and current-item ({current_fraction}) fractions must be \
         independently computed, not the same value reused"
    );

    assert_eq!(obs.file_outcomes.succeeded, 1, "a.bin has already settled");
    assert_eq!(
        obs.file_outcomes.pending, 1,
        "b.bin has not settled yet, even though bytes have moved"
    );

    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert!(
        after.current_item.is_none(),
        "current item clears once the job settles"
    );
    assert_eq!(after.file_outcomes.succeeded, 2);
    assert_eq!(after.file_outcomes.pending, 0);
}

/// A directory tree's `CreateDir`/`EnsureDir` steps are plan items — they
/// count in `items_done` — but they are not copied files, so they must not
/// appear in `file_outcomes.succeeded`.
#[test]
fn directory_items_do_not_count_as_copied_files() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/src/sub")
            .file_with_content("/src/top.txt", payload(10))
            .file_with_content("/src/sub/nested.txt", payload(20))
            .dir("/dst")
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let obs = engine.observation(id).expect("observation");
    let job = engine.job(id).expect("job");
    assert_eq!(
        obs.file_outcomes.succeeded, 2,
        "two real files, never the directory-creation steps"
    );
    assert!(
        job.progress.items_done > obs.file_outcomes.succeeded,
        "items_done must include the directory-creation steps file_outcomes excludes: \
         items_done={} succeeded={}",
        job.progress.items_done,
        obs.file_outcomes.succeeded
    );
    assert_eq!(obs.file_outcomes.pending, 0);
    assert_eq!(obs.file_outcomes.failed, 0);
    assert_eq!(obs.file_outcomes.skipped, 0);
}

/// A `Skip`-policy collision increments `skipped`, never `succeeded` — and a
/// sibling with no collision still succeeds.
#[test]
fn a_skipped_item_increments_skipped_not_succeeded() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(20))
            .file_with_content("/b.bin", payload(30))
            .dir("/dst")
            .file_with_content("/dst/a.bin", payload(999))
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin"), vp("/b.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Skip,
        ))
        .expect("submit copy");

    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    let obs = engine.observation(id).expect("observation");
    assert_eq!(
        obs.file_outcomes.skipped, 1,
        "the colliding file is skipped"
    );
    assert_eq!(
        obs.file_outcomes.succeeded, 1,
        "the non-colliding file still succeeds"
    );
    assert_eq!(obs.file_outcomes.failed, 0);
    assert_eq!(obs.file_outcomes.pending, 0);
}

/// A read failure increments `failed`, never `succeeded` and never also
/// `skipped` — and a sibling with no fault still succeeds.
#[test]
fn a_failed_item_increments_failed_not_succeeded_or_skipped() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(20))
            .file_with_content("/b.bin", payload(30))
            .dir("/dst")
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Io {
                message: "disk error".to_owned(),
            },
        )
        .on_path(&vp("/a.bin")),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin"), vp("/b.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");

    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    let obs = engine.observation(id).expect("observation");
    assert_eq!(obs.file_outcomes.failed, 1, "a.bin's read must fail");
    assert_eq!(
        obs.file_outcomes.succeeded, 1,
        "b.bin has no fault and must still succeed"
    );
    assert_eq!(obs.file_outcomes.skipped, 0, "a failure is not a skip");
    assert_eq!(obs.file_outcomes.pending, 0);
}

/// Mixing a success, a skip and a failure in one job, the counters agree
/// with the job's real settled outcome: every file-shaped item is accounted
/// for exactly once, and none are still pending.
#[test]
fn file_outcome_counters_agree_with_the_jobs_real_outcome_once_settled() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/ok.bin", payload(15))
            .file_with_content("/skip.bin", payload(25))
            .file_with_content("/fail.bin", payload(35))
            .dir("/dst")
            .file_with_content("/dst/skip.bin", payload(999))
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Io {
                message: "disk error".to_owned(),
            },
        )
        .on_path(&vp("/fail.bin")),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/ok.bin"), vp("/skip.bin"), vp("/fail.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Skip,
        ))
        .expect("submit copy");

    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    let obs = engine.observation(id).expect("observation");
    assert_eq!(obs.file_outcomes.succeeded, 1);
    assert_eq!(obs.file_outcomes.skipped, 1);
    assert_eq!(obs.file_outcomes.failed, 1);
    assert_eq!(obs.file_outcomes.pending, 0);
    let total = obs.file_outcomes.succeeded + obs.file_outcomes.skipped + obs.file_outcomes.failed;
    assert_eq!(
        total, 3,
        "every file-shaped item is accounted for exactly once"
    );
}

// ---------------------------------------- task 2.3 review round 2 fixes ---
//
// Findings 1, 2 and 4 of the round-2 review, verified against the code and
// fixed in `engine.rs`/`job.rs`/`plan.rs`/`journal.rs`.

/// A pack batch's current-item track is honest at the *batch* level: `total`
/// is the summed bytes of every member sharing the archive — matching
/// exactly what `quickthorn_vfs::archive::pack`'s sink reports (one running total
/// across the whole batch) — never a lone member's size while the sink has
/// already climbed past it. Held mid-batch by hanging the third member's
/// read, after the first two have already been read and their bytes sunk.
///
/// Before the fix, `total` was `item.bytes()` — the first member's size
/// alone — so by the time the second member's bytes are folded in,
/// `transferred` already reads past 100% of `total`; this test's own
/// arithmetic (`a.len() + b.len() > a.len()`) is what makes that failure
/// mode structural, not incidental to the fixture.
#[test]
fn pack_current_item_reports_a_truthful_batch_total_not_a_lone_members_size() {
    let a = b"alpha".to_vec();
    let b = b"bravo!".to_vec();
    let c = b"charlie".to_vec();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/a.txt", a.clone())
            .file_with_content("/src/b.txt", b.clone())
            .file_with_content("/src/c.txt", c.clone())
            .dir("/dst")
            .build(),
    );
    let (hang, gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(hang.on_path(&vp("/src/c.txt")));

    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src/a.txt"), vp("/src/b.txt"), vp("/src/c.txt")],
                destination: vp("/dst/backup.zip"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit pack");

    assert!(
        gate.wait_until_entered(Duration::from_secs(10)),
        "the third member's read must hang after the first two are read"
    );

    let obs = engine.observation(id).expect("observation");
    let current = obs
        .current_item
        .clone()
        .expect("a current item while packing");
    assert!(
        current.path.ends_with("backup.zip"),
        "a batch's current item names the shared archive target, not one \
         member's source: {}",
        current.path
    );
    let (transferred, total) = match (current.transferred, current.total) {
        (WorkTotal::Known(t), WorkTotal::Known(tot)) => (t, tot),
        other => panic!("a pack batch has known byte facts throughout: {other:?}"),
    };
    let batch_total = (a.len() + b.len() + c.len()) as u64;
    assert_eq!(
        total, batch_total,
        "total must be the whole batch's summed bytes — matching what the \
         pack sink's cumulative total actually reports, not one member's size"
    );
    assert_eq!(
        transferred,
        (a.len() + b.len()) as u64,
        "transferred is exactly what the sink has reported for the members \
         already read"
    );
    assert!(
        transferred < total,
        "held mid-batch: must genuinely read as not yet finished, never over \
         100%: {transferred}/{total}"
    );

    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert!(after.current_item.is_none());
}

/// A recovered job's file denominator is a structural fact of the recovered
/// plan (`count_file_items` over `job.items`), not a fabricated zero.
/// Resuming a job that crashed with one file already durably finished must
/// never let `succeeded + skipped + failed` exceed `files_total`, and must
/// never read `pending == 0` while a real file has not run in this session —
/// the capability spec's "MUST NOT be reconstructed as fabricated success or
/// pending states", made concrete.
///
/// No child-process kill (`tests/crash.rs`'s technique, guarded and read for
/// shape, not edited) needed: nothing here depends on what an *uncontrolled*
/// death leaves half-written — only on what a durable journal already
/// recorded (one item `Finished`, the next `Started`) once a worker is
/// gated open forever and its `Engine` handle is dropped without resuming it.
#[test]
fn a_resumed_recovered_job_never_reports_zero_pending_while_work_remains() {
    let journal_dir = tempfile::tempdir().expect("journal tempdir");
    let journal_path = journal_dir.path().join("queue.jsonl");

    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(20))
            .file_with_content("/b.bin", payload(30))
            .dir("/dst")
            .build(),
    );

    let id = {
        // allow=1: a.bin's write proceeds; b.bin's write hangs — so the
        // journal ends up with exactly one item durably `Finished` and the
        // next `Started`, never resumed from here.
        let gate = Gate::new(1);
        let provider = Arc::new(GatedProvider {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
            held: Held::Write,
        });
        let journal = Journal::open(&journal_path).expect("open journal");
        let engine =
            Engine::open(provider as Arc<_>, journal, |_| {}).expect("open durable engine");
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a.bin"), vp("/b.bin")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit copy");
        until("b.bin's write to hang after a.bin finishes", || {
            gate.arrivals() == 2
        });
        // `engine`'s worker thread stays parked on `gate` forever — nothing
        // here ever opens it. Dropping this handle only drops this test's
        // reference to the shared state; the thread runs on its own `Arc`
        // clone, exactly as a real crash would leave it, minus the kill.
        id
    };

    // Reopen against the same durable journal, with a fresh gate held
    // immediately on this run's very first write (b.bin's redo).
    let gate = Gate::new(0);
    let provider = Arc::new(GatedProvider {
        inner: Arc::clone(&vfs),
        gate: Arc::clone(&gate),
        held: Held::Write,
    });
    let journal = Journal::open(&journal_path).expect("reopen journal");
    let recovered =
        Engine::open(provider as Arc<_>, journal, |_| {}).expect("reopen durable engine");

    let before = recovered.observation(id).expect("observation");
    assert_eq!(
        before.total,
        WorkTotal::Known(20 + 30),
        "the byte total (a.bin + b.bin) was planned before the crash"
    );
    assert_eq!(
        before.file_outcomes.succeeded + before.file_outcomes.skipped + before.file_outcomes.failed,
        0,
        "recovery cannot honestly reconstruct which pre-crash outcome each \
         file settled to — the split stays at its default"
    );
    assert!(
        !before.file_outcomes.split_known,
        "a.bin genuinely settled before the crash but its outcome was never \
         journaled per file, so the 0/0/0 above is an honest unknown, not a \
         real split (task 2.8b)"
    );
    assert_eq!(
        before.file_outcomes.pending, 1,
        "a.bin was durably `Finished` before the crash (gate.arrivals() == 2 \
         means its write already passed the gate) — pending must be the \
         genuinely unresolved file count derived from `files_settled_total` \
         (task 2.8a), neither a fabricated zero nor an overstated full plan \
         count that ignores a.bin's real pre-crash progress"
    );

    recovered
        .resume_recovered_job(id)
        .expect("resume the recovered job");
    until("b.bin's redo to hang on its write", || gate.arrivals() == 1);

    let mid = recovered.observation(id).expect("observation");
    let outcomes = mid.file_outcomes;
    assert!(
        outcomes.succeeded + outcomes.skipped + outcomes.failed <= 2,
        "mid-run outcomes must never exceed the recovered plan's real file \
         count: {outcomes:?}"
    );
    assert_ne!(
        outcomes.pending, 0,
        "b.bin's write is still hung — real work remains, so pending must \
         not read as zero"
    );

    gate.open();
    assert_eq!(recovered.wait(id), Some(JobState::Completed));
}

/// A recursive delete's directory-removal steps are plan items — they count
/// in `items_done` — but a directory is not a file, so they must not appear
/// in `file_outcomes.succeeded` any more than a directory *creation* step
/// does (`directory_items_do_not_count_as_copied_files`, above, for the copy
/// side).
#[test]
fn directory_removals_do_not_count_as_removed_files() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/src/sub")
            .file_with_content("/src/top.txt", payload(10))
            .file_with_content("/src/sub/nested.txt", payload(20))
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![vp("/src")],
                recursive: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit delete");

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let obs = engine.observation(id).expect("observation");
    let job = engine.job(id).expect("job");
    assert_eq!(
        obs.file_outcomes.succeeded, 2,
        "two real files removed, never the directory-removal steps \
         (/src and /src/sub)"
    );
    assert!(
        job.progress.items_done > obs.file_outcomes.succeeded,
        "items_done must include the directory-removal steps file_outcomes \
         excludes: items_done={} succeeded={}",
        job.progress.items_done,
        obs.file_outcomes.succeeded
    );
    assert_eq!(obs.file_outcomes.pending, 0);
    assert_eq!(obs.file_outcomes.failed, 0);
    assert_eq!(obs.file_outcomes.skipped, 0);
}

/// The group-2 review's Important-2 finding: a same-filesystem directory
/// rename is one `MoveEntry` plan item whose source is a directory. Neither
/// `ItemAction::makes_directory` (that only excludes `CreateDir`/`EnsureDir`)
/// nor the old `Remove`-only `removes_directory` gate excluded it, so a
/// rename of a directory containing ten thousand files reported
/// `succeeded: 1` and pushed a file row naming the directory —
/// `PlanItem::is_directory_step` (set at scan time by `scan`'s `Rename` arm)
/// must exclude it the same way a directory *creation* or *removal* step
/// already is, above.
#[test]
fn a_same_filesystem_directory_rename_does_not_count_as_a_succeeded_file() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/src/photos")
            .file_with_content("/src/photos/a.jpg", payload(10))
            .file_with_content("/src/photos/b.jpg", payload(20))
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Rename {
                from: vp("/src/photos"),
                to: vp("/src/pictures"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit rename");

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert!(
        vfs.metadata(&vp("/src/pictures"))
            .is_ok_and(|meta| meta.is_dir()),
        "the rename must actually have moved the directory and its contents"
    );

    let obs = engine.observation(id).expect("observation");
    assert_eq!(
        obs.file_outcomes.succeeded, 0,
        "a directory rename is a plan item but never a moved *file* — the \
         same exclusion a directory create or remove step already gets"
    );
    assert_eq!(obs.file_outcomes.pending, 0);
    assert_eq!(obs.file_outcomes.failed, 0);
    assert_eq!(obs.file_outcomes.skipped, 0);

    let window = engine
        .file_outcomes(id, 0, 10)
        .expect("file outcomes window");
    assert_eq!(
        window.total, 0,
        "the directory itself must never appear as a row in the outcome window"
    );
}

/// The same finding, on `scan_move`'s side of `PlanItem::move_entry` rather
/// than `Rename`'s: a same-filesystem directory *move* (destination is a
/// directory, source lands as a same-named child) goes straight to
/// `rename_with_undo_facts` → `Executed::Done` too, and must be excluded the
/// same way.
#[test]
fn a_same_filesystem_directory_move_does_not_count_as_a_succeeded_file() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/src/photos")
            .file_with_content("/src/photos/a.jpg", payload(10))
            .dir("/dst")
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: vec![vp("/src/photos")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit move");

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert!(
        vfs.metadata(&vp("/dst/photos"))
            .is_ok_and(|meta| meta.is_dir()),
        "the move must actually have relocated the directory and its contents"
    );

    let obs = engine.observation(id).expect("observation");
    assert_eq!(
        obs.file_outcomes.succeeded, 0,
        "a directory move is a plan item but never a moved *file*"
    );
    assert_eq!(obs.file_outcomes.pending, 0);
    assert_eq!(obs.file_outcomes.failed, 0);
    assert_eq!(obs.file_outcomes.skipped, 0);

    let window = engine
        .file_outcomes(id, 0, 10)
        .expect("file outcomes window");
    assert_eq!(
        window.total, 0,
        "the directory itself must never appear as a row in the outcome window"
    );
}

// ------------------------------------------------------- task 2.4 tests ---

/// A cross-device move expands into a copy item and a guarded delete item
/// (`crate::plan::expand_move`) — the file must be counted once, not once
/// per underlying plan item.
#[test]
fn a_cross_device_move_counts_one_file_not_a_copy_plus_a_delete() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src.bin", payload(64))
            .dir("/dst")
            .build(),
    );
    vfs.schedule(FaultRule::fail(
        OpKind::Rename,
        VfsError::CrossDevice {
            from: "/src.bin".to_owned(),
            to: "/dst/src.bin".to_owned(),
        },
    ));
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: vec![vp("/src.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit move");

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let obs = engine.observation(id).expect("observation");
    assert_eq!(
        obs.file_outcomes.succeeded, 1,
        "one moved file, not one copied plus one deleted"
    );
    assert_eq!(obs.file_outcomes.failed, 0);
    assert_eq!(obs.file_outcomes.skipped, 0);
    assert_eq!(obs.file_outcomes.pending, 0);

    let job = engine.job(id).expect("job");
    assert!(
        job.progress.items_done >= 2,
        "the move still expanded into copy-then-delete at the plan-item level, \
         got items_done={}",
        job.progress.items_done
    );
}

/// A same-filesystem rename has no bytes to stream. Held mid-flight with
/// `FaultRule::hang(OpKind::Rename)` (same technique as
/// `tests/multi_rename.rs`), the current item is identifiable — path and
/// known size — but its transferred bytes are explicitly unavailable, never
/// a fabricated zero or a fabricated full transfer.
#[test]
fn a_same_filesystem_rename_reports_unavailable_transfer_bytes_while_running() {
    let content = payload(4096);
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/old.txt", content.clone())
            .build(),
    );
    let (hang, gate) = FaultRule::hang(OpKind::Rename);
    vfs.schedule(hang);
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Rename {
                from: vp("/old.txt"),
                to: vp("/new.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit rename");

    assert!(
        gate.wait_until_entered(Duration::from_secs(10)),
        "the rename must hang mid-flight"
    );

    let obs = engine.observation(id).expect("observation");
    let current = obs
        .current_item
        .clone()
        .expect("a current item while the rename is in flight");
    assert_eq!(current.path, "/new.txt");
    assert_eq!(current.total, WorkTotal::Known(content.len() as u64));
    assert_eq!(
        current.transferred,
        WorkTotal::Unknown,
        "a rename has no bytes to stream — never a fabricated zero or full transfer"
    );

    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert!(after.current_item.is_none());
    assert_eq!(after.file_outcomes.succeeded, 1);
}

/// A permanent delete has no bytes to stream either. Held mid-flight with
/// `FaultRule::hang(OpKind::Delete)` (same technique as
/// `tests/undo_queue.rs`).
#[test]
fn a_delete_reports_unavailable_transfer_bytes_while_running() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/gone.bin", payload(2048))
            .build(),
    );
    let (hang, gate) = FaultRule::hang(OpKind::Delete);
    vfs.schedule(hang);
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![vp("/gone.bin")],
                recursive: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit delete");

    assert!(
        gate.wait_until_entered(Duration::from_secs(10)),
        "the delete must hang mid-flight"
    );

    let obs = engine.observation(id).expect("observation");
    let current = obs
        .current_item
        .clone()
        .expect("a current item while the delete is in flight");
    assert_eq!(current.path, "/gone.bin");
    assert_eq!(
        current.transferred,
        WorkTotal::Unknown,
        "a delete has no bytes to stream"
    );

    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert!(after.current_item.is_none());
    assert_eq!(after.file_outcomes.succeeded, 1);
}

/// Trash has no bytes to stream. `FakeVfs` has no OS path
/// (`VfsProvider::to_os_path` is `Unsupported` by default), so
/// `runner::execute_trash` falls back to `VfsProvider::delete` — the same
/// `OpKind::Delete` hook the delete test above uses — and this proves the
/// no-throughput contract through that real fallback path, not by assuming
/// it behaves like delete.
#[test]
fn a_trash_job_reports_unavailable_transfer_bytes_while_running() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/gone.bin", payload(2048))
            .build(),
    );
    let (hang, gate) = FaultRule::hang(OpKind::Delete);
    vfs.schedule(hang);
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Trash {
                targets: vec![vp("/gone.bin")],
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit trash");

    assert!(
        gate.wait_until_entered(Duration::from_secs(10)),
        "trash must fall back to VfsProvider::delete and hang there"
    );

    let obs = engine.observation(id).expect("observation");
    let current = obs
        .current_item
        .clone()
        .expect("a current item while trashing");
    assert_eq!(current.path, "/gone.bin");
    assert_eq!(
        current.transferred,
        WorkTotal::Unknown,
        "trash has no bytes to stream"
    );

    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert!(after.current_item.is_none());
    assert_eq!(after.file_outcomes.succeeded, 1);
}

// ------------------------------------------------------- task 2.5 tests ---
//
// Bounded file-outcome windows: `Engine::file_outcomes`. Pending rows come
// straight from plan/cursor state; completed rows come from a ring capped at
// `MAX_FILE_OUTCOMES_PER_JOB` per job and `MAX_FILE_OUTCOMES_PER_ENGINE`
// engine-wide, evicting oldest-first. A position outside retention must
// report `FileOutcomeRow::Expired`, never a fabricated `Pending` or
// `Settled`. Every cap referenced below comes from the crate's own exported
// constants, never a number copied out of the brief.

/// A job with more file-shaped items than the per-job retention cap keeps a
/// truthful `total`, evicts its oldest completed rows first, and never hands
/// back more than the window's own row cap even when a caller asks for more.
#[test]
fn file_outcomes_window_bounds_response_and_retention_for_a_job_over_the_per_job_cap() {
    let per_job_cap = MAX_FILE_OUTCOMES_PER_JOB as usize;
    let n = per_job_cap + 50;
    let mut builder = FakeVfs::builder();
    let mut targets = Vec::with_capacity(n);
    for i in 0..n {
        let path = format!("/f{i:05}.bin");
        builder = builder.file_with_content(&path, Vec::new());
        targets.push(vp(&path));
    }
    let vfs = Arc::new(builder.build());
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: targets.clone(),
                recursive: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit delete");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let window = engine.file_outcomes(id, 0, 9_999).expect("window");
    assert_eq!(
        window.total, n as u64,
        "total is the true file count, not the retained count"
    );
    assert_eq!(
        window.rows.len(),
        MAX_FILE_OUTCOME_WINDOW as usize,
        "a request for more rows than the window cap is still clamped"
    );
    let expected_retained_from = (n - per_job_cap) as u64;
    assert_eq!(
        window.retained_from, expected_retained_from,
        "oldest-first eviction keeps exactly the per-job cap's worth of rows"
    );
    let boundary = expected_retained_from as usize;
    assert!(
        matches!(window.rows[boundary - 1], FileOutcomeRow::Expired),
        "row just before the retained range must be Expired, not a guess: {:?}",
        window.rows[boundary - 1]
    );
    match &window.rows[boundary] {
        FileOutcomeRow::Settled { result, .. } => {
            assert_eq!(*result, FileOutcomeResult::Succeeded);
        }
        other => panic!("row at the retained boundary must be Settled: {other:?}"),
    }

    let newest = engine.file_outcomes(id, (n - 1) as u64, 1).expect("window");
    match &newest.rows[0] {
        FileOutcomeRow::Settled { path, result, .. } => {
            assert_eq!(
                path,
                &targets.last().expect("at least one target").display()
            );
            assert_eq!(*result, FileOutcomeResult::Succeeded);
        }
        other => panic!("the newest completed row must still be retained: {other:?}"),
    }
}

/// Mid-copy, with enough files already settled to have pushed this job past
/// its own retention cap: the currently executing item is still reported
/// correctly by `current_item` — eviction pressure on the outcome ring never
/// touches it — and a still-untouched file reports `Pending`, read straight
/// from plan/cursor state rather than a second stored copy.
#[test]
fn current_item_survives_file_outcome_eviction_pressure() {
    let per_job_cap = MAX_FILE_OUTCOMES_PER_JOB as usize;
    let hold_at_file = per_job_cap + 16; // comfortably past the per-job cap
    let n = hold_at_file + 4;
    let mut builder = FakeVfs::builder().dir("/dst");
    let mut sources = Vec::with_capacity(n);
    for i in 0..n {
        let path = format!("/src/f{i:05}.bin");
        builder = builder.file_with_content(&path, payload(4));
        sources.push(vp(&path));
    }
    let vfs = Arc::new(builder.build());
    let (hang, gate) = FaultRule::hang(OpKind::Write);
    // 1-based: hang while the (hold_at_file + 1)th destination file's write
    // handle opens, i.e. after exactly `hold_at_file` files have settled.
    vfs.schedule(hang.on_nth_path(hold_at_file + 1));

    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: sources.clone(),
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");

    assert!(
        gate.wait_until_entered(Duration::from_secs(10)),
        "must hang while the file past the per-job cap is in flight"
    );

    let obs = engine.observation(id).expect("observation");
    let current = obs
        .current_item
        .clone()
        .expect("a current item while a copy is in flight");
    assert!(
        current.path.ends_with(&format!("f{hold_at_file:05}.bin")),
        "current item must be the file actually in flight, got {}",
        current.path
    );

    let window = engine
        .file_outcomes(id, 0, MAX_FILE_OUTCOME_WINDOW)
        .expect("window");
    assert_eq!(window.total, n as u64);
    assert!(
        matches!(window.rows[0], FileOutcomeRow::Expired),
        "row 0 was evicted under per-job cap pressure while the job is still running"
    );
    let in_flight_position = hold_at_file as u64; // 0-based index of the in-flight file
    let in_flight_window = engine
        .file_outcomes(id, in_flight_position, 1)
        .expect("window");
    match &in_flight_window.rows[0] {
        FileOutcomeRow::Pending { path, .. } => {
            assert!(path.ends_with(&format!("f{hold_at_file:05}.bin")));
        }
        other => panic!("the in-flight file has not settled yet, must be Pending: {other:?}"),
    }

    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = engine.observation(id).expect("observation");
    assert!(after.current_item.is_none());
    assert_eq!(after.file_outcomes.succeeded, n as u64);
}

/// Several jobs, none individually over its own per-job cap, together push
/// the engine-wide cap past its limit — eviction removes the globally oldest
/// row (the earliest job's earliest file), not anything from the job that
/// just finished.
#[test]
fn file_outcomes_evict_globally_oldest_across_several_jobs_once_the_engine_wide_cap_is_reached() {
    let per_job_cap = MAX_FILE_OUTCOMES_PER_JOB as usize;
    let engine_cap = MAX_FILE_OUTCOMES_PER_ENGINE as usize;
    let full_jobs = engine_cap / per_job_cap;
    let remainder = 1usize;

    let mut builder = FakeVfs::builder();
    let mut job_targets: Vec<Vec<VPath>> = Vec::new();
    let mut counter = 0usize;
    for _ in 0..full_jobs {
        let mut targets = Vec::with_capacity(per_job_cap);
        for _ in 0..per_job_cap {
            let path = format!("/g{counter:06}.bin");
            builder = builder.file_with_content(&path, Vec::new());
            targets.push(vp(&path));
            counter += 1;
        }
        job_targets.push(targets);
    }
    {
        let mut targets = Vec::with_capacity(remainder);
        for _ in 0..remainder {
            let path = format!("/g{counter:06}.bin");
            builder = builder.file_with_content(&path, Vec::new());
            targets.push(vp(&path));
            counter += 1;
        }
        job_targets.push(targets);
    }
    let vfs = Arc::new(builder.build());
    let engine = engine(&vfs);

    let mut ids = Vec::new();
    for targets in &job_targets {
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Delete {
                    targets: targets.clone(),
                    recursive: false,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit delete");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        ids.push(id);
    }

    // Job 0 never exceeded its own per-job cap on its own — any loss of its
    // earliest row can only be the engine-wide cap at work.
    let first = engine.file_outcomes(ids[0], 0, 1).expect("window");
    assert_eq!(first.total, per_job_cap as u64);
    assert!(
        matches!(first.rows[0], FileOutcomeRow::Expired),
        "the globally oldest row must be evicted once the engine-wide cap is exceeded, \
         even though job 0 alone never reached its own per-job cap: {:?}",
        first.rows[0]
    );

    // The most recently submitted job's own rows are untouched by eviction
    // pressure that lands on an older job.
    let last = engine
        .file_outcomes(*ids.last().expect("at least one job"), 0, 1)
        .expect("window");
    assert!(matches!(last.rows[0], FileOutcomeRow::Settled { .. }));
}

// ------------------------------------------------------- task 2.6 tests ---
//
// Monotonic elapsed/rate/ETA sampling (`Engine::observation`'s `timing`
// field), driven by this crate's own stepped clock. Real sleeps would make
// "two samples spanning 250ms" a flaky race; the house rule
// (`tests/undo_work_counts.rs`) is to assert work, not wall-clock timing.

/// A deterministic, test-only `Clock`: starts at a real `Instant` and only
/// moves when [`Self::advance`] is called — this crate's own stepped clock
/// (task 2.6). `quickthorn_testkit::TestClock` implements a *different* trait
/// (`quickthorn_core::Clock`) and cannot stand in here without the dependency edge
/// `quickthorn-ops` forbids — see `quickthorn_ops::Clock`'s own docs.
struct SteppedClock {
    base: Instant,
    offset: Mutex<Duration>,
}

impl SteppedClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            offset: Mutex::new(Duration::ZERO),
        })
    }

    fn advance(&self, by: Duration) {
        *self.offset.lock().expect("lock") += by;
    }
}

impl Clock for SteppedClock {
    fn now(&self) -> Instant {
        self.base + *self.offset.lock().expect("lock")
    }
}

fn clocked_engine(vfs: &Arc<FakeVfs>, clock: &Arc<SteppedClock>) -> Engine {
    Engine::new(Arc::clone(vfs) as Arc<_>, |_| {}).with_clock(Arc::clone(clock) as Arc<dyn Clock>)
}

/// UX audit E2: each file is faster than the qualifying interval, but the
/// job has measured work spanning that interval. No wall-clock assertion.
fn small_files_sample(bytes: usize) -> Observation {
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    let mut sources = Vec::new();
    for index in 0..20 {
        let path = format!("/src/{index:02}.bin");
        builder = builder.file_with_content(&path, vec![7; bytes]);
        sources.push(vp(&path));
    }
    let vfs = Arc::new(builder.build());
    let mut gates = Vec::new();
    for index in 0..20 {
        let (rule, gate) = FaultRule::hang(OpKind::Write);
        vfs.schedule(rule.on_path(&vp(&format!("/dst/{index:02}.bin"))));
        gates.push(gate);
    }
    let clock = SteppedClock::new();
    let engine = clocked_engine(&vfs, &clock);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources,
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    for gate in &gates[..19] {
        assert!(gate.wait_until_entered(Duration::from_secs(10)));
        clock.advance(Duration::from_millis(25));
        gate.release();
    }
    assert!(gates[19].wait_until_entered(Duration::from_secs(10)));
    let observation = engine.observation(id).expect("observation");
    // Release before asserting so a red regression cannot leave a worker held.
    gates[19].release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    observation
}

#[test]
fn phase3_small_files_retain_job_wide_rate() {
    let observation = small_files_sample(5000);
    assert_eq!(observation.timing.rate_bytes_per_sec, Some(200_000));
    assert_eq!(observation.timing.rate_files_per_sec, Some(40));
    assert!(observation.timing.eta.is_some());
}

#[test]
fn phase3_empty_files_have_file_rate_and_eta_without_invented_byte_rate() {
    let observation = small_files_sample(0);
    assert_eq!(observation.timing.rate_bytes_per_sec, None);
    assert_eq!(observation.timing.rate_files_per_sec, Some(40));
    assert!(observation.timing.eta.is_some());
}

fn gated_clocked_engine(
    vfs: &Arc<FakeVfs>,
    clock: &Arc<SteppedClock>,
    held: Held,
    allow: u64,
) -> (Engine, Arc<Gate>) {
    let gate = Gate::new(allow);
    let provider = Arc::new(GatedProvider {
        inner: Arc::clone(vfs),
        gate: Arc::clone(&gate),
        held,
    });
    let engine =
        Engine::new(provider as Arc<_>, |_| {}).with_clock(Arc::clone(clock) as Arc<dyn Clock>);
    (engine, gate)
}

/// A long pause cannot inflate or deflate the reported rate: resume redoes
/// the interrupted item from its start, which resets the sample window, so
/// rate/ETA stay unavailable until fresh post-resume samples exist. Elapsed
/// keeps counting through the pause (`operation-engine` spec: "Elapsed...
/// includes user pauses").
#[test]
fn pause_then_a_long_resume_does_not_reuse_a_stale_rate() {
    let big = payload(3 * PROGRESS_STEP as usize);
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src/big.bin", big)
            .dir("/dst")
            .build(),
    );
    let dst = vp("/dst/big.bin");
    // Scheduled with the larger byte threshold first: a `FaultRule`'s
    // `AfterBytes` trigger, once crossed, stays satisfied on every later
    // call, and `FaultSchedule::before_chunk` gives the *first* still-Some
    // triggered rule the hang slot each call — so the smaller (`early`)
    // threshold must be registered second, or its already-released gate
    // would keep winning that slot forever and `mid` would never hang.
    let (mid, mid_gate) = FaultRule::hang(OpKind::WriteChunk);
    vfs.schedule(mid.on_path(&dst).after_bytes(PROGRESS_STEP + 500_000));
    let (early, early_gate) = FaultRule::hang(OpKind::WriteChunk);
    vfs.schedule(early.on_path(&dst).after_bytes(100));
    let (redo, redo_gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(redo.on_path(&dst).after_calls(1));

    let clock = SteppedClock::new();
    let engine = clocked_engine(&vfs, &clock);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/big.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");

    assert!(
        early_gate.wait_until_entered(Duration::from_secs(10)),
        "must hang early in the write"
    );
    clock.advance(Duration::from_millis(300));
    early_gate.release();

    assert!(
        mid_gate.wait_until_entered(Duration::from_secs(10)),
        "must hang comfortably past the first PROGRESS_STEP crossing"
    );
    let before_pause = engine.observation(id).expect("observation");
    assert!(
        before_pause.timing.rate_bytes_per_sec.is_some(),
        "two real samples 300ms apart must already report a rate: {:?}",
        before_pause.timing
    );

    engine.pause(id).expect("pause");
    mid_gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Paused));

    // Read immediately, before the clock moves again: the pre-pause samples
    // are still within the freshness window here, so this specifically
    // proves the *phase* gate (not staleness) hides rate while paused — the
    // interrupted item's ring is not cleared until the next item start.
    let just_paused = engine.observation(id).expect("observation");
    assert!(
        just_paused.timing.rate_bytes_per_sec.is_none(),
        "no rate while paused, even with samples still fresh: {:?}",
        just_paused.timing
    );
    let elapsed_at_pause = match just_paused.timing.elapsed {
        ElapsedTime::Known(duration) => duration,
        ElapsedTime::Unavailable => panic!("a live job's elapsed time must be known"),
    };

    clock.advance(Duration::from_secs(600));
    let paused = engine.observation(id).expect("observation");
    assert!(
        paused.timing.rate_bytes_per_sec.is_none(),
        "no rate while paused: {:?}",
        paused.timing
    );
    match paused.timing.elapsed {
        ElapsedTime::Known(duration) => assert!(
            duration >= elapsed_at_pause + Duration::from_secs(600),
            "elapsed must keep counting through the pause: {duration:?}"
        ),
        ElapsedTime::Unavailable => panic!("a live job's elapsed time must be known"),
    }

    engine.resume(id).expect("resume");
    assert!(
        redo_gate.wait_until_entered(Duration::from_secs(10)),
        "resume must redo the interrupted item from its start"
    );
    let after_resume = engine.observation(id).expect("observation");
    assert!(
        after_resume.timing.rate_bytes_per_sec.is_none(),
        "only one fresh sample exists immediately after resume — the paused \
         600s cannot have been folded into a reported rate: {:?}",
        after_resume.timing
    );
    assert!(after_resume.timing.eta.is_none());
    match after_resume.timing.elapsed {
        ElapsedTime::Known(duration) => assert!(
            duration >= elapsed_at_pause + Duration::from_secs(600),
            "elapsed must not reset on resume"
        ),
        ElapsedTime::Unavailable => panic!("a live job's elapsed time must be known"),
    }

    redo_gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
}

/// Resolving a parked conflict and moving on to the next item resets rate
/// sampling — the file that streamed real bytes before the park cannot leak
/// its throughput into a different file's window (`operation-engine` spec:
/// "resume/item-provider transitions... reset rate sampling").
#[test]
fn conflict_resolution_and_transition_to_the_next_item_resets_rate_sampling() {
    let a = payload(3 * PROGRESS_STEP as usize);
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src/a.bin", a)
            .file_with_content("/src/b.bin", payload(64))
            .dir("/dst")
            .file_with_content("/dst/b.bin", payload(4))
            .build(),
    );
    let dst_a = vp("/dst/a.bin");
    let dst_b = vp("/dst/b.bin");
    // Larger threshold registered first — see the sibling test's comment
    // on why order matters for two `AfterBytes` hangs on the same path.
    let (mid, mid_gate) = FaultRule::hang(OpKind::WriteChunk);
    vfs.schedule(mid.on_path(&dst_a).after_bytes(PROGRESS_STEP + 500_000));
    let (early, early_gate) = FaultRule::hang(OpKind::WriteChunk);
    vfs.schedule(early.on_path(&dst_a).after_bytes(100));
    let (bhang, b_gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(bhang.on_path(&dst_b));

    let clock = SteppedClock::new();
    let engine = clocked_engine(&vfs, &clock);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/a.bin"), vp("/src/b.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit copy");

    assert!(early_gate.wait_until_entered(Duration::from_secs(10)));
    clock.advance(Duration::from_millis(300));
    early_gate.release();
    assert!(mid_gate.wait_until_entered(Duration::from_secs(10)));
    let before = engine.observation(id).expect("observation");
    assert!(
        before.timing.rate_bytes_per_sec.is_some(),
        "a.bin must already report a rate: {:?}",
        before.timing
    );
    mid_gate.release();

    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect("resolve conflict");

    assert!(
        b_gate.wait_until_entered(Duration::from_secs(10)),
        "must reach b.bin's write after the park resolves"
    );
    let after = engine.observation(id).expect("observation");
    let current = after.current_item.clone().expect("a current item on b.bin");
    assert!(current.path.ends_with("b.bin"));
    assert!(
        after.timing.rate_bytes_per_sec.is_none(),
        "a.bin's throughput must not leak into b.bin's fresh window: {:?}",
        after.timing
    );

    b_gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
}

/// The stepped clock advancing past freshness with no transferred bytes
/// expires rate/ETA on a plain read — and that read must not emit a
/// `JobEvent`: no timer per job (`operation-engine` spec: "Observation does
/// not amplify transfer events").
#[test]
fn a_stalled_provider_expires_rate_without_emitting_a_progress_event() {
    let big = payload(3 * PROGRESS_STEP as usize);
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src/big.bin", big)
            .dir("/dst")
            .build(),
    );
    let dst = vp("/dst/big.bin");
    // Larger threshold registered first — see
    // `pause_then_a_long_resume_does_not_reuse_a_stale_rate`'s comment on why
    // order matters for two `AfterBytes` hangs on the same path.
    let (mid, mid_gate) = FaultRule::hang(OpKind::WriteChunk);
    vfs.schedule(mid.on_path(&dst).after_bytes(PROGRESS_STEP + 500_000));
    let (early, early_gate) = FaultRule::hang(OpKind::WriteChunk);
    vfs.schedule(early.on_path(&dst).after_bytes(100));

    let clock = SteppedClock::new();
    let events = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&events);
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, move |_| {
        counted.fetch_add(1, Ordering::Relaxed);
    })
    .with_clock(Arc::clone(&clock) as Arc<dyn Clock>);

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/big.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");

    assert!(early_gate.wait_until_entered(Duration::from_secs(10)));
    clock.advance(Duration::from_millis(300));
    early_gate.release();
    assert!(mid_gate.wait_until_entered(Duration::from_secs(10)));
    let before = engine.observation(id).expect("observation");
    assert!(before.timing.rate_bytes_per_sec.is_some());

    // Past the five-second freshness bound the spec fixes — the behavior at
    // that boundary is what is under test, not a hand-copied number.
    clock.advance(Duration::from_secs(6));
    let before_events = events.load(Ordering::Relaxed);
    let stalled = engine.observation(id).expect("observation");
    assert!(
        stalled.timing.rate_bytes_per_sec.is_none(),
        "no fresh sample within the freshness window: {:?}",
        stalled.timing
    );
    assert!(stalled.timing.eta.is_none());
    assert_eq!(
        events.load(Ordering::Relaxed),
        before_events,
        "a read that computes freshness from the clock must not emit a JobEvent"
    );

    mid_gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
}

/// ETA needs a known byte total to divide by — a deferred plan not yet
/// scanned reports an unknown total, and observation must never manufacture
/// an ETA against it (`operation-engine` spec: "no ETA without a
/// denominator").
#[test]
fn eta_is_never_shown_without_a_known_byte_total() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(40))
            .dir("/dst")
            .build(),
    );
    let clock = SteppedClock::new();
    let (engine, gate) = gated_clocked_engine(&vfs, &clock, Held::Metadata, 0);
    let id = engine
        .submit_deferred(JobSpec::new(
            copy_one("/a.bin", "/dst"),
            ConflictPolicy::Fail,
        ))
        .expect("submit deferred");
    until("the scan to be held at its first metadata call", || {
        gate.arrivals() == 1
    });

    let mid = engine.observation(id).expect("observation");
    assert_eq!(mid.total, WorkTotal::Unknown);
    assert!(
        mid.timing.eta.is_none(),
        "no ETA can exist without a known total: {:?}",
        mid.timing
    );

    gate.open();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
}

/// A recovered job's elapsed time is unavailable until it actually resumes
/// running in this process — never a fabricated zero (`operation-engine`
/// spec: "unknown pre-recovery duration explicit").
#[test]
fn a_recovered_job_reports_elapsed_unavailable_until_it_resumes_in_this_process() {
    let journal_dir = tempfile::tempdir().expect("journal tempdir");
    let journal_path = journal_dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(20))
            .dir("/dst")
            .build(),
    );

    let id = {
        let gate = Gate::new(0);
        let provider = Arc::new(GatedProvider {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
            held: Held::Write,
        });
        let journal = Journal::open(&journal_path).expect("open journal");
        let engine =
            Engine::open(provider as Arc<_>, journal, |_| {}).expect("open durable engine");
        let id = engine
            .submit(JobSpec::new(
                copy_one("/a.bin", "/dst"),
                ConflictPolicy::Fail,
            ))
            .expect("submit copy");
        until("a.bin's write to hang", || gate.arrivals() == 1);
        id
    };

    let clock = SteppedClock::new();
    let gate = Gate::new(0);
    let provider = Arc::new(GatedProvider {
        inner: Arc::clone(&vfs),
        gate: Arc::clone(&gate),
        held: Held::Write,
    });
    let journal = Journal::open(&journal_path).expect("reopen journal");
    let recovered = Engine::open(provider as Arc<_>, journal, |_| {})
        .expect("reopen durable engine")
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>);

    let before = recovered.observation(id).expect("observation");
    assert_eq!(
        before.timing.elapsed,
        ElapsedTime::Unavailable,
        "pre-recovery elapsed time must be explicit, not a fabricated zero"
    );

    recovered
        .resume_recovered_job(id)
        .expect("resume recovered job");
    until("a.bin's redo to hang on its write", || gate.arrivals() == 1);

    let after = recovered.observation(id).expect("observation");
    match after.timing.elapsed {
        ElapsedTime::Known(_) => {}
        ElapsedTime::Unavailable => {
            panic!("elapsed must become known once the job resumes running in this process")
        }
    }

    gate.open();
    assert_eq!(recovered.wait(id), Some(JobState::Completed));
}
