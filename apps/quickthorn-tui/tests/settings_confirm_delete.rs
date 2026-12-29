//! phase-7 group-7 review, finding I-1: `quickthorn-tui` must attach the platform
//! settings store at open so `[safety] confirm_permanent_delete` is
//! honoured, not silently ignored (the store was never attached, so the
//! setting could not be turned off from inside the TUI at all).
//!
//! Dispatched exactly the way a live `Shift+Delete` reaches the handler —
//! `Command::Execute { id: "file.delete_permanent", args: Value::Null }`,
//! the same null the shipped chord carries (`file_commands.rs` upstream:
//! `DeletePermanentArgs`'s hand-written `Deserialize` reads a bare `null` as
//! "unconfirmed", not `InvalidArguments`).
//!
//! Two tests, same code path, ONLY the settings file content differs
//! (`confirm_permanent_delete = false` vs `= true`) — a fixture where only
//! one value were tried could not tell "the setting is read" from "the
//! store is attached but its value is ignored".

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiErrorKind, Command};
use quickthorn_core::handle_command;
use quickthorn_tui::ShellState;
use tempfile::TempDir;

use crate::support;

fn workspace_fixture() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("target.txt"), b"gone-if-confirmed").expect("write");
    dir
}

fn write_settings(path: &Path, confirm_permanent_delete: bool) {
    std::fs::write(
        path,
        format!("version = 1\n[safety]\nconfirm_permanent_delete = {confirm_permanent_delete}\n"),
    )
    .expect("write settings.toml");
}

/// Open a shell with an isolated queue AND an isolated settings file, so
/// this test never reads the real machine's `settings.toml`/queue dir.
fn open_isolated(root: &Path, queue: &Path, settings: &Path) -> support::IsolatedShell {
    support::open_isolated_with(root, Some(queue), Some(settings))
}

/// Put the cursor on the fixture's only entry — `chosen_paths()` falls back
/// to the cursor when nothing is explicitly selected, exactly how an
/// unmodified Shift+Delete with no prior selection behaves.
fn cursor_to_only_entry(state: &ShellState) {
    state
        .with_workspace_mut(|ws, reg| {
            handle_command(
                ws,
                reg,
                Command::Execute {
                    binding_chord: None,
                    id: "cursor.last".to_string(),
                    args: serde_json::Value::Null,
                },
            )
        })
        .expect("cursor.last onto the fixture's only entry");
}

fn dispatch_delete_permanent(state: &ShellState) -> Result<(), quickthorn_api::ApiError> {
    state
        .with_workspace_mut(|ws, reg| {
            handle_command(
                ws,
                reg,
                Command::Execute {
                    binding_chord: None,
                    id: "file.delete_permanent".to_string(),
                    args: serde_json::Value::Null,
                },
            )
        })
        .map(|_| ())
}

fn wait_gone(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if !path.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{} was not removed within deadline", path.display());
}

/// `confirm_permanent_delete = false`: an UNCONFIRMED dispatch must proceed
/// end to end — not just return `Ok`, the target must actually be gone from
/// disk once the queued job settles. This is the opt-out the design
/// promises (`design.md:180`) and that I-1 found unreachable in `quickthorn-tui`
/// because the workspace never got a settings store at all.
#[test]
fn confirm_permanent_delete_false_lets_unconfirmed_delete_proceed() {
    let fixture = workspace_fixture();
    let target = fixture.path().join("target.txt");
    let queue = tempfile::tempdir().expect("queue");
    let settings_dir = tempfile::tempdir().expect("settings dir");
    let settings_path = settings_dir.path().join("settings.toml");
    write_settings(&settings_path, false);

    let state = open_isolated(fixture.path(), queue.path(), &settings_path);
    assert!(
        state.writes_available(),
        "queue engine must attach for this guard to mean anything"
    );
    cursor_to_only_entry(&state);

    dispatch_delete_permanent(&state).expect(
        "with confirm_permanent_delete = false, an unconfirmed file.delete_permanent \
         must proceed rather than be refused",
    );

    wait_gone(&target);
}

/// The same code path, `confirm_permanent_delete = true` (still the
/// documented default): with the store attached and read, the refusal must
/// still fire and the target must remain on disk. Same dispatch as above —
/// only the settings file's value differs — so this and the test above
/// together prove the setting is actually READ, not merely attached.
#[test]
fn confirm_permanent_delete_true_still_refuses_with_store_attached() {
    let fixture = workspace_fixture();
    let target = fixture.path().join("target.txt");
    let queue = tempfile::tempdir().expect("queue");
    let settings_dir = tempfile::tempdir().expect("settings dir");
    let settings_path = settings_dir.path().join("settings.toml");
    write_settings(&settings_path, true);

    let state = open_isolated(fixture.path(), queue.path(), &settings_path);
    cursor_to_only_entry(&state);

    let err = dispatch_delete_permanent(&state).expect_err(
        "with confirm_permanent_delete = true, an unconfirmed file.delete_permanent \
         must still be refused",
    );
    assert_eq!(
        err.kind,
        ApiErrorKind::ConfirmationRequired,
        "the refusal must be the typed ConfirmationRequired kind"
    );
    assert!(
        target.exists(),
        "a refused delete must leave the target on disk"
    );
}
