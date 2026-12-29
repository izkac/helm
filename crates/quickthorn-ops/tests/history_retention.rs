//! History retention on journal open and while the engine is running.

#![allow(clippy::expect_used)]

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quickthorn_api::JobId;
use quickthorn_ops::{
    BackupOwnership, Clock, ConflictPolicy, EffectPath, Engine, EngineUndoStatus, JobRequest,
    JobSpec, JobState, Journal, ProviderIdentity, RetentionError, RetentionPolicy,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{UndoBackupTag, VPath, VfsProvider};

const DAY: u64 = 86_400;
const START: u64 = 1_800_000_000;

fn write_history(path: &Path, finished: u64, finished_at: u64) {
    let mut text = String::from("{\"Version\":3}\n");
    append_finished_jobs(&mut text, 1..=finished, finished_at);
    std::fs::write(path, text).expect("write journal");
}

fn append_finished_jobs(text: &mut String, ids: impl Iterator<Item = u64>, finished_at: u64) {
    for job in ids {
        let submitted = serde_json::json!({ "Submitted": {
            "job": job, "request": { "CreateFile": {
                "path": { "segments": [format!("file-{job}")], "exact": true }
            } },
            "conflict": "Fail", "error": "Continue"
        } });
        let terminal = serde_json::json!({ "Terminal": {
            "job": job, "state": "Completed", "finished_at_unix_secs": finished_at
        } });
        writeln!(text, "{submitted}\n{terminal}").expect("format history");
    }
}

fn recovered_ids(mut journal: Journal) -> Vec<u64> {
    journal
        .take_recovered()
        .jobs
        .iter()
        .map(|job| job.id.get())
        .collect()
}

#[test]
fn open_without_age_limit_keeps_year_old_jobs() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let finished = 4;
    write_history(&path, finished, START);

    let now = Some(START + 365 * DAY);
    let policy = RetentionPolicy::new(10, None).expect("no age limit");
    let journal = Journal::open_with_at(&path, policy, now).expect("open journal");
    assert_eq!(recovered_ids(journal), (1..=finished).collect::<Vec<_>>());
    assert!(recovered_ids(Journal::open_at(&path, now).expect("default policy")).is_empty());
}

#[test]
fn open_compacts_as_soon_as_count_exceeds_the_limit() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let limit = 10;
    let finished = u64::from(limit) + 1;
    write_history(&path, finished, START);

    let policy = RetentionPolicy::new(limit, None).expect("valid policy");
    let journal = Journal::open_with(&path, policy).expect("open journal");
    let expected: Vec<_> = (finished - u64::from(limit) + 1..=finished).collect();
    assert_eq!(recovered_ids(journal), expected);
    assert_eq!(
        recovered_ids(Journal::open_at(&path, None).expect("reopen compacted journal")),
        expected
    );
}

#[test]
fn open_policy_validates_limits() {
    assert!(RetentionPolicy::new(10, None).is_ok());
    assert!(RetentionPolicy::new(100_000, Some(3_650)).is_ok());
    for jobs in [9, 100_001] {
        let error = RetentionPolicy::new(jobs, None).expect_err("invalid job limit");
        assert!(error.to_string().contains("10..=100000"), "{error}");
    }
    for days in [0, 3_651] {
        let error = RetentionPolicy::new(10, Some(days)).expect_err("invalid age limit");
        assert!(error.to_string().contains("1..=3650"), "{error}");
    }
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("test path")
}

fn open_engine(vfs: &Arc<FakeVfs>, path: &Path) -> Engine {
    Engine::open_with_provider_identity(
        vfs.clone(),
        ProviderIdentity::new("fake:retention"),
        Journal::open_at(path, None).expect("open journal"),
        |_| {},
    )
    .expect("open engine")
}

fn fixture() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"source".to_vec())
            .dir("/destination")
            .dir("/occupied")
            .file_with_content("/occupied/source.txt", b"existing".to_vec())
            .build(),
    )
}

#[test]
fn runtime_dry_run_counts_without_removing_jobs() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let finished = 40;
    write_history(&path, finished, START);
    let engine = open_engine(&fixture(), &path);
    let bytes = std::fs::read(&path).expect("original journal");
    let limit = 10;
    let policy = RetentionPolicy::new(limit, None).expect("valid policy");

    let outcome = engine.set_history_retention(policy, true).expect("dry run");

    assert_eq!(outcome.removed, finished - u64::from(limit));
    assert_eq!(engine.queue_summary().history_total, finished);
    assert_eq!(std::fs::read(&path).expect("journal after dry run"), bytes);
}

#[test]
fn runtime_lowering_keeps_newest_jobs_immediately_and_after_reopen() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let finished = 40;
    write_history(&path, finished, START);
    let vfs = fixture();
    let engine = open_engine(&vfs, &path);
    let limit = 10;
    let policy = RetentionPolicy::new(limit, None).expect("valid policy");

    let outcome = engine.set_history_retention(policy, false).expect("prune");
    assert_eq!(outcome.removed, finished - u64::from(limit));
    let assert_kept = |engine: &Engine| {
        assert_eq!(engine.queue_summary().history_total, u64::from(limit));
        for id in 1..=finished {
            assert_eq!(engine.job(JobId::new(id)).is_some(), id > outcome.removed);
        }
    };
    assert_kept(&engine);
    drop(engine);
    assert_kept(&open_engine(&vfs, &path));
}

struct FixedWallClock(u64);

impl Clock for FixedWallClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn wall_now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.0)
    }
}

fn create_ready_undo(vfs: &Arc<FakeVfs>, path: &Path) -> JobId {
    let engine = open_engine(vfs, path).with_clock(Arc::new(FixedWallClock(START)));
    let source = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/source.txt")],
                destination: vp("/destination"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(source), Some(JobState::Completed));
    source
}

#[test]
fn runtime_prunes_expired_undo_source_and_keeps_undo_after_reopen() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let source = create_ready_undo(&vfs, &path);
    let limit = 10;
    let policy = RetentionPolicy::new(limit, Some(1)).expect("valid policy");
    let now = START + 2 * DAY;

    // Add newer History rows without executing a job that replaces the receipt.
    let mut records = std::fs::read_to_string(&path).expect("read copy journal");
    let newest = source.get() + 1..=source.get() + u64::from(limit);
    append_finished_jobs(&mut records, newest.clone(), now);
    std::fs::write(&path, records).expect("write newer history");
    let engine = open_engine(&vfs, &path).with_clock(Arc::new(FixedWallClock(now)));
    assert!(
        matches!(engine.undo_status(), EngineUndoStatus::Ready(receipt)
        if receipt.source_job_id() == source)
    );
    let before = engine.queue_summary().history_total;
    assert_eq!(before, u64::from(limit) + 1);
    let expected_removed = before - u64::from(limit);

    let preview = engine.set_history_retention(policy, true).expect("dry run");
    assert_eq!(preview.removed, expected_removed);
    assert!(engine.job(source).is_some());
    let applied = engine.set_history_retention(policy, false).expect("prune");
    assert_eq!(applied.removed, expected_removed);
    let assert_kept = |engine: &Engine| {
        assert!(engine.job(source).is_none());
        assert_eq!(engine.queue_summary().history_total, u64::from(limit));
        for id in newest.clone() {
            assert!(engine.job(JobId::new(id)).is_some());
        }
    };
    assert_kept(&engine);
    drop(engine);

    let reopened = open_engine(&vfs, &path);
    assert_kept(&reopened);
    assert!(
        matches!(reopened.undo_status(), EngineUndoStatus::Ready(receipt)
        if receipt.source_job_id() == source)
    );
    let copied = vp("/destination/source.txt");
    assert!(vfs.metadata(&copied).is_ok());
    let undo = reopened.submit_undo().expect("submit undo");
    assert_eq!(reopened.wait(undo), Some(JobState::Completed));
    assert!(vfs.metadata(&copied).is_err());
    assert!(vfs.metadata(&vp("/source.txt")).is_ok());
}

#[test]
fn open_compacts_when_only_ready_undo_source_is_expired() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let source = create_ready_undo(&vfs, &path);
    let policy = RetentionPolicy::new(10, Some(1)).expect("valid policy");
    let now = Some(START + 2 * DAY);

    assert_eq!(
        recovered_ids(Journal::open_at(&path, None).expect("open before compaction")),
        vec![source.get()]
    );
    assert!(recovered_ids(Journal::open_with_at(&path, policy, now).expect("compact")).is_empty());
    assert!(recovered_ids(Journal::open_at(&path, None).expect("reopen compacted")).is_empty());
}

#[test]
fn runtime_keeps_active_and_recovered_jobs_and_ready_undo() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    write_history(&path, 40, START);
    let vfs = fixture();
    let (source, parked) = {
        let engine = open_engine(&vfs, &path);
        let submit_copy = |destination: &str, policy| {
            engine
                .submit(JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![vp("/source.txt")],
                        destination: vp(destination),
                    },
                    policy,
                ))
                .expect("submit copy")
        };
        let source = submit_copy("/destination", ConflictPolicy::Fail);
        assert_eq!(engine.wait(source), Some(JobState::Completed));
        let parked = submit_copy("/occupied", ConflictPolicy::Ask);
        assert_eq!(engine.wait(parked), Some(JobState::AwaitingDecision));
        (source, parked)
    };

    let engine = open_engine(&vfs, &path);
    let policy = RetentionPolicy::new(10, None).expect("valid policy");
    let before = engine.job(parked).expect("recovered parked copy");
    engine.set_history_retention(policy, false).expect("prune");
    let after = engine.job(parked).expect("parked copy still available");
    assert_eq!(after.state, before.state);
    assert_eq!(after.awaiting_resume, before.awaiting_resume);
    assert!(engine.job(source).is_some());

    drop(engine);
    let engine = open_engine(&vfs, &path);
    assert_eq!(engine.wait(parked), Some(JobState::AwaitingDecision));
    engine.cancel(parked).expect("cancel parked copy");
    let EngineUndoStatus::Ready(receipt) = engine.undo_status() else {
        panic!("copy's undo must stay ready");
    };
    assert_eq!(receipt.source_job_id(), source);
    let undo = engine.submit_undo().expect("submit undo");
    assert_eq!(engine.wait(undo), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/destination/source.txt")).is_err());
}

#[test]
fn runtime_returns_busy_during_undo_submission() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    write_history(&path, 40, START);
    let vfs = fixture();
    let engine = open_engine(&vfs, &path);
    let moved = engine
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: vec![vp("/source.txt")],
                destination: vp("/destination"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit move");
    assert_eq!(engine.wait(moved), Some(JobState::Completed));
    let before = std::fs::read(&path).expect("journal before undo");
    let (rule, gate) = FaultRule::hang(OpKind::Metadata);
    vfs.schedule(rule.on_path(&vp("/source.txt")));
    let policy = RetentionPolicy::new(10, None).expect("valid policy");

    std::thread::scope(|scope| {
        let undo = scope.spawn(|| engine.submit_undo());
        let entered = gate.wait_until_entered(Duration::from_secs(5));
        let results = entered.then(|| {
            let (send, receive) = std::sync::mpsc::channel();
            let engine = &engine;
            scope.spawn(move || {
                let apply = engine.set_history_retention(policy, false);
                let preview = engine.set_history_retention(policy, true);
                let _ = send.send((apply, preview));
            });
            receive.recv_timeout(Duration::from_secs(5))
        });
        let during = std::fs::read(&path);
        gate.release();
        let reverse = undo.join().expect("undo thread").expect("submit undo");
        let (apply, preview) = results
            .expect("undo reached its preflight")
            .expect("retention replied while undo was blocked");
        assert!(matches!(apply, Err(RetentionError::Busy)));
        assert!(matches!(preview, Err(RetentionError::Busy)));
        assert_eq!(during.expect("journal during undo"), before);
        assert_eq!(engine.wait(reverse), Some(JobState::Completed));
    });
}

#[test]
fn runtime_retains_old_jobs_with_pending_backups() {
    let dir = tempfile::tempdir().expect("journal directory");
    let path = dir.path().join("queue.jsonl");
    let finished = 40;
    write_history(&path, finished, START);
    let pinned = JobId::new(1);
    let backup = BackupOwnership::new(
        pinned,
        0,
        EffectPath::new(ProviderIdentity::new("other-provider"), vp("/backup.txt")),
        UndoBackupTag::new("retention-pinned").expect("valid tag"),
    );
    {
        let mut journal = Journal::open_at(&path, None).expect("open journal");
        journal
            .record_backup_owned(&backup)
            .expect("record ownership");
        journal
            .record_backup_stashed(&backup)
            .expect("stash backup");
        journal
            .record_backup_cleanup_pending(&backup)
            .expect("pending cleanup");
    }

    let vfs = fixture();
    let engine = open_engine(&vfs, &path);
    let limit = 10;
    let policy = RetentionPolicy::new(limit, None).expect("valid policy");
    let outcome = engine.set_history_retention(policy, false).expect("prune");
    let kept = u64::from(limit) + 1;
    assert_eq!(outcome.removed, finished - kept);
    assert_eq!(engine.queue_summary().history_total, kept);
    assert!(engine.job(pinned).is_some());

    drop(engine);
    let reopened = open_engine(&vfs, &path);
    assert_eq!(reopened.pending_backup_cleanups(), vec![backup]);
    assert_eq!(reopened.queue_summary().history_total, kept);
    assert!(reopened.job(pinned).is_some());
}
