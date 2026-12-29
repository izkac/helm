// T01–T08 cell/style matrix through the existing TestBackend draw path.

use std::ffi::OsStr;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_testkit::env::{env_lock, scoped_var};
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};
use serde_json::{json, Value};

use super::*;

const SIZES: [(u16, u16); 4] = [(120, 36), (80, 24), (60, 20), (24, 6)];
const TINY: [(u16, u16); 2] = [(23, 5), (1, 1)];

fn themes() -> [(&'static str, ThemeChoice); 4] {
    [
        ("light", ThemeChoice::Light),
        ("night-quickthorn", ThemeChoice::NightQuickthorn),
        ("dark", ThemeChoice::Dark),
        ("system", ThemeChoice::System),
    ]
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn set_theme(app: &mut App, theme: ThemeChoice) {
    let name = match theme {
        ThemeChoice::System => "system",
        ThemeChoice::Dark => "dark",
        ThemeChoice::Light => "light",
        ThemeChoice::NightQuickthorn => "night-quickthorn",
    };
    let command: Command = serde_json::from_value(json!({
        "UpdateSettings": { "theme": name }
    }))
    .expect("theme command");
    app.shell.dispatch_command(command).expect("apply theme");
}

fn render(app: &mut App, width: u16, height: u16, rgb: bool) -> Buffer {
    let _guard = env_lock();
    let colorterm = if rgb {
        Some(OsStr::new("truecolor"))
    } else {
        None
    };
    let _colorterm = scoped_var("COLORTERM", colorterm);
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).expect("terminal");
    app.render(&mut terminal).expect("draw");
    terminal.backend().buffer().clone()
}

fn screen_text(buffer: &Buffer) -> String {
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

fn row_of(buffer: &Buffer, needle: &str) -> Option<(u16, String)> {
    for y in 0..buffer.area.height {
        let mut line = String::new();
        for x in 0..buffer.area.width {
            line.push_str(buffer[(x, y)].symbol());
        }
        if line.contains(needle) {
            return Some((y, line));
        }
    }
    None
}

fn paint(cell: &ratatui::buffer::Cell) -> (Color, Color, Modifier) {
    (cell.fg, cell.bg, cell.modifier)
}

fn assert_style(cell: &ratatui::buffer::Cell, expected: Style, what: &str) {
    assert_eq!(cell.fg, expected.fg.unwrap_or(Color::Reset), "{what}");
    assert_eq!(cell.bg, expected.bg.unwrap_or(Color::Reset), "{what}");
    assert_eq!(cell.modifier, expected.add_modifier, "{what}");
}

fn assert_roles(theme: &TuiTheme) {
    assert_ne!(theme.cursor, theme.selection, "cursor and selection roles");
    assert_ne!(
        theme.active_border, theme.selection,
        "cursor marker and selection fill"
    );
    let mono = |style: Style| Style::default().add_modifier(style.add_modifier);
    assert_ne!(
        mono(theme.cursor),
        mono(theme.selection),
        "colorless cursor and selection collapse to one modifier"
    );
}

fn cell_record(buffer: &Buffer, colorless: bool) -> (Value, String) {
    let mut styles = Vec::new();
    let mut rows = Vec::new();
    for y in 0..buffer.area.height {
        let mut runs: Vec<(usize, u16)> = Vec::new();
        for x in 0..buffer.area.width {
            let cell = &buffer[(x, y)];
            let key = if colorless {
                (
                    "stripped".to_string(),
                    "stripped".to_string(),
                    format!("{:?}", cell.modifier),
                )
            } else {
                (
                    format!("{:?}", cell.fg),
                    format!("{:?}", cell.bg),
                    format!("{:?}", cell.modifier),
                )
            };
            let index = styles.iter().position(|item| item == &key).unwrap_or_else(|| {
                styles.push(key);
                styles.len() - 1
            });
            if let Some((last, count)) = runs.last_mut() {
                if *last == index {
                    *count += 1;
                    continue;
                }
            }
            runs.push((index, 1));
        }
        let row = runs
            .iter()
            .map(|(index, count)| format!("{index}*{count}"))
            .collect::<Vec<_>>()
            .join(",");
        rows.push(row);
    }
    let styles = styles
        .into_iter()
        .map(|(fg, bg, modifier)| json!({"fg": fg, "bg": bg, "modifier": modifier}))
        .collect::<Vec<_>>();
    (Value::Array(styles), rows.join("\n"))
}

fn push_frame(
    frames: &mut Vec<Value>,
    screen: &str,
    state: &str,
    theme: &str,
    capability: &str,
    buffer: &Buffer,
    colorless: bool,
) {
    let (styles, cells) = cell_record(buffer, colorless);
    frames.push(json!({
        "screen": screen,
        "state": state,
        "theme": theme,
        "colorCapability": capability,
        "size": {"width": buffer.area.width, "height": buffer.area.height},
        "text": screen_text(buffer),
        "styles": styles,
        "cells": cells,
    }));
}

fn assert_workspace_states(buffer: &Buffer, theme: &TuiTheme) {
    let (alpha_y, alpha) = row_of(buffer, "alpha.txt").expect("cursor-selected alpha.txt");
    let (beta_y, beta) = row_of(buffer, "beta.txt").expect("selected beta.txt");
    assert!(
        alpha.starts_with(">*"),
        "cursor-selected row keeps both markers: {alpha}"
    );
    assert!(
        beta.starts_with(" *"),
        "selected row keeps the selection marker without the cursor: {beta}"
    );
    assert_ne!(&alpha[..3], &beta[..3], "row markers collapse");
    assert_style(&buffer[(0, alpha_y)], theme.active_border, "cursor marker");
    assert_style(&buffer[(1, alpha_y)], theme.selection, "selection marker");
    assert_style(&buffer[(1, beta_y)], theme.selection, "selected-only marker");
    assert_ne!(paint(&buffer[(0, alpha_y)]), paint(&buffer[(1, alpha_y)]));
    assert_ne!(
        buffer[(0, alpha_y)].symbol(),
        buffer[(0, beta_y)].symbol(),
        "colorless cursor-selected and selected rows"
    );
}

fn assert_settings_samples(buffer: &Buffer, theme: &TuiTheme) {
    let text = screen_text(buffer);
    let cursor = cell_on(buffer, "Sample report.txt");
    let selected = cell_on(buffer, "Sample notes.txt");
    assert_style(cursor, theme.cursor, "settings cursor sample");
    assert_style(selected, theme.selection, "settings selected sample");
    assert_ne!(paint(cursor), paint(selected), "{text}");
    assert_ne!(
        cursor.modifier, selected.modifier,
        "colorless settings samples collapse"
    );
}

fn cell_on<'a>(buffer: &'a Buffer, needle: &str) -> &'a ratatui::buffer::Cell {
    let (y, line) = row_of(buffer, needle).unwrap_or_else(|| panic!("missing {needle}"));
    let x = u16::try_from(line.find(needle).expect("needle")).expect("x");
    &buffer[(x, y)]
}

fn capture(
    root: &std::path::Path,
    screen: &str,
    state: &str,
    frames: &mut Vec<Value>,
    prepare: fn(&mut App),
    assert_minimum: fn(&App, &str),
    probe: fn(&mut App),
) {
    let themes = themes();
    for (index, (name, choice)) in themes.iter().enumerate() {
        let mut app = open_app(root);
        set_theme(&mut app, *choice);
        prepare(&mut app);
        for (capability, rgb) in [("rgb", true), ("ansi", false)] {
            let theme = TuiTheme::from_choice_with_truecolor(*choice, rgb);
            assert_roles(&theme);
            for (width, height) in SIZES.into_iter().chain(TINY) {
                let buffer = render(&mut app, width, height, rgb);
                assert_eq!((buffer.area.width, buffer.area.height), (width, height));
                let text = screen_text(&buffer);
                if (width, height) == (24, 6) {
                    assert_minimum(&app, &text);
                }
                if screen == "T01" && width >= 60 && height >= 20 {
                    assert_workspace_states(&buffer, &theme);
                }
                if screen == "T07" && height >= 20 {
                    assert_settings_samples(&buffer, &theme);
                }
                if screen == "T02" && height >= 20 {
                    assert!(text.contains("Jobs"), "{text}");
                }
                if screen == "T04" && width >= 60 && height >= 20 {
                    assert!(text.contains("Name"), "{text}");
                }
                if screen == "T08" && state == "help" && width >= 60 {
                    assert!(text.contains("Up/Down"), "{text}");
                }
                if screen == "T08" && state == "help" && width >= 120 {
                    assert!(text.contains("Esc Close"), "{text}");
                    assert!(text.contains("Ctrl+K"), "{text}");
                }
                if screen == "T08" && state == "commands" && width >= 60 && height >= 20 {
                    assert!(text.contains("Commands"), "{text}");
                    assert!(text.contains("Enter"), "{text}");
                    assert!(text.contains("Esc"), "{text}");
                }
                let uses_rgb = matches!(theme.surface.bg, Some(Color::Rgb(..)));
                if uses_rgb {
                    assert!(
                        text_styles_have_rgb(&buffer),
                        "{name} {capability} dropped RGB"
                    );
                } else {
                    assert!(
                        !text_styles_have_rgb(&buffer),
                        "{name} {capability} emitted RGB"
                    );
                }
                push_frame(frames, screen, state, name, capability, &buffer, false);
                if capability == "ansi" {
                    push_frame(frames, screen, state, name, "colorless", &buffer, true);
                }
            }
        }
        if index + 1 == themes.len() {
            probe(&mut app);
        }
    }
}

fn text_styles_have_rgb(buffer: &Buffer) -> bool {
    (0..buffer.area.height).any(|y| {
        (0..buffer.area.width).any(|x| {
            matches!(buffer[(x, y)].fg, Color::Rgb(..)) || matches!(buffer[(x, y)].bg, Color::Rgb(..))
        })
    })
}

fn prepare_workspace(app: &mut App) {
    render_buffer(app, 80, 24);
    move_active_cursor_to_name(app, "alpha.txt");
    app.execute_command("select.toggle", serde_json::Value::Null)
        .expect("select alpha");
    move_active_cursor_to_name(app, "beta.txt");
    app.execute_command("select.toggle", serde_json::Value::Null)
        .expect("select beta");
    move_active_cursor_to_name(app, "alpha.txt");
}

fn assert_workspace_minimum(app: &App, text: &str) {
    let hints = app.browse_shortcut_hints(24);
    assert!(!hints.is_empty(), "{text}");
    assert!(
        text.contains(hints.trim()),
        "claimed hints {hints:?} missing:\n{text}"
    );
}

fn probe_workspace(app: &mut App) {
    let hints = app.browse_shortcut_hints(24);
    let binding = hints
        .split(" | ")
        .next()
        .and_then(|hint| hint.split_whitespace().next())
        .expect("hint binding");
    let outcome = app.handle_chord(Chord::from_str(binding).unwrap_or_else(|_| panic!("{binding}")));
    assert!(
        !matches!(outcome, FeedOutcome::Ignored),
        "{binding} claimed on the 24-column hint row but ignored: {outcome:?}"
    );
}

fn prepare_jobs(app: &mut App) {
    assert_eq!(
        app.handle_chord(Chord::from_str("F2").expect("F2")),
        FeedOutcome::Executed {
            id: "queue.panel_open".into()
        }
    );
}

fn assert_jobs_minimum(_app: &App, text: &str) {
    assert!(text.contains("Esc Browse"), "{text}");
    assert!(text.contains("q Quit"), "{text}");
}

fn probe_jobs(app: &mut App) {
    app.handle_key(key(KeyCode::Char('q')));
    assert!(app.should_quit, "q Quit");
    app.should_quit = false;
    app.handle_key(key(KeyCode::Esc));
    assert!(matches!(app.mode(), UiMode::Normal), "Esc Browse");
}

fn prepare_dialog(app: &mut App) {
    assert!(matches!(
        app.handle_chord(Chord::from_str("F7").expect("F7")),
        FeedOutcome::NeedsName { .. }
    ));
}

fn assert_dialog_minimum(_app: &App, text: &str) {
    assert!(text.contains("Enter Save"), "{text}");
    assert!(text.contains("Esc Cancel"), "{text}");
}

fn probe_dialog(app: &mut App) {
    assert_eq!(
        app.handle_key(key(KeyCode::Esc)),
        FeedOutcome::NameCancelled
    );
    assert!(matches!(app.mode(), UiMode::Normal));
}

fn prepare_find(app: &mut App) {
    app.handle_chord(Chord::from_str("Alt+F7").expect("Alt+F7"));
    assert!(matches!(app.mode(), UiMode::Search), "{:?}", app.mode());
}

fn assert_find_minimum(_app: &App, text: &str) {
    assert!(text.contains("Terminal too small"), "{text}");
    assert!(text.contains("Esc cancel"), "{text}");
    assert!(text.contains("hide"), "{text}");
}

fn probe_find(app: &mut App) {
    let alt_f7 = KeyEvent::new(KeyCode::F(7), KeyModifiers::ALT);
    let hidden = app.handle_key(alt_f7);
    assert!(
        matches!(hidden, FeedOutcome::Executed { ref id } if id == "find.start"),
        "hide: {hidden:?}"
    );
    assert!(matches!(app.mode(), UiMode::Normal), "hide leaves Find");
    app.handle_key(alt_f7);
    assert!(matches!(app.mode(), UiMode::Search), "reopen Find");
    app.search.as_mut().expect("search").drafts.name = "*.txt".to_string();
    let started = app.handle_key(key(KeyCode::Enter));
    assert!(
        matches!(started, FeedOutcome::Executed { ref id } if id == "find.start"),
        "{started:?}"
    );
    let outcome = app.handle_key(key(KeyCode::Esc));
    assert!(
        matches!(outcome, FeedOutcome::Executed { ref id } if id == "find.cancel"),
        "{outcome:?}"
    );
    assert!(matches!(app.mode(), UiMode::Normal));
}

fn prepare_viewer(app: &mut App) {
    render_buffer(app, 80, 24);
    move_active_cursor_to_name(app, "alpha.txt");
    assert_eq!(
        app.handle_chord(Chord::from_str("F3").expect("F3")),
        FeedOutcome::Executed {
            id: "view.open".into()
        }
    );
}

fn assert_viewer_minimum(_app: &App, text: &str) {
    assert!(text.contains("gOffset"), "{text}");
    assert!(text.contains("Esc"), "{text}");
}

fn probe_viewer(app: &mut App) {
    app.handle_key(key(KeyCode::Esc));
    assert!(matches!(app.mode(), UiMode::Normal), "viewer Esc");
}

fn prepare_locations(app: &mut App) {
    assert_eq!(
        app.handle_chord(Chord::from_str("Alt+F2").expect("Alt+F2")),
        FeedOutcome::Executed {
            id: "panel.drive_menu".into()
        }
    );
}

fn assert_locations_minimum(_app: &App, text: &str) {
    assert!(text.contains("Alt+B"), "{text}");
}

fn probe_locations(app: &mut App) {
    let outcome = app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT));
    assert!(
        matches!(outcome, FeedOutcome::Executed { ref id } if id == "locations.browse_network"),
        "{outcome:?}"
    );
    assert!(!matches!(app.mode(), UiMode::Locations));
}

fn prepare_settings(app: &mut App) {
    app.open_settings().expect("settings");
    assert!(matches!(app.mode(), UiMode::Settings));
}

fn assert_settings_minimum(_app: &App, text: &str) {
    assert!(text.contains("Close Save Retry"), "{text}");
}

fn probe_settings(app: &mut App) {
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    assert!(
        matches!(app.mode(), UiMode::Settings),
        "Retry stays on Settings"
    );
    app.handle_key(key(KeyCode::Down));
    app.handle_key(key(KeyCode::Enter));
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let saved = screen_text(&render(app, 80, 24, false));
    assert!(saved.contains("Saved"), "{saved}");
    app.handle_key(key(KeyCode::Esc));
    assert!(matches!(app.mode(), UiMode::Normal), "Close");
}

fn prepare_help(app: &mut App) {
    app.open_help().expect("help");
    assert!(matches!(app.mode(), UiMode::Help));
}

fn assert_help_minimum(_app: &App, text: &str) {
    assert!(text.contains("Left/Right"), "{text}");
    assert!(
        text.contains("Up/D"),
        "Up/Down is clipped with an ellipsis at 24 columns:\n{text}"
    );
}

fn probe_help(app: &mut App) {
    let before = screen_text(&render(app, 24, 6, false));
    app.handle_key(key(KeyCode::Right));
    let after_right = screen_text(&render(app, 24, 6, false));
    let view = |text: &str| {
        text.lines()
            .find(|line| line.contains("View:"))
            .unwrap_or("")
            .to_string()
    };
    assert_ne!(view(&before), view(&after_right), "Right View");
    app.handle_key(key(KeyCode::Down));
    let after_down = screen_text(&render(app, 24, 6, false));
    assert_ne!(after_right, after_down, "Down Move");
}

fn prepare_commands(app: &mut App) {
    app.handle_resize(80, 24);
    app.open_palette().expect("commands");
    assert!(matches!(app.mode(), UiMode::Palette));
}

fn assert_commands_minimum(_app: &App, text: &str) {
    assert!(text.contains("Resize"), "{text}");
}

fn probe_commands(app: &mut App) {
    let shown = screen_text(&render(app, 80, 24, false));
    assert!(shown.contains("Enter"), "{shown}");
    assert!(shown.contains("Esc"), "{shown}");
    app.handle_key(key(KeyCode::Esc));
    assert!(matches!(app.mode(), UiMode::Normal), "Esc Close");
}

#[test]
fn visual_8_2_matrix_records_cells_styles_and_reachable_actions() {
    let root = tempfile::tempdir().expect("fixture");
    std::fs::write(root.path().join("alpha.txt"), b"alpha-body\n").expect("alpha");
    std::fs::write(root.path().join("beta.txt"), b"beta-body\n").expect("beta");
    std::fs::write(root.path().join("gamma.txt"), b"gamma-body\n").expect("gamma");
    let mut frames = Vec::new();
    capture(
        root.path(),
        "T01",
        "workspace",
        &mut frames,
        prepare_workspace,
        assert_workspace_minimum,
        probe_workspace,
    );
    capture(
        root.path(),
        "T02",
        "jobs",
        &mut frames,
        prepare_jobs,
        assert_jobs_minimum,
        probe_jobs,
    );
    capture(
        root.path(),
        "T03",
        "name-dialog",
        &mut frames,
        prepare_dialog,
        assert_dialog_minimum,
        probe_dialog,
    );
    capture(
        root.path(),
        "T04",
        "find",
        &mut frames,
        prepare_find,
        assert_find_minimum,
        probe_find,
    );
    capture(
        root.path(),
        "T05",
        "viewer",
        &mut frames,
        prepare_viewer,
        assert_viewer_minimum,
        probe_viewer,
    );
    capture(
        root.path(),
        "T06",
        "locations",
        &mut frames,
        prepare_locations,
        assert_locations_minimum,
        probe_locations,
    );
    capture(
        root.path(),
        "T07",
        "settings",
        &mut frames,
        prepare_settings,
        assert_settings_minimum,
        probe_settings,
    );
    capture(
        root.path(),
        "T08",
        "help",
        &mut frames,
        prepare_help,
        assert_help_minimum,
        probe_help,
    );
    capture(
        root.path(),
        "T08",
        "commands",
        &mut frames,
        prepare_commands,
        assert_commands_minimum,
        probe_commands,
    );

    let captures = tempfile::tempdir().expect("visual capture directory");
    let path = captures.path().join("visual-8.2.json");
    let body = json!({
        "task": "8.2-visual",
        "harness": "ratatui TestBackend",
        "fixture": "alpha.txt cursor-selected, beta.txt selected",
        "frames": frames,
    });
    std::fs::write(&path, serde_json::to_string_pretty(&body).expect("json")).expect("write");
    let written = std::fs::read_to_string(&path).expect("read capture");
    let parsed: Value = serde_json::from_str(&written).expect("parse capture");
    let frames = parsed["frames"].as_array().expect("frames");
    for screen in ["T01", "T02", "T03", "T04", "T05", "T06", "T07", "T08"] {
        assert!(
            frames.iter().any(|frame| frame["screen"] == screen),
            "missing {screen}"
        );
    }
    for theme in ["light", "night-quickthorn", "dark", "system"] {
        for capability in ["rgb", "ansi", "colorless"] {
            for (width, height) in SIZES {
                assert!(
                    frames.iter().any(|frame| {
                        frame["theme"] == theme
                            && frame["colorCapability"] == capability
                            && frame["size"]["width"] == width
                            && frame["size"]["height"] == height
                    }),
                    "missing {theme} {capability} {width}x{height}"
                );
            }
        }
    }
}
