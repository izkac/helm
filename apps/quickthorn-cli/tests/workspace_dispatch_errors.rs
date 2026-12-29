//! Integration tests for `quickthorn-cli workspace`'s failure modes (Task 8.6):
//! an unknown command id, an unwired command, and an out-of-range
//! `cursor.to` must each exit non-zero with an actionable, id-naming
//! message — never silently report success.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn sample_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("only.txt"), b"x").expect("write only.txt");
    dir
}

fn run_workspace_script(root: &Path, script: &str) -> Output {
    // Unique non-existent store path per spawn so a later process on the same
    // --root does not restore tabs from an earlier flush, and so we take the
    // missing-file → --root open path (not open_from_session on an empty file).
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(&session_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin must be piped")
        .write_all(script.as_bytes())
        .expect("write script to stdin");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion")
}

/// The mutation-testing guard the group brief calls out by name: an unknown
/// command id must exit non-zero, and the failure must NAME the offending
/// id (not merely "some error happened").
#[test]
fn unknown_command_id_exits_non_zero_naming_the_id() {
    let dir = sample_dir();
    let output = run_workspace_script(dir.path(), "exec no.such.command\n");
    assert!(
        !output.status.success(),
        "an unregistered command id must not exit 0"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no.such.command"),
        "stderr must name the offending id, got:\n{stderr}"
    );
}

/// `panel.drive_menu` is a UI entry-point no-op: Execute succeeds and the
/// pane path is unchanged. (`CommandNotWired` fail-closed for registered
/// but unattached ids is covered by `quickthorn-core`'s registry unit tests —
/// the Phase-2A catalog currently has no remaining unwired ids.)
#[test]
fn panel_drive_menu_succeeds_without_changing_path() {
    let dir = sample_dir();
    let before = run_workspace_script(dir.path(), "query path left\n");
    assert!(
        before.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&before.stderr)
    );
    let expected_path = String::from_utf8_lossy(&before.stdout);
    let expected_path = expected_path.trim();
    assert!(
        expected_path.starts_with("path: "),
        "fixture assumption: query path left prints `path: …`, got:\n{expected_path}"
    );

    let output = run_workspace_script(
        dir.path(),
        "exec panel.drive_menu {\"pane\":\"left\"}\nquery path left\n",
    );
    assert!(
        output.status.success(),
        "panel.drive_menu must succeed as a no-op; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.trim(),
        expected_path,
        "panel.drive_menu must not change the left pane path"
    );
}

/// `cursor.to` with an out-of-range index must be rejected, not silently
/// clamped to the nearest valid row — asserted on exit code and that the
/// message names the offending index.
#[test]
fn cursor_to_out_of_range_is_rejected_not_clamped() {
    let dir = sample_dir();
    let output = run_workspace_script(dir.path(), "exec cursor.to {\"index\":9999}\n");
    assert!(
        !output.status.success(),
        "an out-of-range cursor.to must not exit 0"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("9999"),
        "stderr must name the offending index, got:\n{stderr}"
    );
}

/// A malformed JSON args blob (not just an unknown/unwired id) must also be
/// rejected rather than silently treated as no-args.
#[test]
fn malformed_json_args_exits_non_zero() {
    let dir = sample_dir();
    let output = run_workspace_script(dir.path(), "exec select.pattern {this is not json}\n");
    assert!(
        !output.status.success(),
        "malformed JSON args must not silently succeed"
    );
    assert!(!output.stderr.is_empty(), "expected a diagnostic message");
}

/// An unknown top-level directive keyword must be rejected rather than
/// silently ignored.
#[test]
fn unknown_directive_keyword_exits_non_zero() {
    let dir = sample_dir();
    let output = run_workspace_script(dir.path(), "frobnicate left\n");
    assert!(
        !output.status.success(),
        "an unrecognized directive must not silently succeed"
    );
    assert!(!output.stderr.is_empty(), "expected a diagnostic message");
}
