//! Product-loop proofs for Phase 3B queue UI (tasks 8.3 / 9.3).
//!
//! Mirrors what `QUICKTHORN_UI_AUTORUN=queue` / `queue-restart` drive through the
//! managed shell, without opening a Tauri window: copy settles, conflict
//! parks and resolves, restart shows unfinished work idle.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, ConflictDecision, ConflictPolicy, ErrorPolicy, JobId, JobState, JobSubmission, Query,
    QueryResult, VPathRepr,
};
use quickthorn_desktop::ShellState;
use quickthorn_vfs::VPath;
use tempfile::TempDir;

use crate::support;

fn fixture() -> (TempDir, PathBuf, PathBuf, PathBuf) {
    let root = tempfile::tempdir().expect("root");
    let src = root.path().join("src");
    let dst = root.path().join("dst");
    let queue = root.path().join("queue");
    std::fs::create_dir_all(&src).expect("src");
    std::fs::create_dir_all(&dst).expect("dst");
    std::fs::create_dir_all(&queue).expect("queue");
    std::fs::write(src.join("a.txt"), b"alpha").expect("a.txt");
    (root, src, dst, queue)
}

fn open_shell(src: &Path, queue: &Path) -> support::IsolatedShell {
    support::open_isolated_with_queue(src, queue)
}

fn dispatch(
    state: &ShellState,
    command: Command,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    state.with_workspace_mut(command, |workspace, registry, command| {
        quickthorn_core::handle_command(workspace, registry, command)
    })
}

fn jobs(state: &ShellState) -> Vec<quickthorn_api::JobInfo> {
    match state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Jobs).expect("Jobs")
    }) {
        QueryResult::Jobs(jobs) => jobs,
        other => panic!("expected Jobs, got {other:?}"),
    }
}

fn wait_job(
    state: &ShellState,
    id: JobId,
    mut pred: impl FnMut(JobState) -> bool,
) -> quickthorn_api::JobInfo {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let info = match state.with_workspace(|ws, reg, km| {
            quickthorn_core::handle_query(Some(ws), reg, km, Query::Job { job: id }).expect("Job")
        }) {
            QueryResult::Job(Some(info)) => info,
            QueryResult::Job(None) => panic!("job {id} vanished"),
            other => panic!("expected Job, got {other:?}"),
        };
        if pred(info.state) {
            return info;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("job {id} never satisfied wait");
}

fn vpath_str(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).expect("canonicalize");
    VPath::from_os_path(&canonical).expect("vpath").to_string()
}

fn submit_copy(
    state: &ShellState,
    source: &Path,
    destination_dir: &Path,
    conflict: ConflictPolicy,
) -> JobId {
    let result = dispatch(
        state,
        Command::SubmitJob {
            submission: JobSubmission::Copy {
                options: Default::default(),
                sources: vec![VPathRepr::from(vpath_str(source))],
                destination: VPathRepr::from(vpath_str(destination_dir)),
            },
            conflict,
            error: ErrorPolicy::Continue,
        },
    )
    .expect("SubmitJob");
    match result {
        Some(QueryResult::JobQueued(id)) => id,
        other => panic!("expected JobQueued, got {other:?}"),
    }
}

#[test]
fn copy_settles_and_conflict_parks_then_resolves() {
    let (_root, src, dst, queue) = fixture();
    let state = open_shell(&src, &queue);
    assert!(state.writes_available());

    let copy_id = submit_copy(&state, &src.join("a.txt"), &dst, ConflictPolicy::Ask);
    let done = wait_job(&state, copy_id, JobState::is_terminal);
    assert_eq!(done.state, JobState::Completed);
    assert_eq!(std::fs::read(dst.join("a.txt")).expect("read"), b"alpha");

    std::fs::write(src.join("conflict.txt"), b"mine").expect("src");
    std::fs::write(dst.join("conflict.txt"), b"theirs").expect("dst");
    let conflict_id = submit_copy(&state, &src.join("conflict.txt"), &dst, ConflictPolicy::Ask);
    let parked = wait_job(&state, conflict_id, |s| s == JobState::AwaitingDecision);
    assert!(parked.parked_on.is_some());
    assert_eq!(
        std::fs::read(dst.join("conflict.txt")).expect("read"),
        b"theirs"
    );

    dispatch(
        &state,
        Command::ResolveConflict {
            job: conflict_id,
            decision: ConflictDecision::Overwrite,
            apply_to_all: false,
            expected_generation: None,
        },
    )
    .expect("resolve");
    let resolved = wait_job(&state, conflict_id, JobState::is_terminal);
    assert_eq!(resolved.state, JobState::Completed);
    assert_eq!(
        std::fs::read(dst.join("conflict.txt")).expect("read"),
        b"mine"
    );
}

#[test]
fn restart_shows_parked_work_without_auto_resume() {
    let (_root, src, dst, queue) = fixture();

    {
        let state = open_shell(&src, &queue);
        std::fs::write(src.join("park.txt"), b"mine").expect("src");
        std::fs::write(dst.join("park.txt"), b"theirs").expect("dst");
        let id = submit_copy(&state, &src.join("park.txt"), &dst, ConflictPolicy::Ask);
        let parked = wait_job(&state, id, |s| s == JobState::AwaitingDecision);
        assert!(parked.parked_on.is_some());
        // Drop state → process-end abandon; journal keeps the park.
    }

    let state = open_shell(&src, &queue);
    let unfinished: Vec<_> = jobs(&state)
        .into_iter()
        .filter(|j| !j.state.is_terminal())
        .collect();
    assert!(
        !unfinished.is_empty(),
        "reopened queue must list unfinished work, got {:?}",
        jobs(&state)
    );
    assert!(
        unfinished
            .iter()
            .any(|j| { matches!(j.state, JobState::Queued | JobState::AwaitingDecision) }),
        "expected Queued or AwaitingDecision, got {unfinished:?}"
    );

    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        assert_eq!(
            std::fs::read(dst.join("park.txt")).expect("read"),
            b"theirs",
            "auto-resume must not overwrite the parked destination"
        );
        assert!(
            !jobs(&state).iter().any(|j| {
                unfinished.iter().any(|u| u.id == j.id)
                    && matches!(j.state, JobState::Running | JobState::Completed)
            }),
            "recovered job must stay idle"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
