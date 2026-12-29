//! Integration tests for `quickthorn-cli keymap resolve` (Task 8.4): resolving a
//! chord against the shipped default keymap prints the resolved command id
//! exactly, and an unbound chord reports so without failing.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::process::{Command, Output};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn run(args: &[&str]) -> Output {
    quickthorn_cli()
        .args(args)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion")
}

/// quickthorn-cli-ls-workspace-session spec, "Chord resolves to its command"
/// scenario — asserted on the EXACT printed id, not merely that it appears
/// as a substring somewhere in the output.
#[test]
fn ctrl_pgup_resolves_exactly_to_nav_parent() {
    let output = run(&["keymap", "resolve", "Ctrl+PgUp"]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim_end(), "nav.parent");
}

/// Bare `PgUp` (no `Ctrl`) is a DIFFERENT chord from `Ctrl+PgUp` and must
/// resolve to a different command — the CLI-level guard that chord
/// modifiers are not ignored.
#[test]
fn bare_pgup_resolves_to_cursor_page_up_not_nav_parent() {
    let output = run(&["keymap", "resolve", "PgUp"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim_end(), "cursor.page_up");
}

/// quickthorn-cli-ls-workspace-session spec, "Unbound chord reports no binding"
/// scenario: a syntactically valid but unbound chord reports so and exits 0
/// — not an error.
#[test]
fn unbound_chord_reports_no_binding_and_exits_zero() {
    let output = run(&["keymap", "resolve", "Ctrl+Alt+Shift+F12"]);
    assert!(
        output.status.success(),
        "an unbound chord must exit 0, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim_end(), "no binding");
}

/// A SYNTACTICALLY invalid chord (not merely unbound) is a genuinely
/// different failure mode and must be rejected, distinguishing "no such
/// binding" from "not even a well-formed chord".
#[test]
fn syntactically_invalid_chord_exits_non_zero() {
    let output = run(&["keymap", "resolve", "Ctrl+NotAKey"]);
    assert!(
        !output.status.success(),
        "a malformed chord string must not be treated as merely unbound"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("NotAKey"),
        "the error must name the offending chord text, got:\n{stderr}"
    );
}
