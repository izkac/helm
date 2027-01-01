use crossterm::event::{KeyCode, KeyEvent};
use quickthorn_api::{FolderTreeView, PaneSide};

use super::{App, FeedOutcome};
use crate::test_support::open_isolated_app;

fn press(app: &mut App, key: KeyEvent, command: &str) {
    assert_eq!(
        app.handle_key(key),
        FeedOutcome::Executed { id: command.into() },
    );
}

#[test]
fn folder_tree_tui_tab_and_escape_switch_panes_without_exposing_hidden_file_keys() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("one.txt"), "one").unwrap();
    std::fs::write(root.path().join("two.txt"), "two").unwrap();
    let mut app = open_isolated_app(root.path());
    app.shell.with_workspace_mut(|ws, _| {
        let listing = ws.column(PaneSide::Left).active().file().unwrap().session();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !listing.is_complete() {
            assert!(
                std::time::Instant::now() < deadline,
                "listing did not settle"
            );
            std::thread::yield_now();
        }
        ws.select_by_pattern("*.txt").unwrap();
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .unwrap()
                .selection()
                .len(),
            2
        );
    });
    let toggle = KeyEvent::new(KeyCode::F(8), crossterm::event::KeyModifiers::CONTROL);
    press(&mut app, toggle, "tree.pane_toggle");
    for key in [KeyCode::Tab, KeyCode::Esc] {
        press(&mut app, key.into(), "tree.unfocus");
        assert_eq!(
            app.workspace_snapshot().unwrap().active_side,
            PaneSide::Right
        );
        let outcome = app.handle_key(KeyCode::Tab.into());
        assert!(
            matches!(outcome, FeedOutcome::Executed { .. }),
            "{outcome:?}"
        );
        let snapshot = app.workspace_snapshot().unwrap();
        assert_eq!(snapshot.active_side, PaneSide::Left);
        app.shell.with_workspace(|ws, _, _| {
            assert_eq!(
                ws.focused_folder_tree(),
                Some(FolderTreeView::Tab(snapshot.left.active_tab))
            );
        });
        let copy = app.handle_key(KeyCode::F(5).into());
        assert!(
            matches!(copy, FeedOutcome::Failed { message } if message.contains("Open the folder in a pane"))
        );
        app.shell
            .with_workspace(|ws, _, _| assert!(ws.engine().unwrap().jobs().is_empty()));
    }
}
