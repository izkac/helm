//! Journal compaction: finished jobs shrink to History summaries, everything
//! still in flight replays exactly as before, and the file stops growing
//! without bound (it had reached 761 MB on a full system disk).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;

use quickthorn_api::JobId;
use quickthorn_ops::{
    ConflictPolicy, Engine, EngineUndoStatus, FileOutcomeRow, JobRequest, JobSpec, JobState,
    Journal, ProviderIdentity, RetentionPolicy,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{VPath, VfsProvider};

const RETAINED: usize = 50;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn engine(vfs: &Arc<FakeVfs>, path: &Path) -> Engine {
    Engine::open_with_provider_identity(
        Arc::clone(vfs) as Arc<_>,
        ProviderIdentity::new("fake:compaction"),
        Journal::open(path).expect("open journal"),
        |_| {},
    )
    .expect("open engine")
}

/// What a reopened engine says about `ids`, as comparable text.
fn snapshot(engine: &Engine, ids: &[JobId]) -> Vec<String> {
    ids.iter()
        .map(|&id| {
            format!(
                "{:?} | {:?} | {:?}",
                engine.job(id),
                engine.observation(id).map(|o| (o.route, o.unit, o.total)),
                engine.file_outcomes(id, 0, 16).map(|w| w.total),
            )
        })
        .collect()
}

fn compact(path: &Path) -> bool {
    Journal::open(path)
        .expect("open journal")
        .compact()
        .expect("compact")
}

fn open_with_count_limit(path: &Path) {
    let policy = RetentionPolicy::new(RETAINED as u32, None).expect("valid policy");
    Journal::open_with(path, policy).expect("open and compact journal");
}

/// `creates` finished CreateFile jobs, then a finished three-file copy.
fn finished_history(vfs: &Arc<FakeVfs>, path: &Path, creates: usize) -> (Vec<JobId>, JobId) {
    let engine = engine(vfs, path);
    let mut ids = Vec::new();
    for i in 0..creates {
        let id = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp(&format!("/made{i:03}.txt")),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit create");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        ids.push(id);
    }
    let copy = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.txt"), vp("/b.txt"), vp("/c.txt")],
                destination: vp("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(copy), Some(JobState::Completed));
    ids.push(copy);
    (ids, copy)
}

fn fixture() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", b"alpha".to_vec())
            .file_with_content("/b.txt", b"bravo".to_vec())
            .file_with_content("/c.txt", b"charlie".to_vec())
            .dir("/out")
            .dir("/parked")
            .file_with_content("/parked/a.txt", b"occupied".to_vec())
            .build(),
    )
}

#[test]
fn finished_jobs_become_summaries_and_the_oldest_are_dropped() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let (ids, copy) = finished_history(&vfs, &path, RETAINED + 10);
    let (dropped, kept) = ids.split_at(ids.len() - RETAINED);

    let before = snapshot(&engine(&vfs, &path), kept);
    let len_before = std::fs::metadata(&path).expect("journal").len();

    open_with_count_limit(&path);
    assert!(std::fs::metadata(&path).expect("journal").len() < len_before);

    let reopened = engine(&vfs, &path);
    assert_eq!(
        snapshot(&reopened, kept),
        before,
        "a retired job reads exactly as it did from its full records"
    );
    for &id in dropped {
        assert!(
            reopened.job(id).is_none(),
            "{id} is past the retention bound"
        );
    }

    // The summary keeps the real count, not the one path the trimmed
    // request still names, and its persisted per-file outcomes stay readable.
    let observation = reopened.observation(copy).expect("retired copy");
    assert!(format!("{:?}", observation.route).contains("count: 3"));
    let window = reopened.file_outcomes(copy, 0, 16).expect("window");
    assert_eq!(window.total, 3);
    assert_eq!(window.retained_from, 0);
    assert!(window
        .rows
        .iter()
        .all(|row| matches!(row, FileOutcomeRow::Settled { .. })));

    // Ids continue past everything the journal ever held.
    let next = reopened
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: vp("/after.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit after compaction");
    assert!(next.get() > copy.get());
}

#[test]
fn unfinished_jobs_and_the_undo_slot_survive_compaction_exactly() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let (mut ids, copy) = finished_history(&vfs, &path, RETAINED + 5);
    let parked = {
        let engine = engine(&vfs, &path);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a.txt")],
                    destination: vp("/parked"),
                },
                ConflictPolicy::Ask,
            ))
            .expect("submit parked copy");
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        id
    };
    ids.push(parked);

    let before = snapshot(&engine(&vfs, &path), &ids[ids.len() - RETAINED - 1..]);
    open_with_count_limit(&path);
    let reopened = engine(&vfs, &path);
    assert_eq!(
        snapshot(&reopened, &ids[ids.len() - RETAINED - 1..]),
        before,
        "the parked job replays from its own records, untouched"
    );
    let recovered = reopened.job(parked).expect("the parked job is kept");
    assert_eq!(recovered.state, JobState::AwaitingDecision);
    assert!(!recovered.awaiting_resume);

    // Once nothing is pending, the copy's receipt is still the ready slot and
    // still undoes exactly what the copy made.
    reopened.cancel(parked).expect("cancel the parked job");
    assert_eq!(reopened.wait(parked), Some(JobState::Cancelled));
    drop(reopened);
    assert!(compact(&path));
    let reopened = engine(&vfs, &path);
    let EngineUndoStatus::Ready(slot) = reopened.undo_status() else {
        panic!(
            "expected the copy's ready slot, got {:?}",
            reopened.undo_status()
        );
    };
    assert_eq!(slot.source_job_id(), copy);
    let undo = reopened.submit_undo().expect("submit undo");
    assert_eq!(reopened.wait(undo), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/out/a.txt")).is_err());
    assert!(vfs.metadata(&vp("/a.txt")).is_ok());
}

#[test]
fn a_compacted_journal_compacts_to_itself() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    finished_history(&vfs, &path, RETAINED + 2);
    open_with_count_limit(&path);
    let once = std::fs::read(&path).expect("journal");
    assert!(!compact(&path), "nothing left to drop");
    assert_eq!(std::fs::read(&path).expect("journal"), once);
}

#[test]
fn a_journal_with_nothing_finished_is_left_alone() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    {
        let engine = engine(&vfs, &path);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a.txt")],
                    destination: vp("/parked"),
                },
                ConflictPolicy::Ask,
            ))
            .expect("submit parked copy");
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    }
    let before = std::fs::read(&path).expect("journal");
    assert!(!compact(&path));
    assert_eq!(std::fs::read(&path).expect("journal"), before);
}

#[test]
fn a_compaction_interrupted_before_its_rename_is_ignored() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let (ids, _) = finished_history(&vfs, &path, 3);
    let before = snapshot(&engine(&vfs, &path), &ids);

    // A kill mid-write leaves a torn copy beside an intact journal.
    let temp = dir.path().join("queue.jsonl.compact");
    std::fs::write(&temp, b"{\"Version\":5}\n{\"Retir").expect("torn copy");

    assert_eq!(snapshot(&engine(&vfs, &path), &ids), before);
    assert!(!temp.exists(), "the torn copy is removed on open");
}

#[test]
fn a_retired_record_is_refused_by_a_journal_that_never_declared_format_5() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    finished_history(&vfs, &path, RETAINED + 1);
    assert!(compact(&path));
    let text = std::fs::read_to_string(&path).expect("journal");
    let first_line = text.lines().next().expect("header line");
    assert!(
        first_line.starts_with("{\"Version\":") && first_line.ends_with('}'),
        "unexpected header: {first_line}"
    );
    std::fs::write(&path, text.replacen(first_line, "{\"Version\":4}", 1)).expect("rewrite header");
    let refused = Journal::open(&path).expect_err("format 4 cannot hold a Retired record");
    assert!(refused.to_string().contains("format 5"), "{refused}");
}

#[test]
fn opening_a_journal_past_the_size_bound_compacts_it() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let record = |segments: &[&str]| serde_json::json!({ "segments": segments, "exact": true });
    let long = "x".repeat(120);
    {
        let mut out = std::io::BufWriter::new(std::fs::File::create(&path).expect("journal"));
        let mut line = |value: serde_json::Value| {
            serde_json::to_writer(&mut out, &value).expect("encode");
            out.write_all(b"\n").expect("write");
        };
        line(serde_json::json!({ "Version": 3 }));
        line(
            serde_json::json!({ "Submitted": { "job": 1, "request": { "Copy": {
            "sources": [record(&["src"])], "destination": record(&["dst"]) } },
            "conflict": "Fail", "error": "Continue" } }),
        );
        // ~40 MB of plan: one finished job the size of a very large copy.
        for i in 0..200_000 {
            let name = format!("{long}{i:06}");
            line(
                serde_json::json!({ "Item": { "job": 1, "action": "CopyFile",
                "source": record(&["src", &name]), "target": record(&["dst", &name]),
                "bytes": 1, "guarded": false } }),
            );
        }
        line(serde_json::json!({ "Planned": { "job": 1 } }));
        line(serde_json::json!({ "Terminal": { "job": 1, "state": "Completed" } }));
    }
    assert!(std::fs::metadata(&path).expect("journal").len() > 32 * 1024 * 1024);

    let mut journal = Journal::open(&path).expect("open journal");
    assert!(
        std::fs::metadata(&path).expect("journal").len() < 4096,
        "opening compacts a journal past the bound"
    );
    let recovered = journal.take_recovered();
    assert_eq!(recovered.jobs.len(), 1);
    assert_eq!(recovered.jobs[0].state, JobState::Completed);
    assert_eq!(
        recovered.jobs[0].retired.map(|t| t.files_total),
        Some(200_000)
    );
}

/// Job 14 of the journal that prompted this: a deferred move whose plan write
/// failed part way, leaving its request twice (submission, then planning) and
/// a partial plan. Replay starts over at the second `Submitted`, so the first
/// is dead weight — 12.5 MB of it for 135k paths.
#[test]
fn a_superseded_submission_of_an_unfinished_job_is_dropped() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let record = |segments: &[&str]| serde_json::json!({ "segments": segments, "exact": true });
    let submitted = serde_json::json!({ "Submitted": { "deferred_scan": true, "job": 1,
        "request": { "Move": { "sources": [record(&["src", "a"]), record(&["src", "b"])],
        "destination": record(&["dst"]) } }, "conflict": "Ask", "error": "Continue" } });
    let item = serde_json::json!({ "Item": { "job": 1, "action": "MoveEntry",
        "source": record(&["src", "a"]), "target": record(&["dst", "a"]),
        "bytes": 1, "guarded": false } });
    let lines = [
        serde_json::json!({ "Version": 3 }),
        submitted.clone(),
        submitted,
        item,
    ];
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(&path, text).expect("journal");
    let before = format!("{:?}", quickthorn_ops::replay(&path).expect("replay").jobs);

    assert!(compact(&path));
    let compacted = std::fs::read_to_string(&path).expect("journal");
    assert_eq!(compacted.matches("\"Submitted\"").count(), 1, "{compacted}");
    assert_eq!(
        format!("{:?}", quickthorn_ops::replay(&path).expect("replay").jobs),
        before
    );
}
