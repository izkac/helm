//! Operations history cleanup, durable issue acknowledgement, and automatic
//! count + age retention.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quickthorn_api::JobId;
use quickthorn_ops::{
    Clock, ConflictPolicy, Engine, EngineUndoStatus, JobRequest, JobSpec, JobState, Journal,
    ProviderIdentity, QueueView, RetentionPolicy,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

struct SteppedWallClock {
    origin: Instant,
    wall_secs: AtomicU64,
}

impl SteppedWallClock {
    fn at(secs: u64) -> Self {
        Self {
            origin: Instant::now(),
            wall_secs: AtomicU64::new(secs),
        }
    }

    fn set_secs(&self, secs: u64) {
        self.wall_secs.store(secs, Ordering::Relaxed);
    }
}

impl Clock for SteppedWallClock {
    fn now(&self) -> Instant {
        self.origin
    }

    fn wall_now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.wall_secs.load(Ordering::Relaxed))
    }
}

fn open_engine(vfs: &Arc<FakeVfs>, path: &Path, now_secs: Option<u64>) -> Engine {
    let journal = Journal::open_at(path, now_secs).expect("open journal");
    Engine::open_with_provider_identity(
        Arc::clone(vfs) as Arc<_>,
        ProviderIdentity::new("fake:history-lifecycle"),
        journal,
        |_| {},
    )
    .expect("open engine")
}

fn open_engine_with_clock(vfs: &Arc<FakeVfs>, path: &Path, clock: Arc<SteppedWallClock>) -> Engine {
    let now_secs = Some(clock.wall_secs.load(Ordering::Relaxed));
    let journal = Journal::open_at(path, now_secs).expect("open journal");
    Engine::open_with_provider_identity(
        Arc::clone(vfs) as Arc<_>,
        ProviderIdentity::new("fake:history-lifecycle"),
        journal,
        |_| {},
    )
    .expect("open engine with clock")
    .with_clock(clock)
}

fn fixture() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", b"alpha".to_vec())
            .file_with_content("/b.txt", b"bravo".to_vec())
            .dir("/dst")
            .dir("/parked")
            .file_with_content("/parked/a.txt", b"occupied".to_vec())
            .build(),
    )
}

#[test]
fn clear_history_removes_only_terminal_jobs_and_preserves_undo_and_ids() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();

    let (copy_id, parked_id) = {
        let engine = open_engine(&vfs, &path, None);
        let copy = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a.txt")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit copy");
        assert_eq!(engine.wait(copy), Some(JobState::Completed));

        let parked = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a.txt")],
                    destination: vp("/parked"),
                },
                ConflictPolicy::Ask,
            ))
            .expect("submit parked");
        assert_eq!(engine.wait(parked), Some(JobState::AwaitingDecision));

        let removed = engine.clear_history().expect("clear history");
        assert_eq!(removed, 1);
        assert_eq!(engine.queue_summary().history_total, 0);
        assert_eq!(engine.queue_summary().active_total, 1);
        assert!(engine.job(copy).is_none());
        assert_eq!(
            engine.job(parked).map(|j| j.state),
            Some(JobState::AwaitingDecision)
        );
        // Clearing history when already empty is an idempotent no-op.
        assert_eq!(engine.clear_history().expect("clear empty"), 0);
        (copy, parked)
    };

    // Reopen: cleared job stays gone, parked job stays parked, and Undo slot survives.
    let reopened = open_engine(&vfs, &path, None);
    assert_eq!(reopened.queue_summary().history_total, 0);
    assert!(reopened.job(copy_id).is_none());
    assert_eq!(
        reopened.job(parked_id).map(|j| j.state),
        Some(JobState::AwaitingDecision)
    );

    reopened.cancel(parked_id).expect("cancel parked");
    assert_eq!(reopened.wait(parked_id), Some(JobState::Cancelled));
    let EngineUndoStatus::Ready(slot) = reopened.undo_status() else {
        panic!("expected copy's ready undo slot after clearing history");
    };
    assert_eq!(slot.source_job_id(), copy_id);

    // Clear the newly cancelled job too so 0 jobs remain, then reopen: IDs must still advance.
    assert_eq!(reopened.clear_history().expect("clear cancelled"), 1);
    drop(reopened);

    let after_empty = open_engine(&vfs, &path, None);
    assert_eq!(after_empty.queue_summary().history_total, 0);
    assert_eq!(after_empty.queue_summary().active_total, 0);
    let next = after_empty
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: vp("/fresh.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit after clear");
    assert!(
        next.get() > parked_id.get(),
        "job ids must continue past cleared history ({next:?} <= {parked_id:?})"
    );
}

#[cfg(feature = "test-support")]
fn assert_history_cleanup_preserves_settling_undo(clear: bool) {
    use quickthorn_vfs::VfsProvider;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let engine = open_engine(&vfs, &path, None);
    let (reached, release) = engine.hold_terminal_finalization();
    let copy = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.txt")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");
    assert_eq!(reached.recv_timeout(Duration::from_secs(20)).unwrap(), copy);
    assert_eq!(engine.job(copy).unwrap().state, JobState::Completed);
    let untouched = if clear {
        engine.clear_history().expect("clear settled history") == 0
    } else {
        engine.dismiss_history_job(copy).is_err()
    };
    release.send(()).unwrap();
    assert_eq!(engine.wait(copy), Some(JobState::Completed));
    assert!(untouched, "history cleanup removed a job still arming Undo");

    engine
        .dismiss_history_job(copy)
        .expect("dismiss settled job");
    drop(engine);
    let reopened = open_engine(&vfs, &path, None);
    assert!(reopened.job(copy).is_none());
    assert!(vfs.read(&vp("/dst/a.txt")).is_ok());
    let undo = reopened.submit_undo().expect("undo dismissed copy");
    assert_eq!(reopened.wait(undo), Some(JobState::Completed));
    assert!(vfs.read(&vp("/dst/a.txt")).is_err());
    assert!(vfs.read(&vp("/a.txt")).is_ok());
}

#[cfg(feature = "test-support")]
#[test]
fn clear_history_leaves_jobs_still_arming_undo() {
    assert_history_cleanup_preserves_settling_undo(true);
}

#[cfg(feature = "test-support")]
#[test]
fn dismiss_history_refuses_jobs_still_arming_undo() {
    assert_history_cleanup_preserves_settling_undo(false);
}

#[test]
fn dismiss_history_job_removes_one_terminal_job_and_refuses_active_or_unknown() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();

    let (first, second, parked) = {
        let engine = open_engine(&vfs, &path, None);
        let first = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/one.txt"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("first");
        assert_eq!(engine.wait(first), Some(JobState::Completed));

        let second = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/two.txt"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("second");
        assert_eq!(engine.wait(second), Some(JobState::Completed));

        let parked = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a.txt")],
                    destination: vp("/parked"),
                },
                ConflictPolicy::Ask,
            ))
            .expect("parked");
        assert_eq!(engine.wait(parked), Some(JobState::AwaitingDecision));

        assert!(engine.dismiss_history_job(parked).is_err());
        assert!(engine.dismiss_history_job(JobId::new(999)).is_err());

        engine.dismiss_history_job(first).expect("dismiss first");
        assert!(engine.job(first).is_none());
        assert!(engine.job(second).is_some());
        assert_eq!(engine.queue_summary().history_total, 1);
        (first, second, parked)
    };

    let reopened = open_engine(&vfs, &path, None);
    assert!(reopened.job(first).is_none());
    assert!(reopened.job(second).is_some());
    assert!(reopened.job(parked).is_some());
    let history = reopened.queue_window(QueueView::History, 0, 10, None);
    assert_eq!(history.total, 1);
    assert_eq!(history.jobs[0].id, second);
}

#[test]
fn durable_issue_acknowledgement_survives_restart_and_compaction() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Io {
                message: "disk error".to_owned(),
            },
        )
        .on_path(&vp("/a.txt")),
    );

    let failed_id = {
        let engine = open_engine(&vfs, &path, None);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a.txt"), vp("/b.txt")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit failing copy");
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        assert_eq!(engine.has_unreviewed_issues(id), Some(true));
        assert_eq!(engine.queue_summary().unreviewed_issue_total, 1);

        let version = engine.failures(id, 0, 10).expect("failures").total;
        engine.acknowledge_issues(id, version).expect("ack");
        assert_eq!(engine.has_unreviewed_issues(id), Some(false));
        assert_eq!(engine.queue_summary().unreviewed_issue_total, 0);
        id
    };

    // Reopen without compaction: stays acknowledged.
    {
        let reopened = open_engine(&vfs, &path, None);
        assert_eq!(reopened.has_unreviewed_issues(failed_id), Some(false));
        assert_eq!(reopened.queue_summary().unreviewed_issue_total, 0);
    }

    // Compact to Record::Retired and reopen: acknowledgement still survives.
    let mut journal = Journal::open(&path).expect("open for compact");
    assert!(journal.compact().expect("compact"));
    drop(journal);

    let after_compact = open_engine(&vfs, &path, None);
    assert_eq!(after_compact.has_unreviewed_issues(failed_id), Some(false));
    assert_eq!(after_compact.queue_summary().unreviewed_issue_total, 0);
}

#[test]
fn age_retention_automatically_prunes_expired_finished_jobs_on_open() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let t0 = 1_800_000_000u64;
    let clock = Arc::new(SteppedWallClock::at(t0));

    let (old_id, recent_id) = {
        let engine = open_engine_with_clock(&vfs, &path, Arc::clone(&clock));
        let old = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/old.txt"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("old");
        assert_eq!(engine.wait(old), Some(JobState::Completed));

        // Advance clock by 10 days, submit a second job.
        clock.set_secs(t0 + 10 * 24 * 60 * 60);
        let recent = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/recent.txt"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("recent");
        assert_eq!(engine.wait(recent), Some(JobState::Completed));
        (old, recent)
    };

    // Open at t0 + 15 days: old_id is 15 days old (>= 14 days, pruned),
    // recent_id is 5 days old (kept with its real finish_time intact).
    let policy = RetentionPolicy::new(50, Some(14)).expect("valid policy");
    let journal =
        Journal::open_with_at(&path, policy, Some(t0 + 15 * 86_400)).expect("open journal");
    let reopened = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:history-lifecycle"),
        journal,
        |_| {},
    )
    .expect("open engine");
    assert!(reopened.job(old_id).is_none(), "expired job must be pruned");
    let kept = reopened.job(recent_id).expect("recent job must survive");
    assert_eq!(
        kept.finish_time,
        Some(UNIX_EPOCH + Duration::from_secs(t0 + 10 * 24 * 60 * 60))
    );
    assert_eq!(reopened.queue_summary().history_total, 1);
}

#[test]
fn count_retention_automatically_compacts_small_jobs_on_open() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();

    {
        let engine = open_engine(&vfs, &path, None);
        for i in 0..105 {
            let id = engine
                .submit(JobSpec::new(
                    JobRequest::CreateFile {
                        path: vp(&format!("/small-{i:03}.txt")),
                    },
                    ConflictPolicy::Fail,
                ))
                .expect("submit small job");
            assert_eq!(engine.wait(id), Some(JobState::Completed));
        }
    }

    // The count limit applies even to a journal below the size threshold.
    assert!(std::fs::metadata(&path).expect("meta").len() < 32 * 1024 * 1024);
    let keep_jobs = 50;
    let policy = RetentionPolicy::new(keep_jobs, None).expect("valid policy");
    let journal = Journal::open_with_at(&path, policy, None).expect("open journal");
    let reopened = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:history-lifecycle"),
        journal,
        |_| {},
    )
    .expect("open engine");
    assert_eq!(reopened.queue_summary().history_total, u64::from(keep_jobs));
}

#[test]
fn history_ignores_a_terminal_timestamp_outside_system_time() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let job = {
        let engine = open_engine_with_clock(&vfs, &path, Arc::new(SteppedWallClock::at(123)));
        let job = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/dated.txt"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit dated job");
        assert_eq!(engine.wait(job), Some(JobState::Completed));
        job
    };
    let journal = std::fs::read_to_string(&path).expect("read completed job");
    let recorded = "\"finished_at_unix_secs\":123";
    assert!(journal.contains(recorded));
    let journal = journal.replace(recorded, &format!("\"finished_at_unix_secs\":{}", u64::MAX));
    std::fs::write(&path, journal).expect("write out-of-range timestamp");
    let reopened = open_engine(&vfs, &path, Some(124));
    let recovered = reopened.job(job).expect("job still in history");
    assert_eq!(recovered.state, JobState::Completed);
    assert_eq!(recovered.finish_time, None);
}

#[test]
fn history_lifecycle_records_before_format_10_are_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    std::fs::write(
        &path,
        "{\"Version\":9}\n{\"HistoryDismissed\":{\"jobs\":[1]}}\n",
    )
    .expect("write");
    let err = Journal::open(&path).expect_err("format 9 cannot hold HistoryDismissed");
    assert!(err.to_string().contains("format 10"), "{err}");
}
