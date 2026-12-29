//! Stable cell fixtures for coordinator review. These do not claim native delivery.
use super::*;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{backend::TestBackend, Terminal};
use serde_json::{json, Value};

fn cells(
    terminal: &mut Terminal<TestBackend>,
    draw: impl FnOnce(&mut Frame),
    rows: u16,
) -> Vec<String> {
    let frame = terminal.draw(draw).unwrap();
    (0..rows)
        .map(|y| {
            (0..frame.buffer.area.width)
                .map(|x| frame.buffer[(x, y)].symbol())
                .collect()
        })
        .collect()
}

fn headers(app: &App, width: u16, saved: Option<quickthorn_api::SavedFolderState>) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, 6)).unwrap();
    let theme = TuiTheme::from_choice_with_truecolor(ThemeChoice::System, false);
    let left_width = width / 2;
    let areas = [
        Rect::new(0, 0, left_width, 6),
        Rect::new(left_width + 1, 0, width - left_width - 1, 6),
    ];
    let panes: Vec<_> = [PaneSide::Left, PaneSide::Right]
        .into_iter()
        .zip(areas)
        .map(|(side, area)| {
            let mut pane = app
                .fetch_active_pane(calculate_pane_layout(area, false).body.height, side)
                .unwrap();
            pane.path = "/workspace/projects/quickthorn".into();
            pane.active = side == PaneSide::Left;
            for tab in &mut pane.tabs {
                tab.path = Some(pane.path.clone().into());
            }
            let chrome = pane.chrome.as_mut().unwrap();
            chrome.path = pane.path.clone().into();
            chrome.saved_folder = saved.clone();
            pane
        })
        .collect();
    cells(
        &mut terminal,
        |frame| {
            app.draw_pane(frame, areas[0], PaneSide::Left, &panes[0], &theme);
            app.draw_pane(frame, areas[1], PaneSide::Right, &panes[1], &theme);
            frame.render_widget(Paragraph::new("|\n|"), Rect::new(left_width, 0, 1, 2));
        },
        2,
    )
}

fn help(app: &mut App, width: u16, unavailable: bool) -> Vec<String> {
    let mut commands = app
        .query_commands(&Query::Commands { query: None })
        .unwrap();
    for command in &mut commands {
        for detail in &mut command.binding_details {
            if let Some(target) = &mut detail.target {
                let id = match target {
                    quickthorn_api::FavoriteBindingTarget::Missing { id } => id.clone(),
                    _ => continue,
                };
                if unavailable {
                    *target = quickthorn_api::FavoriteBindingTarget::Unavailable {
                        id,
                        diagnostic: "Favorites file is unavailable".into(),
                    };
                } else if detail.chord == "Alt+Shift+H" {
                    *target = quickthorn_api::FavoriteBindingTarget::Favorite {
                        id,
                        name: "Quickthorn".into(),
                    };
                }
            }
        }
    }
    let mut screen = HelpScreen::from_commands(commands);
    app.shell
        .with_workspace(|_, _, keymap| screen.update_delivery(keymap));
    screen.focus("hotlist.go", 20);
    screen.handle_key(KeyEvent::from(KeyCode::Enter), 20);
    let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
    cells(
        &mut terminal,
        |frame| {
            draw_help(
                frame,
                frame.area(),
                &TuiTheme::from_choice_with_truecolor(ThemeChoice::System, false),
                &screen,
            )
        },
        24,
    )
}

#[test]
fn quick_access_6_2_cell_snapshots_80_and_120() {
    let root = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app_with_keymap(root.path(),
        "[[binding]]\nchord = \"Alt+Shift+H\"\ncommand = \"hotlist.go\"\nargs = { id = \"favorite-quickthorn\" }\n\n[[binding]]\nchord = \"F2, H\"\ncommand = \"hotlist.go\"\nargs = { id = \"missing-prefix\" }\n\n[[binding]]\nchord = \"Meta+H\"\ncommand = \"hotlist.go\"\nargs = { id = \"missing-meta\" }\n");
    for width in [80, 120] {
        let actual = json!({
            "columns":width,
            "saved_headers":headers(&app,width,Some(quickthorn_api::SavedFolderState::Saved { id:"favorite-quickthorn".into(),name:"Quickthorn Workspace favorite destination".into(),group:None,other_names:vec![],other_count:0 })),
            "unsaved_headers":headers(&app,width,None),
            "unavailable_headers":headers(&app,width,Some(quickthorn_api::SavedFolderState::Unavailable { diagnostic:"Favorites file is unavailable".into() })),
            "help":help(&mut app,width,false),
            "unavailable_help":help(&mut app,width,true)
        });
        assert!(actual["saved_headers"][0]
            .as_str()
            .unwrap()
            .contains("* Quickthorn"));
        assert_eq!(actual["saved_headers"][1], actual["unsaved_headers"][1]);
        assert_eq!(actual["unavailable_headers"], actual["unsaved_headers"]);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../design/workspace-refresh/evidence/favorites-quick-access/tui-native/cells/{width}.json"));
        if path.is_file() {
            let expected: Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(actual, expected, "coordinator-reviewed cell snapshot");
        } else {
            println!(
                "F2_PROPOSED_CELLS_JSON {}",
                serde_json::to_string(&actual).unwrap()
            );
        }
    }
}
