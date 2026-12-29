use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use quickthorn_core::Chord;
use quickthorn_platform::editor::{EditorLauncher, FakeEditor};
use ratatui::{backend::TestBackend, Terminal};

use super::*;

fn render_text(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
    frame
        .buffer
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn key(code: KeyCode, modifiers: KeyModifiers, state: KeyEventState) -> KeyEvent {
    KeyEvent {
        code,
        modifiers,
        kind: KeyEventKind::Press,
        state,
    }
}

#[test]
fn shift_f4_name_prompt_defaults_from_setting_toggles_and_launches_editor() {
    let root = tempfile::tempdir().expect("fixture root");
    let mut app = crate::test_support::open_isolated_app_with_settings(
        root.path(),
        "version = 1\n[tools]\neditor = \"stub-ed\"\nopen_created_file_in_editor = true\n",
    );
    let fake = Arc::new(FakeEditor::new());
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_editor_launcher(Arc::clone(&fake) as Arc<dyn EditorLauncher>);
    });

    // Establish non-zero pane geometry before opening a name dialog.
    let _ = render_text(&mut app, 80, 24);

    let outcome = app.handle_chord(Chord::from_str("Shift+F4").expect("Shift+F4"));
    assert_eq!(
        outcome,
        FeedOutcome::NeedsName {
            id: "file.create".to_string()
        }
    );
    assert_eq!(
        app.mode(),
        &UiMode::NamePrompt {
            command_id: "file.create".to_string()
        }
    );

    let opened = render_text(&mut app, 80, 24);
    assert!(opened.contains("New file"), "dialog title: {opened}");
    assert!(
        opened.contains("[x] Open in editor"),
        "pre-filled from tools.open_created_file_in_editor = true: {opened}"
    );

    // Tab flips the toggle off, then back on.
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    let toggled_off = render_text(&mut app, 80, 24);
    assert!(
        toggled_off.contains("[ ] Open in editor"),
        "Tab toggles checkbox off: {toggled_off}"
    );
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    let toggled_on = render_text(&mut app, 80, 24);
    assert!(
        toggled_on.contains("[x] Open in editor"),
        "Tab toggles checkbox back on: {toggled_on}"
    );

    for ch in "draft.txt".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let confirmed = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        confirmed,
        FeedOutcome::Executed {
            id: "file.create".to_string()
        }
    );

    let created = root.path().join("draft.txt");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let _ = app.workspace_snapshot();
        if created.exists() && !fake.launched().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    assert!(created.exists(), "created file must exist on disk");
    let calls = fake.launched();
    assert_eq!(
        calls.len(),
        1,
        "editor should launch once after clean create"
    );
    assert_eq!(calls[0].program, std::path::PathBuf::from("stub-ed"));
    assert!(
        calls[0]
            .args
            .last()
            .and_then(|arg| arg.to_str())
            .is_some_and(|arg| arg.ends_with("draft.txt")),
        "last arg should be draft.txt, got {:?}",
        calls[0].args
    );
}

#[test]
fn tui_settings_toggles_and_persists_open_created_file_in_editor() {
    let root = tempfile::tempdir().expect("fixture root");
    let mut app = crate::test_support::open_isolated_app_with_settings(
        root.path(),
        "version = 1\n[tools]\neditor = \"\"\n",
    );
    let _ = render_text(&mut app, 100, 30);

    app.open_settings().expect("open settings");
    // Sections: Appearance -> Keymap -> Tools.
    app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    // Focus: Search -> Editor -> Open created file in editor.
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));

    let before = render_text(&mut app, 100, 30);
    assert!(
        before.contains("Open created file in editor"),
        "Tools section must display setting: {before}"
    );
    assert!(
        !app.query_settings()
            .expect("settings")
            .tools
            .open_created_file_in_editor
    );

    // Enter toggles and saves the setting through core.
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let after = render_text(&mut app, 100, 30);
    assert!(after.contains("Saved"), "save confirmation: {after}");
    assert!(
        app.query_settings()
            .expect("settings")
            .tools
            .open_created_file_in_editor,
        "setting should persist as true"
    );
}

#[test]
fn tui_chords_transcribe_ctrl_equal_and_numpad_ergonomics() {
    let keymap = quickthorn_core::default_keymap_with_terminal().expect("terminal keymap");
    let cases = [
        (
            key(
                KeyCode::Char('='),
                KeyModifiers::CONTROL,
                KeyEventState::NONE,
            ),
            "Ctrl+Equal",
            "nav.match_other_pane",
        ),
        (
            key(KeyCode::Char('+'), KeyModifiers::ALT, KeyEventState::KEYPAD),
            "Alt+Num +",
            "select.same_extension",
        ),
        (
            key(KeyCode::Char('-'), KeyModifiers::ALT, KeyEventState::KEYPAD),
            "Alt+Num -",
            "select.deselect_same_extension",
        ),
        (
            key(
                KeyCode::Char('/'),
                KeyModifiers::NONE,
                KeyEventState::KEYPAD,
            ),
            "Num /",
            "select.restore_previous",
        ),
    ];

    for (event, expected_chord, expected_cmd) in cases {
        let chord = crate::chord::chord_from_key(event).expect("chord");
        assert_eq!(chord.to_string(), expected_chord);
        assert_eq!(
            keymap.resolver().feed(chord),
            quickthorn_core::Resolution::Command {
                id: expected_cmd.to_string(),
                args: serde_json::Value::Null,
            }
        );
    }
}
