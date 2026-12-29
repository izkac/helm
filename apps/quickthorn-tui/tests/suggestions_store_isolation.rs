//! The suite never deletes the developer's real folder-suggestions store.
//!
//! Startup attaches the suggestions store (folder-suggestions 10.1). The shared
//! helper's private settings leave suggestions off, and attaching with
//! suggestions off deletes the store file, its backup and temp siblings. So a
//! helper that does not pin `QUICKTHORN_FOLDER_SUGGESTIONS_FILE` would delete
//! whatever store the environment, or the platform default, points at
//! (group 10/11 review, finding 2).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use crate::support;

use quickthorn_testkit::env::scoped_var;

#[test]
fn opening_a_shell_never_deletes_the_ambient_suggestions_store() {
    // Hold the process-wide env lock across our own variables AND the open:
    // without it another test's shell, mid-open, reads our ambient store path
    // and deletes it (`scoped_var` is only safe under the lock).
    let _env = support::env_lock();
    let ambient = tempfile::tempdir().expect("ambient dir");
    let store = ambient.path().join("folder-suggestions.toml");
    let backup = ambient.path().join("folder-suggestions.corrupt.toml");
    let trace = ambient.path().join("suggestions-trace.jsonl");
    std::fs::write(&store, "version = 1\n").expect("write ambient store");
    std::fs::write(&backup, "kept").expect("write ambient backup");
    let _store_var = scoped_var(
        "QUICKTHORN_FOLDER_SUGGESTIONS_FILE",
        Some(store.as_os_str()),
    );
    let _trace_var = scoped_var("QUICKTHORN_SUGGESTIONS_TRACE", Some(trace.as_os_str()));

    let root = tempfile::tempdir().expect("root");
    std::fs::write(root.path().join("marker.txt"), b"x").expect("write marker");
    let state = support::open_isolated(root.path());
    drop(state);

    assert!(store.exists(), "the ambient suggestions store was deleted");
    assert!(
        backup.exists(),
        "the ambient suggestions backup was deleted"
    );
    assert!(!trace.exists(), "the ambient suggestions trace was written");
}
