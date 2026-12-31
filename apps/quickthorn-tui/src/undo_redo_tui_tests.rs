//! TUI Redo and undo/redo step counts: the redo chords reach core's
//! `file.redo`, the queue strip shows the undo step count and the next redo
//! action from `Query::Undo`, and a refused redo uses the typed wording.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
// Some helpers serve only the tests that macOS leaves out.
#![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]

use std::str::FromStr;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{ApiErrorKind, JobInfo, Query, QueryResult, UndoInfo, UndoState};
use quickthorn_core::{Chord, Resolution};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

use super::{handle_query, App, FeedOutcome};
use crate::queue::{with_redo_status, with_undo_status, QueueKind, QueueSummary};

const UNDO_KEY: &str = "Ctrl+Z";
const REDO_KEY: &str = "Ctrl+Y";

// ---- chords ---------------------------------------------------------------

fn resolve_key(code: KeyCode, modifiers: KeyModifiers) -> Resolution {
    let chord = crate::chord::chord_from_key(KeyEvent::new(code, modifiers))
        .expect("redo key must translate to a core chord");
    let keymap = quickthorn_core::default_keymap_with_terminal().expect("terminal keymap loads");
    keymap.resolver().feed(chord)
}

#[test]
fn redo_chords_ctrl_y_and_ctrl_shift_z_resolve_to_core_file_redo() {
    let redo = Resolution::Command {
        id: "file.redo".into(),
        args: serde_json::Value::Null,
    };
    let ctrl = KeyModifiers::CONTROL;
    let ctrl_shift = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
    // Ctrl+Y as every terminal reports it.
    assert_eq!(resolve_key(KeyCode::Char('y'), ctrl), redo);
    // Ctrl+Shift+Z as the Windows console reports it (shifted character)…
    assert_eq!(resolve_key(KeyCode::Char('Z'), ctrl_shift), redo);
    // …and as an enhanced-keyboard terminal reports it (base character).
    assert_eq!(resolve_key(KeyCode::Char('z'), ctrl_shift), redo);
}

// ---- queue strip formatting -----------------------------------------------

fn idle_strip() -> QueueSummary {
    QueueSummary {
        kind: QueueKind::Idle,
        text: "[IDLE] Queue is clear".into(),
    }
}

/// A stack fixture: `undo_depth` ready "rename" steps (none means an empty
/// undo stack) and one "mkdir" step on the redo stack in `redo_state`.
fn stacks(undo_depth: u32, redo_state: UndoState, redo_reason: Option<&str>) -> UndoInfo {
    let undo_ready = undo_depth > 0;
    let redo_held = redo_state != UndoState::Empty;
    UndoInfo {
        state: if undo_ready {
            UndoState::Ready
        } else {
            UndoState::Empty
        },
        operation_label: undo_ready.then(|| "rename".into()),
        disabled_reason: (!undo_ready).then(|| "Nothing to undo".into()),
        undo_depth,
        redo_state,
        redo_operation_label: redo_held.then(|| "mkdir".into()),
        redo_disabled_reason: redo_reason.map(str::to_owned),
        redo_depth: u32::from(redo_held),
        ..UndoInfo::default()
    }
}

fn status_line(info: &UndoInfo, redo_key: Option<&str>, width: usize) -> String {
    let undo = with_undo_status(idle_strip(), info, Some(UNDO_KEY));
    with_redo_status(undo, info, redo_key, width).text
}

fn steps(count: usize) -> String {
    if count == 1 {
        "1 step".to_string()
    } else {
        format!("{count} steps")
    }
}

#[test]
fn redo_status_ready_shows_undo_step_count_and_redo_action_with_binding() {
    let info = stacks(3, UndoState::Ready, None);
    let line = status_line(&info, Some(REDO_KEY), usize::MAX);
    let expected = format!(
        "Undo rename ({UNDO_KEY}) · {} · Redo mkdir ({REDO_KEY})",
        steps(info.undo_depth as usize)
    );
    assert!(line.contains(&expected), "{line}");

    let single = stacks(1, UndoState::Ready, None);
    let line = status_line(&single, Some(REDO_KEY), usize::MAX);
    assert!(line.contains("· 1 step ·"), "{line}");
    assert!(!line.contains("1 steps"), "{line}");

    let unbound = status_line(&info, None, usize::MAX);
    assert!(unbound.contains("· Redo mkdir (Commands)"), "{unbound}");
}

#[test]
fn redo_status_unavailable_reason_shows_only_when_nothing_is_ready_to_undo() {
    let reason = "Permanent delete cannot be redone";
    let behind_undo = stacks(2, UndoState::Unavailable, Some(reason));
    let line = status_line(&behind_undo, Some(REDO_KEY), usize::MAX);
    assert!(line.contains(&steps(2)), "{line}");
    assert!(!line.contains("Redo"), "ready undo wins: {line}");

    let alone = stacks(0, UndoState::Unavailable, Some(reason));
    let line = status_line(&alone, Some(REDO_KEY), usize::MAX);
    assert!(
        line.contains(&format!("· Redo unavailable for mkdir: {reason}")),
        "{line}"
    );
}

#[test]
fn redo_status_empty_stacks_add_nothing_to_the_undo_line() {
    let info = stacks(0, UndoState::Empty, None);
    let undo_only = with_undo_status(idle_strip(), &info, Some(UNDO_KEY)).text;
    assert_eq!(status_line(&info, Some(REDO_KEY), usize::MAX), undo_only);
}

#[test]
fn redo_status_tight_width_drops_the_step_count_before_the_actions() {
    let info = stacks(3, UndoState::Ready, None);
    let full = status_line(&info, Some(REDO_KEY), usize::MAX);
    let count = format!(" · {}", steps(info.undo_depth as usize));
    let full_width = full.chars().count();

    assert_eq!(status_line(&info, Some(REDO_KEY), full_width), full);
    let tight = status_line(&info, Some(REDO_KEY), full_width - 1);
    assert_eq!(tight, full.replacen(&count, "", 1));
    assert!(
        tight.contains(&format!("Redo mkdir ({REDO_KEY})")),
        "{tight}"
    );
}

// ---- app end to end -------------------------------------------------------

fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::yield_now();
    }
}

fn jobs(app: &App) -> Vec<JobInfo> {
    match app
        .shell
        .with_workspace(|ws, reg, km| handle_query(Some(ws), reg, km, Query::Jobs))
        .expect("Jobs query")
    {
        QueryResult::Jobs(jobs) => jobs,
        other => panic!("expected Jobs, got {other:?}"),
    }
}

/// Wait until exactly `count` jobs exist and all completed.
fn settled_jobs(app: &App, count: usize) -> Vec<JobInfo> {
    let jobs = wait_for("settled jobs", || {
        let jobs = jobs(app);
        (jobs.len() == count && jobs.iter().all(|job| job.state.is_terminal())).then_some(jobs)
    });
    for job in &jobs {
        assert_eq!(job.state, quickthorn_api::JobState::Completed, "{job:?}");
    }
    jobs
}

fn wait_undo(app: &App, what: &str, accept: impl Fn(&UndoInfo) -> bool) -> UndoInfo {
    wait_for(what, || {
        let info = app.query_undo().expect("Undo query");
        accept(&info).then_some(info)
    })
}

/// The live bindings of `id` in the core command registry.
fn live_bindings(app: &App, id: &str) -> Vec<String> {
    app.query_commands(&Query::Commands { query: None })
        .expect("live catalog")
        .into_iter()
        .find(|command| command.id == id)
        .unwrap_or_else(|| panic!("catalog is missing {id}"))
        .bindings
}

/// The binding the status hint names: the shortest live one, so the hint
/// stays short and names Ctrl+Y over a Ctrl+Shift+Z that legacy terminals
/// cannot tell apart from Ctrl+Z.
fn hint_binding(app: &App, id: &str) -> String {
    live_bindings(app, id)
        .into_iter()
        .min_by_key(String::len)
        .unwrap_or_else(|| panic!("{id} has no live binding"))
}

fn screen(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    app.render(&mut terminal).expect("draw");
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> FeedOutcome {
    app.handle_key(KeyEvent::new(code, modifiers))
}

fn executed(id: &str) -> FeedOutcome {
    FeedOutcome::Executed { id: id.to_string() }
}

/// Make each folder in `names` as its own job, then undo the last one with
/// Ctrl+Z. Returns how many jobs ran.
fn mkdirs_then_undo_last(app: &mut App, names: &[&str]) -> usize {
    for (done, name) in names.iter().enumerate() {
        app.execute_command("file.mkdir", serde_json::json!({ "name": name }))
            .expect("submit mkdir");
        settled_jobs(app, done + 1);
    }
    wait_undo(app, "every mkdir on the undo stack", |info| {
        info.state == UndoState::Ready && info.undo_depth as usize == names.len()
    });
    assert_eq!(
        press(app, KeyCode::Char('z'), KeyModifiers::CONTROL),
        executed("file.undo")
    );
    settled_jobs(app, names.len() + 1);
    names.len() + 1
}

// Local undo needs Linux or Windows NTFS identity (see the Ctrl+Z tests).
#[cfg(any(target_os = "linux", windows))]
#[test]
fn redo_ctrl_y_reapplies_the_undone_mkdir_and_updates_the_step_counts() {
    let workspace = tempfile::tempdir().expect("workspace");
    let mut app = crate::test_support::open_isolated_app(workspace.path());
    let names = ["first", "second"];
    let undo_key = hint_binding(&app, "file.undo");
    let redo_key = hint_binding(&app, "file.redo");
    assert!(
        live_bindings(&app, "file.redo").len() > 1,
        "fixture: two redo keys"
    );

    let ran = mkdirs_then_undo_last(&mut app, &names);
    let undone = workspace.path().join(names[1]);
    assert!(!undone.exists(), "Ctrl+Z removed the newest folder");
    let info = wait_undo(&app, "redo ready", |info| {
        info.redo_state == UndoState::Ready
    });
    let line = screen(&mut app, 160, 24);
    let expected = format!(
        "Undo mkdir ({undo_key}) · {} · Redo mkdir ({redo_key})",
        steps(info.undo_depth as usize)
    );
    assert!(line.contains(&expected), "{expected} in:\n{line}");

    assert_eq!(
        press(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL),
        executed("file.redo")
    );
    let after = settled_jobs(&app, ran + 1);
    assert_eq!(after.iter().filter(|job| job.verb == "redo").count(), 1);
    assert!(undone.is_dir(), "redo made the folder again");
    let info = wait_undo(&app, "redo spent", |info| {
        info.redo_state == UndoState::Empty && info.undo_depth as usize == names.len()
    });
    let line = screen(&mut app, 160, 24);
    let expected = format!("Undo mkdir ({undo_key}) · {}", steps(names.len()));
    assert!(line.contains(&expected), "{expected} in:\n{line}");
    assert!(!line.contains("· Redo"), "nothing left to redo:\n{line}");
    assert_eq!(info.redo_depth, 0);
}

#[test]
fn redo_with_nothing_to_redo_shows_the_typed_message_and_submits_nothing() {
    let workspace = tempfile::tempdir().expect("workspace");
    let mut app = crate::test_support::open_isolated_app(workspace.path());

    let outcome = press(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL);
    let refusal = app
        .execute_command("file.redo", serde_json::Value::Null)
        .expect_err("empty redo is refused by core");
    assert_eq!(refusal.kind, ApiErrorKind::RedoEmpty);
    assert_eq!(
        outcome,
        FeedOutcome::Failed {
            message: format!("Redo unavailable: {}", refusal.reason)
        }
    );
    assert!(jobs(&app).is_empty(), "a refused redo submits nothing");
    let text = screen(&mut app, 160, 24);
    assert!(text.contains("Error: Redo unavailable"), "{text}");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn redo_ctrl_shift_z_key_event_reapplies_the_undone_mkdir() {
    let workspace = tempfile::tempdir().expect("workspace");
    let mut app = crate::test_support::open_isolated_app(workspace.path());
    let ran = mkdirs_then_undo_last(&mut app, &["only"]);
    let undone = workspace.path().join("only");
    assert!(!undone.exists());
    wait_undo(&app, "redo ready", |info| {
        info.redo_state == UndoState::Ready
    });

    let shift_z = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
    assert_eq!(
        press(&mut app, KeyCode::Char('Z'), shift_z),
        executed("file.redo")
    );
    settled_jobs(&app, ran + 1);
    assert!(undone.is_dir(), "Ctrl+Shift+Z redid the mkdir");
}

#[test]
fn redo_is_listed_in_the_command_palette_with_its_live_binding() {
    let workspace = tempfile::tempdir().expect("workspace");
    let mut app = crate::test_support::open_isolated_app(workspace.path());
    let redo_keys = live_bindings(&app, "file.redo");
    let palette = live_bindings(&app, "palette.open");
    let single = palette
        .iter()
        .find(|binding| !binding.contains(','))
        .expect("palette.open has a one-chord binding");
    app.handle_chord(Chord::from_str(single).expect("palette chord"));
    assert!(format!("{:?}", app.mode()).contains("Palette"));
    for ch in "file.redo".chars() {
        press(&mut app, KeyCode::Char(ch), KeyModifiers::NONE);
    }
    let text = screen(&mut app, 100, 24);
    let row = text
        .lines()
        .find(|line| {
            line.trim()
                .trim_start_matches('>')
                .trim()
                .starts_with("file.redo")
        })
        .unwrap_or_else(|| panic!("palette has no file.redo row:\n{text}"));
    assert!(
        redo_keys.iter().any(|key| row.contains(key.as_str())),
        "{redo_keys:?} in {row}"
    );
}
