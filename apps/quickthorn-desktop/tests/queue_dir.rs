//! Queue directory resolution at the desktop boundary (tasks 2.2 / 2.3).
//!
//! Attach behaviour is covered in `engine_attach.rs`. These tests prove path
//! policy and the failure-path hook on [`ShellState`].

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

#[cfg(target_os = "linux")]
use std::ffi::OsStr;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

use quickthorn_api::{Query, QueryResult};
use tempfile::TempDir;

mod support;

#[cfg(target_os = "linux")]
fn restore(key: &str, previous: Option<std::ffi::OsString>) {
    match previous {
        Some(value) => std::env::set_var(key, value),
        None => std::env::remove_var(key),
    }
}

fn workspace_fixture() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"a").expect("write");
    dir
}

fn open_with_queue_env(root: &Path, queue: Option<&Path>) -> support::IsolatedShell {
    support::open_isolated_with_queue_env(root, queue.map(Path::as_os_str))
}

/// Scenario: platform default is used when `QUICKTHORN_QUEUE_DIR` is unset.
#[cfg(target_os = "linux")]
#[test]
fn desktop_uses_platform_queue_child_by_default() {
    // Held across both the `XDG_DATA_HOME` mutation and the open that reads
    // it. `support::env_lock` is reentrant, so the helper below may take it
    // again on this thread without deadlocking.
    let _guard = support::env_lock();
    let fixture = workspace_fixture();
    let xdg = tempfile::tempdir().expect("xdg");
    let previous_xdg = std::env::var_os("XDG_DATA_HOME");
    std::env::set_var("XDG_DATA_HOME", xdg.path());

    let expected = quickthorn_platform::paths::default_queue_dir().expect("default");
    let state = open_with_queue_env(fixture.path(), None);

    assert_eq!(
        state.queue_dir().map(Path::to_path_buf),
        Some(expected.clone()),
        "shell must record the platform queue child"
    );
    assert!(
        expected.is_dir(),
        "default queue directory must have been created"
    );
    assert!(
        state.queue_error().is_none(),
        "a creatable default must not surface a queue error"
    );

    restore("XDG_DATA_HOME", previous_xdg);
}

/// Scenario: environment override wins.
#[test]
fn desktop_honours_quickthorn_queue_dir_override() {
    let _guard = support::env_lock();
    let fixture = workspace_fixture();
    let queue = tempfile::tempdir().expect("queue");
    let override_path = queue.path().to_path_buf();

    let state = open_with_queue_env(fixture.path(), Some(&override_path));

    assert_eq!(
        state.queue_dir().map(Path::to_path_buf),
        Some(override_path.clone())
    );
    let platform_default = quickthorn_platform::paths::default_queue_dir().expect("default");
    assert_ne!(
        state.queue_dir().map(Path::to_path_buf),
        Some(platform_default),
        "override must not also open the platform default"
    );
    assert!(state.queue_error().is_none());
    assert!(
        state.writes_available(),
        "a prepared override queue must attach an engine"
    );
}

/// Scenario: an unusable queue directory does not crash the window.
#[test]
fn unusable_queue_dir_opens_shell_with_error_and_no_write_claim() {
    let _guard = support::env_lock();
    let fixture = workspace_fixture();
    let parent = tempfile::tempdir().expect("parent");
    // A regular file cannot be a queue directory — create_dir_all fails.
    let bogus = parent.path().join("not-a-directory");
    std::fs::write(&bogus, b"x").expect("write file where a dir is needed");

    let state = open_with_queue_env(fixture.path(), Some(&bogus));

    // Navigation shell still opens.
    let snapshot = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Workspace).expect("query")
    });
    match snapshot {
        QueryResult::Workspace(ws) => {
            assert!(!ws.left.tabs.is_empty(), "left pane must open");
            assert!(!ws.right.tabs.is_empty(), "right pane must open");
        }
        other => panic!("expected a workspace snapshot, got {other:?}"),
    }

    let err = state
        .queue_error()
        .expect("an unusable queue must surface an actionable error");
    assert!(
        err.contains("not-a-directory") || err.contains(&bogus.display().to_string()),
        "queue error must identify the location, got: {err}"
    );
    assert!(
        state.queue_dir().is_none(),
        "failed prepare must not claim a usable queue dir"
    );
    assert!(
        !state.writes_available(),
        "shell must not claim write commands are available when the queue failed"
    );
}

/// Empty `QUICKTHORN_QUEUE_DIR` falls through to the platform default (not an empty path).
#[cfg(target_os = "linux")]
#[test]
fn empty_override_falls_through_to_platform_default() {
    let _guard = support::env_lock();
    let fixture = workspace_fixture();
    let xdg = tempfile::tempdir().expect("xdg");
    let previous_xdg = std::env::var_os("XDG_DATA_HOME");
    std::env::set_var("XDG_DATA_HOME", xdg.path());

    let expected = xdg.path().join("quickthorn").join("queue");
    let state = support::open_isolated_with_queue_env(fixture.path(), Some(OsStr::new("")));
    assert_eq!(state.queue_dir().map(PathBuf::from), Some(expected));

    restore("XDG_DATA_HOME", previous_xdg);
}
