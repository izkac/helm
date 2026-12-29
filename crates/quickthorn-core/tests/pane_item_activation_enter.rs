//! Pane Enter and Ctrl+PgDn: shared activation vs navigation-only.
#![allow(clippy::expect_used, clippy::panic)]

use std::str::FromStr;

use quickthorn_core::{default_keymap, Chord, Resolution};

fn resolve(chord_text: &str) -> Resolution {
    let keymap = default_keymap().expect("shipped default.toml must load");
    let chord = Chord::from_str(chord_text).expect("test chord text must parse");
    keymap.resolver().feed(chord)
}

fn command(resolution: &Resolution) -> (&str, &serde_json::Value) {
    match resolution {
        Resolution::Command { id, args } => (id.as_str(), args),
        other => panic!("expected a bound command, got {other:?}"),
    }
}

/// Default pane Enter must dispatch `file.activate` with no fixed args
/// (omitted = current row). Ctrl+PgDn must remain the navigation-only
/// `nav.enter` chord. The two chords are required to resolve to *different*
/// ids so a test that only checked "some enter command ran" cannot pass.
#[test]
fn pane_enter_activates_current_row_while_ctrl_pgdn_stays_navigation_only() {
    let enter = resolve("Enter");
    let ctrl_pgdn = resolve("Ctrl+PgDn");
    let (enter_id, enter_args) = command(&enter);
    let (ctrl_id, _) = command(&ctrl_pgdn);

    assert_eq!(enter_id, "file.activate");
    assert!(
        enter_args.is_null(),
        "keyboard Enter must omit identity args so core uses the current row, got {enter_args}"
    );
    assert_eq!(ctrl_id, "nav.enter");
    assert_ne!(
        enter_id, ctrl_id,
        "Enter and Ctrl+PgDn must not share a command id"
    );
}
