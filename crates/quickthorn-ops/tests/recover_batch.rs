//! Recovered jobs skip items finished out of order — task 4.2 of
//! `copy-engine-throughput` (queue-persistence: "The checkpoint is the item
//! boundary", "A killed process leaves no orphan staging artefact";
//! operation-engine: "Operation observation preserves deterministic work
//! accounting").
//!
//! The kill is simulated the way `tests/journal_batch.rs` and
//! `tests/recovery.rs` do it: the journal a killed batch leaves behind is
//! written record by record — `Journal::starting_batch` (the real writer) for
//! the batch, today's exact `Finished` JSON for the items that completed —
//! and the staging artefacts a kill leaves are real in-flight writes on the
//! medium, opened under the journaled tags and leaked so nothing but recovery
//! can clean them up. The real engine then reopens that queue and resumes it.
//! Every expected value is computed from the fixture, never typed in.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;

use quickthorn_api::JobId;
use quickthorn_ops::{
    Engine, FileOutcomeRow, JobState, Journal, ProviderIdentity, WorkTotal, MAX_FILE_OUTCOME_WINDOW,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{StagingTag, VPath, VfsError, VfsName, VfsProvider, WriteOptions};
use tempfile::TempDir;

// ------------------------------------------------------------- fixture ---

const JOB: u64 = 1;
/// Items in the plan; the batch covers all of them.
const ITEMS: usize = 5;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn source(index: usize) -> VPath {
    vp(&format!("/src/f{index}.bin"))
}

fn target(index: usize) -> VPath {
    vp(&format!("/dst/f{index}.bin"))
}

/// The tag the engine itself gives item `index` of job `JOB`.
fn tag(index: usize) -> String {
    format!("j{JOB}-i{index}")
}

/// Distinct, index-derived source bytes of distinct lengths.
fn payload(index: usize) -> Vec<u8> {
    vec![b'a' + index as u8; 10 + 7 * index]
}

/// What a completed batch item published before the kill — deliberately not
/// its source bytes, so a second execution (which would copy the source over
/// it under `Overwrite`) is visible in the destination.
fn published_before_kill(index: usize) -> Vec<u8> {
    format!("published before the kill: item {index}").into_bytes()
}

fn append_line(path: &Path, value: &serde_json::Value) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open journal for raw append");
    serde_json::to_writer(&mut file, value).expect("encode raw record");
    file.write_all(b"\n").expect("terminate raw record");
}

fn path_record(path: &VPath) -> serde_json::Value {
    let segments: Vec<String> = path.segments().iter().map(VfsName::display).collect();
    serde_json::json!({ "segments": segments, "exact": true })
}

/// `Version(3)` and a planned `Overwrite` copy of `/src/f0..f4` into `/dst`,
/// in the shape `Journal::open` + `Journal::submitted` write today.
fn planned_job(path: &Path) {
    append_line(path, &serde_json::json!({ "Version": 3 }));
    append_line(
        path,
        &serde_json::json!({
            "Submitted": {
                "deferred_scan": false,
                "job": JOB,
                "request": { "Copy": {
                    "sources": (0..ITEMS).map(|n| path_record(&source(n))).collect::<Vec<_>>(),
                    "destination": path_record(&vp("/dst")),
                } },
                "conflict": "Overwrite",
                "error": "Continue",
            }
        }),
    );
    for n in 0..ITEMS {
        append_line(
            path,
            &serde_json::json!({
                "Item": {
                    "job": JOB,
                    "action": "CopyFile",
                    "source": path_record(&source(n)),
                    "target": path_record(&target(n)),
                    "bytes": payload(n).len() as u64,
                    "guarded": false,
                    "is_dir": false,
                }
            }),
        );
    }
    append_line(path, &serde_json::json!({ "Planned": { "job": JOB } }));
}

/// One batch record for `indices`, through the real writer.
fn start_batch(path: &Path, indices: &[usize]) {
    let tags: Vec<String> = indices.iter().map(|&i| tag(i)).collect();
    let targets: Vec<VPath> = indices.iter().map(|&i| target(i)).collect();
    let items: Vec<(usize, &str, &VPath)> = indices
        .iter()
        .zip(&tags)
        .zip(&targets)
        .map(|((&i, t), d)| (i, t.as_str(), d))
        .collect();
    let mut journal = Journal::open(path).expect("open journal for a batch");
    journal
        .starting_batch(JobId::new(JOB), &items)
        .expect("write the batch record");
}

/// Today's `Journal::finished` record for a completed copy.
fn finished(path: &Path, index: usize) {
    append_line(
        path,
        &serde_json::json!({
            "Finished": {
                "job": JOB,
                "index": index,
                "outcome": "Done",
                "bytes": payload(index).len() as u64,
                "effects": [],
                "unavailable_reasons": [],
            }
        }),
    );
}

/// The medium a kill leaves: sources, the completed items' published
/// destinations, and an in-flight write under its journaled tag for every
/// batch item that had not completed.
fn killed_medium(finished_items: &BTreeSet<usize>) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for n in 0..ITEMS {
        builder = builder.file_with_content(&format!("/src/f{n}.bin"), payload(n));
    }
    for &n in finished_items {
        builder = builder.file_with_content(&format!("/dst/f{n}.bin"), published_before_kill(n));
    }
    let vfs = Arc::new(builder.build());
    for n in (0..ITEMS).filter(|n| !finished_items.contains(n)) {
        let mut handle = vfs
            .write(
                &target(n),
                WriteOptions {
                    staging_tag: Some(StagingTag::new(tag(n)).expect("tag")),
                    ..Default::default()
                },
            )
            .expect("stage an in-flight write");
        handle
            .write_all(&payload(n)[..payload(n).len() / 2])
            .expect("half the bytes");
        // Leaked on purpose: the kill must be the only reason nothing
        // cleans it up.
        std::mem::forget(handle);
    }
    vfs
}

/// A batch of all five items, killed after items 1 and 3 completed.
struct KilledBatch {
    _dir: TempDir,
    journal: std::path::PathBuf,
    vfs: Arc<FakeVfs>,
    finished: BTreeSet<usize>,
}

fn killed_batch() -> KilledBatch {
    let dir = TempDir::new().expect("tempdir");
    let journal = dir.path().join("queue.jsonl");
    let batch: Vec<usize> = (0..ITEMS).collect();
    let finished_items: BTreeSet<usize> = [3usize, 1].into_iter().collect();

    planned_job(&journal);
    start_batch(&journal, &batch);
    // Out of index order, as a parallel batch completes.
    for &n in finished_items.iter().rev() {
        finished(&journal, n);
    }
    let vfs = killed_medium(&finished_items);
    assert_eq!(
        vfs.in_flight_writes(),
        ITEMS - finished_items.len(),
        "fixture must leave one artefact per unfinished batch item"
    );
    KilledBatch {
        _dir: dir,
        journal,
        vfs,
        finished: finished_items,
    }
}

fn reopen(killed: &KilledBatch) -> Engine {
    Engine::open_with_provider_identity(
        Arc::clone(&killed.vfs) as Arc<_>,
        ProviderIdentity::new("fake:recover-batch"),
        Journal::open(&killed.journal).expect("reopen journal"),
        |_| {},
    )
    .expect("reopen engine")
}

fn read(vfs: &FakeVfs, path: &VPath) -> Vec<u8> {
    vfs.read(path)
        .expect("read must open")
        .read_to_end()
        .expect("read must drain")
}

// --------------------------------------------------------------- tests ---

/// queue-persistence "Items completed out of order are not redone" and "One
/// durable write covers a batch of items".
#[test]
fn a_recovered_batch_never_rewrites_items_that_finished_out_of_order() {
    let killed = killed_batch();
    let unfinished: Vec<usize> = (0..ITEMS)
        .filter(|n| !killed.finished.contains(n))
        .collect();

    let engine = reopen(&killed);
    assert_eq!(
        killed.vfs.in_flight_writes(),
        0,
        "opening the engine discards every unfinished item of the batch"
    );
    let id = JobId::new(JOB);
    engine.resume_recovered();
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    for &n in &killed.finished {
        assert_eq!(
            read(&killed.vfs, &target(n)),
            published_before_kill(n),
            "item {n} was recorded complete before the kill and must not be \
             executed again"
        );
    }
    for &n in &unfinished {
        assert_eq!(
            read(&killed.vfs, &target(n)),
            payload(n),
            "item {n} had not completed and must be executed"
        );
    }
    assert_eq!(
        killed.vfs.in_flight_writes(),
        0,
        "no staging artefact remains"
    );
    assert!(killed
        .vfs
        .inspect(&vp("/dst"))
        .expect("inspect")
        .staged
        .is_empty());

    let summary = engine.job(id).expect("job");
    let plan_bytes: u64 = (0..ITEMS).map(|n| payload(n).len() as u64).sum();
    assert_eq!(summary.progress.items_total, ITEMS as u64);
    assert_eq!(
        summary.progress.items_done, ITEMS as u64,
        "each item counted exactly once, finished-ahead ones included"
    );
    assert_eq!(summary.progress.bytes_total, plan_bytes);
    assert_eq!(summary.progress.bytes_done, plan_bytes);

    let observation = engine.observation(id).expect("observation");
    assert_eq!(observation.file_outcomes.pending, 0);
    assert_eq!(
        observation.file_outcomes.succeeded,
        unfinished.len() as u64,
        "only the items run in this process have a known outcome"
    );
}

/// operation-engine "Operation observation preserves deterministic work
/// accounting": before resume, a recovered job's pending view lists exactly
/// the items that still have to run, never one recorded complete.
#[test]
fn a_recovered_batch_lists_only_its_unfinished_items_as_pending() {
    let killed = killed_batch();
    let unfinished: Vec<usize> = (0..ITEMS)
        .filter(|n| !killed.finished.contains(n))
        .collect();
    let engine = reopen(&killed);
    let id = JobId::new(JOB);

    let observation = engine.observation(id).expect("observation");
    assert_eq!(observation.file_outcomes.pending, unfinished.len() as u64);

    let window = engine
        .file_outcomes(id, 0, MAX_FILE_OUTCOME_WINDOW)
        .expect("window");
    assert_eq!(window.total, ITEMS as u64);
    let settled = killed.finished.len();
    // Completed before the restart: no retained detail, never a guess.
    for (position, row) in window.rows[..settled].iter().enumerate() {
        assert!(
            matches!(row, FileOutcomeRow::Expired),
            "settled position {position}: {row:?}"
        );
    }
    let pending: Vec<(String, WorkTotal)> = window.rows[settled..]
        .iter()
        .map(|row| match row {
            FileOutcomeRow::Pending { path, total } => (path.clone(), *total),
            other => panic!("expected a pending row, got {other:?}"),
        })
        .collect();
    let expected: Vec<(String, WorkTotal)> = unfinished
        .iter()
        .map(|&n| {
            (
                target(n).display(),
                WorkTotal::Known(payload(n).len() as u64),
            )
        })
        .collect();
    assert_eq!(pending, expected);
}

/// queue-persistence "One durable write covers a batch of items": engine open
/// discards the staging artefact of every unfinished batch item — several
/// tags from one journal line — and leaves a completed item's destination
/// alone.
#[test]
fn engine_open_discards_every_unfinished_item_of_one_batch_record() {
    let killed = killed_batch();
    let before = killed.vfs.inspect(&vp("/dst")).expect("inspect");
    let staged_before: Vec<VPath> = before.staged.iter().map(|s| s.dest.clone()).collect();
    let expected: Vec<VPath> = (0..ITEMS)
        .filter(|n| !killed.finished.contains(n))
        .map(target)
        .collect();
    assert_eq!(
        staged_before, expected,
        "fixture: one artefact per unfinished item"
    );
    let lines = std::fs::read_to_string(&killed.journal).expect("journal");
    assert_eq!(
        lines
            .lines()
            .filter(|l| l.starts_with(r#"{"StartedBatch":"#))
            .count(),
        1,
        "fixture: every tag comes from one batch record"
    );

    let _engine = reopen(&killed);
    let after = killed.vfs.inspect(&vp("/dst")).expect("inspect");
    assert!(after.staged.is_empty(), "left behind: {:?}", after.staged);
    let mut names = after.names();
    names.sort();
    let expected_names: Vec<String> = killed
        .finished
        .iter()
        .map(|&n| format!("f{n}.bin"))
        .collect();
    assert_eq!(names, expected_names);
    for &n in &killed.finished {
        assert_eq!(read(&killed.vfs, &target(n)), published_before_kill(n));
    }
}

/// The skip survives the plan growing under it: a cross-device move item
/// expands into a copy and a guarded removal, which moves every later item —
/// and every later finished-ahead index — up by one. A set that did not move
/// with them would skip a live item and redo a completed one.
#[test]
fn an_expansion_after_recovery_keeps_skipping_the_items_that_finished() {
    let dir = TempDir::new().expect("tempdir");
    let journal = dir.path().join("queue.jsonl");
    let names = ["a", "b", "c"];
    let finished_move = 2usize;
    let src = |n: usize| vp(&format!("/src/{}.bin", names[n]));
    let dst = |n: usize| vp(&format!("/dst/{}.bin", names[n]));

    append_line(&journal, &serde_json::json!({ "Version": 3 }));
    append_line(
        &journal,
        &serde_json::json!({
            "Submitted": {
                "deferred_scan": false,
                "job": JOB,
                "request": { "Move": {
                    "sources": (0..names.len()).map(|n| path_record(&src(n))).collect::<Vec<_>>(),
                    "destination": path_record(&vp("/dst")),
                } },
                "conflict": "Fail",
                "error": "Continue",
            }
        }),
    );
    for n in 0..names.len() {
        append_line(
            &journal,
            &serde_json::json!({
                "Item": {
                    "job": JOB,
                    "action": "MoveEntry",
                    "source": path_record(&src(n)),
                    "target": path_record(&dst(n)),
                    "bytes": payload(n).len() as u64,
                    "guarded": false,
                    "is_dir": false,
                }
            }),
        );
    }
    append_line(&journal, &serde_json::json!({ "Planned": { "job": JOB } }));
    {
        let tags: Vec<String> = (0..names.len()).map(tag).collect();
        let targets: Vec<VPath> = (0..names.len()).map(dst).collect();
        let items: Vec<(usize, &str, &VPath)> = (0..names.len())
            .map(|n| (n, tags[n].as_str(), &targets[n]))
            .collect();
        Journal::open(&journal)
            .expect("open journal for a batch")
            .starting_batch(JobId::new(JOB), &items)
            .expect("write the batch record");
    }
    finished(&journal, finished_move);

    // The medium after the kill: the finished move already happened.
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for n in (0..names.len()).filter(|&n| n != finished_move) {
        builder = builder.file_with_content(&format!("/src/{}.bin", names[n]), payload(n));
    }
    builder = builder.file_with_content(
        &format!("/dst/{}.bin", names[finished_move]),
        published_before_kill(finished_move),
    );
    let vfs = Arc::new(builder.build());
    // Every rename crosses a device, so every move that runs expands.
    vfs.schedule(FaultRule::fail(
        OpKind::Rename,
        VfsError::CrossDevice {
            from: "/src".to_owned(),
            to: "/dst".to_owned(),
        },
    ));

    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:recover-batch"),
        Journal::open(&journal).expect("reopen journal"),
        |_| {},
    )
    .expect("reopen engine");
    let id = JobId::new(JOB);
    engine.resume_recovered();
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    for n in (0..names.len()).filter(|&n| n != finished_move) {
        assert_eq!(read(&vfs, &dst(n)), payload(n), "{} was moved", names[n]);
        assert!(
            vfs.metadata(&src(n)).is_err(),
            "{} source removed",
            names[n]
        );
    }
    assert_eq!(
        read(&vfs, &dst(finished_move)),
        published_before_kill(finished_move),
        "the move recorded complete before the kill is not redone"
    );
}
