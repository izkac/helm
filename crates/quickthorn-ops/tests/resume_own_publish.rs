//! Resume recognises its own publication — task 9.3 of
//! `copy-engine-throughput` (finding F18; queue-persistence: "An item
//! published before the kill but not yet recorded complete is not redone";
//! crash-simulation: "A kill between publication and the completion record
//! resumes cleanly under every policy").
//!
//! # The kill
//!
//! Items publish atomically and the engine journals `Finished` afterwards. A
//! kill between the two leaves the item in flight in the journal while its
//! destination already holds its output. That state is produced here from a
//! real run rather than typed in: the job runs to completion through the real
//! engine, then its journal is cut to a **prefix** — every record up to the
//! item's start record (serial) or the batch record plus the completions that
//! landed before the kill (parallel) — and the destinations of in-flight items
//! that had not yet published are removed from the medium. A journal is
//! append-only, so a prefix ending on a record boundary is exactly what a
//! kill at that point leaves, and every `Finished` record kept still carries
//! the proof of the file its item published on this very medium.
//! `tests/recover_batch.rs` and `tests/recovery.rs` simulate their
//! kills the same way (journal written up to the kill point, medium in the
//! state the kill left it).
//!
//! # The oracle
//!
//! The same uninterrupted run, observed before its journal is cut: its
//! destination tree, its counters and its undo receipt (by effect shape — the
//! fake medium mints proofs from a revision counter).
//!
//! # Undo
//!
//! A recognised file gets no deletable undo effect, only the irreversible
//! fact a proofless publish gets: being in flight does not prove the item got
//! as far as publishing, so the file may have been the user's before the job
//! ([`an_identical_file_the_user_had_before_the_job_survives_undo`]). Undo of
//! such a job is unavailable and leaves every file in place.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use crate::parallel_support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parallel_support::{content, effect_shapes, file_rows, open_engine, read_journal, tree, vp};
use quickthorn_api::JobId;
use quickthorn_ops::{
    ConflictPolicy, Engine, FileOutcomeResult, FileOutcomeRow, JobRequest, JobSpec, JobState,
    WorkTotal,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{DeleteMode, MutationProof, VPath, VfsError, VfsProvider, WriteOptions};
use tempfile::TempDir;

/// The one job each fixture runs.
const JOB_ID: u64 = 1;

fn job() -> JobId {
    JobId::new(JOB_ID)
}
const FILES: usize = 5;
/// Wider than the plan, so every item of the job sits in one batch.
const WIDTH: usize = 8;

fn source(index: usize) -> VPath {
    vp(&format!("/src/f{index}.txt"))
}

fn target(index: usize) -> VPath {
    vp(&format!("/dst/f{index}.txt"))
}

fn medium(width: usize) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .parallel_items(width);
    for n in 0..FILES {
        let path = source(n).display();
        builder = builder.file_with_content(&path, content(&path));
    }
    Arc::new(builder.build())
}

fn copy_all(policy: ConflictPolicy) -> JobSpec {
    JobSpec::new(
        JobRequest::Copy {
            sources: (0..FILES).map(source).collect(),
            destination: vp("/dst"),
        },
        policy,
    )
}

/// What the uninterrupted run recorded.
#[derive(Debug)]
struct Oracle {
    tree: BTreeMap<String, Option<Vec<u8>>>,
    items_done: u64,
    items_total: u64,
    bytes_done: u64,
    bytes_total: u64,
    effects: Vec<(String, String)>,
}

/// The medium and journal a kill left, plus what the run before it recorded.
struct Killed {
    _dir: TempDir,
    vfs: Arc<FakeVfs>,
    journal: PathBuf,
    oracle: Oracle,
    /// Published before the kill, never recorded complete.
    published_unrecorded: BTreeSet<usize>,
}

/// Where the kill lands.
#[derive(Debug, Clone, Copy)]
enum KillPoint {
    /// Every item runs alone: killed after item 2 published, before its
    /// `Finished` record.
    Serial,
    /// One batch of all five items: two recorded complete, two published but
    /// not recorded, one in flight and not yet published.
    Batch,
    /// Every item runs alone: killed right after item 1's `Finished` record,
    /// so nothing is in flight.
    SerialAfterFinished,
}

fn write_prefix(from: &Path, to: &Path, lines: usize) {
    let text = std::fs::read_to_string(from).expect("read the full journal");
    let mut prefix: String = text.lines().take(lines).collect::<Vec<_>>().join("\n");
    prefix.push('\n');
    std::fs::write(to, prefix).expect("write the journal a kill leaves");
}

fn kill(point: KillPoint, policy: ConflictPolicy) -> Killed {
    let width = match point {
        KillPoint::Batch => WIDTH,
        KillPoint::Serial | KillPoint::SerialAfterFinished => 1,
    };
    let vfs = medium(width);
    let dir = TempDir::new().expect("tempdir");
    let full = dir.path().join("full.jsonl");
    let journal = dir.path().join("queue.jsonl");

    let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &full);
    let id = engine.submit(copy_all(policy)).expect("submit");
    assert_eq!(id, job());
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let summary = engine.job(id).expect("job");
    let oracle = Oracle {
        tree: tree(&*vfs, &vp("/dst")),
        items_done: summary.progress.items_done,
        items_total: summary.progress.items_total,
        bytes_done: summary.progress.bytes_done,
        bytes_total: summary.progress.bytes_total,
        effects: effect_shapes(engine.undo_facts(id).expect("facts").effects()),
    };
    drop(engine);

    let view = read_journal(&full, job());
    let (keep, published_unrecorded, unpublished): (usize, BTreeSet<usize>, BTreeSet<usize>) =
        match point {
            KillPoint::Serial => {
                assert!(view.batches.is_empty(), "width one runs every item alone");
                let (line, _) = view
                    .serial_started
                    .iter()
                    .find(|(_, index)| *index == 2)
                    .copied()
                    .expect("item 2 started");
                (line + 1, [2].into(), [3, 4].into())
            }
            KillPoint::SerialAfterFinished => {
                let line = view.finish(1).expect("item 1 finished once");
                (line + 1, BTreeSet::new(), [2, 3, 4].into())
            }
            KillPoint::Batch => {
                let [(line, items)] = view.batches.as_slice() else {
                    panic!("one batch of every item: {:?}", view.batches);
                };
                assert_eq!(*items, (0..FILES).collect::<Vec<_>>());
                let mut finished = view.finished.clone();
                finished.sort_unstable();
                // The first two completions, whichever items they were.
                let recorded: BTreeSet<usize> =
                    finished.iter().take(2).map(|(_, index)| *index).collect();
                assert_eq!(
                    finished.iter().take(2).map(|(l, _)| *l).collect::<Vec<_>>(),
                    vec![line + 1, line + 2],
                    "completions follow the batch record directly"
                );
                let rest: Vec<usize> = (0..FILES).filter(|n| !recorded.contains(n)).collect();
                let unpublished: BTreeSet<usize> = rest.iter().rev().take(1).copied().collect();
                let published: BTreeSet<usize> = rest
                    .iter()
                    .filter(|n| !unpublished.contains(n))
                    .copied()
                    .collect();
                (line + 3, published, unpublished)
            }
        };
    write_prefix(&full, &journal, keep);
    for &n in &unpublished {
        vfs.delete(&target(n), DeleteMode::Single)
            .expect("an unpublished destination is absent");
    }
    Killed {
        _dir: dir,
        vfs,
        journal,
        oracle,
        published_unrecorded,
    }
}

fn proof(vfs: &FakeVfs, n: usize) -> MutationProof {
    vfs.capture_mutation_proof(&target(n)).expect("proof")
}

fn reopen(killed: &Killed) -> Engine {
    open_engine(Arc::clone(&killed.vfs) as Arc<_>, &killed.journal)
}

fn names(vfs: &FakeVfs) -> Vec<String> {
    tree(vfs, &vp("/dst")).into_keys().collect()
}

/// The whole claim of the spec scenarios, for one kill point and one policy.
fn resumes_like_an_uninterrupted_run(point: KillPoint, policy: ConflictPolicy) {
    let killed = kill(point, policy);
    let what = format!("{point:?} kill under {policy:?}");
    assert!(
        !killed.published_unrecorded.is_empty(),
        "{what}: the fixture must leave a published, unrecorded item"
    );
    let before: BTreeMap<usize, MutationProof> = killed
        .published_unrecorded
        .iter()
        .map(|&n| (n, proof(&killed.vfs, n)))
        .collect();

    let engine = reopen(&killed);
    engine.resume_recovered();
    let state = engine.wait(job());
    let summary = engine.job(job()).expect("job");
    assert_eq!(
        state,
        Some(JobState::Completed),
        "{what}: {summary:?} failures {:?}",
        engine.failures(job(), 0, 10).map(|window| window.failures)
    );
    assert!(summary.parked_on.is_none(), "{what}: no conflict question");
    assert_eq!(summary.skipped, 0, "{what}: no extra skip");
    assert_eq!(summary.failure_count, 0, "{what}: no failure");

    // The uninterrupted final state, with no renamed duplicate.
    assert_eq!(
        tree(&*killed.vfs, &vp("/dst")),
        killed.oracle.tree,
        "{what}"
    );
    assert!(
        names(&killed.vfs).iter().all(|name| !name.contains("(2)")),
        "{what}: no renamed duplicate: {:?}",
        names(&killed.vfs)
    );
    // Recognised, not written again.
    for (&n, proof_before) in &before {
        assert_eq!(
            proof(&killed.vfs, n),
            *proof_before,
            "{what}: item {n}'s destination must not be published a second time"
        );
    }

    // Counters equal to the uninterrupted run.
    assert_eq!(
        summary.progress.items_done, killed.oracle.items_done,
        "{what}"
    );
    assert_eq!(
        summary.progress.items_total, killed.oracle.items_total,
        "{what}"
    );
    assert_eq!(
        summary.progress.bytes_done, killed.oracle.bytes_done,
        "{what}"
    );
    assert_eq!(
        summary.progress.bytes_total, killed.oracle.bytes_total,
        "{what}"
    );
    let observation = engine.observation(job()).expect("observation");
    assert_eq!(observation.file_outcomes.skipped, 0, "{what}");
    assert_eq!(observation.file_outcomes.failed, 0, "{what}");
    assert_eq!(observation.file_outcomes.pending, 0, "{what}");

    // A file-outcome row marked copied, with the bytes it holds.
    let rows = file_rows(&engine, job());
    for &n in &killed.published_unrecorded {
        let path = target(n).display();
        let row = rows
            .iter()
            .find(|row| matches!(row, FileOutcomeRow::Settled { path: p, .. } if *p == path))
            .unwrap_or_else(|| panic!("{what}: no settled row for {path}: {rows:?}"));
        let FileOutcomeRow::Settled {
            result,
            transferred,
            total,
            ..
        } = row
        else {
            unreachable!();
        };
        let len = content(&source(n).display()).len() as u64;
        assert_eq!(
            *result,
            FileOutcomeResult::Succeeded,
            "{what}: {path}: {row:?}"
        );
        assert_eq!(*transferred, WorkTotal::Known(len), "{what}: {path}");
        assert_eq!(*total, WorkTotal::Known(len), "{what}: {path}");
    }

    assert_recognised_without_undo(&engine, &killed.vfs, &killed.published_unrecorded, &what);
    // Every other effect is the one the uninterrupted run recorded.
    let recognised: Vec<String> = killed
        .published_unrecorded
        .iter()
        .map(|&n| target(n).display())
        .collect();
    let expected: Vec<(String, String)> = killed
        .oracle
        .effects
        .iter()
        .filter(|(_, path)| !recognised.contains(path))
        .cloned()
        .collect();
    assert_eq!(
        effect_shapes(engine.undo_facts(job()).expect("facts").effects()),
        expected,
        "{what}"
    );
    assert_eq!(
        tree(&*killed.vfs, &vp("/dst")),
        killed.oracle.tree,
        "{what}"
    );
}

/// A recognised file carries no deletable undo effect — recognition cannot
/// rule out that the file was there before the job — only the irreversible
/// fact a proofless publish gets, naming it. So undo is unavailable, says
/// why, and leaves the file in place.
fn assert_recognised_without_undo(
    engine: &Engine,
    vfs: &FakeVfs,
    recognised: &BTreeSet<usize>,
    what: &str,
) {
    let facts = engine.undo_facts(job()).expect("facts");
    let reasons = facts.unavailable_reasons();
    assert_eq!(reasons.len(), recognised.len(), "{what}: {reasons:?}");
    for &n in recognised {
        let path = target(n).display();
        assert!(
            reasons.iter().any(|reason| reason.contains(&path)
                && reason.contains("recognised after recovery as already copied")
                && reason.contains("undo leaves it in place")),
            "{what}: no reason names {path}: {reasons:?}"
        );
        assert!(
            facts
                .effects()
                .iter()
                .all(|effect| effect_shapes(std::slice::from_ref(effect))[0].1 != path),
            "{what}: {path} must carry no undo effect"
        );
    }
    let before = tree(vfs, &vp("/dst"));
    let refused = engine.submit_undo().expect_err("undo is unavailable");
    let refusal = refused.to_string();
    assert!(
        recognised
            .iter()
            .any(|&n| refusal.contains(&target(n).display())),
        "{what}: the refusal names a recognised file: {refusal}"
    );
    assert_eq!(
        tree(vfs, &vp("/dst")),
        before,
        "{what}: undo left every file in place"
    );
}

#[test]
fn a_serial_item_published_before_the_kill_resumes_cleanly_under_fail() {
    resumes_like_an_uninterrupted_run(KillPoint::Serial, ConflictPolicy::Fail);
}

#[test]
fn a_serial_item_published_before_the_kill_resumes_cleanly_under_ask() {
    resumes_like_an_uninterrupted_run(KillPoint::Serial, ConflictPolicy::Ask);
}

#[test]
fn a_serial_item_published_before_the_kill_resumes_cleanly_under_skip() {
    resumes_like_an_uninterrupted_run(KillPoint::Serial, ConflictPolicy::Skip);
}

#[test]
fn a_serial_item_published_before_the_kill_resumes_cleanly_under_rename() {
    resumes_like_an_uninterrupted_run(KillPoint::Serial, ConflictPolicy::Rename);
}

#[test]
fn a_serial_item_published_before_the_kill_resumes_cleanly_under_overwrite() {
    resumes_like_an_uninterrupted_run(KillPoint::Serial, ConflictPolicy::Overwrite);
}

#[test]
fn batch_items_published_before_the_kill_resume_cleanly_under_fail() {
    resumes_like_an_uninterrupted_run(KillPoint::Batch, ConflictPolicy::Fail);
}

#[test]
fn batch_items_published_before_the_kill_resume_cleanly_under_ask() {
    resumes_like_an_uninterrupted_run(KillPoint::Batch, ConflictPolicy::Ask);
}

#[test]
fn batch_items_published_before_the_kill_resume_cleanly_under_skip() {
    resumes_like_an_uninterrupted_run(KillPoint::Batch, ConflictPolicy::Skip);
}

#[test]
fn batch_items_published_before_the_kill_resume_cleanly_under_rename() {
    resumes_like_an_uninterrupted_run(KillPoint::Batch, ConflictPolicy::Rename);
}

#[test]
fn batch_items_published_before_the_kill_resume_cleanly_under_overwrite() {
    resumes_like_an_uninterrupted_run(KillPoint::Batch, ConflictPolicy::Overwrite);
}

/// F24: a kill between a move's rename and its completion record. The source
/// is gone and the target occupied by the moved file itself, which no policy
/// may treat as a collision.
#[test]
fn a_file_or_folder_moved_before_the_kill_resumes_cleanly_under_every_policy() {
    for policy in [
        ConflictPolicy::Fail,
        ConflictPolicy::Ask,
        ConflictPolicy::Skip,
        ConflictPolicy::Rename,
        ConflictPolicy::Overwrite,
    ] {
        for moved in ["/src/f1.txt", "/src/folder"] {
            let vfs = medium(1);
            vfs.mkdir(&vp("/src/folder")).expect("folder");
            let dir = TempDir::new().expect("tempdir");
            let (full, journal) = (dir.path().join("full"), dir.path().join("queue"));
            let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &full);
            let request = JobRequest::Move {
                sources: vec![source(0), vp(moved)],
                destination: vp("/dst"),
            };
            let id = engine
                .submit(JobSpec::new(request, policy))
                .expect("submit");
            assert_eq!(engine.wait(id), Some(JobState::Completed));
            drop(engine);
            let started = read_journal(&full, job()).serial_started;
            let (line, _) = started.iter().find(|(_, index)| *index == 1).expect("ran");
            write_prefix(&full, &journal, line + 1);
            let after = tree(&*vfs, &vp("/"));

            let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &journal);
            engine.resume_recovered();
            let state = engine.wait(job());
            let summary = engine.job(job()).expect("job");
            let what = format!("{moved} under {policy:?}: {summary:?}");
            assert_eq!(state, Some(JobState::Completed), "{what}");
            assert_eq!((summary.skipped, summary.failure_count), (0, 0), "{what}");
            assert_eq!(summary.progress.items_done, 2, "{what}");
            assert_eq!(tree(&*vfs, &vp("/")), after, "{what}");
        }
    }
}

/// A source someone else removed is not a finished move: the file at the
/// target is a different one, so the item must not be reported as moved.
#[test]
fn a_vanished_source_is_not_mistaken_for_a_finished_move() {
    let vfs = medium(1);
    let dir = TempDir::new().expect("tempdir");
    let (full, journal) = (dir.path().join("full"), dir.path().join("queue"));
    let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &full);
    let request = JobRequest::Move {
        sources: vec![source(0)],
        destination: vp("/dst"),
    };
    let id = engine
        .submit(JobSpec::new(request, ConflictPolicy::Fail))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    drop(engine);
    let started = read_journal(&full, job()).serial_started;
    write_prefix(&full, &journal, started[0].0 + 1);
    vfs.delete(&target(0), DeleteMode::Single).expect("remove");
    let mut other = vfs
        .write(&target(0), WriteOptions::default())
        .expect("another file");
    other.write_all(b"not the moved file").expect("write");
    other.finish().expect("finish");

    let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &journal);
    engine.resume_recovered();
    engine.wait(job());
    assert_eq!(engine.job(job()).expect("job").failure_count, 1);
}

/// On a medium that cannot refuse replacement, a recovered item still looks at
/// what is there and recognises its own publication.
#[test]
fn an_unsupported_no_replace_publish_recognises_its_own_publication() {
    let killed = kill(KillPoint::Serial, ConflictPolicy::Fail);
    let before = proof(&killed.vfs, 2);
    killed.vfs.schedule(
        FaultRule::fail(OpKind::NoReplacePublish, VfsError::no_replace_unsupported())
            .on_path(&target(2)),
    );
    let engine = reopen(&killed);
    engine.resume_recovered();
    let state = engine.wait(job());
    let summary = engine.job(job()).expect("job");
    assert_eq!(state, Some(JobState::Completed), "{summary:?}");
    assert_eq!(summary.failure_count, 0);
    assert_eq!(summary.skipped, 0);
    assert_eq!(tree(&*killed.vfs, &vp("/dst")), killed.oracle.tree);
    assert_eq!(proof(&killed.vfs, 2), before, "not published a second time");
    assert_eq!(summary.progress.bytes_done, killed.oracle.bytes_done);
    assert!(
        killed
            .vfs
            .fault_reports()
            .iter()
            .any(|report| report.calls_seen > 0),
        "the no-replace publish was refused as unsupported"
    );
}

/// Replace `/dst/f{n}.txt` with bytes that are not its source's.
fn clobber(vfs: &FakeVfs, n: usize) -> Vec<u8> {
    let theirs = format!("someone else's f{n}").into_bytes();
    let mut handle = vfs
        .write(&target(n), WriteOptions::default())
        .expect("open a replacing write");
    handle.write_all(&theirs).expect("write");
    handle.finish().expect("publish");
    theirs
}

fn read(vfs: &FakeVfs, path: &VPath) -> Vec<u8> {
    vfs.read(path)
        .expect("open read")
        .read_to_end()
        .expect("read")
}

/// Negative: an in-flight item whose destination holds different content is
/// a collision like any other.
#[test]
fn an_in_flight_item_over_different_content_still_fails_under_fail() {
    let killed = kill(KillPoint::Serial, ConflictPolicy::Fail);
    let theirs = clobber(&killed.vfs, 2);
    let engine = reopen(&killed);
    engine.resume_recovered();
    assert_eq!(engine.wait(job()), Some(JobState::CompletedWithErrors));
    let summary = engine.job(job()).expect("job");
    assert_eq!(summary.failure_count, 1);
    let failures = engine.failures(job(), 0, 10).expect("failures").failures;
    assert!(
        matches!(&failures[0].error, VfsError::AlreadyExists { .. }),
        "{failures:?}"
    );
    assert_eq!(read(&killed.vfs, &target(2)), theirs, "left alone");
}

/// Negative, under Ask: the job parks on it.
#[test]
fn an_in_flight_item_over_different_content_still_asks_under_ask() {
    let killed = kill(KillPoint::Serial, ConflictPolicy::Ask);
    let theirs = clobber(&killed.vfs, 2);
    let engine = reopen(&killed);
    engine.resume_recovered();
    assert_eq!(engine.wait(job()), Some(JobState::AwaitingDecision));
    let parked = engine
        .job(job())
        .expect("job")
        .parked_on
        .expect("parked on the collision");
    assert_eq!(parked.target, target(2).display());
    assert_eq!(read(&killed.vfs, &target(2)), theirs, "left alone");
}

/// Negative: a recovered item that was **not** in flight, over an identical
/// file it did not publish, still meets the policy — recognition is for the
/// item a kill interrupted, nothing else.
#[test]
fn a_recovered_item_not_in_flight_still_fails_over_an_identical_file() {
    let killed = kill(KillPoint::SerialAfterFinished, ConflictPolicy::Fail);
    // Items 2..4 had not started; put an identical copy of item 3's source at
    // its destination, as someone else might have.
    let path = source(3).display();
    let identical = content(&path);
    let mut handle = killed
        .vfs
        .write(&target(3), WriteOptions::default())
        .expect("open write");
    handle.write_all(&identical).expect("write");
    handle.finish().expect("publish");

    let engine = reopen(&killed);
    engine.resume_recovered();
    assert_eq!(engine.wait(job()), Some(JobState::CompletedWithErrors));
    let summary = engine.job(job()).expect("job");
    assert_eq!(summary.failure_count, 1);
    let failures = engine.failures(job(), 0, 10).expect("failures").failures;
    assert_eq!(failures[0].path, target(3).display());
    assert!(
        matches!(&failures[0].error, VfsError::AlreadyExists { .. }),
        "{failures:?}"
    );
}

/// How in-flight-ness reaches the engine: replay names the in-flight items by
/// plan index, from the records the journal already has — no new record, and
/// a journal with nothing in flight names none.
#[test]
fn replay_names_the_items_a_kill_left_in_flight_by_index() {
    let killed = kill(KillPoint::Batch, ConflictPolicy::Fail);
    let recovered = quickthorn_ops::replay(&killed.journal).expect("replay");
    let recovered_job = recovered
        .jobs
        .iter()
        .find(|entry| entry.id == job())
        .expect("the job");
    let expected: BTreeSet<usize> = (0..FILES)
        .filter(|n| !recovered_job.finished_beyond_cursor.contains(n) && *n >= recovered_job.cursor)
        .collect();
    assert_eq!(expected.len(), 3, "two recorded, three in flight");
    assert!(killed.published_unrecorded.is_subset(&expected));
    assert_eq!(
        recovered.in_flight_items.get(&JOB_ID),
        Some(&expected),
        "{:?}",
        recovered.in_flight_items
    );
    assert_eq!(recovered_job.in_flight.len(), expected.len());

    let quiet = kill(KillPoint::SerialAfterFinished, ConflictPolicy::Fail);
    let recovered = quickthorn_ops::replay(&quiet.journal).expect("replay");
    assert!(recovered.in_flight_items.is_empty());
}

/// The dangerous case recognition cannot rule out: the destination held an
/// identical file **before** the job. A durable Ask question stays unanswered
/// after reopen. A kill before that question's record leaves only an in-flight
/// item (the planned collision is not journaled), which recovery recognises as
/// done — and undo must not delete a file the user had before the job.
#[test]
fn an_identical_file_the_user_had_before_the_job_survives_undo() {
    let path = source(2).display();
    let theirs = content(&path);
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for n in 0..FILES {
        let path = source(n).display();
        builder = builder.file_with_content(&path, content(&path));
    }
    let vfs = Arc::new(
        builder
            .file_with_content(&target(2).display(), theirs.clone())
            .build(),
    );
    let dir = TempDir::new().expect("tempdir");
    let journal = dir.path().join("queue.jsonl");

    let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &journal);
    let id = engine
        .submit(copy_all(ConflictPolicy::Ask))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let parked = engine.job(id).expect("job").parked_on.expect("parked");
    assert_eq!(parked.target, target(2).display());
    let before = proof(&vfs, 2);
    drop(engine);
    let full_text = std::fs::read_to_string(&journal).expect("read full journal");
    let before_park = full_text
        .lines()
        .position(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .expect("journal record")
                .get("Parked")
                .is_some()
        })
        .expect("the real run durably parked");
    let predurable_journal = dir.path().join("before-question.jsonl");
    write_prefix(&journal, &predurable_journal, before_park);
    let in_flight = quickthorn_ops::replay(&journal)
        .expect("replay")
        .in_flight_items;
    assert_eq!(
        in_flight.get(&JOB_ID),
        Some(&BTreeSet::from([2])),
        "the parked item is left in flight: {in_flight:?}"
    );

    // The full modern journal retains an unanswered question. ResumeRecovered
    // cannot answer it, publish another item, or touch the user's occupant.
    let sources_before = tree(&*vfs, &vp("/src"));
    let destinations_before = tree(&*vfs, &vp("/dst"));
    let sibling_proofs = [proof(&vfs, 0), proof(&vfs, 1)];
    let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &journal);
    let summary = engine.job(id).expect("reopened job");
    assert_eq!(summary.state, JobState::AwaitingDecision);
    assert!(!summary.awaiting_resume);
    assert_eq!(
        summary.parked_on.expect("durable question").target,
        parked.target
    );
    engine.resume_recovered();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let summary = engine.job(id).expect("unanswered job");
    assert_eq!(
        summary.parked_on.expect("still unanswered").target,
        parked.target
    );
    assert!(!summary.awaiting_resume);
    assert_eq!((summary.skipped, summary.failure_count), (0, 0));
    assert_eq!(proof(&vfs, 2), before, "the user's file was not rewritten");
    assert_eq!(read(&vfs, &target(2)), theirs, "the user's bytes remain");
    assert_eq!(tree(&*vfs, &vp("/src")), sources_before);
    assert_eq!(tree(&*vfs, &vp("/dst")), destinations_before);
    drop(engine);
    assert_eq!(
        std::fs::read_to_string(&journal).expect("full journal after resume"),
        full_text,
        "ResumeRecovered did not append an answer"
    );

    // A separate honest prefix ends immediately before Parked. It preserves
    // every earlier start/completion and the same medium, including the user's
    // pre-existing file; only this crash boundary permits recognition.
    let recovered = quickthorn_ops::replay(&predurable_journal).expect("replay prefix");
    assert_eq!(
        recovered.in_flight_items.get(&JOB_ID),
        Some(&BTreeSet::from([2]))
    );
    assert!(recovered.jobs.iter().all(|entry| entry.parked.is_none()));
    let engine = open_engine(Arc::clone(&vfs) as Arc<_>, &predurable_journal);
    engine.resume_recovered();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let summary = engine.job(id).expect("job");
    assert!(summary.parked_on.is_none());
    assert_eq!((summary.skipped, summary.failure_count), (0, 0));
    assert_eq!(proof(&vfs, 2), before, "the user's file was not rewritten");
    assert_eq!(tree(&*vfs, &vp("/src")), sources_before);
    assert_eq!(tree(&*vfs, &vp("/dst")), sources_before);
    assert_eq!([proof(&vfs, 0), proof(&vfs, 1)], sibling_proofs);

    assert_recognised_without_undo(&engine, &vfs, &BTreeSet::from([2]), "pre-existing file");
    assert_eq!(
        read(&vfs, &target(2)),
        theirs,
        "the user's file survives undo"
    );
}
