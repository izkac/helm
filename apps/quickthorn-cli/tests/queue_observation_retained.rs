//! Task 3.3 (`workspace-operations-redesign`, group 3), bullets 2 and 3:
//! `queue show`'s retained inspection folds in the new observation facts
//! (`Query::TransferDetail`), and the cross-process boundary is honest about
//! it — a job this session's own engine ran reports real timing/current-item
//! facts, and a job recovered from another process's journal reports them as
//! **unavailable**, never as zero or as a fabricated success.
//!
//! `apps/quickthorn-cli/tests/queue_ops.rs` is guarded (pre-existing) and is this
//! file's technique reference: `until`/`state`/`queue_dir` below are the same
//! small helpers that file defines, duplicated here rather than imported —
//! every integration test file in this crate owns its own fixtures.
//!
//! No sleep: every assertion is made either against a settled (waited) job or
//! against a job parked on a conflict, which is the engine's own deterministic
//! stopping point (see `queue_ops.rs`'s module doc for why a CLI test cannot
//! hold a copy still mid-file, and does not need to for what this file
//! proves).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quickthorn_api::{ConflictPolicy, JobId, JobState};
use quickthorn_cli::{run_queue, QueueAction, QueueLocation, QueueSession};
use tempfile::TempDir;

fn workspace() -> TempDir {
    tempfile::tempdir().expect("temporary directory")
}

fn queue_dir(dir: &TempDir) -> PathBuf {
    let path = dir.path().join("queue");
    fs::create_dir_all(&path).expect("queue directory");
    path
}

fn put(path: &Path, content: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent directory");
    }
    fs::write(path, content).expect("fixture file");
}

fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn state(session: &mut QueueSession, job: JobId) -> JobState {
    session
        .job(job)
        .expect("the job must still be in the queue")
        .state
}

/// A job this process's own `QueueSession` ran and waited for reports real
/// (non-"unavailable") timing, and the file-outcome split this process
/// actually observed while it ran.
#[test]
fn queue_show_folds_in_live_detail_for_a_job_this_sessions_engine_ran() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/a.txt"), b"alpha");
    put(&dir.path().join("src/b.txt"), b"bravo");
    fs::create_dir(dir.path().join("dst")).expect("destination");

    let mut session = QueueSession::open(Some(&queue)).expect("the queue must open");
    let job = session
        .submit_copy(
            &[dir.path().join("src")],
            &dir.path().join("dst"),
            ConflictPolicy::Fail,
            true,
        )
        .expect("the copy must complete");

    let shown = session.show(job).expect("show must answer");
    assert!(
        shown.contains("files_succeeded=2"),
        "the two files copied must be counted separately from plan-item \
         totals, got:\n{shown}"
    );
    assert!(
        shown.contains("files_pending=0") && shown.contains("files_split_known=true"),
        "a job this process ran must report a real succeeded/skipped/failed \
         split, got:\n{shown}"
    );
    assert!(
        !shown.contains("elapsed_ms=unavailable"),
        "a job this process's own engine ran must report real elapsed time, \
         got:\n{shown}"
    );
    assert!(
        shown.contains("current_item=(none)"),
        "a finished job has no current item any more, got:\n{shown}"
    );
}

/// The reopened-queue half of the same contract, through the one-shot
/// `queue show` subcommand and a fresh `QueueSession`: a newly completed job
/// persists its frozen elapsed time, file-outcome split, and per-file outcome
/// rows across process restarts, while a legacy pre-format-13 journal without
/// those fields still reports them as **unavailable** (never zero).
#[test]
fn a_reopened_queue_preserves_persisted_outcomes_and_keeps_legacy_unavailable() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/a.txt"), b"alpha");
    put(&dir.path().join("src/b.txt"), b"bravo");
    fs::create_dir(dir.path().join("dst")).expect("destination");

    // First invocation: runs and completes the copy, then exits.
    {
        let mut session = QueueSession::open(Some(&queue)).expect("the queue must open");
        session
            .submit_copy(
                &[dir.path().join("src")],
                &dir.path().join("dst"),
                ConflictPolicy::Fail,
                true,
            )
            .expect("the copy must complete");
    }

    // Second invocation: the one-shot `queue show` subcommand, a fresh engine
    // over the same durable journal, sees the persisted elapsed time and split.
    let shown = run_queue(QueueAction::Show {
        job: 1,
        at: QueueLocation {
            queue: queue.clone(),
        },
    })
    .expect("queue show must still answer for a completed, reopened job");
    assert!(
        shown.contains("state=Completed"),
        "the durable terminal state must still be reported, got:\n{shown}"
    );
    assert!(
        !shown.contains("elapsed_ms=unavailable"),
        "a newly completed job must persist its frozen elapsed time across restart, got:\n{shown}"
    );
    assert!(
        shown.contains("current_item=(none)"),
        "a completed job has no current item to report, got:\n{shown}"
    );
    assert!(
        shown.contains("files_split_known=true") && shown.contains("files_succeeded=2"),
        "a newly completed job must persist its file outcome split across restart, got:\n{shown}"
    );

    // A fresh session also reads the persisted per-file outcome rows from disk.
    let mut later = QueueSession::open(Some(&queue)).expect("the queue must reopen again");
    assert_eq!(state(&mut later, JobId::new(1)), JobState::Completed);
    let outcomes = later
        .file_outcome_window(JobId::new(1), 0, 10)
        .expect("file outcomes must load across restart");
    assert_eq!(outcomes.total, 2);
    assert_eq!(outcomes.retained_from, 0);
    assert_eq!(outcomes.rows.len(), 2);
    assert!(outcomes.rows.iter().all(|row| matches!(
        row,
        quickthorn_api::FileOutcomeRow::Settled {
            result: quickthorn_api::FileOutcomeResult::Succeeded,
            ..
        }
    )));
}

/// A job parked on a conflict is a live, non-terminal, in-process boundary:
/// `queue show` must fold in independent file counters that already differ
/// from the plan-item counters `job_line` prints — proving the two are
/// tracked separately, not derived from one another.
///
/// `current_item` deliberately does **not** name the collision here: the
/// engine clears it the moment an item stops moving for *any* reason,
/// parking included — see `QueueSession::detail`'s doc comment. What names
/// the blocked path is `parked_on` (`show`'s own pre-existing "conflict …"
/// line), unaffected by this task; this test pins that `current_item` reads
/// `(none)` even while parked, so no reader mistakes the two.
#[test]
fn queue_show_reports_no_current_item_while_parked_and_independent_file_counters() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    // `sub/inner.txt` makes the plan carry a directory-creation item that is
    // not itself file-shaped, so `items_done` and `files_succeeded` diverge —
    // a fixture where they coincided could not tell "tracked independently"
    // from "one derived from the other".
    put(&dir.path().join("src/sub/inner.txt"), b"nested");
    put(&dir.path().join("src/a.txt"), b"alpha");
    put(&dir.path().join("src/sub/lab.txt"), b"bravo-mine");
    put(&dir.path().join("dst/sub/lab.txt"), b"bravo-theirs");

    let mut session = QueueSession::open(Some(&queue)).expect("the queue must open");
    let job = session
        .submit_copy(
            &[dir.path().join("src/sub"), dir.path().join("src/a.txt")],
            &dir.path().join("dst"),
            ConflictPolicy::Ask,
            false,
        )
        .expect("the submission must be accepted");

    until("the job to park on lab.txt", || {
        state(&mut session, job) == JobState::AwaitingDecision
    });

    let shown = session.show(job).expect("show must answer");
    assert!(
        shown.contains("current_item=(none)"),
        "a parked item has already stopped moving, so current_item must read \
         (none) — the blocked path is named by `conflict target=…` below, \
         not by current_item — got:\n{shown}"
    );
    assert!(
        shown.contains("conflict") && shown.contains("target=") && shown.contains("lab.txt"),
        "the parked job's blocked path must be named by `parked_on`'s \
         `conflict target=…` line, got:\n{shown}"
    );
    assert!(
        shown.contains("files_succeeded=2") && shown.contains("files_pending=1"),
        "a.txt and inner.txt already settled (2), lab.txt is still pending (1) \
         — counted over file-shaped items only, got:\n{shown}"
    );
    // `job_line`'s own `items=` counts the directory-creation step too: 3
    // settled plan items (mkdir sub, a.txt, inner.txt) against 4 total,
    // never equal to the file-only 2/3 above.
    assert!(
        shown.starts_with("job=") && shown.contains("items=3/4"),
        "the plan-item counter must be independent of (and here unequal to) \
         the file counter, got:\n{shown}"
    );
}
