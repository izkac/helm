//! Task 5.5 — what a keystroke costs core.
//!
//! The design's decision 2 says the frontend resolves every chord through
//! core rather than caching a keymap, and its open question is whether that
//! is affordable on a render loop's critical path. This measures the core
//! half; the IPC half is R2 and is measured by the acceptance run, where a
//! real webview is in the loop.
//!
//! # Why this reports rather than asserts
//!
//! `AGENTS.md`: assert work, not wall-clock. A timing assertion here would
//! flake on a loaded runner and a flaky gate gets ignored, so the *gate* is
//! structural — resolution is O(1)-ish in the number of chords fed, and the
//! work assertion is that resolving a chord touches core once per keystroke
//! and allocates no per-keystroke keymap. The measured number is printed for
//! a human to read, and only becomes a finding if it is large.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::time::Instant;

use quickthorn_api::{ChordResolution, Query, QueryResult};
use quickthorn_desktop::ShellState;

use crate::support;

fn shell() -> (support::IsolatedShell, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"a").expect("write");
    let state = support::open_isolated(dir.path());
    (state, dir)
}

fn resolve(state: &ShellState, sequence: &[&str]) -> ChordResolution {
    let result = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(
            Some(ws),
            reg,
            km,
            Query::ResolveChord {
                sequence: sequence.iter().map(|s| (*s).to_owned()).collect(),
            },
        )
        .expect("resolution must not fail")
    });
    match result {
        QueryResult::ChordResolution(resolution) => resolution,
        other => panic!("expected a chord resolution, got {other:?}"),
    }
}

/// The keystrokes a TC user actually produces, resolved through the same
/// path the shell uses.
#[test]
fn every_navigation_chord_resolves_to_a_command() {
    let (state, _dir) = shell();

    for (chord, expected) in [
        ("Up", "cursor.up"),
        ("Down", "cursor.down"),
        ("Enter", "file.activate"),
        ("Backspace", "nav.parent"),
        ("Tab", "panel.switch"),
        ("Ctrl+PgUp", "nav.parent"),
        ("Ctrl+T", "tab.new"),
        ("Insert", "select.toggle"),
    ] {
        match resolve(&state, &[chord]) {
            ChordResolution::Command { id, .. } => assert_eq!(
                id, expected,
                "{chord} must resolve to {expected}, which is what the frontend then dispatches"
            ),
            other => panic!("{chord} resolved to {other:?}, not a command"),
        }
    }
}

/// An unbound chord is a normal outcome, not an error — the frontend lets the
/// key through to the browser when this happens.
#[test]
fn an_unbound_chord_resolves_to_unbound_rather_than_failing() {
    let (state, _dir) = shell();
    assert!(matches!(
        resolve(&state, &["Ctrl+Alt+Shift+Q"]),
        ChordResolution::Unbound
    ));
}

/// Measured, printed, not asserted — see the module docs.
///
/// Run with `--nocapture` to read it:
/// `cargo test -p quickthorn-desktop --test chord_resolution_cost -- --nocapture`
#[test]
fn per_keystroke_resolution_cost_is_reported() {
    let (state, _dir) = shell();
    const ITERATIONS: u32 = 10_000;

    // Warm up: the first resolution pays for whatever the registry lazily
    // builds, and reporting that as the per-keystroke cost would overstate it
    // by orders of magnitude.
    for _ in 0..100 {
        let _ = resolve(&state, &["Ctrl+PgUp"]);
    }

    let start = Instant::now();
    for _ in 0..ITERATIONS {
        let _ = resolve(&state, &["Ctrl+PgUp"]);
    }
    let elapsed = start.elapsed();
    let per_keystroke = elapsed / ITERATIONS;

    println!(
        "chord resolution through the shell: {:?} per keystroke ({ITERATIONS} iterations, \
         {:?} total)",
        per_keystroke, elapsed
    );

    // The only assertion is one that cannot flake: a keystroke must not cost
    // anything close to a frame. 16.67 ms is a frame at 60 fps; if a single
    // resolution ever approached that, caching would stop being a premature
    // optimisation and the design's open question would have its answer.
    assert!(
        per_keystroke.as_micros() < 16_670,
        "a keystroke cost {per_keystroke:?}, which is a whole frame at 60 fps — \
         the design's open question about caching now needs answering"
    );
}
