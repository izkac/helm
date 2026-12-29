//! phase-7 group-7 review, finding I-1 (the "reuse, don't invent a second
//! mechanism" half): `ShellState::open` must compose its keymap from the
//! SAME settings store it resolves via `QUICKTHORN_SETTINGS_FILE` for
//! `[safety]`/`[panel]`, not let the keymap composer resolve its own,
//! independent copy of the platform default `settings.toml` regardless of
//! that override.
//!
//! Discriminating fixture: `[keymap] preset = "vanilla-tc"` rebinds `Ctrl+F`
//! away from Quickthorn's own shipped meaning (`keymap/presets.rs`,
//! `vanilla_tc_restores_ctrl_f_to_its_tc_meaning`). If the TUI's keymap
//! composition were still reading the ambient platform-default file instead
//! of the `QUICKTHORN_SETTINGS_FILE` override this test sets, `Ctrl+F` would keep
//! resolving to Quickthorn's own meaning — a fixture that only checked "some
//! overlay applied" could not tell "read our override" from "read some
//! other file that happens to also set no preset".

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::str::FromStr;

use quickthorn_core::Chord;
use quickthorn_tui::ShellState;
use tempfile::TempDir;

use crate::support;

fn workspace_fixture() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"a").expect("write");
    dir
}

/// Pins the queue directory too, not just the settings file. Leaving
/// `QUICKTHORN_QUEUE_DIR` alone meant every run of this file wrote a probe into the
/// developer's real `~/.local/share/quickthorn/queue` and replayed their journal.
fn open_with_settings(root: &Path, settings: &Path) -> support::IsolatedShell {
    support::open_isolated_with(root, None, Some(settings))
}

fn resolved_command_id(state: &ShellState, chord_text: &str) -> String {
    let chord = Chord::from_str(chord_text).expect("chord must parse");
    state.with_workspace(|_, _, keymap| match keymap.resolver().feed(chord) {
        quickthorn_core::Resolution::Command { id, .. } => id,
        other => panic!("expected a bound command for {chord_text}, got {other:?}"),
    })
}

#[test]
fn vanilla_tc_preset_from_the_env_overridden_settings_file_changes_the_composed_keymap() {
    let fixture = workspace_fixture();
    let settings_dir = tempfile::tempdir().expect("settings dir");
    let settings_path = settings_dir.path().join("settings.toml");
    std::fs::write(
        &settings_path,
        "version = 1\n[keymap]\npreset = \"vanilla-tc\"\n",
    )
    .expect("write settings.toml");

    // Quickthorn's own shipped meaning, read straight off the shipped default map
    // (never hardcoded, never through a second `ShellState::open` that
    // would itself depend on the real machine's `settings.toml`).
    let quickthorn_default_meaning = {
        let chord = Chord::from_str("Ctrl+F").expect("chord must parse");
        let default = quickthorn_core::default_keymap().expect("shipped default must load");
        match default.resolver().feed(chord) {
            quickthorn_core::Resolution::Command { id, .. } => id,
            other => panic!("expected Ctrl+F bound in the shipped default, got {other:?}"),
        }
    };

    let state = open_with_settings(fixture.path(), &settings_path);
    let tc_meaning = resolved_command_id(&state, "Ctrl+F");

    assert_ne!(
        tc_meaning, quickthorn_default_meaning,
        "Ctrl+F under the QUICKTHORN_SETTINGS_FILE-selected vanilla-tc preset must differ \
         from Quickthorn's own default meaning — otherwise the override was never read"
    );
}
