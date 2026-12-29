//! Batched in-flight records and index-keyed replay — task 4.1 of
//! `copy-engine-throughput` (queue-persistence: "The checkpoint is the item
//! boundary", "A killed process leaves no orphan staging artefact",
//! "Batched in-flight records remain readable").
//!
//! `tests/journal.rs` is guarded against edits this session, so these tests
//! live in their own file. `Journal`'s per-item writers are `pub(crate)`; like
//! `tests/recovery.rs`, this file appends their exact JSON shape by hand where
//! it needs one, uses the real engine where a run of today's writer is wanted,
//! and calls the public `Journal::starting_batch` for the new record itself.
//! Every expected value is computed from the fixture that was written, never
//! typed in.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;

use quickthorn_api::JobId;
use quickthorn_ops::{
    ConflictPolicy, EffectPath, Engine, JobRequest, JobSpec, JobState, Journal, ProviderIdentity,
    RecoveredJob, UndoEffect,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MutationProof, VPath, VfsName};
use tempfile::TempDir;

// ------------------------------------------------------------- fixture ---

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn journal_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("queue.jsonl")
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

fn append_raw(path: &Path, bytes: &[u8]) {
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .expect("open journal for raw append");
    file.write_all(bytes).expect("append raw bytes");
}

fn path_record(path: &VPath) -> serde_json::Value {
    let segments: Vec<String> = path.segments().iter().map(VfsName::display).collect();
    serde_json::json!({ "segments": segments, "exact": true })
}

fn target(job: u64, index: usize) -> VPath {
    vp(&format!("/dst/j{job}/f{index}.bin"))
}

fn tag(job: u64, index: usize) -> String {
    format!("j{job}-i{index}")
}

fn effect(job: u64, index: usize) -> UndoEffect {
    UndoEffect::Created {
        target: EffectPath::new(ProviderIdentity::new("test:root"), target(job, index)),
        proof: MutationProof::new(1, {
            let mut token = [index as u8; MutationProof::TOKEN_LEN];
            token[0] = job as u8;
            token
        }),
    }
}

/// `Version(3)` then a planned copy job of `items` files — what today's
/// `Journal::open` + `Journal::submitted` write.
fn planned_job(path: &Path, job: u64, items: usize) {
    if !path.exists() {
        append_line(path, &serde_json::json!({ "Version": 3 }));
    }
    append_line(
        path,
        &serde_json::json!({
            "Submitted": {
                "deferred_scan": false,
                "job": job,
                "request": { "Copy": {
                    "sources": (0..items)
                        .map(|n| path_record(&vp(&format!("/src/j{job}/f{n}.bin"))))
                        .collect::<Vec<_>>(),
                    "destination": path_record(&vp(&format!("/dst/j{job}"))),
                } },
                "conflict": "Fail",
                "error": "Continue",
            }
        }),
    );
    for n in 0..items {
        append_line(path, &item_record(job, n, "CopyFile", false));
    }
    append_line(path, &serde_json::json!({ "Planned": { "job": job } }));
}

fn item_record(job: u64, index: usize, action: &str, guarded: bool) -> serde_json::Value {
    serde_json::json!({
        "Item": {
            "job": job,
            "action": action,
            "source": path_record(&vp(&format!("/src/j{job}/f{index}.bin"))),
            "target": path_record(&target(job, index)),
            "bytes": 100 + index as u64,
            "guarded": guarded,
            "is_dir": false,
        }
    })
}

/// Today's `Journal::starting` record, with an explicit tag so a stale
/// duplicate can carry a different one.
fn started_as(path: &Path, job: u64, index: usize, tag: &str, dest: &VPath) {
    append_line(
        path,
        &serde_json::json!({
            "Started": { "job": job, "index": index, "tag": tag, "target": path_record(dest) }
        }),
    );
}

fn started(path: &Path, job: u64, index: usize) {
    started_as(path, job, index, &tag(job, index), &target(job, index));
}

/// Today's `Journal::finished` record.
fn finished_with(
    path: &Path,
    job: u64,
    index: usize,
    outcome: &str,
    effects: &[UndoEffect],
    reasons: &[&str],
) {
    append_line(
        path,
        &serde_json::json!({
            "Finished": {
                "job": job,
                "index": index,
                "outcome": outcome,
                "bytes": 100 + index as u64,
                "effects": effects,
                "unavailable_reasons": reasons,
            }
        }),
    );
}

fn finished(path: &Path, job: u64, index: usize) {
    finished_with(path, job, index, "Done", &[effect(job, index)], &[]);
}

/// Today's `Journal::expanded` record: `sources[k]` → `targets[k]` copies.
fn expanded(path: &Path, job: u64, index: usize, targets: &[VPath]) {
    let items: Vec<serde_json::Value> = targets
        .iter()
        .map(|dest| {
            serde_json::json!({
                "action": "CopyFile",
                "source": path_record(&vp("/src/elsewhere.bin")),
                "target": path_record(dest),
                "bytes": 7,
                "guarded": false,
                "is_dir": false,
            })
        })
        .collect();
    append_line(
        path,
        &serde_json::json!({ "Expanded": { "job": job, "index": index, "items": items } }),
    );
}

/// The new record, through the real writer.
fn start_batch(path: &Path, job: u64, indices: &[usize]) {
    let tags: Vec<String> = indices.iter().map(|&i| tag(job, i)).collect();
    let targets: Vec<VPath> = indices.iter().map(|&i| target(job, i)).collect();
    let items: Vec<(usize, &str, &VPath)> = indices
        .iter()
        .zip(&tags)
        .zip(&targets)
        .map(|((&i, t), d)| (i, t.as_str(), d))
        .collect();
    let mut journal = Journal::open(path).expect("open journal for a batch");
    journal
        .starting_batch(JobId::new(job), &items)
        .expect("write the batch record");
}

fn recovered_job(path: &Path, job: u64) -> RecoveredJob {
    quickthorn_ops::replay(path)
        .expect("replay journal")
        .jobs
        .into_iter()
        .find(|j| j.id.get() == job)
        .expect("job recovered")
}

/// Lowest index not in `finished`.
fn lowest_unfinished(finished: &BTreeSet<usize>) -> usize {
    (0..).find(|i| !finished.contains(i)).expect("some index")
}

fn journal_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .expect("read journal")
        .lines()
        .map(str::to_owned)
        .collect()
}

// ----------------------------------------------- out-of-order completion ---

#[test]
fn items_finished_out_of_order_resume_at_the_lowest_unfinished() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    let job = 1;
    let serial = 5;
    let batch = [5usize, 6, 7];
    let done_in_batch = [7usize, 5];

    planned_job(&path, job, 10);
    for i in 0..serial {
        started(&path, job, i);
        finished(&path, job, i);
    }
    start_batch(&path, job, &batch);
    for &i in &done_in_batch {
        finished(&path, job, i);
    }

    let finished_set: BTreeSet<usize> = (0..serial).chain(done_in_batch).collect();
    let cursor = lowest_unfinished(&finished_set);
    let beyond: BTreeSet<usize> = finished_set
        .iter()
        .copied()
        .filter(|&i| i > cursor)
        .collect();
    let unfinished_batch: Vec<(VPath, String)> = batch
        .iter()
        .filter(|i| !finished_set.contains(i))
        .map(|&i| (target(job, i), tag(job, i)))
        .collect();

    let recovered = recovered_job(&path, job);
    assert_eq!(
        recovered.cursor, cursor,
        "resume starts at the lowest unfinished item"
    );
    assert_eq!(recovered.finished_beyond_cursor, beyond);
    assert_eq!(recovered.in_flight, unfinished_batch);
    assert_eq!(recovered.items_done, finished_set.len() as u64);
}

#[test]
fn a_batch_record_round_trips_through_recovery() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    let job = 3;
    let serial = 2;
    // Written out of index order: recovery lists in-flight items by index.
    let batch = [4usize, 2, 5, 3];
    let done = [5usize, 3];

    planned_job(&path, job, 8);
    for i in 0..serial {
        started(&path, job, i);
        finished(&path, job, i);
    }
    let before = journal_lines(&path).len();
    start_batch(&path, job, &batch);
    let written = journal_lines(&path)[before..].to_vec();
    for &i in &done {
        finished(&path, job, i);
    }

    // One durable write: the transition that makes it readable, then exactly
    // one record for the whole batch.
    assert_eq!(written.len(), 2, "transition + one batch line: {written:?}");
    assert_eq!(written[0], r#"{"Version":4}"#);
    assert!(
        written[1].starts_with(r#"{"StartedBatch":"#),
        "{}",
        written[1]
    );

    let finished_set: BTreeSet<usize> = (0..serial).chain(done).collect();
    let mut by_index = batch.to_vec();
    by_index.sort_unstable();
    assert_ne!(
        by_index,
        batch.to_vec(),
        "fixture must discriminate the order"
    );
    let expected_in_flight: Vec<(VPath, String)> = by_index
        .iter()
        .filter(|i| !finished_set.contains(i))
        .map(|&i| (target(job, i), tag(job, i)))
        .collect();
    let recovered = recovered_job(&path, job);
    assert_eq!(recovered.in_flight, expected_in_flight);
    assert_eq!(
        recovered.items_done,
        finished_set.len() as u64,
        "each counted once"
    );
    assert_eq!(
        recovered.bytes_done,
        finished_set.iter().map(|&i| 100 + i as u64).sum::<u64>()
    );
    assert_eq!(recovered.cursor, lowest_unfinished(&finished_set));
}

#[test]
fn the_format_transition_is_written_once_and_only_for_a_batch() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    planned_job(&path, 1, 6);
    // Opening a current-format journal without writing a batch leaves it
    // readable by the previous build.
    drop(Journal::open(&path).expect("open"));
    assert!(!std::fs::read_to_string(&path)
        .expect("read")
        .contains(r#"{"Version":4}"#));

    start_batch(&path, 1, &[0, 1]);
    start_batch(&path, 1, &[2, 3]);
    let lines = journal_lines(&path);
    let transitions: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| *l == r#"{"Version":4}"#)
        .map(|(n, _)| n)
        .collect();
    let batches: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with(r#"{"StartedBatch":"#))
        .map(|(n, _)| n)
        .collect();
    assert_eq!(transitions.len(), 1, "one transition however many batches");
    assert_eq!(batches.len(), 2);
    assert!(
        transitions[0] < batches[0],
        "an older reader meets the transition before any batch record"
    );
    let recovered = recovered_job(&path, 1);
    assert_eq!(recovered.in_flight.len(), 4);
}

#[test]
fn a_batch_record_before_the_format_four_transition_is_refused() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    planned_job(&path, 1, 3);
    append_line(
        &path,
        &serde_json::json!({ "StartedBatch": { "job": 1, "items": [
            { "index": 0, "tag": tag(1, 0), "target": path_record(&target(1, 0)) }
        ] } }),
    );
    let error = quickthorn_ops::replay(&path).expect_err("batch under format 3 must fail closed");
    assert!(
        error.to_string().contains("before format 4 transition"),
        "{error}"
    );
}

// ------------------------------------------------------------ undo order ---

#[test]
fn undo_effects_come_out_in_item_index_order() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    let job = 2;
    let batch = [0usize, 1, 2, 3];
    let finish_order = [2usize, 0, 3, 1];
    assert_ne!(
        finish_order.to_vec(),
        batch.to_vec(),
        "fixture must finish out of index order to discriminate"
    );

    planned_job(&path, job, 4);
    start_batch(&path, job, &batch);
    for &i in &finish_order {
        finished(&path, job, i);
    }

    let mut by_index = finish_order.to_vec();
    by_index.sort_unstable();
    let expected: Vec<UndoEffect> = by_index.iter().map(|&i| effect(job, i)).collect();
    let recovered = recovered_job(&path, job);
    assert_eq!(recovered.undo_effects, expected);
    assert!(recovered.in_flight.is_empty());
    assert_eq!(recovered.cursor, batch.len());
    assert!(recovered.finished_beyond_cursor.is_empty());
}

// ------------------------------------------------------------- expansion ---

#[test]
fn an_expansion_shifts_index_keyed_state_above_it() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    let job = 4;
    let items = 7;
    let at = 2usize;
    let replacements = [
        vp("/dst/j4/x/a.bin"),
        vp("/dst/j4/x/b.bin"),
        vp("/dst/j4/x/c.bin"),
    ];
    let grow = replacements.len() - 1;

    planned_job(&path, job, items);
    started(&path, job, 0);
    finished(&path, job, 0);
    // In flight at 1 (below the expansion) and at 4, 5 (above it); 6 done.
    start_batch(&path, job, &[1, 4, 5, 6]);
    finished(&path, job, 6);
    expanded(&path, job, at, &replacements);
    // A replacement item finishes: effects must order by the new indices.
    started_as(&path, job, at + 1, "late", &replacements[1]);
    finished_with(&path, job, at + 1, "Done", &[effect(job, 99)], &[]);

    let recovered = recovered_job(&path, job);
    let shifted = |i: usize| if i > at { i + grow } else { i };
    let item_target = |i: usize| recovered.items[i].target().clone();

    assert_eq!(recovered.items.len(), items + grow);
    // Keys still name the same items: every in-flight destination is the
    // target of the item at its (shifted) index.
    let expected_in_flight: Vec<(VPath, String)> = [1usize, 4, 5]
        .iter()
        .map(|&i| (item_target(shifted(i)), tag(job, i)))
        .collect();
    assert_eq!(recovered.in_flight, expected_in_flight);
    assert_eq!(
        expected_in_flight
            .iter()
            .map(|(d, _)| d.clone())
            .collect::<Vec<_>>(),
        vec![target(job, 1), target(job, 4), target(job, 5)],
        "the shifted keys must still address the originally started items"
    );
    let expected_beyond: BTreeSet<usize> = [shifted(6), at + 1].into_iter().collect();
    assert_eq!(recovered.finished_beyond_cursor, expected_beyond);
    assert_eq!(item_target(shifted(6)), target(job, 6));
    assert_eq!(recovered.cursor, 1, "item 1 is still unfinished");
    // Index order: the replacement at `at + 1` precedes the shifted 6.
    assert_eq!(
        recovered.undo_effects,
        vec![effect(job, 0), effect(job, 99), effect(job, 6)]
    );
}

// ------------------------------------------------------------- torn tail ---

#[test]
fn a_torn_batch_record_is_discarded_with_everything_after_it() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    let job = 5;
    planned_job(&path, job, 6);
    start_batch(&path, job, &[0, 1]);
    finished(&path, job, 1);
    let intact = std::fs::read(&path).expect("read intact journal");

    // The real writer's bytes for a second batch, cut mid-record.
    let scratch = TempDir::new().expect("scratch");
    let scratch_path = journal_path(&scratch);
    planned_job(&scratch_path, job, 6);
    start_batch(&scratch_path, job, &[2, 3]);
    let scratch_lines = journal_lines(&scratch_path);
    let batch_line = scratch_lines.last().expect("batch line");
    assert!(batch_line.starts_with(r#"{"StartedBatch":"#));
    append_raw(&path, &batch_line.as_bytes()[..batch_line.len() / 2]);

    let reference = TempDir::new().expect("reference");
    let reference_path = journal_path(&reference);
    std::fs::write(&reference_path, &intact).expect("write reference");
    let expected = recovered_job(&reference_path, job);
    let torn = recovered_job(&path, job);
    assert_eq!(torn.in_flight, expected.in_flight);
    assert_eq!(torn.in_flight, vec![(target(job, 0), tag(job, 0))]);
    assert_eq!(torn.cursor, expected.cursor);
    assert_eq!(torn.finished_beyond_cursor, expected.finished_beyond_cursor);
    assert_eq!(torn.items_done, expected.items_done);
}

#[test]
fn a_torn_record_after_a_complete_batch_keeps_the_whole_batch_in_flight() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    let job = 6;
    let batch = [0usize, 1, 2];
    planned_job(&path, job, 3);
    start_batch(&path, job, &batch);
    append_raw(&path, br#"{"Finished":{"job":6,"index":1,"outc"#);

    let recovered = recovered_job(&path, job);
    let expected: Vec<(VPath, String)> = batch
        .iter()
        .map(|&i| (target(job, i), tag(job, i)))
        .collect();
    assert_eq!(recovered.in_flight, expected);
    assert_eq!(recovered.cursor, 0);
    assert_eq!(recovered.items_done, 0);
}

// ------------------------------------------------- older journal: golden ---

/// Today's replay, restated as the reference: `Started` pushes, `Finished`
/// pops the most recent push (LIFO, index ignored) and sets the cursor to
/// `index + 1`, counters and effects accumulate in record order, `Expanded`
/// splices, `Terminal` clears in-flight. It reads the journal's own lines and
/// stops at the first that does not parse, exactly as the torn-tail rule
/// says.
#[derive(Debug, Default)]
struct Legacy {
    items: Vec<VPath>,
    cursor: usize,
    in_flight: Vec<(VPath, String)>,
    items_done: u64,
    bytes_done: u64,
    failures: u64,
    skipped: u64,
    effects: Vec<UndoEffect>,
    reasons: Vec<String>,
    state: Option<JobState>,
}

fn vpath_of(record: &serde_json::Value) -> VPath {
    VPath::from_segments(
        record["segments"]
            .as_array()
            .expect("segments")
            .iter()
            .map(|s| VfsName::from(s.as_str().expect("segment text")))
            .collect(),
    )
}

fn legacy_replay(path: &Path) -> BTreeMap<u64, Legacy> {
    let text = std::fs::read(path).expect("read journal");
    let mut jobs: BTreeMap<u64, Legacy> = BTreeMap::new();
    for line in text.split_inclusive(|b| *b == b'\n') {
        if std::str::from_utf8(line).is_ok_and(|t| t.trim().is_empty()) {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(line) else {
            break;
        };
        let (kind, body) = record
            .as_object()
            .and_then(|o| o.iter().next())
            .expect("externally tagged record");
        let job = body.get("job").and_then(serde_json::Value::as_u64);
        match kind.as_str() {
            "Submitted" => {
                jobs.insert(job.expect("job"), Legacy::default());
            }
            "Item" => {
                if let Some(entry) = jobs.get_mut(&job.expect("job")) {
                    entry.items.push(vpath_of(&body["target"]));
                }
            }
            "Started" => {
                if let Some(entry) = jobs.get_mut(&job.expect("job")) {
                    entry.in_flight.push((
                        vpath_of(&body["target"]),
                        body["tag"].as_str().expect("tag").to_owned(),
                    ));
                }
            }
            "Finished" => {
                if let Some(entry) = jobs.get_mut(&job.expect("job")) {
                    entry.in_flight.pop();
                    entry.cursor = body["index"].as_u64().expect("index") as usize + 1;
                    entry.items_done += 1;
                    entry.bytes_done += body["bytes"].as_u64().expect("bytes");
                    entry.effects.extend(
                        serde_json::from_value::<Vec<UndoEffect>>(body["effects"].clone())
                            .expect("effects"),
                    );
                    entry.reasons.extend(
                        serde_json::from_value::<Vec<String>>(body["unavailable_reasons"].clone())
                            .expect("reasons"),
                    );
                    match body["outcome"].as_str().expect("outcome") {
                        "Skipped" => entry.skipped += 1,
                        "Failed" => entry.failures += 1,
                        _ => {}
                    }
                }
            }
            "Expanded" => {
                if let Some(entry) = jobs.get_mut(&job.expect("job")) {
                    let index = body["index"].as_u64().expect("index") as usize;
                    let rebuilt: Vec<VPath> = body["items"]
                        .as_array()
                        .expect("items")
                        .iter()
                        .map(|item| vpath_of(&item["target"]))
                        .collect();
                    if index < entry.items.len() {
                        entry.items.splice(index..=index, rebuilt);
                    }
                }
            }
            "Terminal" => {
                if let Some(entry) = jobs.get_mut(&job.expect("job")) {
                    entry.state = Some(
                        serde_json::from_value(body["state"].clone()).expect("terminal state"),
                    );
                    entry.in_flight.clear();
                }
            }
            _ => {}
        }
    }
    jobs
}

#[test]
fn an_older_journal_recovers_exactly_as_before() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);

    // Job 1: a real run of today's engine — its own Started/Finished pairs,
    // real undo effects, a Terminal.
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/dst")
            .file_with_content("/src/a.bin", vec![1; 10])
            .file_with_content("/src/b.bin", vec![2; 20])
            .file_with_content("/src/c.bin", vec![3; 30])
            .build(),
    );
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:golden"),
        Journal::open(&path).expect("open journal"),
        |_| {},
    )
    .expect("open engine");
    let real = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/a.bin"), vp("/src/b.bin"), vp("/src/c.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(real), Some(JobState::Completed));
    drop(engine);
    let real = real.get();

    // Job 2: an interrupted item redone with a stale duplicate Started, a
    // tagless Finished (guard skip), a failure, an expansion, and a dangling
    // Started at the end.
    let j2 = real + 1;
    planned_job(&path, j2, 8);
    started(&path, j2, 0);
    finished(&path, j2, 0);
    started_as(&path, j2, 1, "stale-before-kill", &target(j2, 1));
    started(&path, j2, 1); // after resume: same index, fresh tag
    finished_with(
        &path,
        j2,
        1,
        "Done",
        &[effect(j2, 1)],
        &["no inverse for f1"],
    );
    started(&path, j2, 2);
    finished_with(&path, j2, 2, "Failed", &[], &[]);
    finished_with(&path, j2, 3, "Skipped", &[], &[]); // guarded, no Started
    started_as(&path, j2, 4, "move-tag", &target(j2, 4));
    expanded(
        &path,
        j2,
        4,
        &[vp("/dst/j2/moved.bin"), vp("/dst/j2/moved-rm.bin")],
    );
    started_as(&path, j2, 4, "copy-tag", &vp("/dst/j2/moved.bin"));
    finished(&path, j2, 4);
    finished_with(&path, j2, 5, "Done", &[effect(j2, 5)], &[]); // tagless
    started(&path, j2, 6);
    finished(&path, j2, 6);
    started(&path, j2, 7); // dangling: the kill

    // Job 3: cancelled with an item in flight.
    let j3 = j2 + 1;
    planned_job(&path, j3, 4);
    started(&path, j3, 0);
    finished(&path, j3, 0);
    started(&path, j3, 1);
    append_line(
        &path,
        &serde_json::json!({ "Terminal": { "job": j3, "state": "Cancelled" } }),
    );

    // Job 4: killed twice on the same item; both tags still in flight.
    let j4 = j3 + 1;
    planned_job(&path, j4, 3);
    started_as(&path, j4, 0, "first-kill", &target(j4, 0));
    started_as(&path, j4, 0, "second-kill", &target(j4, 0));

    // Job 5: a stale duplicate survives completed items (no tagless Finished
    // follows it), then a dangling Started.
    let j5 = j4 + 1;
    planned_job(&path, j5, 4);
    started_as(&path, j5, 0, "stale-before-kill", &target(j5, 0));
    started(&path, j5, 0);
    finished(&path, j5, 0);
    started(&path, j5, 1);
    finished(&path, j5, 1);
    started(&path, j5, 2);

    // Torn tail.
    append_raw(&path, br#"{"Finished":{"job":5,"index":7,"outcome":"Do"#);

    let legacy = legacy_replay(&path);
    let recovered = quickthorn_ops::replay(&path).expect("replay");
    assert_eq!(recovered.jobs.len(), legacy.len());
    assert!(
        legacy[&j4].in_flight.len() == 2 && legacy[&j5].in_flight.len() == 2,
        "fixture must exercise stale in-flight entries: {legacy:?}"
    );
    assert!(
        legacy[&j2].in_flight.len() == 1 && legacy[&j3].in_flight.is_empty(),
        "fixture must exercise tagless pops and Terminal: {legacy:?}"
    );
    assert!(
        !legacy[&real].effects.is_empty(),
        "real run must carry effects"
    );
    for job in &recovered.jobs {
        let id = job.id.get();
        let old = &legacy[&id];
        assert_eq!(job.cursor, old.cursor, "job {id} cursor");
        assert_eq!(job.in_flight, old.in_flight, "job {id} in-flight");
        assert_eq!(job.items_done, old.items_done, "job {id} items_done");
        assert_eq!(job.bytes_done, old.bytes_done, "job {id} bytes_done");
        assert_eq!(job.failures, old.failures, "job {id} failures");
        assert_eq!(job.skipped, old.skipped, "job {id} skipped");
        assert_eq!(job.undo_effects, old.effects, "job {id} undo effects");
        assert_eq!(
            job.undo_unavailable_reasons, old.reasons,
            "job {id} unavailable reasons"
        );
        assert_eq!(
            job.items
                .iter()
                .map(|i| i.target().clone())
                .collect::<Vec<_>>(),
            old.items,
            "job {id} items"
        );
        assert_eq!(
            job.state,
            old.state.unwrap_or(JobState::Queued),
            "job {id} state"
        );
        assert!(
            job.finished_beyond_cursor.is_empty(),
            "job {id}: an in-order journal finishes nothing beyond its cursor"
        );
    }
}
