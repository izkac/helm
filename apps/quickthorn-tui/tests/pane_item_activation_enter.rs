//! TUI ordinary-pane Enter follows the composed core keymap.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::str::FromStr;

use quickthorn_core::Chord;
use tempfile::TempDir;

use crate::support;

fn workspace_fixture() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("alpha.txt"), b"a").expect("write");
    dir
}

fn resolved_command_id(state: &quickthorn_tui::ShellState, chord_text: &str) -> String {
    let chord = Chord::from_str(chord_text).expect("chord must parse");
    state.with_workspace(|_, _, keymap| match keymap.resolver().feed(chord) {
        quickthorn_core::Resolution::Command { id, .. } => id,
        other => panic!("expected a bound command for {chord_text}, got {other:?}"),
    })
}

#[test]
fn ordinary_pane_enter_resolves_to_file_activate_not_nav_enter() {
    let fixture = workspace_fixture();
    let state = support::open_isolated(fixture.path());
    let enter = resolved_command_id(&state, "Enter");
    let ctrl_pgdn = resolved_command_id(&state, "Ctrl+PgDn");
    assert_eq!(enter, "file.activate");
    assert_eq!(ctrl_pgdn, "nav.enter");
    assert_ne!(enter, ctrl_pgdn);
}

#[test]
fn f3_and_f4_remain_view_and_edit() {
    let fixture = workspace_fixture();
    let state = support::open_isolated(fixture.path());
    assert_eq!(resolved_command_id(&state, "F3"), "view.open");
    assert_eq!(resolved_command_id(&state, "F4"), "file.edit");
}
