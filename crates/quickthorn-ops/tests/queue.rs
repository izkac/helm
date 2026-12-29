//! The queue: control, progress, and what the medium holds afterwards.
//!
//! Concurrency tests are where flakiness lives, so nothing here sleeps and
//! waits for the best. Every test either blocks on [`Engine::wait`], which is
//! condvar-driven, or holds a job still with a scheduled fault until it has
//! asserted what it came to assert. `AGENTS.md`: assert work, not wall-clock.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_ops::{
    ConflictPolicy, Engine, ErrorPolicy, JobEvent, JobRequest, JobSpec, JobState, Progress,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{ListOptions, VPath, VfsError, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

/// A tree with ten files, so "four of ten" is a thing a test can say.
fn ten_files() -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for n in 0..10 {
        builder = builder.file_with_content(&format!("/src/f{n}.bin"), payload(100 + n));
    }
    Arc::new(builder.build())
}

/// Collected events, so a test can assert on the sequence the engine produced.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<JobEvent>>>);

impl Recorder {
    fn sink(&self) -> impl Fn(JobEvent) + Send + Sync + 'static {
        let events = Arc::clone(&self.0);
        move |event| events.lock().expect("lock").push(event)
    }

    fn events(&self) -> Vec<JobEvent> {
        self.0.lock().expect("lock").clone()
    }
}

fn engine(vfs: &Arc<FakeVfs>) -> (Engine, Recorder) {
    let recorder = Recorder::default();
    let engine = Engine::new(Arc::clone(vfs) as Arc<_>, recorder.sink());
    (engine, recorder)
}

/// A medium with a bug in one call.
struct PanicsOnDelete(Arc<FakeVfs>);

impl VfsProvider for PanicsOnDelete {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.0.capabilities()
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.0.metadata(path)
    }

    fn metadata_no_follow(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.0.metadata_no_follow(path)
    }

    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> Result<(), VfsError> {
        assert!(*path != vp("/src/f0.bin"), "simulated provider bug");
        self.0.delete(path, mode)
    }
}

/// F8: the job used to stay "Running" for ever, and the queue with it.
#[test]
fn a_panic_while_running_a_job_fails_it_and_lets_the_next_one_run() {
    let vfs = ten_files();
    let engine = Engine::new(Arc::new(PanicsOnDelete(Arc::clone(&vfs))), |_| {});
    let jobs = ["/src/f0.bin", "/src/f1.bin"].map(|path| {
        let request = JobRequest::Delete {
            targets: vec![vp(path)],
            recursive: false,
        };
        let spec = JobSpec::new(request, ConflictPolicy::Fail);
        engine.submit(spec).expect("submit")
    });
    assert_eq!(engine.wait(jobs[0]), Some(JobState::Failed));
    assert_eq!(engine.wait(jobs[1]), Some(JobState::Completed));
    let failures = engine.failures(jobs[0], 0, 10).expect("failures").failures;
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(vfs.metadata(&vp("/src/f0.bin")).is_ok());
}

fn copy_all(dst: &str) -> JobRequest {
    JobRequest::Copy {
        sources: (0..10).map(|n| vp(&format!("/src/f{n}.bin"))).collect(),
        destination: vp(dst),
    }
}

fn names(vfs: &FakeVfs, dir: &str) -> Vec<String> {
    let mut out: Vec<String> = vfs
        .list(&vp(dir), ListOptions::default())
        .expect("list")
        .map(|entry| entry.expect("entry").name.display())
        .collect();
    out.sort();
    out
}

/// Block until `predicate` holds, failing with a message rather than hanging.
///
/// The deadline bounds a *failure*: a passing run leaves as soon as the
/// condition is true, so this costs milliseconds when things work.
fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A provider that lets a fixed number of operations through and then blocks,
/// until the test says otherwise.
///
/// The engine is concurrent, so every test that wants to observe a job
/// *mid-run* needs it held still at a known point. `FaultRule::delay` cannot
/// do that: injected latency advances a `TestClock` and never touches wall
/// time, which is exactly right for the harness and useless here — the job
/// finishes before a pause can land, and the test passes or fails by luck.
///
/// So the hold is explicit. `arrive` counts operations and blocks the worker;
/// the test waits until the count reaches the point it cares about, does its
/// work, and opens the gate. Nothing sleeps and hopes.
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

    /// Called by the worker. Returns once this operation may proceed.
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

    /// Let everything through from now on.
    fn open(&self) {
        self.state.lock().expect("lock").open = true;
        self.changed.notify_all();
    }
}

/// Which operation the gate holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Opening a write handle — one arrival per item.
    Write,
    /// Reading one chunk — many arrivals within a single item, which is the
    /// only way to hold a job *inside* an item rather than between two.
    ReadChunk,
}

/// A read source that goes through the gate once per chunk.
struct GatedReads {
    inner: quickthorn_vfs::ReadHandle,
    gate: Arc<Gate>,
}

impl quickthorn_vfs::ReadSource for GatedReads {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, VfsError> {
        self.gate.arrive();
        self.inner.read(buf)
    }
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
        let handle = self.inner.read(path)?;
        if self.held == Held::ReadChunk {
            return Ok(quickthorn_vfs::ReadHandle::new(Box::new(GatedReads {
                inner: handle,
                gate: Arc::clone(&self.gate),
            })));
        }
        Ok(handle)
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

/// An engine over a gated provider, plus the gate.
fn gated_engine(vfs: &Arc<FakeVfs>, held: Held, allow: u64) -> (Engine, Arc<Gate>) {
    let gate = Gate::new(allow);
    let provider = Arc::new(GatedProvider {
        inner: Arc::clone(vfs),
        gate: Arc::clone(&gate),
        held,
    });
    (Engine::new(provider as Arc<_>, |_| {}), gate)
}

// ------------------------------------------------------------ the basics ---

#[test]
fn a_submitted_job_runs_and_reports_a_clean_completion() {
    let vfs = ten_files();
    let (engine, _events) = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    assert_eq!(names(&vfs, "/dst").len(), 10);
    let summary = engine.job(id).expect("job");
    assert_eq!(summary.progress.items_done, 10);
    assert_eq!(summary.progress.items_total, 10);
    assert_eq!(summary.failure_count, 0);
    assert!(summary.state.is_clean_success());
}

/// Submission must not block for the duration of the work. Proven by holding
/// the job at its first write and observing it running.
#[test]
fn submission_returns_before_the_work_is_done() {
    let vfs = ten_files();
    let (engine, gate) = gated_engine(&vfs, Held::Write, 0);

    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");

    // Held mid-run, and queries answer meanwhile — the whole point of a queue.
    until("the job to reach its first write", || gate.arrivals() == 1);
    assert_eq!(engine.job(id).expect("job").state, JobState::Running);
    assert_eq!(engine.jobs().len(), 1);
    assert_eq!(engine.aggregate().items_total, 10);

    gate.open();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
}

#[test]
fn a_request_that_cannot_mean_anything_is_refused_and_queues_nothing() {
    let vfs = ten_files();
    let (engine, _events) = engine(&vfs);

    let err = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/f0.bin")],
                destination: vp("/nowhere"),
            },
            ConflictPolicy::Fail,
        ))
        .expect_err("a missing destination cannot be copied into");
    assert!(matches!(
        err,
        quickthorn_ops::OpsError::InvalidRequest { .. }
    ));
    assert!(engine.jobs().is_empty(), "nothing may be queued");
}

// -------------------------------------------------------- pause and resume ---

/// A paused job stops advancing, and resuming continues from where it stopped
/// rather than starting over.
#[test]
fn a_paused_job_resumes_where_it_stopped_without_redoing_completed_items() {
    let vfs = ten_files();
    // Two writes through, then held: the job is stopped at a known item, not
    // at whichever one a timer happened to catch.
    let (engine, gate) = gated_engine(&vfs, Held::Write, 2);

    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");

    until("the job to reach the third write", || gate.arrivals() == 3);
    engine.pause(id).expect("pause");
    gate.open();
    until("the job to settle into paused", || {
        engine.job(id).is_some_and(|j| j.state == JobState::Paused)
    });

    let at_pause = engine.job(id).expect("job").progress.items_done;
    assert!(
        at_pause > 0 && at_pause < 10,
        "the pause must land partway, got {at_pause} of 10"
    );
    let landed = names(&vfs, "/dst").len();

    // Nothing moves while paused: no worker is running, so a second look
    // finds exactly what the first did.
    assert_eq!(engine.job(id).expect("job").progress.items_done, at_pause);
    assert_eq!(names(&vfs, "/dst").len(), landed);

    engine.resume(id).expect("resume");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let summary = engine.job(id).expect("job");
    assert_eq!(
        summary.progress.items_done, 10,
        "exactly ten items, so nothing already done was done again"
    );
    assert_eq!(names(&vfs, "/dst").len(), 10);
}

#[test]
fn resuming_a_job_that_is_not_paused_is_refused() {
    let vfs = ten_files();
    let (engine, _events) = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    engine.wait(id);

    let err = engine.resume(id).expect_err("a finished job cannot resume");
    assert!(matches!(
        err,
        quickthorn_ops::OpsError::InvalidRequest { .. }
    ));
}

// ----------------------------------------------------------------- cancel ---

#[test]
fn a_cancelled_job_stops_and_leaves_completed_items_alone() {
    let vfs = ten_files();
    let (engine, gate) = gated_engine(&vfs, Held::Write, 3);

    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    until("the job to reach the fourth write", || gate.arrivals() == 4);
    engine.cancel(id).expect("cancel");
    gate.open();
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));

    let landed = names(&vfs, "/dst");
    assert!(
        !landed.is_empty() && landed.len() < 10,
        "the cancel must land partway, got {} of 10",
        landed.len()
    );
    // Every file that did land is whole: cancellation stops between items and
    // abandons the one in flight, so nothing partial is published.
    for name in &landed {
        let n: usize = name
            .trim_start_matches('f')
            .trim_end_matches(".bin")
            .parse()
            .expect("fixture name");
        let bytes = vfs
            .read(&vp(&format!("/dst/{name}")))
            .expect("read")
            .read_to_end()
            .expect("drain");
        assert_eq!(bytes, payload(100 + n), "{name} must be whole");
    }
}

/// Cancelling mid-item must leave nothing at the destination and no staging
/// artefact — the in-flight write is abandoned, not truncated into place.
#[test]
fn cancelling_during_a_write_publishes_nothing_and_leaves_no_staging_slot() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/big.bin", payload(3_000_000))
            .dir("/dst")
            .build(),
    );
    // Enough chunks through to cross a progress step, then held: the item is
    // provably in flight with bytes already staged.
    let (engine, gate) = gated_engine(&vfs, Held::ReadChunk, 20);

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/big.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    until("the copy to be under way", || gate.arrivals() == 21);
    assert!(
        engine.job(id).expect("job").progress.bytes_done > 0,
        "bytes must already have moved"
    );
    engine.cancel(id).expect("cancel");
    gate.open();
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));

    assert!(
        vfs.metadata(&vp("/dst/big.bin")).is_err(),
        "an interrupted copy must publish nothing"
    );
    assert!(
        vfs.inspect(&vp("/dst")).expect("inspect").staged.is_empty(),
        "and must leave no staging slot behind"
    );
}

#[test]
fn cancelling_a_job_that_never_started_settles_it_immediately() {
    let vfs = ten_files();
    let (engine, gate) = gated_engine(&vfs, Held::Write, 0);

    let first = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    until("the first job to occupy the only slot", || {
        gate.arrivals() == 1
    });

    let second = engine
        .submit(JobSpec::new(
            JobRequest::Mkdir {
                path: vp("/dst/later"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.job(second).expect("job").state, JobState::Queued);

    engine.cancel(second).expect("cancel");
    assert_eq!(engine.wait(second), Some(JobState::Cancelled));
    assert!(
        vfs.metadata(&vp("/dst/later")).is_err(),
        "a cancelled queued job must never run"
    );

    gate.open();
    engine.wait(first);
    assert!(
        vfs.metadata(&vp("/dst/later")).is_err(),
        "and must not run when the slot frees either"
    );
}

/// Cancellation is terminal: a pause arriving afterwards must not resurrect a
/// job the caller has already given up on.
#[test]
fn a_pause_after_a_cancel_does_not_revive_the_job() {
    let vfs = ten_files();
    let (engine, gate) = gated_engine(&vfs, Held::Write, 0);

    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    until("the job to be held", || gate.arrivals() == 1);
    engine.cancel(id).expect("cancel");
    engine.pause(id).expect("pause");
    gate.open();
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));
}

// --------------------------------------------------------------- progress ---

#[test]
fn progress_reaches_exactly_the_totals_from_the_plan() {
    let vfs = ten_files();
    let (engine, _events) = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    engine.wait(id);

    let p = engine.job(id).expect("job").progress;
    assert_eq!(p.items_done, p.items_total);
    assert_eq!(p.bytes_done, p.bytes_total);
    assert_eq!(p.bytes_total, (0..10).map(|n| 100 + n).sum::<u64>());
}

/// A file large enough to cross several progress steps must report progress
/// *during* the item, not only when it finishes.
#[test]
fn a_large_copy_reports_progress_before_the_item_completes() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/big.bin", payload(5_000_000))
            .dir("/dst")
            .build(),
    );
    let (engine, gate) = gated_engine(&vfs, Held::ReadChunk, 20);

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/big.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    until("the copy to be held mid-item", || gate.arrivals() == 21);
    let mid = engine.job(id).expect("job").progress;
    assert!(
        mid.bytes_done > 0 && mid.items_done == 0,
        "bytes must be reported while the item is still running, got {mid:?}"
    );

    gate.open();
    engine.wait(id);
    assert_eq!(engine.job(id).expect("job").progress.bytes_done, 5_000_000);
}

#[test]
fn the_aggregate_counts_unfinished_jobs_and_forgets_finished_ones() {
    let vfs = ten_files();
    let (engine, _events) = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    engine.wait(id);

    assert_eq!(
        engine.aggregate(),
        Progress::default(),
        "a finished job must not keep contributing, or the aggregate climbs \
         forever and means nothing"
    );
}

/// A test clock that moves by a fixed step on every reading, so a job's
/// notification throttle (50 ms of the engine clock) sees the same times on
/// every run.
struct StepClock {
    now: Mutex<Instant>,
    step: Duration,
}

impl quickthorn_ops::Clock for StepClock {
    fn now(&self) -> Instant {
        let mut now = self.now.lock().expect("lock");
        let reading = *now;
        *now += self.step;
        reading
    }
}

/// Emission is byte- and item-driven, and its rate limit is measured on the
/// engine's clock, never on wall time — so the same job over the same fixture
/// on the same stepped clock produces the same sequence twice
/// (`operation-engine` spec: "Emission is reproducible").
#[test]
fn the_same_job_twice_produces_the_same_event_sequence() {
    let run = || {
        let vfs = ten_files();
        let recorder = Recorder::default();
        let clock = Arc::new(StepClock {
            now: Mutex::new(Instant::now()),
            step: Duration::from_millis(7),
        });
        let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, recorder.sink())
            .with_clock(clock as Arc<dyn quickthorn_ops::Clock>);
        let id = engine
            .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
            .expect("submit");
        engine.wait(id);
        // `wait` can return a moment before the worker hands the outcome to
        // the sink: read the sequence only once the job's final generation
        // has been notified.
        let last = engine.job(id).expect("job").generation;
        until("the final generation to be notified", || {
            recorder.events().last().map(|e| e.generation) == Some(last)
        });
        recorder
            .events()
            .into_iter()
            .map(|e| e.generation)
            .collect::<Vec<_>>()
    };
    assert_eq!(run(), run());
}

#[test]
fn every_event_carries_the_job_and_a_generation_that_only_grows() {
    let vfs = ten_files();
    let (engine, events) = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    engine.wait(id);

    let seen = events.events();
    assert!(!seen.is_empty());
    for event in &seen {
        assert_eq!(event.job, id);
    }
    for pair in seen.windows(2) {
        assert!(
            pair[1].generation > pair[0].generation,
            "generations must be strictly increasing, got {pair:?}"
        );
    }
}

/// The recovery property: a consumer that misses every event still learns
/// everything by asking.
#[test]
fn a_consumer_that_discards_every_event_recovers_by_querying() {
    let vfs = ten_files();
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_event| {});
    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    engine.wait(id);

    let summary = engine.job(id).expect("job");
    assert_eq!(summary.state, JobState::Completed);
    assert_eq!(summary.progress.items_done, 10);
}

// -------------------------------------------------------- failures & policy ---

#[test]
fn one_refused_item_leaves_the_rest_attempted_and_ends_with_errors() {
    let vfs = ten_files();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::Io {
                message: "permission denied".to_owned(),
            },
        )
        .on_path(&vp("/dst/f3.bin")),
    );
    let (engine, _events) = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let summary = engine.job(id).expect("job");
    assert_eq!(summary.failure_count, 1);
    assert_eq!(summary.progress.items_done, 10, "all ten were attempted");
    assert_eq!(names(&vfs, "/dst").len(), 9);
}

#[test]
fn stop_on_error_stops_at_the_first_failure() {
    let vfs = ten_files();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::Io {
                message: "permission denied".to_owned(),
            },
        )
        .on_path(&vp("/dst/f3.bin")),
    );
    let (engine, _events) = engine(&vfs);

    let id = engine
        .submit(
            JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail)
                .with_error_policy(ErrorPolicy::Stop),
        )
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Failed));
    assert!(
        names(&vfs, "/dst").len() < 9,
        "no item after the failure may be started"
    );
}

/// ADR-0002: a job over a hundred thousand entries must not answer a query
/// with a hundred thousand entries.
#[test]
fn failures_are_read_through_a_bounded_window_with_the_total_beside_it() {
    let vfs = ten_files();
    vfs.schedule(FaultRule::fail(
        OpKind::Write,
        VfsError::Io {
            message: "every write fails".to_owned(),
        },
    ));
    let (engine, _events) = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    engine.wait(id);

    let window = engine.failures(id, 0, 3).expect("window");
    assert_eq!(window.failures.len(), 3, "the window bounds the payload");
    assert_eq!(window.total, 10, "the total is reported beside it");

    let tail = engine.failures(id, 8, 100).expect("window");
    assert_eq!(tail.failures.len(), 2, "an offset past the end truncates");

    let past = engine.failures(id, 999, 10).expect("window");
    assert!(past.failures.is_empty());
    assert_eq!(past.total, 10);
}

/// A source the scan could not read is work the job will not do, so it belongs
/// in the failures rather than vanishing between the scan and the run.
#[test]
fn a_source_the_scan_could_not_read_is_reported_as_a_failure() {
    let vfs = ten_files();
    let (engine, _events) = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/f0.bin"), vp("/src/missing.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let window = engine.failures(id, 0, 10).expect("window");
    assert_eq!(window.total, 1);
    assert_eq!(window.failures[0].path, "/src/missing.bin");
}

// ------------------------------------------------------------ concurrency ---

/// The default is one at a time, so the queue is a queue.
#[test]
fn jobs_run_one_at_a_time_by_default_and_the_next_starts_when_a_slot_frees() {
    let vfs = ten_files();
    let (engine, _events) = engine(&vfs);

    let first = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    let second = engine
        .submit(JobSpec::new(
            JobRequest::Mkdir {
                path: vp("/dst/after"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    assert_eq!(engine.wait(first), Some(JobState::Completed));
    assert_eq!(engine.wait(second), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/dst/after")).is_ok());
}

#[test]
fn a_higher_concurrency_cap_still_finishes_every_job() {
    let vfs = ten_files();
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {}).with_max_concurrent(4);

    let ids: Vec<_> = (0..4)
        .map(|n| {
            engine
                .submit(JobSpec::new(
                    JobRequest::Mkdir {
                        path: vp(&format!("/dst/d{n}")),
                    },
                    ConflictPolicy::Fail,
                ))
                .expect("submit")
        })
        .collect();

    for id in ids {
        assert_eq!(engine.wait(id), Some(JobState::Completed));
    }
    assert_eq!(names(&vfs, "/dst"), vec!["d0", "d1", "d2", "d3"]);
}

#[test]
fn an_unknown_job_is_reported_rather_than_ignored() {
    let vfs = ten_files();
    let (engine, _events) = engine(&vfs);
    let ghost = quickthorn_api::JobId::new(999);

    assert!(engine.job(ghost).is_none());
    assert!(engine.failures(ghost, 0, 10).is_none());
    assert!(engine.wait(ghost).is_none());
    assert!(engine.pause(ghost).is_err());
    assert!(engine.cancel(ghost).is_err());
    assert!(engine.resume(ghost).is_err());
}

/// Dropping the engine must not leave a half-written file or a staging slot:
/// workers finish the item they are on and stop, rather than dying inside a
/// write.
#[test]
fn dropping_the_engine_leaves_nothing_partial_behind() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/big.bin", payload(2_000_000))
            .dir("/dst")
            .build(),
    );
    let gate = Gate::new(20);
    let provider = Arc::new(GatedProvider {
        inner: Arc::clone(&vfs),
        gate: Arc::clone(&gate),
        held: Held::ReadChunk,
    });

    {
        let engine = Engine::new(provider as Arc<_>, |_| {});
        engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/big.bin")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit");
        until("the copy to be held mid-item", || gate.arrivals() == 21);
    }

    // The worker is blocked inside the gate holding a write handle. Releasing
    // it lets the loop reach its next control check, where the drop's cancel
    // is waiting.
    gate.open();
    until("the worker to notice and stop", || {
        vfs.inspect(&vp("/dst")).expect("inspect").staged.is_empty()
    });
    assert!(
        vfs.metadata(&vp("/dst/big.bin")).is_err(),
        "an abandoned copy must publish nothing"
    );
}

/// The other order, and the one that matters more.
///
/// Pausing then cancelling is what a user does: they stop a copy to think
/// about it, then decide against it. If cancel only took effect from the
/// running state, the job would stay merely paused — still resumable, still
/// counted by the aggregate, and reported as something the user had already
/// abandoned.
#[test]
fn cancelling_a_paused_job_ends_it_rather_than_leaving_it_resumable() {
    let vfs = ten_files();
    let (engine, gate) = gated_engine(&vfs, Held::Write, 2);

    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    until("the job to reach the third write", || gate.arrivals() == 3);
    engine.pause(id).expect("pause");
    gate.open();
    until("the job to settle into paused", || {
        engine.job(id).is_some_and(|j| j.state == JobState::Paused)
    });

    engine.cancel(id).expect("cancel");
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));
    assert!(
        engine.resume(id).is_err(),
        "a cancelled job must not be resumable"
    );
    assert_eq!(
        engine.aggregate(),
        Progress::default(),
        "and must stop contributing to the aggregate"
    );
}

/// A job that skipped work did less than it was asked to, so it does not get
/// to report a clean success — a caller that cannot tell the two apart will
/// report a full copy that copied nine files out of ten.
#[test]
fn a_job_that_only_skipped_still_ends_with_errors() {
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for n in 0..10 {
        builder = builder.file_with_content(&format!("/src/f{n}.bin"), payload(100 + n));
    }
    // Three destinations are already occupied.
    for n in 0..3 {
        builder = builder.file_with_content(&format!("/dst/f{n}.bin"), b"theirs".to_vec());
    }
    let vfs = Arc::new(builder.build());
    let (engine, _events) = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Skip))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let summary = engine.job(id).expect("job");
    assert_eq!(summary.skipped, 3);
    assert_eq!(summary.failure_count, 0, "a skip is not a failure");
    assert!(!summary.state.is_clean_success());
    assert_eq!(
        vfs.read(&vp("/dst/f0.bin"))
            .expect("read")
            .read_to_end()
            .expect("drain"),
        b"theirs",
        "and the skipped destinations kept their own content"
    );
}

/// Cancelling a job that has been paused but whose worker has not yet noticed.
///
/// This is the window the previous test cannot reach: the control word says
/// paused, the worker is still inside an item, and `Engine::cancel` declines
/// to touch the record because a worker is live. The control word is the only
/// thing that can carry the cancel — so if `cancel` were a
/// compare-and-swap from *running* rather than an unconditional store, it
/// would silently fail here and the job would come to rest as merely paused:
/// resumable, and still counted, after the user gave up on it.
#[test]
fn cancelling_between_the_pause_and_the_workers_next_look_still_cancels() {
    let vfs = ten_files();
    let (engine, gate) = gated_engine(&vfs, Held::Write, 2);

    let id = engine
        .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
        .expect("submit");
    until("the worker to be held inside an item", || {
        gate.arrivals() == 3
    });

    // Both arrive while the worker is blocked, so neither can be observed by
    // it until the gate opens.
    engine.pause(id).expect("pause");
    engine.cancel(id).expect("cancel");
    gate.open();

    assert_eq!(engine.wait(id), Some(JobState::Cancelled));
    assert!(engine.resume(id).is_err());
}

/// The guard on a cross-device move's removals, exercised through the queue.
///
/// The engine carries its own copy of this check — the runner's `run_plan` has
/// one too, because only the caller knows what the job has done so far — so
/// covering it in one place leaves the other unproven. That is the whole
/// reason this test exists beside the `execute.rs` one rather than instead
/// of it.
#[test]
fn a_cross_device_move_through_the_queue_keeps_sources_whose_copies_failed() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/ok.bin", payload(64))
            .file_with_content("/src/doomed.bin", payload(64))
            .dir("/dst")
            .build(),
    );
    vfs.schedule(FaultRule::fail(
        OpKind::Rename,
        VfsError::CrossDevice {
            from: "/src".to_owned(),
            to: "/dst/src".to_owned(),
        },
    ));
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::Io {
                message: "the disk filled up".to_owned(),
            },
        )
        .on_path(&vp("/dst/src/doomed.bin")),
    );
    let (engine, _events) = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: vec![vp("/src")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    assert_eq!(
        vfs.read(&vp("/src/ok.bin"))
            .expect("read")
            .read_to_end()
            .expect("drain"),
        payload(64),
        "the source of a copy that succeeded must still survive: a half-moved \
         tree is not a state a user can reason about"
    );
    assert!(vfs.metadata(&vp("/src/doomed.bin")).is_ok());
    assert!(vfs.metadata(&vp("/src")).is_ok());
}

// ------------------------------------------------- shutdown vs cancellation ---

/// Dropping the engine **abandons** its jobs; it does not cancel them.
///
/// # Why this test lives here rather than in `journal.rs`
///
/// It is a durability claim — what the next process finds — but proving it
/// needs a worker held *mid-job* at the moment the engine goes away, and the
/// [`Gate`] that can do that lives in this file. So the journal comes here
/// rather than the gate going there.
///
/// # The bug it pins (FINDING-8)
///
/// `Engine::drop` used to call `Control::cancel`, which conflates two different
/// facts: **a user deciding to stop a job** and **a process ending**. The first
/// is terminal and must be durable — that is FINDING-6. The second is an
/// interruption, and the queue already has correct semantics for it: recovery
/// restores a non-terminal job as `Queued`. Cancelling on shutdown meant
/// `quickthorn-cli copy --queue DIR` without `--wait` — the fire-and-forget half of
/// the spec's requirement — submitted a job, returned exit 0 with an id, and
/// then journalled that job `Cancelled` from under the caller. Terminal, so
/// never reported by `queue recover` again, and never runnable: a job id the
/// caller could never redeem, for work that was never done.
///
/// # Why the wait at the end is not a sleep
///
/// The worker holds its own handle on the engine's shared state, so it outlives
/// the `Engine` value. What lets go of that state last is the worker thread —
/// and with it the event sink, which is this test's own closure. Dropping a
/// tombstone captured by that closure is therefore the exact moment the queue
/// stops moving, observable without guessing at a duration.
#[test]
fn dropping_the_engine_abandons_its_jobs_rather_than_cancelling_them() {
    struct Tombstone(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Tombstone {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();
    let gate = Gate::new(2);
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let id = {
        let provider = Arc::new(GatedProvider {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
            held: Held::Write,
        });
        let journal = quickthorn_ops::Journal::open(dir.path().join("queue.jsonl"))
            .expect("open the journal");
        let tombstone = Tombstone(Arc::clone(&stopped));
        let engine = Engine::open(provider as Arc<_>, journal, move |_| {
            // Captured so the sink owns it, and so it is dropped exactly when
            // the engine's last thread lets go.
            let _ = &tombstone;
        })
        .expect("open the engine");

        let id = engine
            .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
            .expect("submit");
        engine.resume_recovered();
        until("the job to reach its third write", || gate.arrivals() == 3);

        // The process going away, with a worker mid-job.
        drop(engine);
        gate.open();
        id
    };
    until("the engine's last thread to let go", || {
        stopped.load(std::sync::atomic::Ordering::SeqCst)
    });

    let journal =
        quickthorn_ops::Journal::open(dir.path().join("queue.jsonl")).expect("reopen the journal");
    let reopened = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {}).expect("reopen");
    assert_eq!(
        reopened.job(id).expect("the job must come back").state,
        JobState::Queued,
        "a process ending is an interruption, not a decision: the job must come \
         back runnable. `Cancelled` here is terminal, so nothing would ever \
         report or resume it again and the work could never be done"
    );

    // And it is genuinely runnable, which is the half a state name alone does
    // not prove.
    reopened.resume_recovered();
    assert_eq!(reopened.wait(id), Some(JobState::Completed));
    assert_eq!(
        names(&vfs, "/dst").len(),
        10,
        "the resumed job must finish what the shutdown interrupted"
    );
}

/// `Control`'s own precedence rule, exercised on the type rather than through
/// the engine.
///
/// # Why this is the pin, and the integration test below is not
///
/// `a_cancelled_job_stays_cancelled_across_a_shutdown` reads like the guard's
/// test and is not one: by the time its `drop(engine)` runs, the job is already
/// terminal with its `Terminal` record fsynced, so `abandon`'s refusal is never
/// what keeps it cancelled. Replacing the compare-exchange loop with a bare
/// store leaves that test — and every other test in both crates — green, which
/// is the definition of a pin that cannot fail.
///
/// Nor can the interleaving be reached through the engine at all today:
/// `Engine::drop` takes `&mut self`, so no `&self` method can overlap it (see
/// `Control::abandon`). So the two calls are made here directly, in both orders,
/// which is the only place the asymmetry is observable — and is where it belongs
/// anyway, since `Control` is `pub` and it is future callers the guard is for.
#[test]
fn an_abandon_never_downgrades_a_cancel_but_a_cancel_outranks_an_abandon() {
    let decided_first = quickthorn_ops::Control::default();
    decided_first.cancel();
    decided_first.abandon();
    assert_eq!(
        decided_first.state(),
        quickthorn_ops::ControlState::Cancelled,
        "a circumstance must not undo a decision: the shutdown would otherwise \
         journal nothing terminal, and the next open would resurrect as `Queued` \
         a job the user had stopped"
    );

    let shutdown_first = quickthorn_ops::Control::default();
    shutdown_first.abandon();
    shutdown_first.cancel();
    assert_eq!(
        shutdown_first.state(),
        quickthorn_ops::ControlState::Cancelled,
        "and a decision outranks a circumstance, which is the same direction \
         `pause` already yields in"
    );
}

/// A cancelled job stays cancelled across a shutdown.
///
/// A durability assertion, and a real one — it is **not** the pin for
/// `Control::abandon`'s precedence guard, which is
/// `an_abandon_never_downgrades_a_cancel_but_a_cancel_outranks_an_abandon`
/// above: here the job is already terminal and journalled before the drop, so
/// the guard never has to say no. What this covers is the composition — that
/// FINDING-6's durable cancel and FINDING-8's abandoning shutdown do not
/// interfere at the level a user meets them.
#[test]
fn a_cancelled_job_stays_cancelled_across_a_shutdown() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = ten_files();
    let gate = Gate::new(2);

    let id = {
        let provider = Arc::new(GatedProvider {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
            held: Held::Write,
        });
        let journal = quickthorn_ops::Journal::open(dir.path().join("queue.jsonl"))
            .expect("open the journal");
        let engine = Engine::open(provider as Arc<_>, journal, |_| {}).expect("open the engine");
        let id = engine
            .submit(JobSpec::new(copy_all("/dst"), ConflictPolicy::Fail))
            .expect("submit");
        engine.resume_recovered();
        until("the job to reach its third write", || gate.arrivals() == 3);

        // The user's decision, and then the process ending on top of it.
        engine.cancel(id).expect("cancel");
        gate.open();
        assert_eq!(engine.wait(id), Some(JobState::Cancelled));
        drop(engine);
        id
    };

    let journal =
        quickthorn_ops::Journal::open(dir.path().join("queue.jsonl")).expect("reopen the journal");
    let reopened = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {}).expect("reopen");
    assert_eq!(
        reopened.job(id).expect("the job must come back").state,
        JobState::Cancelled,
        "a cancel is a decision, and it outlives the process that made it \
         (FINDING-6) whether or not a shutdown landed on top of it"
    );
    assert!(
        reopened.resume(id).is_err(),
        "and it must still be unresumable afterwards"
    );
}

/// A job unparked by `resolve_conflict` while its pause switch is set must
/// still be handed to a worker — that is how a pause is *honoured*.
///
/// # Why this exists as an engine test
///
/// `startable` says a job may be started unless it has been **abandoned**, and
/// the obvious wider rule — "unless its switch says anything other than run" —
/// is wrong in a way nothing in this crate noticed: only two `quickthorn-cli` tests
/// caught it, and they caught it as a thirty-second timeout, because a job that
/// is never started simply sits at `Queued` forever. A slow hang in another
/// crate is a bad way to learn about an invariant of this one.
///
/// So this asserts it where it is decided and without waiting for anything:
/// `resolve_conflict` calls `start_ready` synchronously, and `start_ready` sets
/// `Running` under the jobs lock *before* it spawns the thread. So the state the
/// moment `resolve_conflict` returns already says whether a worker was started.
/// `Queued` there means it was not, and never will be.
#[test]
fn a_paused_job_that_is_unparked_is_still_started_so_the_pause_can_land() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/dst")
            .file_with_content("/src/a.bin", payload(64))
            .file_with_content("/src/b.bin", payload(96))
            // Occupied, so the job parks on its first item under `Ask`.
            .file_with_content("/dst/a.bin", payload(8))
            .build(),
    );
    let (engine, _events) = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/a.bin"), vp("/src/b.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));

    // Paused while parked: no worker is on it, so nothing can read the flag
    // until one is started again.
    engine.pause(id).expect("pause");
    engine
        .resolve_conflict(id, quickthorn_ops::ConflictDecision::Skip, false)
        .expect("resolve");

    assert_ne!(
        engine.job(id).expect("job").state,
        JobState::Queued,
        "unparking must have started a worker despite the pause switch: a job \
         nobody is running cannot notice it has been paused, so it would sit at \
         `Queued` for good — neither paused, nor progressing, nor reporting \
         anything a caller could act on"
    );
    assert_eq!(
        engine.wait(id),
        Some(JobState::Paused),
        "and the worker's first act is to read the pause and settle there"
    );
    assert!(
        vfs.metadata(&vp("/dst/b.bin")).is_err(),
        "stopping at the boundary means the item after the collision is \
         untouched"
    );
}
