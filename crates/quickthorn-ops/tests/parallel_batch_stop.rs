//! Mid-batch stop rules — task 5.3 of `copy-engine-throughput`
//! (operation-engine: "Small independent items run in parallel within a
//! job" — "Pause stops dispatching mid-batch", "A stop-on-error failure
//! starts nothing new"; "A destination occupied at publication follows the
//! conflict policy").
//!
//! Every rule is driven deterministically with FakeVfs hang gates: items are
//! held inside the provider at chosen points, the stop is applied, and only
//! then are they released. "No further item started" is read from how many
//! `write` calls the provider saw, which counts every item that got as far
//! as opening its destination.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use crate::parallel_support;

use std::sync::Arc;
use std::time::Duration;

use parallel_support::{content, eventually, open_engine, read_journal, vp};
use quickthorn_api::JobId;
use quickthorn_ops::{
    scan, ConflictDecision, ConflictPolicy, Engine, ErrorPolicy, JobRequest, JobSpec, JobState,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError, VfsProvider};
use tempfile::TempDir;

const WIDTH: usize = 4;
const FILES: usize = 10;
const WAIT: Duration = Duration::from_secs(10);
const THEIRS: &[u8] = b"written by someone else after planning";

fn src(n: usize) -> VPath {
    vp(&format!("/src/f{n}.txt"))
}

fn dst(n: usize) -> VPath {
    vp(&format!("/dst/f{n}.txt"))
}

fn flat(width: usize) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .parallel_items(width);
    for n in 0..FILES {
        builder = builder.file_with_content(&src(n).display(), content(&src(n).display()));
    }
    Arc::new(builder.build())
}

fn copy_all(policy: ConflictPolicy, errors: ErrorPolicy) -> JobSpec {
    JobSpec::new(
        JobRequest::Copy {
            sources: (0..FILES).map(src).collect(),
            destination: vp("/dst"),
        },
        policy,
    )
    .with_error_policy(errors)
}

/// The plan is one copy per source, in source order — so item `n` is file
/// `n`. Asserted, not assumed: every index below relies on it.
fn assert_plan_is_file_per_item(vfs: &FakeVfs, spec: &JobSpec) {
    let plan = scan(vfs, spec).expect("plan");
    let targets: Vec<VPath> = plan
        .items()
        .iter()
        .map(|item| item.target().clone())
        .collect();
    assert_eq!(targets, (0..FILES).map(dst).collect::<Vec<_>>());
}

fn read(vfs: &FakeVfs, path: &VPath) -> Option<Vec<u8>> {
    vfs.read(path)
        .ok()
        .map(|mut handle| handle.read_to_end().expect("read"))
}

fn present(vfs: &FakeVfs) -> Vec<usize> {
    (0..FILES)
        .filter(|&n| read(vfs, &dst(n)).is_some())
        .collect()
}

fn generation(engine: &Engine, id: JobId) -> u64 {
    engine.job(id).expect("job").generation
}

/// Calls the `index`th scheduled rule saw.
fn calls(vfs: &FakeVfs, index: usize) -> u64 {
    vfs.fault_reports()[index].calls_seen
}

struct Queue {
    _dir: TempDir,
    journal: std::path::PathBuf,
    engine: Engine,
}

fn queue(vfs: &Arc<FakeVfs>) -> Queue {
    let dir = TempDir::new().expect("tempdir");
    let journal = dir.path().join("queue.jsonl");
    let engine = open_engine(Arc::clone(vfs) as Arc<_>, &journal);
    Queue {
        _dir: dir,
        journal,
        engine,
    }
}

// --------------------------------------------------------------- tests ---

/// "Pause stops dispatching mid-batch": nothing starts after the pause, the
/// running items settle, and resuming continues at the lowest item not
/// completed without running a completed one again.
#[test]
fn pausing_mid_batch_starts_nothing_more_and_resume_continues_at_the_lowest_unfinished_item() {
    let vfs = flat(WIDTH);
    let spec = copy_all(ConflictPolicy::Fail, ErrorPolicy::Continue);
    assert_plan_is_file_per_item(&vfs, &spec);
    let (hold, gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hold);
    let q = queue(&vfs);
    let id = q.engine.submit(spec).expect("submit");

    assert!(
        gate.wait_until_waiting(WIDTH, WAIT),
        "a full batch in flight"
    );
    q.engine.pause(id).expect("pause");
    gate.release();
    assert_eq!(q.engine.wait(id), Some(JobState::Paused));

    assert_eq!(
        calls(&vfs, 0),
        WIDTH as u64,
        "only the items already running when the pause landed reached the provider"
    );
    assert_eq!(
        vfs.in_flight_writes(),
        0,
        "an interrupted item leaves nothing staged"
    );
    let completed = present(&vfs);
    assert!(
        completed.iter().all(|&n| n < WIDTH),
        "only items that were in flight may have completed: {completed:?}"
    );
    let lowest_unfinished = (0..FILES)
        .find(|n| !completed.contains(n))
        .expect("the pause left work to do");
    let lines_before_resume = std::fs::read_to_string(&q.journal)
        .expect("journal")
        .lines()
        .count();

    q.engine.resume(id).expect("resume");
    assert_eq!(q.engine.wait(id), Some(JobState::Completed));
    for n in 0..FILES {
        assert_eq!(
            read(&vfs, &dst(n)),
            Some(content(&src(n).display())),
            "file {n}"
        );
    }
    assert_eq!(
        calls(&vfs, 0),
        (WIDTH + FILES - completed.len()) as u64,
        "a completed item is not written again; every other item is written once more"
    );
    let journal = read_journal(&q.journal, id);
    let first_after_resume = journal
        .serial_started
        .iter()
        .map(|(line, index)| (*line, vec![*index]))
        .chain(journal.batches.iter().cloned())
        .filter(|(line, _)| *line >= lines_before_resume)
        .min_by_key(|(line, _)| *line)
        .map(|(_, indices)| indices)
        .expect("resume started something");
    assert_eq!(
        first_after_resume.first(),
        Some(&lowest_unfinished),
        "resume starts at the lowest unfinished item"
    );
    assert!(
        first_after_resume.iter().all(|n| !completed.contains(n)),
        "resume never starts a completed item again: {first_after_resume:?}"
    );
}

/// Cancelling mid-batch: nothing more starts, the running items observe the
/// interruption, the job ends Cancelled with no staged artefact left.
#[test]
fn cancelling_mid_batch_starts_nothing_more_and_leaves_no_staging() {
    let vfs = flat(WIDTH);
    let spec = copy_all(ConflictPolicy::Fail, ErrorPolicy::Continue);
    assert_plan_is_file_per_item(&vfs, &spec);
    let (hold, gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hold);
    let q = queue(&vfs);
    let id = q.engine.submit(spec).expect("submit");

    assert!(
        gate.wait_until_waiting(WIDTH, WAIT),
        "a full batch in flight"
    );
    q.engine.cancel(id).expect("cancel");
    gate.release();
    assert_eq!(q.engine.wait(id), Some(JobState::Cancelled));

    assert_eq!(
        calls(&vfs, 0),
        WIDTH as u64,
        "nothing started after the cancel"
    );
    assert_eq!(vfs.in_flight_writes(), 0, "no staged write survives");
    assert!(vfs.inspect(&vp("/dst")).expect("inspect").staged.is_empty());
    let completed = present(&vfs);
    assert!(
        completed.iter().all(|&n| n < WIDTH),
        "only in-flight items may have completed: {completed:?}"
    );
}

/// "A publish-time collision under Ask parks the job" — inside a batch. Three
/// items meet an occupant; they settle middle, lowest, highest, so neither
/// "first parked" nor "last parked" names the lowest. The job parks on the
/// lowest, starts nothing after the first park, and after each resolution
/// the still-parked items run again.
#[test]
fn a_batch_parks_on_its_lowest_conflicting_item_and_resolution_reruns_the_parked_items() {
    let vfs = flat(WIDTH);
    let spec = copy_all(ConflictPolicy::Ask, ErrorPolicy::Continue);
    assert_plan_is_file_per_item(&vfs, &spec);
    let (lowest, middle, highest) = (1usize, 2usize, 3usize);
    // Rule 0: hold item 0 at its write, so the fourth worker stays busy and
    // cannot take a fifth item before the parks land.
    let (hold_first, first_gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hold_first.on_path(&dst(0)));
    let mut stat_gates = Vec::new();
    for n in [lowest, middle, highest] {
        vfs.schedule(FaultRule::occupy(OpKind::Read, &dst(n), THEIRS).on_path(&src(n)));
        // The runner looks at the occupant after the refused publish and
        // parks right after: holding that look holds the park. The first
        // look at the destination is the submission's own scan.
        let (stat, gate) = FaultRule::hang(OpKind::Metadata);
        vfs.schedule(stat.on_path(&dst(n)).after_calls(1));
        stat_gates.push((n, gate));
    }
    let q = queue(&vfs);
    let id = q.engine.submit(spec).expect("submit");

    assert!(first_gate.wait_until_waiting(1, WAIT));
    for (n, gate) in &stat_gates {
        assert!(
            gate.wait_until_waiting(1, WAIT),
            "item {n} reached its park"
        );
    }
    for n in [middle, lowest, highest] {
        let gate = &stat_gates.iter().find(|(m, _)| *m == n).expect("gate").1;
        let before = generation(&q.engine, id);
        gate.release();
        assert!(
            eventually(WAIT, || generation(&q.engine, id) > before),
            "item {n} settled"
        );
    }
    first_gate.release();
    assert_eq!(q.engine.wait(id), Some(JobState::AwaitingDecision));

    let parked = q.engine.job(id).expect("job").parked_on.expect("parked");
    assert_eq!(parked.target, dst(lowest).display(), "parks on the lowest");
    assert_eq!(parked.source, Some(src(lowest).display()));
    assert_eq!(present(&vfs), vec![0, lowest, middle, highest]);
    for n in [lowest, middle, highest] {
        assert_eq!(
            read(&vfs, &dst(n)).as_deref(),
            Some(THEIRS),
            "parking replaces nothing"
        );
    }
    assert!(
        (WIDTH..FILES).all(|n| read(&vfs, &dst(n)).is_none()),
        "nothing started after the first park"
    );

    // Overwrite answers the item parked on — only that one.
    q.engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect("resolve");
    assert_eq!(q.engine.wait(id), Some(JobState::AwaitingDecision));
    let parked = q
        .engine
        .job(id)
        .expect("job")
        .parked_on
        .expect("parked again");
    assert_eq!(
        parked.target,
        dst(middle).display(),
        "the other parked items run again and park again"
    );
    assert_eq!(
        read(&vfs, &dst(lowest)),
        Some(content(&src(lowest).display()))
    );

    q.engine
        .resolve_conflict(id, ConflictDecision::Skip, true)
        .expect("resolve the rest");
    assert_eq!(q.engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(
        read(&vfs, &dst(lowest)),
        Some(content(&src(lowest).display()))
    );
    for n in [middle, highest] {
        assert_eq!(
            read(&vfs, &dst(n)).as_deref(),
            Some(THEIRS),
            "occupant kept"
        );
    }
    for n in (0..FILES).filter(|n| ![lowest, middle, highest].contains(n)) {
        assert_eq!(
            read(&vfs, &dst(n)),
            Some(content(&src(n).display())),
            "file {n}"
        );
    }
    assert_eq!(vfs.in_flight_writes(), 0);
}

/// "A stop-on-error failure starts nothing new": the failure is observed
/// while three siblings are held in flight; once they are released they
/// complete, nothing else starts, and the job ends Failed.
#[test]
fn a_stop_policy_failure_starts_nothing_more_and_the_job_fails_once_in_flight_items_settle() {
    let vfs = flat(WIDTH);
    let spec = copy_all(ConflictPolicy::Fail, ErrorPolicy::Stop);
    assert_plan_is_file_per_item(&vfs, &spec);
    let failing = 1usize;
    // Rule 0 holds the failing item, rule 1 fails it, rule 2 holds everyone
    // (the failing item takes rule 0's gate: the first hang in order wins).
    let (hold_failing, failing_gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hold_failing.on_path(&dst(failing)));
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::Other {
                message: "injected write failure".to_owned(),
            },
        )
        .on_path(&dst(failing)),
    );
    let (hold_all, all_gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hold_all);
    let q = queue(&vfs);
    let id = q.engine.submit(spec).expect("submit");

    assert!(failing_gate.wait_until_waiting(1, WAIT));
    assert!(
        all_gate.wait_until_waiting(WIDTH - 1, WAIT),
        "a full batch in flight"
    );
    let before = generation(&q.engine, id);
    failing_gate.release();
    assert!(
        eventually(WAIT, || q.engine.job(id).expect("job").failure_count == 1
            && generation(&q.engine, id) > before),
        "the failure is recorded while its siblings are still held"
    );
    all_gate.release();
    assert_eq!(q.engine.wait(id), Some(JobState::Failed));

    assert_eq!(
        calls(&vfs, 2),
        WIDTH as u64,
        "no item started after the failure was observed"
    );
    let summary = q.engine.job(id).expect("job");
    assert_eq!(summary.failure_count, 1);
    assert_eq!(
        summary.progress.items_done, WIDTH as u64,
        "the in-flight items settled"
    );
    let settled: Vec<usize> = (0..WIDTH).filter(|&n| n != failing).collect();
    assert_eq!(present(&vfs), settled, "the in-flight siblings completed");
    assert_eq!(vfs.in_flight_writes(), 0);
}

/// A one-shot decision reaches exactly the item the user decided about. In
/// one batch, a pause interrupts a lower item L — which has met an occupant
/// of its own — while a higher item P parks under Ask. Resolving P with a
/// one-shot Overwrite replaces P's occupant only: L, although it now sits at
/// the cursor, runs under the job's own policy and asks about its occupant,
/// which survives, and P is not asked about again.
#[test]
fn a_one_shot_decision_reaches_only_the_parked_item_not_an_interrupted_lower_one() {
    let vfs = flat(WIDTH);
    let spec = copy_all(ConflictPolicy::Ask, ErrorPolicy::Continue);
    assert_plan_is_file_per_item(&vfs, &spec);
    let (lower, parked, held) = (0usize, 1usize, [2usize, 3]);
    // Both L and P meet an occupant that appears after planning.
    for n in [lower, parked] {
        vfs.schedule(FaultRule::occupy(OpKind::Read, &dst(n), THEIRS).on_path(&src(n)));
    }
    // L is held inside its copy (its write), so the pause interrupts it.
    let (hold_lower, lower_gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hold_lower.on_path(&dst(lower)));
    // The two other workers are held too, so nothing else moves.
    let held_gates: Vec<_> = held
        .iter()
        .map(|&n| {
            let (rule, gate) = FaultRule::hang(OpKind::Write);
            vfs.schedule(rule.on_path(&dst(n)));
            gate
        })
        .collect();
    // P's look at its occupant (after the scan's own look) holds its park.
    let (stat, park_gate) = FaultRule::hang(OpKind::Metadata);
    vfs.schedule(stat.on_path(&dst(parked)).after_calls(1));
    let q = queue(&vfs);
    let id = q.engine.submit(spec).expect("submit");

    assert!(lower_gate.wait_until_waiting(1, WAIT), "L is in flight");
    for gate in &held_gates {
        assert!(gate.wait_until_waiting(1, WAIT));
    }
    assert!(park_gate.wait_until_waiting(1, WAIT), "P reached its park");
    let before = generation(&q.engine, id);
    park_gate.release();
    assert!(
        eventually(WAIT, || generation(&q.engine, id) > before),
        "P parked while L is still in flight"
    );
    q.engine.pause(id).expect("pause");
    lower_gate.release();
    for gate in &held_gates {
        gate.release();
    }
    assert_eq!(q.engine.wait(id), Some(JobState::AwaitingDecision));
    let on = q.engine.job(id).expect("job").parked_on.expect("parked");
    assert_eq!(on.target, dst(parked).display());
    assert_eq!(read(&vfs, &dst(lower)).as_deref(), Some(THEIRS));
    assert_eq!(read(&vfs, &dst(parked)).as_deref(), Some(THEIRS));

    q.engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect("resolve P");
    assert_eq!(q.engine.wait(id), Some(JobState::Paused), "still paused");
    q.engine.resume(id).expect("resume");
    assert_eq!(q.engine.wait(id), Some(JobState::AwaitingDecision));

    assert_eq!(
        read(&vfs, &dst(parked)),
        Some(content(&src(parked).display())),
        "the decision replaced P's occupant"
    );
    assert_eq!(
        read(&vfs, &dst(lower)).as_deref(),
        Some(THEIRS),
        "L never received P's decision"
    );
    let on = q
        .engine
        .job(id)
        .expect("job")
        .parked_on
        .expect("parked on L");
    assert_eq!(
        on.target,
        dst(lower).display(),
        "L asks about its own occupant; P is not asked again"
    );

    q.engine
        .resolve_conflict(id, ConflictDecision::Skip, false)
        .expect("resolve L");
    assert_eq!(q.engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(read(&vfs, &dst(lower)).as_deref(), Some(THEIRS));
    for n in (0..FILES).filter(|&n| n != lower) {
        assert_eq!(
            read(&vfs, &dst(n)),
            Some(content(&src(n).display())),
            "file {n}"
        );
    }
    assert_eq!(vfs.in_flight_writes(), 0);
}

#[test]
fn supplied_name_reaches_only_the_parked_item_not_an_interrupted_lower_one() {
    let vfs = flat(WIDTH);
    let spec = copy_all(ConflictPolicy::Ask, ErrorPolicy::Continue);
    assert_plan_is_file_per_item(&vfs, &spec);
    let (lower, parked, held) = (0usize, 1usize, [2usize, 3]);
    for n in [lower, parked] {
        vfs.schedule(FaultRule::occupy(OpKind::Read, &dst(n), THEIRS).on_path(&src(n)));
    }
    let (hold_lower, lower_gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hold_lower.on_path(&dst(lower)));
    let held_gates: Vec<_> = held
        .iter()
        .map(|&n| {
            let (rule, gate) = FaultRule::hang(OpKind::Write);
            vfs.schedule(rule.on_path(&dst(n)));
            gate
        })
        .collect();
    let (stat, park_gate) = FaultRule::hang(OpKind::Metadata);
    vfs.schedule(stat.on_path(&dst(parked)).after_calls(1));
    let q = queue(&vfs);
    let id = q.engine.submit(spec).expect("submit");
    assert!(lower_gate.wait_until_waiting(1, WAIT));
    for gate in &held_gates {
        assert!(gate.wait_until_waiting(1, WAIT));
    }
    assert!(park_gate.wait_until_waiting(1, WAIT));
    let before = generation(&q.engine, id);
    park_gate.release();
    assert!(eventually(WAIT, || generation(&q.engine, id) > before));
    q.engine.pause(id).expect("pause");
    lower_gate.release();
    for gate in &held_gates {
        gate.release();
    }
    assert_eq!(q.engine.wait(id), Some(JobState::AwaitingDecision));
    let observed = q.engine.job(id).expect("job");
    assert_eq!(
        observed.parked_on.expect("parked P").target,
        dst(parked).display()
    );
    q.engine
        .resolve_conflict_named_observed(id, "chosen.txt", Some(observed.generation))
        .expect("name P");
    assert_eq!(q.engine.wait(id), Some(JobState::Paused));
    q.engine.resume(id).expect("resume");
    assert_eq!(q.engine.wait(id), Some(JobState::AwaitingDecision));
    assert_eq!(
        read(&vfs, &vp("/dst/chosen.txt")),
        Some(content(&src(parked).display())),
        "P receives the chosen name"
    );
    for n in [lower, parked] {
        assert_eq!(
            read(&vfs, &dst(n)).as_deref(),
            Some(THEIRS),
            "original occupant {n} survives"
        );
    }
    assert_eq!(
        q.engine
            .job(id)
            .expect("job")
            .parked_on
            .expect("L asks")
            .target,
        dst(lower).display()
    );
    q.engine
        .resolve_conflict(id, ConflictDecision::Skip, false)
        .expect("skip L");
    assert_eq!(q.engine.wait(id), Some(JobState::CompletedWithErrors));
    for n in (0..FILES).filter(|&n| n != lower && n != parked) {
        assert_eq!(read(&vfs, &dst(n)), Some(content(&src(n).display())));
    }
    assert_eq!(vfs.in_flight_writes(), 0);
}
