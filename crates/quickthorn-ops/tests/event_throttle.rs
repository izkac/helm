//! Per-job source-side event throttle — task 6.1 of `copy-engine-throughput`
//! (design D7; operation-engine MODIFIED "Progress is reported per job and in
//! aggregate": "Emission is reproducible", "Emission rate is bounded without
//! losing the final state").
//!
//! Every test drives the engine through its own [`Clock`] seam, never real
//! time: a frozen clock puts a whole job inside one 50 ms interval, a clock
//! that jumps a full second per reading makes every interval elapse, and a
//! small fixed step gives a reproducible mix of both. Expected counts are
//! derived from the fixture or from an unthrottled-equivalent run of the same
//! job, never typed in.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::JobId;
use quickthorn_ops::{
    Clock, ConflictDecision, ConflictPolicy, Engine, ErrorPolicy, JobEvent, JobRequest, JobSpec,
    JobState,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError};

/// The spec's bound: at most one progress notification per this much of the
/// engine's clock.
const SPEC_INTERVAL: Duration = Duration::from_millis(50);
/// "Hundreds of items".
const FILES: usize = 300;
const WAIT: Duration = Duration::from_secs(10);

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn src(n: usize) -> VPath {
    vp(&format!("/src/f{n:03}.bin"))
}

fn dst(n: usize) -> VPath {
    vp(&format!("/dst/f{n:03}.bin"))
}

/// Distinct, index-derived bytes of an index-derived length.
fn content(n: usize) -> Vec<u8> {
    (0..(20 + n % 37))
        .map(|i| ((i * 31 + n) % 251) as u8)
        .collect()
}

fn fixture(width: usize) -> FakeVfs {
    let mut builder = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .parallel_items(width);
    for n in 0..FILES {
        builder = builder.file_with_content(&src(n).display(), content(n));
    }
    builder.build()
}

fn total_bytes() -> u64 {
    (0..FILES).map(|n| content(n).len() as u64).sum()
}

fn copy_all(policy: ConflictPolicy) -> JobSpec {
    JobSpec::new(
        JobRequest::Copy {
            sources: (0..FILES).map(src).collect(),
            destination: vp("/dst"),
        },
        policy,
    )
}

/// A clock that moves by `step` on every reading, plus whatever the test
/// adds. `step == 0` is a frozen clock.
struct StepClock {
    base: Instant,
    offset: Mutex<Duration>,
    step: Duration,
}

impl StepClock {
    fn new(step: Duration) -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            offset: Mutex::new(Duration::ZERO),
            step,
        })
    }

    fn frozen() -> Arc<Self> {
        Self::new(Duration::ZERO)
    }

    /// How far the engine's readings have moved this clock.
    fn elapsed(&self) -> Duration {
        *self.offset.lock().expect("lock")
    }
}

impl Clock for StepClock {
    fn now(&self) -> Instant {
        let mut offset = self.offset.lock().expect("lock");
        let now = self.base + *offset;
        *offset += self.step;
        now
    }
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<JobEvent>>>);

impl Recorder {
    fn sink(&self) -> impl Fn(JobEvent) + Send + Sync + 'static {
        let events = Arc::clone(&self.0);
        move |event| events.lock().expect("lock").push(event)
    }

    fn generations(&self, id: JobId) -> Vec<u64> {
        self.0
            .lock()
            .expect("lock")
            .iter()
            .filter(|event| event.job == id)
            .map(|event| event.generation)
            .collect()
    }
}

fn engine(vfs: FakeVfs, clock: &Arc<StepClock>) -> (Engine, Recorder) {
    let recorder = Recorder::default();
    let engine = Engine::new(Arc::new(vfs) as Arc<_>, recorder.sink())
        .with_clock(Arc::clone(clock) as Arc<dyn Clock>);
    (engine, recorder)
}

fn generation(engine: &Engine, id: JobId) -> u64 {
    engine.job(id).expect("job").generation
}

/// The notifications seen once the job's current generation has been
/// notified. `Engine::wait` can return a moment before the worker hands its
/// last event to the sink; a state that is *never* notified fails here at
/// the deadline.
fn notified_through_current(recorder: &Recorder, engine: &Engine, id: JobId) -> Vec<u64> {
    let deadline = Instant::now() + WAIT;
    loop {
        let seen = recorder.generations(id);
        let current = generation(engine, id);
        if seen.last() == Some(&current) {
            return seen;
        }
        assert!(
            Instant::now() < deadline,
            "the job's current generation {current} was never notified; saw {seen:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Run the whole copy and return (notified generations, final generation).
fn run_to_completion(width: usize, clock: &Arc<StepClock>) -> (Vec<u64>, u64) {
    let (engine, recorder) = engine(fixture(width), clock);
    let id = engine
        .submit(copy_all(ConflictPolicy::Fail))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let seen = notified_through_current(&recorder, &engine, id);
    (seen, generation(&engine, id))
}

fn assert_strictly_increasing(seen: &[u64]) {
    assert!(
        seen.windows(2).all(|pair| pair[1] > pair[0]),
        "notified generations must strictly grow: {seen:?}"
    );
}

// --------------------------------------------------------------- tests ---

/// (a) "Emission is reproducible": width one, the same fixture, the same
/// stepped clock — the same notification sequence, and that sequence really
/// is a throttled one (some changes coalesced, some intervals elapsed).
#[test]
fn the_same_width_one_job_on_the_same_stepped_clock_notifies_the_same_sequence() {
    let step = Duration::from_millis(7);
    let (first, first_final) = run_to_completion(1, &StepClock::new(step));
    let (second, second_final) = run_to_completion(1, &StepClock::new(step));

    assert_eq!(first, second, "same job, same clock, same notifications");
    assert_eq!(first_final, second_final);
    assert!(
        (first.len() as u64) < first_final,
        "coalescing must have dropped some generations from the notification \
         stream: {} notifications for {first_final} generations",
        first.len()
    );
    assert!(
        first.len() > 3,
        "with the clock stepping, intervals elapse mid-run and progress is \
         notified between queueing and the outcome: {first:?}"
    );
}

/// (b) "Emission rate is bounded": hundreds of item completions inside one
/// interval produce at most one notification between queueing and the
/// outcome — while the job's generation still advanced once per change,
/// exactly as far as a run where every interval elapses.
#[test]
fn hundreds_of_items_inside_one_interval_notify_progress_at_most_once() {
    // Every reading a full second apart: every change is its own interval,
    // so every generation is notified — the count of changes.
    let (every, changes) = run_to_completion(1, &StepClock::new(Duration::from_secs(1)));
    assert_eq!(
        every,
        (1..=changes).collect::<Vec<_>>(),
        "with every interval elapsed, each change is notified"
    );
    assert!(
        changes > FILES as u64,
        "each item checkpoint is a change: {changes} generations for {FILES} items"
    );

    let (seen, final_generation) = run_to_completion(1, &StepClock::frozen());
    assert_eq!(
        final_generation, changes,
        "the throttle suppresses notifications, never generation bumps"
    );
    assert_strictly_increasing(&seen);
    assert_eq!(seen.first(), Some(&1), "queueing is notified");
    assert_eq!(seen.last(), Some(&final_generation));
    let between = seen.len().saturating_sub(2);
    assert!(
        between <= 1,
        "at most one progress notification inside one interval, got {seen:?}"
    );
}

/// (c) The terminal outcome is notified immediately — inside the same frozen
/// interval — and carries the final generation, with progress at the plan's
/// totals.
#[test]
fn the_outcome_is_notified_at_once_with_the_final_generation_and_counts() {
    let clock = StepClock::frozen();
    let (engine, recorder) = engine(fixture(1), &clock);
    let id = engine
        .submit(copy_all(ConflictPolicy::Fail))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let seen = notified_through_current(&recorder, &engine, id);
    let job = engine.job(id).expect("job");
    assert_eq!(seen.last(), Some(&job.generation));
    assert_eq!(job.progress.items_done, FILES as u64);
    assert_eq!(job.progress.items_total, FILES as u64);
    assert_eq!(job.progress.bytes_done, total_bytes());
    assert_eq!(job.progress.bytes_total, total_bytes());
}

/// (d) A pause, and the run after resume, are notified immediately even
/// though the clock never leaves the interval the job started in.
#[test]
fn pause_and_resume_are_notified_inside_a_throttled_interval() {
    let held = FILES / 2;
    let vfs = fixture(1);
    let (hold, gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hold.on_path(&dst(held)));
    let clock = StepClock::frozen();
    let (engine, recorder) = engine(vfs, &clock);
    let id = engine
        .submit(copy_all(ConflictPolicy::Fail))
        .expect("submit");

    assert!(
        gate.wait_until_entered(WAIT),
        "item {held} reached its write"
    );
    engine.pause(id).expect("pause");
    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Paused));
    let paused = notified_through_current(&recorder, &engine, id);
    let paused_generation = generation(&engine, id);
    assert!(
        paused_generation > 3,
        "items ran before the pause, inside the same interval: {paused:?}"
    );

    engine.resume(id).expect("resume");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let seen = notified_through_current(&recorder, &engine, id);
    let final_generation = generation(&engine, id);
    let after_resume: Vec<u64> = seen
        .iter()
        .copied()
        .filter(|&g| g > paused_generation)
        .collect();
    assert_eq!(
        after_resume.len(),
        2,
        "running again is notified at once, then the outcome: {after_resume:?}"
    );
    assert!(after_resume[0] < final_generation);
    assert_eq!(after_resume[1], final_generation);
}

/// (d) Parking for a decision is notified immediately inside a throttled
/// interval, and so is running again once it is answered.
#[test]
fn a_park_and_its_answer_are_notified_inside_a_throttled_interval() {
    let taken = FILES / 2;
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for n in 0..FILES {
        builder = builder.file_with_content(&src(n).display(), content(n));
    }
    let vfs = builder
        .file_with_content(&dst(taken).display(), b"already here".to_vec())
        .build();
    let clock = StepClock::frozen();
    let (engine, recorder) = engine(vfs, &clock);
    let id = engine
        .submit(copy_all(ConflictPolicy::Ask))
        .expect("submit");

    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let parked = notified_through_current(&recorder, &engine, id);
    let parked_generation = generation(&engine, id);
    assert!(
        parked_generation > 3,
        "items ran before the park, inside the same interval: {parked:?}"
    );

    engine
        .resolve_conflict(id, ConflictDecision::Skip, false)
        .expect("resolve");
    let settled = engine.wait(id).expect("job");
    assert!(
        settled.is_terminal(),
        "the answered job ran out: {settled:?}"
    );
    let seen = notified_through_current(&recorder, &engine, id);
    let final_generation = generation(&engine, id);
    let after: Vec<u64> = seen
        .iter()
        .copied()
        .filter(|&g| g > parked_generation)
        .collect();
    assert_eq!(
        after.len(),
        2,
        "running again is notified at once, then the outcome: {after:?}"
    );
    assert_eq!(after[1], final_generation);
}

/// (e) A width-four batch obeys the same bound: inside one interval at most
/// one progress notification, the outcome still last and final.
#[test]
fn a_parallel_batch_inside_one_interval_notifies_progress_at_most_once() {
    let (seen, final_generation) = run_to_completion(4, &StepClock::frozen());
    assert_strictly_increasing(&seen);
    assert_eq!(seen.last(), Some(&final_generation));
    assert!(
        final_generation > FILES as u64,
        "every item checkpoint bumped the generation: {final_generation}"
    );
    assert!(
        seen.len().saturating_sub(2) <= 1,
        "at most one progress notification inside one interval, got {seen:?}"
    );
}

/// (e) With the clock moving, a width-four batch notifies no more often than
/// once per elapsed interval, besides queueing, running and the outcome.
#[test]
fn a_parallel_batch_on_a_moving_clock_notifies_at_most_once_per_interval() {
    let clock = StepClock::new(Duration::from_millis(1));
    let (engine, recorder) = engine(fixture(4), &clock);
    let id = engine
        .submit(copy_all(ConflictPolicy::Fail))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    // Read before any query below moves the clock further.
    let elapsed = clock.elapsed();
    let seen = notified_through_current(&recorder, &engine, id);
    let final_generation = generation(&engine, id);

    let intervals = (elapsed.as_nanos() / SPEC_INTERVAL.as_nanos()) as usize;
    assert!(
        seen.len() <= 3 + intervals,
        "{} notifications over {elapsed:?} ({intervals} intervals): {seen:?}",
        seen.len()
    );
    assert!(
        (seen.len() as u64) < final_generation,
        "coalescing dropped some of {final_generation} generations"
    );
    assert_eq!(seen.last(), Some(&final_generation));
}

/// A copy of every source under `ErrorPolicy::Stop`, with item `failing`'s
/// write refused.
fn failing_copy(width: usize, failing: usize) -> (FakeVfs, JobSpec) {
    let vfs = fixture(width);
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::Other {
                message: "injected write failure".to_owned(),
            },
        )
        .on_path(&dst(failing)),
    );
    let spec = copy_all(ConflictPolicy::Fail).with_error_policy(ErrorPolicy::Stop);
    (vfs, spec)
}

/// A stop-on-error failure ends the job with its final generation notified,
/// even though the stop touches the job twice inside one frozen interval
/// (the failing checkpoint, then the stop's own settle).
fn assert_stop_on_error_notifies_the_final_generation(width: usize) {
    let (vfs, spec) = failing_copy(width, FILES / 2);
    let clock = StepClock::frozen();
    let (engine, recorder) = engine(vfs, &clock);
    let id = engine.submit(spec).expect("submit");

    assert_eq!(engine.wait(id), Some(JobState::Failed));
    let seen = notified_through_current(&recorder, &engine, id);
    let job = engine.job(id).expect("job");
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(seen.last(), Some(&job.generation));
    assert!(
        job.progress.items_done < FILES as u64,
        "the stop left work undone: {:?}",
        job.progress
    );
}

/// Spec: "terminal outcomes SHALL be emitted immediately, never coalesced
/// away" — a serial stop-on-error failure.
#[test]
fn a_stop_on_error_failure_notifies_the_final_generation() {
    assert_stop_on_error_notifies_the_final_generation(1);
}

/// The same inside a parallel batch, whose stop is applied once the batch
/// drains.
#[test]
fn a_stop_on_error_failure_inside_a_batch_notifies_the_final_generation() {
    assert_stop_on_error_notifies_the_final_generation(4);
}

/// Spec: "Changes of job state ... SHALL be emitted immediately". A job
/// paused (notified), resumed and paused again before its worker reaches a
/// checkpoint — all inside one frozen interval — still has the second
/// `Paused` notified, although it equals the last state notified: the resume
/// in between was a state change that never touched the job.
#[test]
fn a_pause_after_a_resume_before_any_checkpoint_is_notified() {
    let held = FILES / 2;
    let mut builder = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .dir("/other")
        .dir("/dst2");
    for n in 0..FILES {
        builder = builder.file_with_content(&src(n).display(), content(n));
    }
    for n in 0..3 {
        builder = builder.file_with_content(&format!("/other/b{n}.bin"), content(n));
    }
    let vfs = builder.build();
    let (hold_a, gate_a) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hold_a.on_path(&dst(held)));
    let (hold_b, gate_b) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hold_b.on_path(&vp("/dst2/b0.bin")));
    let clock = StepClock::frozen();
    // The default concurrency of one is what keeps the resumed job queued
    // behind the blocker, so its re-pause lands before it runs anything.
    let (engine, recorder) = engine(vfs, &clock);

    let job = engine
        .submit(copy_all(ConflictPolicy::Fail))
        .expect("submit");
    assert!(
        gate_a.wait_until_entered(WAIT),
        "item {held} reached its write"
    );
    engine.pause(job).expect("pause");
    gate_a.release();
    assert_eq!(engine.wait(job), Some(JobState::Paused));
    let first_pause = *notified_through_current(&recorder, &engine, job)
        .last()
        .expect("the pause was notified");

    let blocker = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: (0..3).map(|n| vp(&format!("/other/b{n}.bin"))).collect(),
                destination: vp("/dst2"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit blocker");
    assert!(
        gate_b.wait_until_entered(WAIT),
        "the blocker holds the slot"
    );
    engine.resume(job).expect("resume");
    assert_eq!(
        engine.job(job).expect("job").state,
        JobState::Queued,
        "the resumed job waits behind the blocker"
    );
    engine.pause(job).expect("pause again");
    gate_b.release();
    assert_eq!(engine.wait(blocker), Some(JobState::Completed));

    assert_eq!(engine.wait(job), Some(JobState::Paused));
    let seen = notified_through_current(&recorder, &engine, job);
    assert!(
        seen.last().is_some_and(|&last| last > first_pause),
        "the second pause is a notification of its own: {seen:?}"
    );
}
