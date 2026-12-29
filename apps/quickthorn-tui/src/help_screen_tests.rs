//! Keyboard Help reads the live command catalog. Keymap can change one binding
//! and return without losing the place the reader left.

use std::collections::HashSet;
use std::str::FromStr;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::Query;
use quickthorn_core::Chord;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

use super::{App, FeedOutcome};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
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

fn open_help(app: &mut App) {
    let commands = catalog(app);
    let help = command(&commands, "ui.help_open");
    let binding = help
        .bindings
        .iter()
        .find(|binding| !binding.contains(','))
        .or_else(|| help.bindings.first())
        .unwrap_or_else(|| panic!("ui.help_open has no live binding: {help:?}"));
    let chord = Chord::from_str(binding)
        .unwrap_or_else(|_| panic!("live ui.help_open binding {binding} did not parse"));
    app.handle_chord(chord);
    assert!(
        format!("{:?}", app.mode()).contains("Help"),
        "the live binding {binding} must open Help, mode {:?}",
        app.mode()
    );
}

fn press_right_until(app: &mut App, label: &str) -> String {
    for _ in 0..16 {
        let screen = render_screen(app, 80, 24);
        if screen.contains(label) {
            return screen;
        }
        app.handle_key(key(KeyCode::Right));
    }
    panic!(
        "view {label} never appeared:\n{}",
        render_screen(app, 80, 24)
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

fn labeled_line(screen: &str, label: &str) -> String {
    screen
        .lines()
        .find(|line| line.split_whitespace().any(|word| word == label))
        .unwrap_or("")
        .to_string()
}

fn hint_ids() -> &'static [&'static str] {
    &[
        "ui.pane_details_open",
        "panel.switch",
        "view.open",
        "file.edit",
        "file.copy",
        "file.move",
        "file.mkdir",
        "file.trash",
        "queue.panel_open",
        "ui.quick_filter_open",
        "palette.open",
    ]
}

fn hint_label(id: &str) -> &'static str {
    match id {
        "ui.pane_details_open" => "Details",
        "panel.switch" => "Switch",
        "view.open" => "View",
        "file.edit" => "Edit",
        "file.copy" => "Copy",
        "file.move" => "Move",
        "file.mkdir" => "Mkdir",
        "file.trash" => "Trash",
        "queue.panel_open" => "Jobs",
        "ui.quick_filter_open" => "Filter",
        "palette.open" => "Commands",
        _ => "",
    }
}

fn free_chord(
    commands: &[quickthorn_api::CommandInfo],
    sort_before: Option<&str>,
) -> (String, KeyEvent) {
    let used: HashSet<&str> = commands
        .iter()
        .flat_map(|command| command.bindings.iter().map(String::as_str))
        .collect();
    let candidates = [
        ("F10", key(KeyCode::F(10))),
        ("F11", key(KeyCode::F(11))),
        (
            "Alt+0",
            KeyEvent::new(KeyCode::Char('0'), KeyModifiers::ALT),
        ),
        (
            "Alt+1",
            KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT),
        ),
    ];
    for (name, event) in candidates {
        if used.contains(name) {
            continue;
        }
        if sort_before.is_some_and(|first| name >= first) {
            continue;
        }
        let parsed = crate::chord::chord_from_key(event)
            .unwrap_or_else(|| panic!("{name} is not a chord the terminal parser accepts"));
        let parsed = parsed.to_string();
        if parsed == name {
            return (parsed, event);
        }
    }
    panic!("no unused parser chord sorts before {sort_before:?}");
}

fn keymap_text(app: &App) -> String {
    app.shell.with_workspace(|ws, _, _| {
        let path = ws.user_keymap_store().expect("keymap store").path();
        std::fs::read_to_string(path).unwrap_or_default()
    })
}

#[test]
fn help_7_3_searches_live_catalog_category_unassigned_and_details() {
    let root = fixture();
    let mut app = crate::test_support::open_isolated_app(root.path());
    let before = catalog(&app);
    let swap = command(&before, "panel.swap").clone();
    assert!(
        !swap.bindings.is_empty(),
        "panel.swap must start bound so unassigning it is observable"
    );
    for binding in &swap.bindings {
        app.shell
            .dispatch_command(quickthorn_api::Command::UnbindKey {
                chord: binding.clone(),
            })
            .unwrap_or_else(|err| panic!("unbind {binding}: {err:?}"));
    }
    let after_unbind = catalog(&app);
    let unbound = command(&after_unbind, "panel.swap");
    assert!(
        unbound.bindings.is_empty(),
        "unassigned means no live chord, got {:?}",
        unbound.bindings
    );
    let swap_view = format!("View: {:?}", unbound.category);
    let clipboard = command(&catalog(&app), "file.clipboard_copy").clone();
    assert!(
        !clipboard.bindings.is_empty(),
        "the unsupported command must still have a live chord"
    );
    let copy = command(&catalog(&app), "file.copy").clone();
    let copy_binding = copy.bindings.first().expect("file.copy binding").clone();
    let elsewhere = command(&catalog(&app), "nav.parent").clone();

    open_help(&mut app);
    let opened = render_screen(&mut app, 80, 24);
    assert!(opened.contains("Search:"), "{opened}");
    assert!(!opened.contains("alpha.txt"), "{opened}");
    assert!(has_token(&opened, "ui.help_open"), "{opened}");
    assert_eq!(
        app.handle_key(ctrl('c')),
        FeedOutcome::Ignored,
        "Help owns Ctrl+C"
    );
    assert!(!app.should_quit);

    let category = press_right_until(&mut app, &swap_view);
    assert!(has_token(&category, "panel.swap"), "{category}");
    assert!(!has_token(&category, &elsewhere.id), "{category}");

    let unassigned = press_right_until(&mut app, "View: Unassigned");
    assert!(has_token(&unassigned, "panel.swap"), "{unassigned}");
    assert!(
        labeled_line(&unassigned, "panel.swap").contains("No shortcut"),
        "{unassigned}"
    );
    assert!(
        !labeled_line(&unassigned, "panel.swap").contains("unsupported"),
        "a command with no chord is still a command:\n{unassigned}"
    );
    assert!(
        !has_token(&unassigned, &clipboard.id),
        "unsupported is not the unassigned view:\n{unassigned}"
    );

    press_right_until(&mut app, "View: All");
    for ch in copy_binding.chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let found = render_screen(&mut app, 80, 24);
    assert!(
        found.contains(&format!("Search: {copy_binding}")),
        "{found}"
    );
    assert!(has_token(&found, &copy.id), "{found}");
    assert!(!has_token(&found, "panel.swap"), "{found}");

    for _ in 0..copy_binding.chars().count() {
        app.handle_key(key(KeyCode::Backspace));
    }
    for ch in clipboard.id.chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let workspace = app.workspace_snapshot().expect("workspace");
    app.handle_key(key(KeyCode::Enter));
    let details = render_screen(&mut app, 80, 24);
    assert!(has_token(&details, &clipboard.id), "{details}");
    assert!(
        details.contains(&format!("{:?}", clipboard.category)),
        "{details}"
    );
    assert!(
        clipboard
            .bindings
            .iter()
            .any(|binding| details.contains(binding)),
        "details keep the live binding {:?} in:\n{details}",
        clipboard.bindings
    );
    assert!(
        details.contains("unsupported"),
        "this terminal must say it cannot run the clipboard command:\n{details}"
    );
    assert!(details.contains("desktop frontend"), "{details}");
    assert_eq!(app.workspace_snapshot().expect("workspace"), workspace);
    assert!(format!("{:?}", app.mode()).contains("Help"));
    app.handle_key(key(KeyCode::Esc));
    let restored = render_screen(&mut app, 80, 24);
    assert!(
        restored.contains(&format!("Search: {}", clipboard.id)),
        "{restored}"
    );
    assert!(has_token(&restored, &clipboard.id), "{restored}");
}

#[test]
fn help_7_3_keymap_round_trip_saves_binding_and_restores_place() {
    let root = fixture();
    let mut app = crate::test_support::open_isolated_app(root.path());
    let workspace = app.workspace_snapshot().expect("workspace");
    app.handle_resize(80, 10);
    open_help(&mut app);
    for ch in "file".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let commands = catalog(&app);
    let copy = command(&commands, "file.copy");
    let file_view = format!("View: {:?}", copy.category);
    press_right_until(&mut app, &file_view);

    let mut departed = None;
    let mut selected = String::new();
    for _ in 0..40 {
        let screen = render_screen(&mut app, 80, 10);
        let current = selected_id(&screen).unwrap_or_else(|| panic!("no selection:\n{screen}"));
        if departed.is_none() {
            departed = Some(current.clone());
        }
        let gone = departed
            .as_deref()
            .is_some_and(|id| !has_token(&screen, id));
        if gone && hint_ids().contains(&current.as_str()) {
            selected = current;
            break;
        }
        app.handle_key(key(KeyCode::Down));
    }
    assert!(
        !selected.is_empty(),
        "a hint command must scroll off the first row"
    );
    let departed = departed.expect("first selected id");
    assert_ne!(selected, departed);
    let placed = render_screen(&mut app, 80, 10);
    assert!(placed.contains("Search: file"), "{placed}");
    assert!(placed.contains(&file_view), "{placed}");
    assert!(!has_token(&placed, &departed), "{placed}");
    assert_eq!(selected_id(&placed).as_deref(), Some(selected.as_str()));

    app.handle_resize(70, 10);
    let resized = render_screen(&mut app, 70, 10);
    assert!(resized.contains("Search: file"), "{resized}");
    assert!(resized.contains(&file_view), "{resized}");
    assert_eq!(selected_id(&resized).as_deref(), Some(selected.as_str()));
    assert!(!has_token(&resized, &departed), "{resized}");

    app.handle_key(ctrl('k'));
    let keymap = render_screen(&mut app, 80, 16);
    assert!(keymap.contains("[Keymap]"), "{keymap}");
    assert!(
        labeled_line(&keymap, "Command").contains(&selected),
        "{keymap}"
    );
    app.handle_resize(50, 14);
    let targeted = render_screen(&mut app, 50, 14);
    assert!(
        labeled_line(&targeted, "Command").contains(&selected),
        "resize keeps the return target:\n{targeted}"
    );

    app.handle_key(key(KeyCode::Down));
    app.handle_key(key(KeyCode::Down));
    app.handle_key(key(KeyCode::Enter));
    let armed = render_screen(&mut app, 80, 16);
    assert!(armed.contains("press a key"), "{armed}");
    let f5 = key(KeyCode::F(5));
    let f5_chord = crate::chord::chord_from_key(f5).expect("F5").to_string();
    app.handle_key(f5);
    let captured = render_screen(&mut app, 80, 16);
    assert!(
        labeled_line(&captured, "Capture").contains(&f5_chord),
        "{captured}"
    );
    assert_eq!(app.workspace_snapshot().expect("workspace"), workspace);
    assert!(format!("{:?}", app.mode()).contains("Settings"));
    assert!(!app.should_quit);
    app.handle_key(key(KeyCode::Esc));
    let cancelled = render_screen(&mut app, 80, 16);
    assert!(!cancelled.contains("press a key"), "{cancelled}");
    assert!(
        !labeled_line(&cancelled, "Capture").contains(&f5_chord),
        "{cancelled}"
    );
    assert!(format!("{:?}", app.mode()).contains("Settings"));

    let commands = catalog(&app);
    let current = command(&commands, &selected);
    let first = current.bindings.first().map(String::as_str);
    let (chord, event) = free_chord(&catalog(&app), first);
    app.handle_key(key(KeyCode::Enter));
    app.handle_key(event);
    app.handle_key(ctrl('s'));
    let saved = keymap_text(&app);
    assert!(
        saved.contains(&selected) && saved.contains(&chord),
        "the chord must be stored for {selected}, file:\n{saved}"
    );
    let rebound_catalog = catalog(&app);
    let rebound = command(&rebound_catalog, &selected);
    assert!(
        rebound.bindings.iter().any(|binding| binding == &chord),
        "live catalog bindings {:?} must include {chord}",
        rebound.bindings
    );

    app.handle_key(key(KeyCode::Esc));
    let returned = render_screen(&mut app, 80, 10);
    assert!(
        format!("{:?}", app.mode()).contains("Help"),
        "{:?}",
        app.mode()
    );
    assert!(returned.contains("Search: file"), "{returned}");
    assert!(returned.contains(&file_view), "{returned}");
    assert_eq!(selected_id(&returned).as_deref(), Some(selected.as_str()));
    assert!(!has_token(&returned, &departed), "{returned}");
    assert!(
        has_token(&returned, &chord) || returned.contains(&chord),
        "Help must show the saved binding {chord}:\n{returned}"
    );

    app.handle_key(key(KeyCode::Esc));
    assert!(
        format!("{:?}", app.mode()).contains("Normal"),
        "{:?}",
        app.mode()
    );
    let hints = app.browse_shortcut_hints(200);
    assert!(
        hints.contains(&format!("{chord} {}", hint_label(&selected))),
        "shortcut hints must teach the saved binding, got {hints}"
    );
}

#[test]
fn help_7_3_missing_command_does_not_rebind_another() {
    let root = fixture();
    let mut app = crate::test_support::open_isolated_app(root.path());
    open_help(&mut app);
    let screen = render_screen(&mut app, 80, 24);
    let original = selected_id(&screen).expect("selected command");
    let before = command(&catalog(&app), &original).bindings.clone();
    app.handle_key(ctrl('k'));
    let keymap = render_screen(&mut app, 80, 24);
    assert!(
        labeled_line(&keymap, "Command").contains(&original),
        "{keymap}"
    );

    app.handle_key(key(KeyCode::Down));
    app.handle_key(key(KeyCode::Down));
    app.handle_key(key(KeyCode::Down));
    for _ in 0..original.chars().count() {
        app.handle_key(key(KeyCode::Backspace));
    }
    let missing = "missing.command";
    for ch in missing.chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Up));
    app.handle_key(key(KeyCode::Enter));
    let (chord, event) = free_chord(&catalog(&app), None);
    app.handle_key(event);
    let armed = render_screen(&mut app, 80, 24);
    assert!(labeled_line(&armed, "Command").contains(missing), "{armed}");
    assert!(!labeled_line(&armed, "Search").contains(missing), "{armed}");
    assert!(labeled_line(&armed, "Capture").contains(&chord), "{armed}");

    app.handle_key(ctrl('s'));
    let refused = render_screen(&mut app, 80, 24);
    assert!(
        refused.contains("Not saved") || refused.contains("Missing"),
        "{refused}"
    );
    assert!(
        labeled_line(&refused, "Command").contains(missing),
        "the missing id must stay visible instead of being replaced:\n{refused}"
    );
    let after = catalog(&app);
    assert_eq!(command(&after, &original).bindings, before);
    assert!(
        after
            .iter()
            .all(|command| !command.bindings.iter().any(|binding| binding == &chord)),
        "{chord} must not land on another command: {after:?}"
    );
    assert!(
        !keymap_text(&app).contains(&chord),
        "refused capture must not write {chord}:\n{}",
        keymap_text(&app)
    );
}
