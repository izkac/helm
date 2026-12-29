//! ShellState attaches one operation engine at open (tasks 3.1+).
//!
//! Path policy lives in `queue_dir.rs`; this file proves the attach half:
//! journal open, engine attachment, show-and-wait recovery (no auto-resume),
//! and the failure path that keeps navigation without claiming writes.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::time::{Duration, Instant};

use std::ffi::OsStr;
use std::sync::Arc;

use quickthorn_api::{JobState, Query, QueryResult};
use quickthorn_desktop::ShellState;
use quickthorn_vfs::{LocalProvider, VPath, VfsName, VfsProvider};
use tempfile::TempDir;

use crate::support;

fn workspace_fixture() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"a").expect("write");
    dir
}

fn open_with_queue(root: &Path, queue: &Path) -> support::IsolatedShell {
    support::open_isolated_with_queue(root, queue)
}

fn vpath_segments(path: &Path) -> Vec<String> {
    let vpath = VPath::from_os_path(path).expect("path must convert to VPath");
    vpath
        .segments()
        .iter()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect()
}

/// A journal that recovers one unfinished mkdir — Queued until someone resumes.
fn seed_unfinished_mkdir_journal(queue: &Path, mkdir_target: &Path) {
    std::fs::create_dir_all(queue).expect("queue dir");
    let segments = vpath_segments(mkdir_target);
    let path = serde_json::json!({ "segments": segments, "exact": true });
    let lines = [
        serde_json::json!({ "Version": 1 }),
        serde_json::json!({
            "Submitted": {
                "job": 1,
                "request": { "Mkdir": { "path": path.clone() } },
                "conflict": "Fail",
                "error": "Continue"
            }
        }),
        serde_json::json!({
            "Item": {
                "job": 1,
                "action": "Mkdir",
                "source": null,
                "target": path,
                "bytes": 0,
                "guarded": false
            }
        }),
        serde_json::json!({ "Planned": { "job": 1 } }),
    ];
    let mut body = String::new();
    for line in lines {
        body.push_str(&serde_json::to_string(&line).expect("journal line"));
        body.push('\n');
    }
    std::fs::write(queue.join("queue.jsonl"), body).expect("write journal");
}

fn jobs(state: &ShellState) -> Vec<quickthorn_api::JobInfo> {
    match state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Jobs).expect("Jobs query")
    }) {
        QueryResult::Jobs(jobs) => jobs,
        other => panic!("expected Jobs, got {other:?}"),
    }
}

/// Scenario: a writable queue directory yields an attached engine and write claim.
#[test]
fn open_attaches_engine_and_claims_writes() {
    let fixture = workspace_fixture();
    let queue = tempfile::tempdir().expect("queue");

    let state = open_with_queue(fixture.path(), queue.path());

    assert!(
        state.queue_error().is_none(),
        "a writable queue must not surface an error, got {:?}",
        state.queue_error()
    );
    assert_eq!(
        state.queue_dir().map(Path::to_path_buf),
        Some(queue.path().to_path_buf())
    );
    assert!(
        state.writes_available(),
        "writes must be available once the engine is attached"
    );
    assert!(
        state.with_workspace(|ws, _, _| ws.engine().is_some()),
        "exactly one engine must be attached to the workspace"
    );
    assert!(
        queue.path().join("queue.jsonl").is_file(),
        "opening must create the durable journal"
    );
}

/// Scenario: recovered jobs are visible and idle — never auto-resumed at open.
#[test]
fn open_recovers_journal_without_auto_resume() {
    let fixture = workspace_fixture();
    let queue = tempfile::tempdir().expect("queue");
    let mkdir_target = fixture.path().join("should-not-appear-yet");
    seed_unfinished_mkdir_journal(queue.path(), &mkdir_target);

    let state = open_with_queue(fixture.path(), queue.path());

    assert!(
        state.writes_available(),
        "recovery still attaches the engine"
    );
    let recovered = jobs(&state);
    assert_eq!(
        recovered.len(),
        1,
        "the unfinished job must be reconstructed, got {recovered:?}"
    );
    assert_eq!(
        recovered[0].state,
        JobState::Queued,
        "show-and-wait: recovered work stays Queued until the user resumes"
    );

    // Give a wrongly auto-started worker a moment; the target must stay absent.
    let deadline = Instant::now() + Duration::from_millis(200);
    while Instant::now() < deadline {
        assert!(
            !mkdir_target.exists(),
            "auto-resume would have created {}",
            mkdir_target.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        jobs(&state)[0].state,
        JobState::Queued,
        "job must remain Queued after the observation window"
    );
}

/// Scenario: journal open failure leaves navigation up and does not claim writes.
#[test]
fn failed_attach_leaves_navigation_without_write_claim() {
    let fixture = workspace_fixture();
    let queue = tempfile::tempdir().expect("queue");
    // prepare_queue_dir succeeds; Journal::open fails because queue.jsonl is a directory.
    let blocking = queue.path().join("queue.jsonl");
    std::fs::create_dir_all(&blocking).expect("block journal path");

    let state = open_with_queue(fixture.path(), queue.path());

    let snapshot = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Workspace).expect("query")
    });
    match snapshot {
        QueryResult::Workspace(ws) => {
            assert!(!ws.left.tabs.is_empty(), "navigation must remain");
            assert!(!ws.right.tabs.is_empty(), "navigation must remain");
        }
        other => panic!("expected workspace snapshot, got {other:?}"),
    }

    let err = state
        .queue_error()
        .expect("attach failure must surface an actionable queue error");
    assert!(
        err.contains("queue.jsonl") || err.contains(&blocking.display().to_string()),
        "error must identify the journal path, got: {err}"
    );
    assert!(
        !state.writes_available(),
        "shell must not claim writes when attach failed"
    );
    assert!(
        state.with_workspace(|ws, _, _| ws.engine().is_none()),
        "no engine may be attached after a failed open"
    );

    // The same fields the Tauri `queue_status` command exposes to Solid —
    // an attach failure that only lives on ShellState is invisible to the UI.
    assert!(
        state.queue_error().is_some() && !state.writes_available(),
        "queue_status payload must carry the failure (error set, writes_available false)"
    );

    // Typed unavailable-engine error — not false success.
    let command = quickthorn_api::Command::Execute {
        binding_chord: None,
        id: "file.mkdir".to_owned(),
        args: serde_json::json!({ "name": "nope" }),
    };
    let outcome = state.with_workspace_mut(command, |ws, reg, command| {
        quickthorn_core::handle_command(ws, reg, command)
    });
    let Err(api) = outcome else {
        panic!("file.mkdir must not succeed without an engine, got {outcome:?}");
    };
    assert_eq!(
        api.kind,
        quickthorn_api::ApiErrorKind::NoEngine,
        "must be the typed unavailable-engine error, got {api:?}"
    );
}

/// Task 1.4: attached engine must share the workspace mount table.
#[test]
fn attached_engine_sees_workspace_dynamic_mounts() {
    let fixture = workspace_fixture();
    let queue = tempfile::tempdir().expect("queue");
    let archive_root = tempfile::tempdir().expect("archive content");
    std::fs::write(archive_root.path().join("inner.txt"), b"x").expect("archive member");

    let state = open_with_queue(fixture.path(), queue.path());
    assert!(
        state.writes_available(),
        "engine must attach for this guard"
    );

    let mount_at = VPath::from_os_path(&fixture.path().join("backup.zip")).expect("mount vpath");
    let local: Arc<dyn VfsProvider + Send + Sync> =
        Arc::new(LocalProvider::new(archive_root.path().to_path_buf()));
    let mut member = mount_at.clone();
    member.push(VfsName::from(OsStr::new("inner.txt")));

    let meta = state.with_workspace(|ws, _, _| {
        ws.mounted_provider()
            .mount(mount_at.clone(), Arc::clone(&local));
        ws.engine()
            .expect("engine attached")
            .provider()
            .metadata(&member)
    });
    assert!(
        meta.is_ok(),
        "desktop open must pass workspace.vfs_provider() into Engine::open; got {meta:?}"
    );
}
