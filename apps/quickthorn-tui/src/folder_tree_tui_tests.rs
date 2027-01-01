use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use quickthorn_api::{
    Event, FolderTreeLayout, FolderTreeView, PaneRoute, PaneSide, UnavailableCause,
};
use quickthorn_core::{
    folder_tree::NodeState, Chord, EnumerationPhase, ListingDeadlinePolicy, Workspace,
};
use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind, TestClock};
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsError};
use ratatui::{backend::TestBackend, Terminal};
use serde_json::json;

use super::{App, FeedOutcome};
use crate::test_support::{open_isolated_app, open_isolated_app_with_keymap, IsolatedApp};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("fixture path")
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "fixture did not settle");
        std::thread::yield_now();
    }
}

struct ReleaseHang(HangGate);

impl Drop for ReleaseHang {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn fixture(layout: FolderTreeLayout) -> (IsolatedApp, Arc<FakeVfs>) {
    let (app, provider, _) = fixture_with_keymap(layout, None);
    (app, provider)
}

fn fixture_with_keymap(
    layout: FolderTreeLayout,
    keymap: Option<&str>,
) -> (IsolatedApp, Arc<FakeVfs>, Arc<TestClock>) {
    let root = tempfile::tempdir().expect("startup root");
    let app = match keymap {
        Some(source) => open_isolated_app_with_keymap(root.path(), source),
        None => open_isolated_app(root.path()),
    };
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/left/child")
            .dir("/right")
            .dir("/collapsed")
            .dir("/collapsed/sub")
            .dir("/failed")
            .dir("/loading")
            .dir("/missing")
            .file("/left/left-file.txt", 1)
            .file("/right/right-file.txt", 2)
            .build()
            .with_kind(ProviderKind::Local),
    );
    app.shell.with_workspace_mut(|ws, _| {
        let settings = ws
            .settings_store()
            .expect("isolated settings")
            .path()
            .to_path_buf();
        let engine = ws.engine().expect("isolated queue").clone();
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), provider.clone());
        *ws = Workspace::new_with_clock(mounts, path("/left"), path("/right"), clock.clone())
            .expect("workspace");
        ws.set_settings_store(quickthorn_core::SettingsStore::at(settings));
        ws.attach_engine(engine);
        ws.new_tab(PaneSide::Left).expect("second tab");
        for side in [PaneSide::Left, PaneSide::Right] {
            let file = ws.column(side).active().file().expect("file pane");
            until(|| file.session().is_complete());
        }
        ws.cursor_last().expect("file cursor");
        ws.select_by_pattern("*.txt").expect("file selection");
        ws.set_folder_tree_layout(layout);
    });
    (app, provider, clock)
}

fn settle_tree(app: &App) {
    until(|| {
        app.shell
            .with_workspace_mut(|ws, _| ws.folder_tree_mut().expect("tree").pending_loads() == 0)
    });
}

fn press(app: &mut App, binding: &str, id: &str) {
    assert_eq!(
        app.handle_chord(Chord::from_str(binding).expect("chord")),
        FeedOutcome::Executed { id: id.into() },
    );
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    app.handle_resize(width, height);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
    // Read symbols alone, as a terminal without color or styling would.
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| frame.buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn folder_tree_tui_panel_width_and_resize_preserve_both_file_panes() {
    for (layout, columns, cutoff) in [
        (FolderTreeLayout::Shared, 1, 100),
        (FolderTreeLayout::PerPane, 2, 119),
    ] {
        let (mut app, _) = fixture(layout);
        settle_tree(&app);
        let before = app.shell.with_workspace_mut(|ws, _| ws.session_snapshot());
        for (width, height) in [
            (160, 40),
            (cutoff, 36),
            (cutoff - 1, 36),
            (80, 24),
            (60, 20),
        ] {
            app.reset_query_counts();
            let screen = render(&mut app, width, height);
            let counts = app.query_counts();
            if width >= cutoff {
                assert_eq!(screen.matches("Folder Tree").count(), columns, "{screen}");
                assert!(screen.contains("- /"), "{screen}");
                assert_eq!(counts.tree_window, columns as u32);
                assert!(counts.tree_rows_requested <= u32::from(height) * columns as u32);
            } else {
                assert!(!screen.contains("Folder Tree"), "{screen}");
                assert!(screen.contains("Ctrl+F8 In-pane tree"), "{screen}");
                assert!(screen.contains("Ctrl+P Commands"), "{screen}");
                assert_eq!(counts.tree_window, 0);
                assert_eq!(counts.tree_rows_requested, 0);
            }
            assert!(screen.contains("left-file.txt"), "{screen}");
            assert_eq!(screen.contains("right-file.txt"), width >= 80, "{screen}");
            assert_eq!(
                app.shell.with_workspace_mut(|ws, _| ws.session_snapshot()),
                before
            );
        }
        app.shell.with_workspace_mut(|ws, _| {
            ws.set_folder_tree_layout(FolderTreeLayout::Off);
        });
        app.reset_query_counts();
        let off = render(&mut app, 160, 40);
        assert!(!off.contains("Folder Tree"), "{off}");
        assert_eq!(app.query_counts().tree_window, 0);
        assert_eq!(app.query_counts().tree_rows_requested, 0);
    }
}

#[test]
fn folder_tree_tui_narrow_focus_and_tab_mode_have_different_open_targets() {
    let (mut app, _) = fixture(FolderTreeLayout::PerPane);
    settle_tree(&app);
    render(&mut app, 80, 24);
    press(&mut app, "Alt+F10", "tree.focus");
    let focused = render(&mut app, 80, 24);
    assert!(focused.contains("Folder Tree"), "{focused}");
    assert!(!focused.contains("left-file.txt"), "{focused}");
    assert!(focused.contains("right-file.txt"), "{focused}");
    let copy = app.handle_key(KeyEvent::from(KeyCode::F(5)));
    assert!(
        matches!(copy, FeedOutcome::Failed { message } if message.contains("Open the folder in a pane"))
    );
    assert_eq!(
        app.handle_key(KeyEvent::from(KeyCode::Esc)),
        FeedOutcome::Executed {
            id: "tree.unfocus".into()
        }
    );
    let returned = render(&mut app, 80, 24);
    assert!(returned.contains("left-file.txt"), "{returned}");

    press(&mut app, "Alt+F10", "tree.focus");
    press(&mut app, "Enter", "tree.open");
    let returned = render(&mut app, 80, 24);
    assert!(!returned.contains("Folder Tree"), "{returned}");
    assert!(returned.contains("left-file.txt"), "{returned}");

    press(&mut app, "Ctrl+F8", "tree.pane_toggle");
    let in_pane = render(&mut app, 60, 20);
    assert!(in_pane.contains("In-pane Folder Tree"), "{in_pane}");
    assert!(in_pane.contains("Enter opens in Right"), "{in_pane}");
    assert!(!in_pane.contains("left-file.txt"), "{in_pane}");
    press(&mut app, "Enter", "tree.open");
    let snapshot = app.workspace_snapshot().expect("opened in destination");
    assert_eq!(
        snapshot.right.tabs[0].path.as_ref().map(|p| p.as_str()),
        Some("/left")
    );
}

#[test]
fn folder_tree_tui_plain_rows_show_states() {
    let (mut app, provider, clock) = fixture_with_keymap(FolderTreeLayout::Shared, None);
    settle_tree(&app);
    press(&mut app, "Alt+F10", "tree.focus");
    app.execute_command("tree.expand", json!({"view":"shared", "path":"/right"}))
        .expect("expand leaf");
    let mounts = app.shell.with_workspace(|ws, _, _| ws.mounted_provider());
    mounts.mount(path("/missing"), Arc::new(FakeVfs::builder().build()));
    for name in ["/collapsed", "/missing"] {
        app.execute_command("tree.expand", json!({"view":"shared", "path":name}))
            .expect("expand fixture node");
    }
    settle_tree(&app);
    app.execute_command(
        "tree.collapse",
        json!({"view":"shared", "path":"/collapsed"}),
    )
    .expect("collapse loaded node");
    mounts.unmount(&path("/missing"));
    provider.schedule(
        FaultRule::fail(
            OpKind::List,
            VfsError::Other {
                message: "fixture failure".into(),
            },
        )
        .on_path(&path("/failed")),
    );
    app.execute_command("tree.expand", json!({"view":"shared", "path":"/failed"}))
        .expect("expand failing node");
    settle_tree(&app);
    let (fault, gate) = FaultRule::hang(OpKind::List);
    let gate = ReleaseHang(gate);
    provider.schedule(fault.on_path(&path("/loading")));
    app.execute_command("tree.expand", json!({"view":"shared", "path":"/loading"}))
        .expect("expand loading node");
    until(|| gate.0.waiting() == 1);
    let streaming = render(&mut app, 100, 40);
    let deadlines = ListingDeadlinePolicy::default();
    clock.advance(deadlines.slow_after);
    wait_for_loading_phase(&app, EnumerationPhase::Slow);
    let slow = render(&mut app, 100, 40);
    clock.advance(deadlines.stall_after - deadlines.slow_after);
    wait_for_loading_phase(&app, EnumerationPhase::Stalled);
    let stalled = render(&mut app, 100, 40);
    app.shell.with_workspace_mut(|ws, _| {
        ws.folder_tree_mut()
            .expect("tree")
            .set_cursor(FolderTreeView::Shared, path("/loading"));
    });
    press(&mut app, "Left", "tree.collapse");
    let cancelled = render(&mut app, 100, 40);
    drop(gate);
    for marker in [
        "- /",
        "+ collapsed",
        "~ loading",
        "! failed",
        "x missing",
        ">*  ? left",
        ". right",
    ] {
        assert!(streaming.contains(marker), "missing {marker}:\n{streaming}");
    }
    assert!(slow.contains(": loading"), "{slow}");
    assert!(stalled.contains("#Stalled Left"), "{stalled}");
    assert!(cancelled.contains("? loading"), "{cancelled}");
}

fn wait_for_loading_phase(app: &App, phase: EnumerationPhase) {
    until(|| {
        app.shell.with_workspace_mut(|ws, _| {
            ws.folder_tree_mut()
                .expect("tree")
                .node_state(FolderTreeView::Shared, &path("/loading"))
                == NodeState::Loading(phase)
        })
    });
}

#[test]
fn folder_tree_tui_tree_events_refresh_the_next_draw() {
    let (mut app, _) = fixture(FolderTreeLayout::Shared);
    settle_tree(&app);
    let before = render(&mut app, 100, 40);
    assert!(before.contains("? right"), "{before}");
    let events = app.shell.with_workspace(|ws, _, _| ws.subscribe());
    app.execute_command("tree.expand", json!({"view":"shared", "path":"/right"}))
        .expect("expand leaf");
    settle_tree(&app);
    let event = events
        .drain()
        .into_iter()
        .filter_map(quickthorn_core::to_api_event)
        .find(|event| {
            matches!(
                event,
                Event::FolderTreeChanged {
                    view: FolderTreeView::Shared,
                    ..
                }
            )
        })
        .expect("tree change event");
    assert!(app.handle_event(event));
    let after = render(&mut app, 100, 40);
    assert!(after.contains(". right"), "{after}");
}

#[test]
fn folder_tree_tui_truncation_marker_fits_panel() {
    let (mut app, _) = fixture(FolderTreeLayout::Shared);
    settle_tree(&app);
    let mounts = app.shell.with_workspace(|ws, _, _| ws.mounted_provider());
    let mut builder = FakeVfs::builder();
    // One sibling past the core's 10,000-child limit, in a single listing.
    for index in 0..10_001 {
        builder = builder.dir(&format!("/d{index}"));
    }
    mounts.mount(path("/loading"), Arc::new(builder.build()));
    app.execute_command("tree.expand", json!({"view":"shared", "path":"/loading"}))
        .expect("expand oversized folder");
    settle_tree(&app);
    let screen = render(&mut app, 100, 40);
    assert!(screen.contains("%1 loading"), "{screen}");
}

#[test]
fn folder_tree_tui_scrolls_only_when_cursor_leaves_window() {
    let (mut app, _) = fixture(FolderTreeLayout::Shared);
    settle_tree(&app);
    let mounts = app.shell.with_workspace(|ws, _, _| ws.mounted_provider());
    let mut builder = FakeVfs::builder();
    for index in 0..300 {
        builder = builder.dir(&format!("/d{index}"));
    }
    mounts.mount(path("/loading"), Arc::new(builder.build()));
    app.execute_command("tree.expand", json!({"view":"shared", "path":"/loading"}))
        .expect("expand tall folder");
    settle_tree(&app);
    press(&mut app, "Alt+F10", "tree.focus");
    app.reset_query_counts();
    render(&mut app, 100, 20);
    assert_eq!(app.query_counts().tree_window, 1);

    press(&mut app, "End", "tree.cursor");
    app.reset_query_counts();
    let end = render(&mut app, 100, 20);
    let counts = app.query_counts();
    assert!((1..=2).contains(&counts.tree_window));
    let panel_rows = end
        .lines()
        .filter(|line| line.as_bytes()[18] == b'|')
        .count() as u32
        - 1;
    assert_eq!(counts.tree_rows_requested, counts.tree_window * panel_rows);
    let title_row = end
        .lines()
        .position(|line| line.starts_with("Folder Tree"))
        .expect("panel title");
    let first_row = end
        .lines()
        .nth(title_row + 1)
        .expect("first visible child")
        .get(..18)
        .expect("ASCII panel");
    assert!(
        end.lines()
            .nth(title_row + panel_rows as usize)
            .is_some_and(|line| line.starts_with(">   ? right")),
        "{end}"
    );

    press(&mut app, "Up", "tree.cursor");
    app.reset_query_counts();
    let up = render(&mut app, 100, 20);
    assert!(
        up.lines()
            .nth(title_row + 1)
            .is_some_and(|line| line.starts_with(first_row)),
        "{up}"
    );
    assert!(up.contains(">   ? missing"), "{up}");
    assert_eq!(app.query_counts().tree_window, 1);
    assert_eq!(app.query_counts().tree_rows_requested, panel_rows);

    app.reset_query_counts();
    render(&mut app, 100, 270);
    let counts = app.query_counts();
    assert_eq!(counts.tree_window, 1);
    assert_eq!(counts.tree_rows_requested, 256);
}

#[test]
fn folder_tree_tui_tree_view_statuses() {
    let (mut app, _) = fixture(FolderTreeLayout::Shared);
    app.shell.with_workspace_mut(|ws, _| {
        ws.browse_network(PaneSide::Left).expect("network route");
    });
    let no_tree = render(&mut app, 100, 40);
    assert!(
        no_tree
            .lines()
            .any(|line| line.starts_with("No folder tree")),
        "{no_tree}"
    );
    app.shell.with_workspace_mut(|ws, _| {
        ws.navigate_route(
            PaneSide::Left,
            PaneRoute::Unavailable {
                path: "/remote/sftp/host.test/22/user/folder".to_owned().into(),
                remote: None,
                cause: UnavailableCause::UnresolvedEndpoint,
                has_cached_context: false,
            },
        )
        .expect("unavailable route");
    });
    let unavailable = render(&mut app, 100, 40);
    assert!(
        unavailable
            .lines()
            .any(|line| line.starts_with("x Unavailable")),
        "{unavailable}"
    );
}

#[test]
fn folder_tree_tui_unbound_footer_keys_leave_no_stray_spaces() {
    for (chord, expected) in [
        ("Ctrl+F8", "In-pane tree | Ctrl+P Commands"),
        ("Ctrl+P", "Ctrl+F8 In-pane tree | Commands"),
    ] {
        let keymap = format!("[[unbind]]\nchord = \"{chord}\"\n");
        let (mut app, _, _) = fixture_with_keymap(FolderTreeLayout::Shared, Some(&keymap));
        let screen = render(&mut app, 80, 24);
        assert!(
            screen.lines().any(|line| line.starts_with(expected)),
            "{screen}"
        );
    }
}

#[test]
fn folder_tree_tui_commands_palette_lists_tree_actions() {
    let (mut app, _) = fixture(FolderTreeLayout::Off);
    app.reset_query_counts();
    render(&mut app, 80, 24);
    assert_eq!(app.query_counts().tree_window, 0);
    assert_eq!(app.query_counts().tree_rows_requested, 0);
    let _ = app.handle_chord(Chord::from_str("Ctrl+P").expect("palette chord"));
    for ch in "tree.".chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(ch)));
    }
    let screen = render(&mut app, 160, 40);
    for id in [
        "panel_cycle",
        "pane_toggle",
        "focus",
        "unfocus",
        "cursor",
        "expand",
        "collapse",
        "open",
        "reload",
    ] {
        assert!(screen.contains(&format!("tree.{id} ")), "{screen}");
    }
}
