//! ShellState attaches one operation engine at open — same policy as desktop.
//!
//! Path policy lives in `queue_dir.rs`; this file proves attach, browse-on-failure,
//! and write-availability claims.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::ffi::OsStr;
use std::path::Path;
use std::sync::Arc;

use quickthorn_api::{Query, QueryResult};
use quickthorn_vfs::{LocalProvider, VPath, VfsName, VfsProvider};
use tempfile::TempDir;

use crate::support;

fn workspace_fixture() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"a").expect("write");
    dir
}

fn open_with_queue(root: &Path, queue: &Path) -> support::IsolatedShell {
    support::open_isolated_with(root, Some(queue), None)
}

/// Scenario: open against a fixture dir — both panes live, writes when queue works.
#[test]
fn open_gives_dual_pane_workspace_and_claims_writes() {
    let fixture = workspace_fixture();
    let queue = tempfile::tempdir().expect("queue");

    let state = open_with_queue(fixture.path(), queue.path());

    let snapshot = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Workspace).expect("query")
    });
    match snapshot {
        QueryResult::Workspace(ws) => {
            assert!(!ws.left.tabs.is_empty(), "left pane must open with a tab");
            assert!(!ws.right.tabs.is_empty(), "right pane must open with a tab");
            assert!(
                ws.left.tabs.iter().any(|tab| tab.tab == ws.left.active_tab),
                "active left tab must belong to the pane"
            );
            assert!(
                ws.right
                    .tabs
                    .iter()
                    .any(|tab| tab.tab == ws.right.active_tab),
                "active right tab must belong to the pane"
            );
        }
        other => panic!("expected workspace snapshot, got {other:?}"),
    }

    assert!(
        state.queue_error().is_none(),
        "writable queue must not surface an error, got {:?}",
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
}

/// Scenario: journal open failure leaves navigation up and does not claim writes.
#[test]
fn failed_attach_leaves_navigation_without_write_claim() {
    let fixture = workspace_fixture();
    let queue = tempfile::tempdir().expect("queue");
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
}

/// Scenario: an unusable `QUICKTHORN_QUEUE_DIR` still opens for browse with writes off.
#[test]
fn bad_queue_dir_still_opens_for_browse() {
    let fixture = workspace_fixture();
    let dir = tempfile::tempdir().expect("tempdir");
    let bad_queue = dir.path().join("not-a-directory");
    std::fs::write(&bad_queue, b"x").expect("write file");

    let state = support::try_open_isolated_with(fixture.path(), Some(&bad_queue), None)
        .expect("shell must open despite queue failure");

    assert!(
        state.queue_error().is_some(),
        "bad queue dir must surface queue_error"
    );
    assert!(
        !state.writes_available(),
        "writes must stay unavailable when queue prep fails"
    );
    assert!(
        state.queue_dir().is_none(),
        "queue dir must be unset when preparation failed"
    );

    let snapshot = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Workspace).expect("query")
    });
    match snapshot {
        QueryResult::Workspace(ws) => {
            assert!(!ws.left.tabs.is_empty());
            assert!(!ws.right.tabs.is_empty());
        }
        other => panic!("expected workspace snapshot, got {other:?}"),
    }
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
        "tui open must pass workspace.vfs_provider() into Engine::open; got {meta:?}"
    );
}
