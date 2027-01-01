//! Headless P2 product-loop tests for Operations History cleanup and durable
//! error acknowledgement through `quickthorn-cli`.
//!
//! Every assertion checks the real queue journal reopened in a fresh session
//! and the files on disk (including the global Undo slot), never printed text
//! alone.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use quickthorn_api::{ConflictPolicy, JobId, JobState, UndoState};
use quickthorn_cli::{run_copy, run_queue, QueueAction, QueueLocation, QueueOptions, QueueSession};
use tempfile::TempDir;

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

fn queue_opts(queue: &Path) -> QueueOptions<'_> {
    QueueOptions {
        location: Some(queue),
        wait: true,
    }
}

fn first_job_id_with_state(session: &mut QueueSession, state: JobState) -> JobId {
    let list = session.list_jobs().expect("list jobs");
    for line in list.lines() {
        if line.contains(&format!("state={state:?}")) {
            let token = line
                .split_whitespace()
                .find(|part| part.starts_with("job="))
                .expect("job= token");
            let id: u64 = token
                .strip_prefix("job=")
                .expect("job= prefix")
                .parse()
                .expect("numeric job id");
            return JobId::new(id);
        }
    }
    panic!("no job with state={state:?} in:\n{list}");
}

#[test]
fn queue_dismiss_and_clear_history_persist_across_reopen_and_preserve_undo() {
    let dir = tempfile::tempdir().expect("tempdir");
    let queue = queue_dir(&dir);

    let src_ok = dir.path().join("src_ok/a.txt");
    let dst_ok = dir.path().join("dst_ok");
    put(&src_ok, b"copied-bytes");
    fs::create_dir_all(&dst_ok).expect("dst_ok");

    let src_fail = dir.path().join("src_fail/b.txt");
    let dst_fail = dir.path().join("dst_fail");
    put(&src_fail, b"incoming");
    put(&dst_fail.join("b.txt"), b"existing");

    // 1. Completed copy sets up the global Undo slot.
    run_copy(
        std::slice::from_ref(&src_ok),
        &dst_ok,
        ConflictPolicy::Overwrite,
        queue_opts(&queue),
    )
    .expect("first copy must succeed");

    // 2. Failing copy (Fail policy on existing destination) creates a terminal
    //    error job in history without replacing Undo (the first job stays
    //    undoable or failed job leaves history populated).
    let _ = run_copy(
        std::slice::from_ref(&src_fail),
        &dst_fail,
        ConflictPolicy::Fail,
        queue_opts(&queue),
    );

    let (ok_id, fail_id) = {
        let mut session = QueueSession::open(Some(&queue)).expect("open session");
        let summary = session.queue_summary().expect("summary");
        assert_eq!(summary.history_total, 2);
        assert_eq!(summary.unreviewed_issue_total, 1);
        (
            first_job_id_with_state(&mut session, JobState::Completed),
            first_job_id_with_state(&mut session, JobState::CompletedWithErrors),
        )
    };

    // Acknowledge the failed job and verify it stays acknowledged after reopen.
    {
        let mut session = QueueSession::open(Some(&queue)).expect("open for ack");
        session
            .acknowledge_issues(fail_id, 1)
            .expect("acknowledge_issues must succeed");
    }
    {
        let mut reopened = QueueSession::open(Some(&queue)).expect("reopen after ack");
        let summary = reopened.queue_summary().expect("summary after ack");
        assert_eq!(summary.history_total, 2);
        assert_eq!(
            summary.unreviewed_issue_total, 0,
            "acknowledged error must remain cleared after reopening the queue"
        );
    }

    // Dismiss the failed job via `quickthorn-cli queue dismiss <id>`.
    run_queue(QueueAction::Dismiss {
        job: fail_id.get(),
        at: QueueLocation {
            queue: queue.clone(),
        },
    })
    .expect("queue dismiss must succeed");

    {
        let mut reopened = QueueSession::open(Some(&queue)).expect("reopen after dismiss");
        let summary = reopened.queue_summary().expect("summary after dismiss");
        assert_eq!(summary.history_total, 1);
        let list = reopened.list_jobs().expect("list after dismiss");
        assert!(
            !list.contains(&format!("job={}", fail_id.get())),
            "dismissed job must stay absent after reopen: {list}"
        );
        assert!(
            list.contains(&format!("job={}", ok_id.get())),
            "undismissed job must still be listed: {list}"
        );
    }

    // Clear all remaining history via `quickthorn-cli queue clear-history`.
    run_queue(QueueAction::ClearHistory {
        at: QueueLocation {
            queue: queue.clone(),
        },
    })
    .expect("queue clear-history must succeed");

    {
        let mut reopened = QueueSession::open(Some(&queue)).expect("reopen after clear");
        let summary = reopened.queue_summary().expect("summary after clear");
        assert_eq!(summary.history_total, 0);
        assert_eq!(summary.unreviewed_issue_total, 0);
        assert_eq!(reopened.list_jobs().expect("empty list"), "");
        // Undo slot for the copied file is still intact and executable.
        let undo = reopened.undo_status().expect("undo status");
        if cfg!(target_os = "macos") {
            // Undo of a copy needs file identities macOS does not give yet.
            assert_eq!(undo.state, UndoState::Unavailable);
            return;
        }
        assert_eq!(
            undo.state,
            UndoState::Ready,
            "clearing history must not destroy the global Undo slot"
        );
        assert!(dst_ok.join("a.txt").exists());
        reopened.submit_undo(true).expect("undo must still run");
        assert!(
            !dst_ok.join("a.txt").exists(),
            "undo after clearing history must still remove the copied file"
        );
    }
}
