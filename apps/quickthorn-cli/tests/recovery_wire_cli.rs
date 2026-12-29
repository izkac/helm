//! Task 4.2 (workspace-network-recovery) CLI surface: proves
//! `Query::RecoverySnapshot`, `Query::RestoreSnapshot` and
//! `Command::StopRecoveryAttempt` are reachable from a real `quickthorn-cli
//! workspace` process the same way every other query/command is — through
//! the existing generic `query-api <json>` / `command <json>` directives
//! (`apps/quickthorn-cli/src/lib.rs`'s `Directive::QueryApi` / `Directive::Command`).
//! No new CLI wiring was needed: these directives already accept any
//! `Query`/`Command` variant, exactly as `apps/quickthorn-cli/tests/queue_observation_scripted.rs`
//! and `apps/quickthorn-cli/tests/pane_rename_captured_product.rs` already use them
//! for other typed queries.
//!
//! This is also the exact recipe task 4.3 should use to drive these from a
//! real CLI process.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn run_raw(root: &Path, script: &str) -> Output {
    let stores = tempfile::tempdir().expect("store dir");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(stores.path().join("session.toml"))
        .arg("--connections-store")
        .arg(stores.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(stores.path().join("settings.toml"))
        .arg("--hotlist-store")
        .arg(stores.path().join("hotlist.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    let mut stdin = child.stdin.take().expect("stdin must be piped");
    let script = script.to_owned();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(script.as_bytes());
    });
    let output = child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion");
    writer.join().expect("stdin writer thread");
    output
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// `query-api {"RecoverySnapshot":{"window":{}}}` answers a bounded window —
/// empty for a workspace with no Unavailable tabs, generation present.
#[test]
fn recovery_snapshot_is_reachable_from_a_real_cli_process() {
    let root = tempfile::tempdir().expect("root");
    let output = run_raw(
        root.path(),
        "query-api {\"RecoverySnapshot\":{\"window\":{}}}\nwait\n",
    );
    assert!(output.status.success(), "{}", stdout_of(&output));
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("\"RecoverySnapshot\":{\"status\":\"window\""),
        "expected a RecoverySnapshot window answer, got:\n{stdout}"
    );
    assert!(stdout.contains("\"tabs\":[]"), "{stdout}");
}

/// `query-api "RestoreSnapshot"` (the bare-string unit-variant form) answers
/// the settled startup outcome — bounded, empty for a workspace that never
/// restored a session.
#[test]
fn restore_snapshot_is_reachable_from_a_real_cli_process() {
    let root = tempfile::tempdir().expect("root");
    let output = run_raw(root.path(), "query-api \"RestoreSnapshot\"\nwait\n");
    assert!(output.status.success(), "{}", stdout_of(&output));
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("\"RestoreSnapshot\":{"),
        "expected a RestoreSnapshot answer, got:\n{stdout}"
    );
    assert!(stdout.contains("\"pending\":0"), "{stdout}");
}

/// `command {"StopRecoveryAttempt":{...}}` reaches the real dispatch path
/// and answers with the attempt's real outcome (here, `unknown_or_stale`,
/// since nothing is retrying) plus the bounded affected-job/tab windows —
/// never a bare success.
#[test]
fn stop_recovery_attempt_is_reachable_from_a_real_cli_process() {
    let root = tempfile::tempdir().expect("root");
    let output = run_raw(
        root.path(),
        "command {\"StopRecoveryAttempt\":{\"path\":\"/remote/sftp/host/22/user/docs\",\"attempt\":1,\"window\":{}}}\nwait\n",
    );
    assert!(output.status.success(), "{}", stdout_of(&output));
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("\"RecoveryStop\":{\"outcome\":\"unknown_or_stale\""),
        "expected a RecoveryStop answer naming the real (absent) outcome, got:\n{stdout}"
    );
    assert!(stdout.contains("\"affected_jobs\":{"), "{stdout}");
    assert!(stdout.contains("\"affected_tabs\":{"), "{stdout}");
}
