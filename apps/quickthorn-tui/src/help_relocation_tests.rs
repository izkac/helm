//! F7 task 8.2: the real catalog reaches terminal Help unchanged.
use super::*;
use quickthorn_api::{Query, QueryResult, ThemeChoice};
use quickthorn_core::{build_registry, default_keymap, handle_query, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use ratatui::{backend::TestBackend, Terminal};
use std::sync::Arc;

#[test]
fn relocation_help_discovers_the_live_unbound_command_and_keeps_its_copy() {
    let dir = tempfile::tempdir().unwrap();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().build()));
    let mut workspace = Workspace::new(mounts, VPath::root(), VPath::root()).unwrap();
    workspace
        .attach_hotlist_store(FavoriteStore::at(dir.path().join("hotlist.toml")))
        .unwrap();
    let QueryResult::Commands(commands) = handle_query(
        Some(&mut workspace),
        &build_registry().unwrap(),
        &default_keymap().unwrap(),
        Query::Commands { query: None },
    )
    .unwrap() else {
        panic!("actual command catalog");
    };
    let fixture: Vec<CommandInfo> = serde_json::from_str(include_str!(
        "../../quickthorn-desktop/frontend/src/overlays/fixtures/relocationHelpCatalog.json"
    ))
    .unwrap();
    for expected in &fixture {
        let actual = commands.iter().find(|row| row.id == expected.id).unwrap();
        // Compare every catalog field consumed by Help; argument schemas are
        // unused here and carry JSON 0/0.0 representation differences.
        assert_eq!(actual.id, expected.id);
        assert_eq!(actual.title, expected.title);
        assert_eq!(actual.description, expected.description);
        assert_eq!(actual.category, expected.category);
        assert_eq!(actual.bindings, expected.bindings);
        assert_eq!(actual.binding_details, expected.binding_details);
        assert_eq!(actual.unavailable_reason, expected.unavailable_reason);
    }
    let command = commands
        .iter()
        .find(|row| row.id == "hotlist.relocate")
        .unwrap();
    assert!(command.bindings.is_empty());
    assert!(command
        .unavailable_reason
        .as_deref()
        .is_some_and(|reason| !reason.is_empty()));
    for word in ["favorite", "favorites", "moved", "renamed", "relocate"] {
        assert!(
            shows(command, HelpView::Unassigned, word),
            "relocation under {word}"
        );
    }
    let description = command.description.clone().unwrap();
    let mut screen = HelpScreen::from_commands(commands);
    screen.focus("hotlist.relocate", 20);
    screen.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), 20);
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    let theme = TuiTheme::from_choice_with_truecolor(ThemeChoice::System, false);
    terminal
        .draw(|frame| draw_help(frame, frame.area(), &theme, &screen))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let text: String = (0..buffer.area.height)
        .flat_map(|y| (0..buffer.area.width).map(move |x| buffer[(x, y)].symbol()))
        .collect();
    assert!(text.contains("No shortcut"));
    let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    let expected: String = description
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    assert!(
        compact.contains(&expected),
        "actual relocation description survives Help rendering"
    );
}
