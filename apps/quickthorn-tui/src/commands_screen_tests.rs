//! Commands is the existing palette: live bindings, focus, empty and error
//! states, and the shared execute path.

use std::collections::HashSet;
use std::str::FromStr;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::Query;
use quickthorn_core::Chord;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

use super::App;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn render_screen(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
    let buffer = &frame.buffer;
    let mut screen = String::new();
    for y in 0..buffer.area.height {
        if y > 0 {
            screen.push('\n');
        }
        for x in 0..buffer.area.width {
            screen.push_str(buffer[(x, y)].symbol());
        }
    }
    screen
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("alpha.txt"), b"alpha").expect("alpha");
    std::fs::write(dir.path().join("beta.txt"), b"beta").expect("beta");
    dir
}

fn catalog(app: &App) -> Vec<quickthorn_api::CommandInfo> {
    app.query_commands(&Query::Commands { query: None })
        .expect("live catalog")
}

fn command<'a>(
    commands: &'a [quickthorn_api::CommandInfo],
    id: &str,
) -> &'a quickthorn_api::CommandInfo {
    commands
        .iter()
        .find(|command| command.id == id)
        .unwrap_or_else(|| panic!("catalog is missing {id}"))
}

fn open_commands(app: &mut App) {
    let commands = catalog(app);
    let open = command(&commands, "palette.open");
    let binding = open
        .bindings
        .iter()
        .find(|binding| !binding.contains(','))
        .or_else(|| open.bindings.first())
        .unwrap_or_else(|| panic!("palette.open has no live binding: {open:?}"));
    let chord = Chord::from_str(binding)
        .unwrap_or_else(|_| panic!("live palette.open binding {binding} did not parse"));
    app.handle_chord(chord);
    assert!(
        format!("{:?}", app.mode()).contains("Palette"),
        "the live binding {binding} must open Commands, mode {:?}",
        app.mode()
    );
}

fn has_token(screen: &str, token: &str) -> bool {
    screen
        .lines()
        .any(|line| line.split_whitespace().any(|word| word == token))
}

fn selected_id(screen: &str) -> Option<String> {
    screen.lines().find_map(|line| {
        let rest = line.trim().strip_prefix('>')?;
        rest.split_whitespace().next().map(str::to_string)
    })
}

fn command_line(screen: &str, id: &str) -> String {
    screen
        .lines()
        .find(|line| {
            let rest = line.trim().trim_start_matches('>').trim();
            rest.split_whitespace().next() == Some(id)
        })
        .unwrap_or("")
        .to_string()
}

fn type_query(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
}

fn clear_query(app: &mut App) {
    let len = app
        .palette
        .as_ref()
        .map(|palette| palette.filter().chars().count())
        .unwrap_or(0);
    for _ in 0..len {
        app.handle_key(key(KeyCode::Backspace));
    }
}

fn free_chord(commands: &[quickthorn_api::CommandInfo], sort_before: Option<&str>) -> String {
    let used: HashSet<&str> = commands
        .iter()
        .flat_map(|command| command.bindings.iter().map(String::as_str))
        .collect();
    for name in ["F10", "F11", "Alt+0", "Alt+1"] {
        if used.contains(name) {
            continue;
        }
        if sort_before.is_some_and(|first| name >= first) {
            continue;
        }
        let parsed = Chord::from_str(name).expect(name);
        if parsed.to_string() == name {
            return parsed.to_string();
        }
    }
    panic!("no unused parser chord sorts before {sort_before:?}");
}

#[test]
fn commands_7_4_focus_empty_error_and_live_bindings() {
    let root = fixture();
    let mut app = crate::test_support::open_isolated_app(root.path());
    let commands = catalog(&app);
    let copy = command(&commands, "file.copy");
    let copy_binding = copy.bindings.first().expect("file.copy binding").clone();
    let clipboard = command(&commands, "file.clipboard_copy");
    assert!(
        !clipboard.bindings.is_empty(),
        "the unsupported command must still have a live chord"
    );
    let clipboard_binding = clipboard
        .bindings
        .first()
        .expect("clipboard binding")
        .clone();
    let unbound = commands
        .iter()
        .find(|command| command.id == "compare.files" && command.bindings.is_empty())
        .expect("a command with no chord that this terminal can still run");

    open_commands(&mut app);
    let opened = render_screen(&mut app, 80, 24);
    assert!(has_token(&opened, "Commands"), "{opened}");
    assert!(opened.contains("Search:"), "{opened}");
    assert!(!opened.contains("alpha.txt"), "{opened}");
    let focused = selected_id(&opened).expect("focused command");
    assert!(
        commands.iter().any(|command| command.id == focused),
        "focus must be a catalog id, got {focused} in:\n{opened}"
    );

    type_query(&mut app, "file.copy");
    let found = render_screen(&mut app, 80, 24);
    assert!(found.contains("Search: file.copy"), "{found}");
    assert_eq!(selected_id(&found).as_deref(), Some("file.copy"));
    assert!(
        command_line(&found, "file.copy").contains(&copy_binding),
        "live binding {copy_binding} in:\n{found}"
    );
    app.handle_resize(40, 12);
    let narrow = render_screen(&mut app, 40, 12);
    assert!(narrow.contains("Search: file.copy"), "{narrow}");
    assert_eq!(selected_id(&narrow).as_deref(), Some("file.copy"));

    clear_query(&mut app);
    type_query(&mut app, "qqqq");
    let empty = render_screen(&mut app, 80, 24);
    assert!(empty.contains("No matching commands"), "{empty}");
    assert!(!empty.contains("Error"), "{empty}");

    clear_query(&mut app);
    type_query(&mut app, &unbound.id);
    let unassigned = render_screen(&mut app, 80, 24);
    assert_eq!(
        selected_id(&unassigned).as_deref(),
        Some(unbound.id.as_str())
    );
    assert!(
        command_line(&unassigned, &unbound.id).contains("No shortcut"),
        "{unassigned}"
    );
    assert!(
        !command_line(&unassigned, &unbound.id).contains("unsupported"),
        "a command with no chord is still a command:\n{unassigned}"
    );

    clear_query(&mut app);
    type_query(&mut app, &clipboard.id);
    let refused = render_screen(&mut app, 80, 24);
    assert_eq!(
        selected_id(&refused).as_deref(),
        Some(clipboard.id.as_str())
    );
    assert!(
        command_line(&refused, &clipboard.id).contains(&clipboard_binding),
        "{refused}"
    );
    assert!(
        command_line(&refused, &clipboard.id).contains("unsupported"),
        "{refused}"
    );
    assert!(
        command_line(&refused, &clipboard.id).contains("desktop frontend"),
        "{refused}"
    );
    let workspace = app.workspace_snapshot().expect("workspace");
    app.handle_key(key(KeyCode::Enter));
    let error = render_screen(&mut app, 80, 24);
    assert_eq!(app.workspace_snapshot().expect("workspace"), workspace);
    assert!(
        format!("{:?}", app.mode()).contains("Palette"),
        "{:?}",
        app.mode()
    );
    assert!(error.contains("Error"), "{error}");
    assert!(has_token(&error, &clipboard.id), "{error}");
    assert!(!error.contains("No matching commands"), "{error}");
}

#[test]
fn commands_7_4_executes_through_the_shared_path() {
    let root = fixture();
    let mut app = crate::test_support::open_isolated_app(root.path());
    let before = app.workspace_snapshot().expect("workspace");
    open_commands(&mut app);
    let opened = render_screen(&mut app, 80, 24);
    assert!(has_token(&opened, "Commands"), "{opened}");
    type_query(&mut app, "panel.switch");
    let switch_binding = command(&catalog(&app), "panel.switch")
        .bindings
        .first()
        .expect("panel.switch binding")
        .clone();
    let listed = render_screen(&mut app, 80, 24);
    assert_eq!(selected_id(&listed).as_deref(), Some("panel.switch"));
    assert!(
        command_line(&listed, "panel.switch").contains(&switch_binding),
        "{listed}"
    );
    app.handle_key(key(KeyCode::Enter));
    let after = app.workspace_snapshot().expect("workspace");
    assert_ne!(after.active_side, before.active_side);
    assert!(
        format!("{:?}", app.mode()).contains("Normal"),
        "{:?}",
        app.mode()
    );

    let commands = catalog(&app);
    let copy = command(&commands, "file.copy");
    let first = copy.bindings.first().map(String::as_str);
    let chord = free_chord(&commands, first);
    app.shell
        .dispatch_command(quickthorn_api::Command::RebindKey {
            args: None,
            chord: chord.clone(),
            command: copy.id.clone(),
        })
        .unwrap_or_else(|err| panic!("rebind: {err:?}"));
    open_commands(&mut app);
    type_query(&mut app, "file.copy");
    let rebound = render_screen(&mut app, 80, 24);
    assert!(rebound.contains("Search: file.copy"), "{rebound}");
    assert_eq!(selected_id(&rebound).as_deref(), Some("file.copy"));
    assert!(
        command_line(&rebound, "file.copy").contains(&chord),
        "Commands must show the saved binding {chord}:\n{rebound}"
    );
    app.handle_key(key(KeyCode::Esc));
    assert!(format!("{:?}", app.mode()).contains("Normal"));
    let hints = app.browse_shortcut_hints(200);
    assert!(
        hints.contains(&format!("{chord} Copy")),
        "shortcut hints must teach the saved binding, got {hints}"
    );
}
