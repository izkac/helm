//! Task 8.1: exercise the actual terminal Help projection and renderer.
use super::*;
use quickthorn_api::{FolderPickerBindings, ThemeChoice};
use ratatui::{backend::TestBackend, Terminal};

fn fixture() -> (Vec<CommandInfo>, FolderPickerBindings) {
    let value: serde_json::Value = serde_json::from_str(include_str!(
        "../../quickthorn-desktop/frontend/src/overlays/fixtures/dynamicHelpCatalog.json"
    ))
    .unwrap();
    (
        serde_json::from_value(value["commands"].clone()).unwrap(),
        serde_json::from_value(value["bindings"].clone()).unwrap(),
    )
}

fn render(screen: &HelpScreen) -> String {
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let theme = TuiTheme::from_choice_with_truecolor(ThemeChoice::System, false);
    terminal
        .draw(|frame| draw_help(frame, frame.area(), &theme, screen))
        .unwrap();
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn dynamic_help_discloses_live_native_input_and_creation_copy() {
    let (commands, _) = fixture();
    for command in commands.iter().filter(|command| command.id != "hotlist.go") {
        let mut screen = HelpScreen::from_commands(commands.clone());
        screen.focus(&command.id, 20);
        screen.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), 20);
        // The terminal wraps by cells, including within a word at the edge.
        // Compare all non-whitespace text so the complete description must survive.
        let rendered: String = render(&screen)
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        let expected = command.description.as_deref().unwrap();
        let expected: String = expected.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            rendered.contains(&expected),
            "{} must disclose its live description: {rendered}",
            command.id
        );
        assert!(query_matches(command, "dynamic"));
    }
}

#[test]
fn dynamic_help_discovers_effective_rebound_and_unbound_scoped_preview() {
    let (_, mut bindings) = fixture();
    let default = bindings.show_target.clone();
    for binding in [default, Some("Ctrl+K, T".into()), None] {
        bindings.show_target = binding.clone();
        let rows = picker_scoped_rows(&bindings);
        let row = rows
            .iter()
            .find(|row| row.id == "folders.show_target")
            .expect("Help must expose the existing scoped Show target action");
        assert_eq!(row.bindings, binding.iter().cloned().collect::<Vec<_>>());
        for word in ["dynamic", "newest", "repo", "Escape"] {
            assert!(
                query_matches(row, word),
                "Show target discovery under {word}"
            );
        }
        let mut screen = HelpScreen::from_commands(rows);
        screen.query = "Show target".into();
        screen.keep_selection(20);
        screen.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), 20);
        let rendered = render(&screen);
        assert!(rendered.contains(binding.as_deref().unwrap_or("No shortcut")));
        assert!(rendered.contains("Show target"));
    }
}
