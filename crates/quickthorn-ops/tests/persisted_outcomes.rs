//! Persisted per-job file outcomes, frozen elapsed time, and outcome splits
//! across restarts, journal compaction, and history cleanup.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_ops::{
    Clock, ConflictPolicy, ElapsedTime, Engine, FileOutcomeResult, FileOutcomeRow, JobRequest,
    JobSpec, JobState, Journal,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::VPath;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("test path")
}

fn outcomes_dir(journal_path: &Path) -> PathBuf {
    let mut os = journal_path.as_os_str().to_os_string();
    os.push(".outcomes");
    PathBuf::from(os)
}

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
        *self.offset.lock().expect("clock lock") += by;
    }
}

impl Clock for SteppedClock {
    fn now(&self) -> Instant {
        self.base + *self.offset.lock().expect("clock lock")
    }
}

#[test]
fn completed_delete_persists_file_outcomes_elapsed_and_split_across_restart_and_compaction() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/vc-test-tmp")
            .dir("/vc-test-tmp/sub")
            .file_with_content("/vc-test-tmp/a.txt", b"aaa".to_vec())
            .file_with_content("/vc-test-tmp/b.txt", b"bbb".to_vec())
            .file_with_content("/vc-test-tmp/sub/c.txt", b"ccc".to_vec())
            .file_with_content("/vc-test-tmp/sub/d.txt", b"ddd".to_vec())
            .file_with_content("/vc-test-tmp/sub/e.txt", b"eee".to_vec())
            .build(),
    );

    // Pause one delete briefly so our stepped clock records a non-zero duration.
    let (hang, gate) = FaultRule::hang(OpKind::Delete);
    vfs.schedule(hang.on_path(&vp("/vc-test-tmp/sub/c.txt")));

    let clock = SteppedClock::new();
    let (id, frozen_elapsed) = {
        let journal = Journal::open(&journal_path).expect("open journal");
        let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {})
            .expect("open engine")
            .with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Delete {
                    targets: vec![vp("/vc-test-tmp")],
                    recursive: true,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit delete");
        assert!(gate.wait_until_entered(Duration::from_secs(10)));
        clock.advance(Duration::from_millis(2_500));
        gate.release();
        assert_eq!(engine.wait(id), Some(JobState::Completed));

        let settled = engine.observation(id).expect("live observation");
        let elapsed_at_done = match settled.timing.elapsed {
            ElapsedTime::Known(duration) => duration,
            ElapsedTime::Unavailable => panic!("completed job must report elapsed time"),
        };
        assert_eq!(elapsed_at_done, Duration::from_millis(2_500));

        // Advancing the clock after completion must NOT make elapsed keep ticking.
        clock.advance(Duration::from_secs(600));
        let later = engine.observation(id).expect("later observation");
        assert_eq!(later.timing.elapsed, ElapsedTime::Known(elapsed_at_done));
        (id, elapsed_at_done)
    };

    // Reopen fresh from disk (uncompacted Terminal record).
    {
        let journal = Journal::open(&journal_path).expect("reopen journal");
        let recovered =
            Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {}).expect("reopen engine");
        let obs = recovered.observation(id).expect("recovered observation");
        assert_eq!(obs.timing.elapsed, ElapsedTime::Known(frozen_elapsed));
        assert!(obs.file_outcomes.split_known);
        assert_eq!(obs.file_outcomes.succeeded, 5);
        assert_eq!(obs.file_outcomes.skipped, 0);
        assert_eq!(obs.file_outcomes.failed, 0);
        assert_eq!(obs.file_outcomes.pending, 0);

        let page1 = recovered.file_outcomes(id, 0, 2).expect("page 1");
        assert_eq!(page1.total, 5);
        assert_eq!(page1.retained_from, 0);
        assert_eq!(page1.rows.len(), 2);
        assert!(page1.rows.iter().all(|row| matches!(
            row,
            FileOutcomeRow::Settled {
                result: FileOutcomeResult::Succeeded,
                ..
            }
        )));

        let page2 = recovered.file_outcomes(id, 2, 10).expect("page 2");
        assert_eq!(page2.total, 5);
        assert_eq!(page2.retained_from, 0);
        assert_eq!(page2.rows.len(), 3);
    }

    // Compact into Record::Retired and reopen a second time.
    {
        let mut journal = Journal::open(&journal_path).expect("open for compact");
        assert!(journal.compact().expect("compact"));
    }
    {
        let journal = Journal::open(&journal_path).expect("reopen compacted journal");
        let recovered =
            Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {}).expect("reopen compacted");
        let obs = recovered.observation(id).expect("retired observation");
        assert_eq!(obs.timing.elapsed, ElapsedTime::Known(frozen_elapsed));
        assert!(obs.file_outcomes.split_known);
        assert_eq!(obs.file_outcomes.succeeded, 5);

        let all = recovered
            .file_outcomes(id, 0, 50)
            .expect("retired outcomes");
        assert_eq!(all.total, 5);
        assert_eq!(all.retained_from, 0);
        assert_eq!(all.rows.len(), 5);
    }
}

#[test]
fn dismiss_and_clear_remove_persisted_outcome_sidecar_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/one.txt", b"1".to_vec())
            .file_with_content("/two.txt", b"2".to_vec())
            .build(),
    );

    let journal = Journal::open(&journal_path).expect("open journal");
    let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {}).expect("open engine");

    let job1 = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![vp("/one.txt")],
                recursive: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit 1");
    assert_eq!(engine.wait(job1), Some(JobState::Completed));

    let job2 = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![vp("/two.txt")],
                recursive: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit 2");
    assert_eq!(engine.wait(job2), Some(JobState::Completed));

    let sidecar_dir = outcomes_dir(&journal_path);
    let file1 = sidecar_dir.join(format!("{}.jsonl", job1.get()));
    let file2 = sidecar_dir.join(format!("{}.jsonl", job2.get()));
    assert!(file1.exists(), "job 1 outcome file should exist");
    assert!(file2.exists(), "job 2 outcome file should exist");

    engine.dismiss_history_job(job1).expect("dismiss job 1");
    assert!(
        !file1.exists(),
        "dismissing job 1 must delete its outcome file"
    );
    assert!(file2.exists(), "job 2 outcome file must stay");

    engine.clear_history().expect("clear history");
    assert!(
        !file2.exists(),
        "clearing history must delete remaining outcome files"
    );
    assert!(
        !sidecar_dir.exists(),
        "clearing the last history entry must remove the now-empty outcomes directory"
    );
}

#[test]
fn retention_dry_run_keeps_sidecars_and_apply_deletes_pruned_sidecars() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let mut builder = FakeVfs::builder();
    for i in 0..12 {
        builder = builder.file_with_content(&format!("/f{i:02}.txt"), b"x".to_vec());
    }
    let vfs = Arc::new(builder.build());

    let journal = Journal::open(&journal_path).expect("open journal");
    let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {}).expect("open engine");
    let mut ids = Vec::new();
    for i in 0..12 {
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Delete {
                    targets: vec![vp(&format!("/f{i:02}.txt"))],
                    recursive: false,
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit delete");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        ids.push(id);
    }

    let sidecar_dir = outcomes_dir(&journal_path);
    let sidecar = |id: quickthorn_api::JobId| sidecar_dir.join(format!("{}.jsonl", id.get()));
    for &id in &ids {
        assert!(sidecar(id).exists());
    }

    let policy = quickthorn_ops::RetentionPolicy::new(10, None).expect("keep 10 jobs");
    let preview = engine
        .set_history_retention(policy, true)
        .expect("dry run retention");
    assert_eq!(preview.removed, 2);
    for &id in &ids {
        assert!(
            sidecar(id).exists(),
            "dry run must not delete any outcome file"
        );
    }

    let applied = engine
        .set_history_retention(policy, false)
        .expect("apply retention");
    assert_eq!(applied.removed, 2);
    assert!(
        !sidecar(ids[0]).exists(),
        "oldest pruned job sidecar must be deleted"
    );
    assert!(
        !sidecar(ids[1]).exists(),
        "second pruned job sidecar must be deleted"
    );
    for &id in &ids[2..] {
        assert!(
            sidecar(id).exists(),
            "retained job {id} sidecar must remain"
        );
    }
}

#[test]
fn undeclared_format_13_summary_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal_path = dir.path().join("queue.jsonl");
    let raw = concat!(
        "{\"Version\":12}\n",
        "{\"Terminal\":{\"job\":1,\"state\":\"Completed\",\"elapsed_ms\":42}}\n",
    );
    std::fs::write(&journal_path, raw).expect("write undeclared format 13");
    let error =
        Journal::open(&journal_path).expect_err("format 13 summary must require Version 13");
    assert!(
        error.to_string().contains("format 13"),
        "unexpected error: {error}"
    );
}
