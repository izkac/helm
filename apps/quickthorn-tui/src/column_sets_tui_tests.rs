//! thumbnails-and-custom-columns 2.3: the bare `view.column_set` command (a
//! palette run) steps through the sets, and the terminal shows the set's
//! cell as an extra column. Core computes every cell.

use ratatui::{backend::TestBackend, Terminal};

fn render(app: &mut super::App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(140, 20)).expect("terminal");
    let buffer = terminal
        .draw(|frame| app.draw(frame))
        .expect("draw")
        .buffer
        .clone();
    let mut screen = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            screen.push_str(buffer[(x, y)].symbol());
        }
        screen.push('\n');
    }
    screen
}

#[test]
fn bare_column_set_command_switches_the_terminal_columns() {
    let disk = tempfile::tempdir().expect("tempdir");
    std::fs::write(disk.path().join("notes.txt"), b"x").expect("write");
    let mut app = crate::test_support::open_isolated_app(disk.path());
    assert!(!render(&mut app).contains("Dimensions"));

    app.execute_command("view.column_set", serde_json::Value::Null)
        .expect("media");
    assert!(render(&mut app).contains("Dimensions"));

    app.execute_command("view.column_set", serde_json::Value::Null)
        .expect("permissions");
    let screen = render(&mut app);
    assert!(screen.contains("Attr"), "{screen}");
    let notes = screen
        .lines()
        .find(|line| line.contains("notes"))
        .expect("notes row");
    assert!(notes.contains("-----"), "{notes}");

    for _ in 0..2 {
        app.execute_command("view.column_set", serde_json::Value::Null)
            .expect("cycle");
    }
    let screen = render(&mut app);
    assert!(!screen.contains("Attr") && !screen.contains("Dimensions"));
}

/// Review finding: the terminal cannot draw a grid, so the toggle must not
/// switch core into Thumbnails (Up/Down would then jump by grid rows).
#[test]
fn thumbnails_toggle_keeps_the_terminal_in_details() {
    let disk = tempfile::tempdir().expect("tempdir");
    std::fs::write(disk.path().join("notes.txt"), b"x").expect("write");
    let mut app = crate::test_support::open_isolated_app(disk.path());
    app.execute_command("view.thumbnails_toggle", serde_json::Value::Null)
        .expect("toggle");
    let mode = app
        .shell
        .with_workspace_mut(|ws, _| ws.column(ws.active_side()).active().view_mode());
    assert_eq!(mode, quickthorn_api::PaneViewMode::Details);
    assert!(render(&mut app).contains("Thumbnails view is available in the desktop app"));
    for id in [
        "view.thumbnails",
        "view.compact",
        "view.tiles",
        "view.timeline",
        "view.grouped",
        "view.fold",
        "view.space_usage",
    ] {
        app.execute_command(id, serde_json::Value::Null)
            .expect("layout");
        app.shell.with_workspace_mut(|ws, _| {
            assert_eq!(
                ws.pane_layout(ws.column(ws.active_side()).active()),
                quickthorn_api::PaneViewMode::Details
            );
            assert!(!ws.has_usage_scan());
        });
    }
}
