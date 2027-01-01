//! Terminal Favorites picker. Core owns ranking, identity, and store I/O.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use quickthorn_api::{FolderSearchArgs, FolderSearchSource, PaneSide, Query, QueryResult};
use quickthorn_core::Chord;
use quickthorn_vfs::{ListOptions, ProviderKind, VPath, VfsProvider};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::str::FromStr;

use super::{pane_snapshot, query_list_window, App, FeedOutcome, WindowRequest};

#[path = "quick_menu_pending_tests.rs"]
mod quick_menu_pending_tests;

fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent {
        code,
        modifiers,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
    let buffer = &frame.buffer;
    let mut screen = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            screen.push_str(buffer[(x, y)].symbol());
        }
        screen.push('\n');
    }
    screen
}

fn settle(app: &App) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let complete = app.shell.with_workspace(|ws, _, _| {
            [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
                ws.column(side)
                    .tabs()
                    .iter()
                    .all(|tab| tab.file().map_or(true, |file| file.session().is_complete()))
            })
        });
        if complete {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "listings must settle before a favorites assertion"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn open_at(root: &Path) -> crate::test_support::IsolatedApp {
    let app = crate::test_support::open_isolated_app(root);
    settle(&app);
    app
}

struct PaneFacts {
    path: String,
    tab: quickthorn_api::TabId,
    cursor_name: Option<String>,
    selected: Vec<String>,
}

fn pane_facts(app: &App, side: PaneSide) -> PaneFacts {
    settle(app);
    let snapshot = app.workspace_snapshot().expect("workspace");
    let pane = pane_snapshot(&snapshot, side);
    let tab = pane
        .tabs
        .iter()
        .find(|tab| tab.tab == pane.active_tab)
        .expect("active tab");
    let window = app
        .shell
        .with_workspace(|ws, reg, km| {
            query_list_window(
                ws,
                reg,
                km,
                pane.active_tab,
                &WindowRequest { offset: 0, len: 64 },
            )
        })
        .expect("list window");
    PaneFacts {
        path: tab
            .path
            .as_ref()
            .map(|path| path.as_str().to_string())
            .unwrap_or_default(),
        tab: pane.active_tab,
        cursor_name: window
            .cursor_index
            .and_then(|index| window.rows.get(index as usize).map(|row| row.name.clone())),
        selected: window
            .rows
            .iter()
            .filter(|row| row.selected)
            .map(|row| row.name.clone())
            .collect(),
    }
}

fn move_to(app: &mut App, name: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        settle(app);
        let snapshot = app.workspace_snapshot().expect("workspace");
        let pane = pane_snapshot(&snapshot, snapshot.active_side);
        let window = app
            .shell
            .with_workspace(|ws, reg, km| {
                query_list_window(
                    ws,
                    reg,
                    km,
                    pane.active_tab,
                    &WindowRequest { offset: 0, len: 64 },
                )
            })
            .expect("list window");
        if let Some(index) = window.rows.iter().position(|row| row.name == name) {
            app.execute_command("cursor.to", serde_json::json!({ "index": index }))
                .expect("cursor");
            return;
        }
        assert!(Instant::now() < deadline, "row {name} did not appear");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn enter(app: &mut App, name: &str) {
    move_to(app, name);
    app.execute_command("nav.enter", serde_json::Value::Null)
        .expect("enter");
    settle(app);
}

fn add_favorite(app: &mut App, name: &str, folder: &Path, quick_key: Option<u8>) {
    let canonical = std::fs::canonicalize(folder).expect("canonical favorite folder");
    let path = VPath::from_os_path(&canonical).expect("favorite vpath");
    let args = quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
        record: Some(quickthorn_api::FavoriteRecord {
            quick_key,
            ..quickthorn_api::FavoriteRecord::folder(
                "",
                name,
                quickthorn_core::favorite_local_target(&path),
            )
        }),
        ..Default::default()
    }));
    app.execute_command(
        "hotlist.add",
        serde_json::to_value(args).expect("favorite args"),
    )
    .expect("hotlist.add");
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.handle_key(press(KeyCode::Char(ch), KeyModifiers::NONE));
    }
}

fn open_picker(app: &mut App) -> FeedOutcome {
    let outcome = app.handle_chord(Chord::from_str("Ctrl+D").expect("chord"));
    assert!(
        !matches!(&outcome, FeedOutcome::Failed { message } if message.contains("order 9")),
        "Ctrl+D must open the shared favorites picker, got {outcome:?}"
    );
    assert!(
        format!("{:?}", app.mode()).contains("Favorites"),
        "picker mode, got {:?}",
        app.mode()
    );
    outcome
}

#[test]
fn quick_access_6_1_palette_menu_digit_opens_actual_listing() {
    let root = tempfile::tempdir().expect("root");
    let logs = root.path().join("logs-destination");
    std::fs::create_dir(&logs).unwrap();
    std::fs::write(logs.join("quick-menu-log.txt"), b"log").unwrap();
    let mut app = open_at(root.path());
    app.handle_resize(120, 30);
    add_favorite(&mut app, "Logs", &logs, Some(2));
    let before = app.workspace_snapshot().expect("before menu");

    app.handle_chord(Chord::from_str("Ctrl+P").expect("palette chord"));
    type_text(&mut app, "hotlist.quick_menu");
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    let screen = render(&mut app, 120, 30);
    assert!(
        screen.contains("Favorites Quick Menu") && screen.contains("2 Logs"),
        "the command must render the core menu, not discard its response: {screen}"
    );
    assert_eq!(app.workspace_snapshot().expect("menu leaves panes"), before);

    app.handle_key(press(KeyCode::Char('2'), KeyModifiers::NONE));
    settle_open(&mut app);
    assert!(
        right_or_left_has(&app, PaneSide::Left, "quick-menu-log.txt"),
        "a menu digit must navigate the real pane listing"
    );
    assert!(matches!(app.mode(), crate::UiMode::Normal));
    assert!(!render(&mut app, 120, 30).contains("Search:"));
}

fn open_quick_menu(app: &mut App) {
    let outcome = app.route_resolved_command("hotlist.quick_menu".into(), serde_json::Value::Null);
    assert!(
        matches!(outcome, FeedOutcome::Executed { .. }),
        "{outcome:?}"
    );
    assert!(render(app, 120, 30).contains("Favorites Quick Menu"));
}

fn settle_open(app: &mut App) {
    wait_until(|| {
        app.handle_events(Vec::<quickthorn_api::Event>::new());
        app.folder_open.is_none()
    });
    settle(app);
}

fn core_quick_menu(app: &App) -> quickthorn_api::FolderQuickMenu {
    let context = app.query_folder_context().expect("capture");
    app.shell.with_workspace(|ws, reg, km| {
        match quickthorn_core::handle_query(Some(ws), reg, km, Query::FolderQuickMenu { context })
            .expect("core quick menu")
        {
            QueryResult::FolderQuickMenu(menu) => menu,
            other => panic!("expected quick menu, got {other:?}"),
        }
    })
}

fn mutate_current_favorite(
    app: &App,
    command: &str,
    mutation: quickthorn_api::FavoriteMutation,
) -> quickthorn_api::FavoriteMutationResult {
    let expected_revision = app.query_hotlist("").expect("current store").revision;
    match app
        .shell
        .dispatch_command(quickthorn_api::Command::Execute {
            id: command.into(),
            binding_chord: None,
            args: serde_json::to_value(quickthorn_api::FavoriteMutationArgs {
                native_variables: Default::default(),
                expected_revision,
                mutation,
            })
            .unwrap(),
        })
        .expect("mutation")
    {
        Some(QueryResult::FavoriteMutation(result)) => result,
        other => panic!("expected mutation, got {other:?}"),
    }
}

fn record_from_entry(entry: quickthorn_api::HotlistEntry) -> quickthorn_api::FavoriteRecord {
    quickthorn_api::FavoriteRecord {
        group_id: entry.group_id,
        alias: entry.alias,
        quick_key: entry.quick_key,
        ..quickthorn_api::FavoriteRecord::folder(entry.id, entry.name, entry.target)
    }
}

#[test]
fn quick_access_6_1_noncanonical_ungrouped_row_opens_current_id_without_browse_token() {
    let root = tempfile::tempdir().expect("root");
    let mut app = open_at(root.path());
    let folders: Vec<_> = ["canonical", "duplicate", "edited"]
        .into_iter()
        .map(|name| {
            let path = root.path().join(name);
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join(format!("{name}-only.txt")), b"fixture").unwrap();
            path
        })
        .collect();
    add_favorite(&mut app, "Grouped canonical", &folders[0], Some(1));
    add_favorite(&mut app, "Ungrouped menu identity", &folders[1], Some(2));
    mutate_current_favorite(
        &app,
        "hotlist.group_save",
        quickthorn_api::FavoriteMutation::SaveGroup {
            group: quickthorn_api::FavoriteGroup {
                id: String::new(),
                name: "Work".into(),
            },
        },
    );
    let window = app.query_hotlist("").unwrap();
    let mut canonical = record_from_entry(window.entries[0].clone());
    canonical.group_id = Some(window.groups[0].id.clone());
    mutate_current_favorite(
        &app,
        "hotlist.edit",
        quickthorn_api::FavoriteMutation::Edit {
            record: canonical.clone(),
        },
    );
    let mut duplicate = record_from_entry(window.entries[1].clone());
    duplicate.place = canonical.place.clone();
    mutate_current_favorite(
        &app,
        "hotlist.edit",
        quickthorn_api::FavoriteMutation::Edit {
            record: duplicate.clone(),
        },
    );
    let browse = core_row_ids(
        &app,
        FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            ..Default::default()
        },
    );
    assert_eq!(
        browse,
        vec![canonical.id.clone()],
        "Browse keeps its globally first canonical ID"
    );
    open_quick_menu(&mut app);
    let model = &app.quick_menu.as_ref().unwrap().model;
    let quickthorn_api::FolderQuickMenuSection::Ungrouped { rows } = &model.sections[0] else {
        panic!("ungrouped first");
    };
    assert_eq!(rows[0].id, duplicate.id);
    assert!(model
        .quick_keys
        .iter()
        .any(|key| key.id == canonical.id && key.slot == 1));
    duplicate.place = quickthorn_api::FavoritePlace::Folder(
        quickthorn_core::favorite_local_target(
            &VPath::from_os_path(&std::fs::canonicalize(&folders[2]).unwrap()).unwrap(),
        )
        .into(),
    );
    mutate_current_favorite(
        &app,
        "hotlist.edit",
        quickthorn_api::FavoriteMutation::Edit { record: duplicate },
    );
    let outcome = app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(outcome, FeedOutcome::Pending | FeedOutcome::Executed { .. }),
        "{outcome:?}"
    );
    settle_open(&mut app);
    assert!(right_or_left_has(&app, PaneSide::Left, "edited-only.txt"));
}

#[test]
fn quick_access_6_2_shortcut_and_picker_preserve_same_typed_repair_action() {
    let root = tempfile::tempdir().expect("root");
    let mut app = open_at(root.path());
    add_favorite(&mut app, "Repair target", root.path(), Some(1));
    let mut record = record_from_entry(app.query_hotlist("").unwrap().entries.remove(0));
    let id = record.id.clone();
    app.shell
        .dispatch_command(quickthorn_api::Command::RebindKey {
            chord: "Alt+Shift+H".into(),
            command: "hotlist.go".into(),
            args: Some(serde_json::json!({"id":id})),
        })
        .unwrap();
    record.place = quickthorn_api::FavoritePlace::Folder(
        quickthorn_api::FavoriteTarget::UnresolvedLegacy {
            path: "sftp://old-host/deep".into(),
            reason: "Choose a saved connection".into(),
        }
        .into(),
    );
    mutate_current_favorite(
        &app,
        "hotlist.edit",
        quickthorn_api::FavoriteMutation::Edit { record },
    );
    let ordinary = app
        .run_folder_command("hotlist.go", serde_json::json!({"id":id}), None)
        .unwrap_err();
    let bound = app
        .run_folder_command(
            "hotlist.go",
            serde_json::json!({"id":id}),
            Some("Alt+Shift+H".into()),
        )
        .unwrap_err();
    assert_eq!(bound.kind, ordinary.kind);
    assert_eq!(bound.target, ordinary.target);
    assert_eq!(bound.action, ordinary.action);
    let before = app.workspace_snapshot().unwrap();
    open_picker(&mut app);
    type_text(&mut app, "Repair target");
    let outcome = app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    let action = ordinary.action.expect("shared repair action");
    assert!(
        matches!(&outcome,FeedOutcome::Failed { message } if message.contains("repair") && message.contains(&action)),
        "{outcome:?}"
    );
    app.handle_key(press(KeyCode::Esc, KeyModifiers::NONE));
    let outcome = app.handle_key(press(
        KeyCode::Char('H'),
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    ));
    assert!(
        matches!(&outcome,FeedOutcome::Failed { message } if message.contains("repair") && message.contains(&action) && message.contains("Alt+Shift+H")),
        "{outcome:?}"
    );
    assert_eq!(app.workspace_snapshot().unwrap(), before);
    assert!(app.favorites.is_none());
}

#[test]
fn quick_access_6_1_activation_uses_current_id_then_refuses_closed_capture() {
    let root = tempfile::tempdir().expect("root");
    let first = root.path().join("old-target");
    let second = root.path().join("edited-target");
    for folder in [&first, &second] {
        std::fs::create_dir(folder).unwrap();
    }
    std::fs::write(second.join("edited-id-only.txt"), b"edited").unwrap();
    let mut app = open_at(root.path());
    add_favorite(&mut app, "Before edit", &first, Some(1));
    open_quick_menu(&mut app);
    let entry = app.query_hotlist("").unwrap().entries.remove(0);
    let canonical = std::fs::canonicalize(&second).unwrap();
    mutate_current_favorite(
        &app,
        "hotlist.edit",
        quickthorn_api::FavoriteMutation::Edit {
            record: quickthorn_api::FavoriteRecord {
                group_id: entry.group_id,
                alias: entry.alias,
                quick_key: entry.quick_key,
                ..quickthorn_api::FavoriteRecord::folder(
                    entry.id,
                    "After edit",
                    quickthorn_core::favorite_local_target(
                        &VPath::from_os_path(&canonical).unwrap(),
                    ),
                )
            },
        },
    );
    let outcome = app.handle_key(press(KeyCode::Char('1'), KeyModifiers::NONE));
    assert!(
        matches!(outcome, FeedOutcome::Pending | FeedOutcome::Executed { .. }),
        "{outcome:?}"
    );
    settle_open(&mut app);
    assert!(right_or_left_has(
        &app,
        PaneSide::Left,
        "edited-id-only.txt"
    ));
    app.execute_command("tab.new", serde_json::Value::Null)
        .unwrap();
    open_quick_menu(&mut app);
    app.execute_command("tab.close", serde_json::Value::Null)
        .unwrap();
    let before = app.workspace_snapshot().unwrap();
    let outcome = app.handle_key(press(KeyCode::Char('1'), KeyModifiers::NONE));
    assert!(
        matches!(&outcome, FeedOutcome::Failed { message } if message.contains("FolderTargetStale")),
        "{outcome:?}"
    );
    assert_eq!(app.workspace_snapshot().unwrap(), before);
    assert!(
        render(&mut app, 120, 30).contains("FolderTargetStale"),
        "the frozen menu must surface the typed stale error"
    );
}

#[test]
fn quick_access_6_2_missing_chord_stays_typed_and_undo_restores_same_id() {
    let root = tempfile::tempdir().expect("root");
    let dest = root.path().join("undo-target");
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dest.join("undo-id-only.txt"), b"fixture").unwrap();
    let mut app = open_at(root.path());
    add_favorite(&mut app, "Undo favorite", &dest, Some(1));
    let id = core_quick_menu(&app).quick_keys[0].id.clone();
    app.shell
        .dispatch_command(quickthorn_api::Command::RebindKey {
            chord: "Alt+Shift+H".into(),
            command: "hotlist.go".into(),
            args: Some(serde_json::json!({"id":id})),
        })
        .unwrap();
    let removed = mutate_current_favorite(
        &app,
        "hotlist.remove",
        quickthorn_api::FavoriteMutation::Remove { id: id.clone() },
    );
    let before = app.workspace_snapshot().unwrap();
    let outcome = app.handle_key(press(
        KeyCode::Char('H'),
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    ));
    assert!(
        matches!(&outcome,FeedOutcome::Failed { message } if message.contains("FavoriteNotFound") && message.contains("Alt+Shift+H")),
        "{outcome:?}"
    );
    assert!(app.favorites.is_none());
    assert_eq!(app.workspace_snapshot().unwrap(), before);
    mutate_current_favorite(
        &app,
        "hotlist.undo",
        quickthorn_api::FavoriteMutation::Undo {
            token: removed.undo_token.expect("undo token"),
        },
    );
    assert_eq!(core_quick_menu(&app).quick_keys[0].id, id);
    app.handle_key(press(
        KeyCode::Char('H'),
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    ));
    settle_open(&mut app);
    assert!(right_or_left_has(&app, PaneSide::Left, "undo-id-only.txt"));
}

#[test]
fn quick_access_6_2_unavailable_current_store_clears_marker_and_help_is_distinct() {
    let root = tempfile::tempdir().expect("root");
    let mut app = open_at(root.path());
    add_favorite(&mut app, "Current saved", root.path(), Some(1));
    let id = core_quick_menu(&app).quick_keys[0].id.clone();
    app.shell
        .dispatch_command(quickthorn_api::Command::RebindKey {
            chord: "Alt+Shift+H".into(),
            command: "hotlist.go".into(),
            args: Some(serde_json::json!({"id":id})),
        })
        .unwrap();
    let current_store = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().unwrap().path().to_path_buf());
    std::fs::write(current_store, "not valid favorite document = [").unwrap();
    let _ = app.execute_command("hotlist.refresh", serde_json::Value::Null);
    assert!(matches!(
        core_quick_menu(&app).store,
        quickthorn_api::FavoriteStoreState::Unavailable { .. }
    ));
    let screen = render(&mut app, 80, 24);
    assert!(!screen.lines().next().unwrap().contains('*'), "{screen}");
    let before = app.workspace_snapshot().unwrap();
    let outcome = app.handle_key(press(
        KeyCode::Char('H'),
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    ));
    assert!(
        matches!(&outcome,FeedOutcome::Failed { message } if message.contains("HotlistSyntax") && message.contains("Alt+Shift+H")),
        "{outcome:?}"
    );
    assert!(app.favorites.is_none());
    assert_eq!(app.workspace_snapshot().unwrap(), before);
    app.route_resolved_command("ui.help_open".into(), serde_json::Value::Null);
    type_text(&mut app, "hotlist.go");
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    let screen = render(&mut app, 120, 24);
    assert!(
        screen.contains("unavailable") && screen.contains(&id),
        "{screen}"
    );
}

#[test]
fn quick_menu_says_favorites_are_unavailable_and_lists_no_visited_folder() {
    let root = tempfile::tempdir().expect("root");
    let visited = root.path().join("visited-only");
    std::fs::create_dir(&visited).unwrap();
    let mut app = open_at(root.path());
    add_favorite(&mut app, "Current saved", root.path(), Some(1));
    for folder in [visited.as_path(), root.path()] {
        let folder = VPath::from_os_path(&std::fs::canonicalize(folder).unwrap()).unwrap();
        app.shell
            .with_workspace(|ws, _, _| ws.navigate(PaneSide::Left, folder))
            .unwrap();
        settle(&app);
    }
    let current_store = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().unwrap().path().to_path_buf());
    std::fs::write(current_store, "not valid favorite document = [").unwrap();
    let _ = app.execute_command("hotlist.refresh", serde_json::Value::Null);
    open_quick_menu(&mut app);
    let screen = render(&mut app, 120, 24);
    assert!(screen.contains("Favorites unavailable:"), "{screen}");
    assert!(screen.contains("More (0)"), "{screen}");
    let menu = app.quick_menu.as_ref().expect("menu");
    assert!(menu.model.sections.is_empty(), "{:?}", menu.model.sections);
    let listed = &screen[..screen.find("More (0)").unwrap()];
    assert!(!listed.contains("visited-only"), "{screen}");
}

#[test]
fn quick_access_6_1_core_rows_hidden_slot_and_frozen_observation() {
    let root = tempfile::tempdir().expect("root");
    let mut app = open_at(root.path());
    for index in 0..14 {
        let folder = root.path().join(format!("target-{index:02}"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join(format!("only-{index:02}.txt")), b"fixture").unwrap();
        add_favorite(
            &mut app,
            &format!("MENU-{index:02}"),
            &folder,
            (index == 13).then_some(9),
        );
    }
    let late = root.path().join("late-distinct-target");
    std::fs::create_dir(&late).unwrap();
    let menu = core_quick_menu(&app);
    let expected_rows: Vec<_> = menu
        .sections
        .iter()
        .flat_map(|section| match section {
            quickthorn_api::FolderQuickMenuSection::Ungrouped { rows }
            | quickthorn_api::FolderQuickMenuSection::Group { rows, .. }
            | quickthorn_api::FolderQuickMenuSection::Project { rows, .. } => rows,
        })
        .collect();
    assert!(
        menu.favorites_omitted > 0,
        "fixture must exercise the actual cap"
    );
    let hidden = menu
        .quick_keys
        .iter()
        .find(|key| key.slot == 9)
        .expect("full slot map");
    assert!(!expected_rows
        .iter()
        .any(|row| row.favorite_id.as_deref() == Some(&hidden.id)));
    open_quick_menu(&mut app);
    let before = render(&mut app, 120, 30);
    let mut previous = 0;
    for row in expected_rows {
        let index = before
            .find(&row.name)
            .unwrap_or_else(|| panic!("missing {}: {before}", row.name));
        assert!(index >= previous, "menu must retain core row order");
        previous = index;
    }
    assert!(
        before.contains(&format!("More ({})", menu.favorites_omitted)),
        "{before}"
    );
    add_favorite(&mut app, "LATE-ADDITION", &late, None);
    let current = core_quick_menu(&app);
    assert_ne!(
        current.store_revision, menu.store_revision,
        "the current store mutation must land before checking the frozen observation"
    );
    assert_ne!(current, menu);
    assert_eq!(
        app.quick_menu.as_ref().expect("menu").model,
        menu,
        "an open menu retains the complete core observation while underlying listings can update"
    );
    assert!(!render(&mut app, 120, 30).contains("LATE-ADDITION"));
    app.handle_key(press(KeyCode::Char('9'), KeyModifiers::NONE));
    settle_open(&mut app);
    assert!(right_or_left_has(&app, PaneSide::Left, "only-13.txt"));
}

#[test]
fn quick_access_6_1_resize_preserves_duplicate_label_identity_and_printables_only_focus() {
    let root = tempfile::tempdir().expect("root");
    // Create the fixture before the app opens: a folder created afterwards is
    // picked up by the directory watcher at an arbitrary later moment, which
    // would change the pane totals between `before` and the later comparison.
    for name in ["first", "second"] {
        let folder = root.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join(format!("{name}-only.txt")), b"fixture").unwrap();
    }
    let mut app = open_at(root.path());
    for name in ["first", "second"] {
        add_favorite(&mut app, "Duplicate", &root.path().join(name), None);
    }
    let before = app.workspace_snapshot().expect("before");
    open_quick_menu(&mut app);
    app.handle_key(press(KeyCode::Home, KeyModifiers::NONE));
    app.handle_key(press(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(press(KeyCode::Char('d'), KeyModifiers::NONE));
    assert_eq!(
        app.workspace_snapshot().expect("printable only focuses"),
        before
    );
    // Select the second same-label row again independently of typeahead cycling.
    app.handle_key(press(KeyCode::Home, KeyModifiers::NONE));
    app.handle_key(press(KeyCode::Down, KeyModifiers::NONE));
    app.handle_resize(80, 18);
    assert!(render(&mut app, 80, 18).contains("Favorites Quick Menu"));
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    settle_open(&mut app);
    assert!(right_or_left_has(&app, PaneSide::Left, "second-only.txt"));
    assert!(!right_or_left_has(&app, PaneSide::Left, "first-only.txt"));
    open_quick_menu(&mut app);
    let before_close = app.workspace_snapshot().expect("before close");
    app.handle_key(press(KeyCode::Esc, KeyModifiers::NONE));
    assert!(matches!(app.mode(), crate::UiMode::Normal));
    assert_eq!(
        app.workspace_snapshot().expect("Escape is local"),
        before_close
    );
    open_quick_menu(&mut app);
    app.handle_resize(10, 3);
    render(&mut app, 10, 3);
    assert!(
        matches!(app.mode(), crate::UiMode::Normal),
        "an unrenderable menu closes cleanly"
    );
}

#[test]
fn quick_access_6_1_more_preserves_original_capture_after_active_pane_changes() {
    let root = tempfile::tempdir().expect("root");
    let mut app = open_at(root.path());
    let context = app.query_folder_context().expect("original capture");
    open_quick_menu(&mut app);
    app.execute_command("panel.switch", serde_json::Value::Null)
        .expect("external pane switch");
    assert_ne!(
        app.query_folder_context().expect("changed capture"),
        context
    );
    app.handle_key(press(KeyCode::End, KeyModifiers::NONE));
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    let picker = app
        .favorites
        .as_ref()
        .expect("More opens the existing picker");
    assert_eq!(picker.context(), &context);
    assert_eq!(picker.search_args().source, FolderSearchSource::Favorites);
    assert!(picker.search_args().text.is_empty());
}

#[test]
fn quick_access_6_1_user_binding_and_terminal_scoped_slot_navigate() {
    let root = tempfile::tempdir().expect("root");
    let folder = root.path().join("scoped-slot-target");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("scoped-slot-only.txt"), b"fixture").unwrap();
    let mut app = open_at(root.path());
    add_favorite(&mut app, "Scoped target", &folder, Some(2));
    app.shell
        .dispatch_command(quickthorn_api::Command::RebindKey {
            chord: "F11".into(),
            command: "hotlist.quick_menu".into(),
            args: None,
        })
        .unwrap();
    app.handle_key(press(KeyCode::F(11), KeyModifiers::NONE));
    let menu = app.quick_menu.as_ref().expect("user binding renders menu");
    assert_eq!(menu.model.bindings.quick_key_modifier, "Ctrl");
    app.handle_key(press(KeyCode::Char('2'), KeyModifiers::CONTROL));
    settle_open(&mut app);
    assert!(right_or_left_has(
        &app,
        PaneSide::Left,
        "scoped-slot-only.txt"
    ));
}

#[test]
fn quick_access_6_1_a_visited_folder_stays_out_and_the_build_does_no_io() {
    let root = tempfile::tempdir().unwrap();
    let recent = root.path().join("recent-observed");
    let saved = root.path().join("saved-other");
    for folder in [&recent, &saved] {
        std::fs::create_dir(folder).unwrap();
    }
    std::fs::write(recent.join("observed-recent-only.txt"), b"fixture").unwrap();
    let mut app = open_at(root.path());
    enter(&mut app, "recent-observed");
    app.execute_command("nav.parent", serde_json::Value::Null)
        .unwrap();
    settle(&app);
    add_favorite(&mut app, "Saved other", &saved, None);
    let counter = mount_counter(&mut app, &recent);
    open_quick_menu(&mut app);
    assert_eq!(
        counter.lists.load(Ordering::SeqCst) + counter.metadata.load(Ordering::SeqCst),
        0,
        "building and painting the menu cannot probe its cached destinations"
    );
    let screen = render(&mut app, 100, 24);
    assert!(screen.contains("Saved other"), "{screen}");
    let menu = serde_json::to_string(&app.quick_menu.as_ref().unwrap().model.sections).unwrap();
    assert!(!menu.contains("recent-observed"), "{menu}");
}

#[test]
fn quick_access_6_2_saved_header_uses_typed_state_and_keeps_path_at_80_and_120() {
    let root = tempfile::tempdir().expect("root");
    let unsaved = root.path().join("unsaved-folder");
    std::fs::create_dir(&unsaved).unwrap();
    let mut app = open_at(root.path());
    let before: Vec<_> = [80, 120]
        .into_iter()
        .map(|width| render(&mut app, width, 24))
        .collect();
    let label = "Docs saved folder with a deliberately long descriptive label";
    add_favorite(&mut app, label, root.path(), Some(1));
    let context = app.query_folder_context().expect("context");
    let chrome = app.shell.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(
            Some(ws),
            reg,
            km,
            Query::PaneChrome {
                tab: context.source.tab,
            },
        )
        .expect("typed chrome")
    });
    assert!(matches!(
        chrome,
        QueryResult::PaneChrome(quickthorn_api::PaneChromeSnapshot {
            saved_folder: Some(quickthorn_api::SavedFolderState::Saved { .. }),
            ..
        })
    ));
    for (index, width) in [80, 120].into_iter().enumerate() {
        let screen = render(&mut app, width, 24);
        let header = screen.lines().next().expect("header");
        assert!(header.contains('*') && header.contains("Docs"), "{screen}");
        assert!(
            !header.contains(label),
            "the long label must truncate at pane width"
        );
        assert_eq!(
            screen.lines().nth(1),
            before[index].lines().nth(1),
            "the saved label must not displace path information"
        );
        println!("saved-header-{width}x24:\n{screen}");
    }
    enter(&mut app, "unsaved-folder");
    let screen = render(&mut app, 80, 24);
    assert!(
        !screen
            .lines()
            .next()
            .expect("header")
            .chars()
            .take(40)
            .any(|ch| ch == '*'),
        "{screen}"
    );
}

#[test]
fn quick_access_6_2_narrow_saved_header_retains_marker_before_label() {
    let root = tempfile::tempdir().expect("root");
    let mut app = open_at(root.path());
    let before = render(&mut app, 24, 12);
    add_favorite(&mut app, "A long saved label", root.path(), Some(1));
    let screen = render(&mut app, 24, 12);
    assert!(
        screen.lines().next().unwrap().contains('*'),
        "the supported single pane keeps its saved marker: {screen}"
    );
    assert_eq!(screen.lines().nth(1), before.lines().nth(1));
}

#[test]
fn quick_access_6_2_pending_folder_open_keeps_real_app_input_and_render_progressing() {
    struct Release(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);
    impl Release {
        fn release(&self) {
            let (lock, ready) = &*self.0;
            *lock.lock().unwrap() = true;
            ready.notify_all();
        }
    }
    impl Drop for Release {
        fn drop(&mut self) {
            self.release();
        }
    }
    for (from_menu, finish) in [
        (false, "complete"),
        (true, "complete"),
        (false, "cancel"),
        (true, "cancel"),
        (false, "stale"),
        (true, "stale"),
        (false, "missing"),
    ] {
        let root = tempfile::tempdir().expect("root");
        let folder = root.path().join("held-target");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("held-open-only.txt"), b"fixture").unwrap();
        let mut app = open_at(root.path());
        add_favorite(&mut app, "Held favorite", &folder, Some(1));
        let id = core_quick_menu(&app).quick_keys[0].id.clone();
        app.shell
            .dispatch_command(quickthorn_api::Command::RebindKey {
                chord: "Alt+Shift+H".into(),
                command: "hotlist.go".into(),
                args: Some(serde_json::json!({"id":id})),
            })
            .unwrap();
        let path = VPath::from_os_path(&std::fs::canonicalize(&folder).unwrap()).unwrap();
        let (inner, base) = app
            .shell
            .with_workspace(|ws, _, _| ws.mounted_provider().resolve(&path).unwrap());
        let release = Release(Arc::new((
            std::sync::Mutex::new(false),
            std::sync::Condvar::new(),
        )));
        let counter = Arc::new(CallCounter {
            inner,
            base,
            lists: AtomicUsize::new(0),
            metadata: AtomicUsize::new(0),
            gate: Some(release.0.clone()),
        });
        app.shell
            .with_workspace_mut(|ws, _| ws.mounted_provider().mount(path, counter.clone()));
        if finish == "stale" {
            app.execute_command("tab.new", serde_json::Value::Null)
                .unwrap();
            settle_open(&mut app);
        }
        if from_menu {
            open_quick_menu(&mut app);
        }
        let before = app.workspace_snapshot().unwrap();
        let outcome = if from_menu {
            app.handle_key(press(KeyCode::Char('1'), KeyModifiers::NONE))
        } else {
            app.handle_key(press(
                KeyCode::Char('H'),
                KeyModifiers::ALT | KeyModifiers::SHIFT,
            ))
        };
        assert_eq!(
            outcome,
            FeedOutcome::Pending,
            "held provider must return control without claiming completion"
        );
        wait_until(|| counter.metadata.load(Ordering::SeqCst) == 1);
        app.handle_resize(80, 24);
        app.handle_events(Vec::<quickthorn_api::Event>::new());
        assert_eq!(
            app.workspace_snapshot().unwrap(),
            before,
            "the gate really retains Pending"
        );
        if from_menu {
            assert!(render(&mut app, 80, 24).contains("Held favorite"));
        }
        // Open Help directly: Escape now intentionally cancels a menu-owned
        // pending open (R13), covered separately with a gated provider.
        app.route_resolved_command("ui.help_open".into(), serde_json::Value::Null);
        assert!(
            render(&mut app, 80, 24).starts_with("Help"),
            "input and drawing must progress while the provider is held"
        );
        if finish == "cancel" {
            let intent = app.folder_open.as_ref().unwrap().intent.clone();
            app.execute_command("folders.cancel", serde_json::json!({"intent":intent}))
                .unwrap();
            app.handle_events(Vec::<quickthorn_api::Event>::new());
            assert!(
                app.folder_open.is_none(),
                "real cancellation must retire the pending owner before release"
            );
        } else if finish == "stale" {
            app.execute_command("tab.close", serde_json::Value::Null)
                .unwrap();
        } else if finish == "missing" {
            std::fs::remove_file(folder.join("held-open-only.txt")).unwrap();
            std::fs::remove_dir(&folder).unwrap();
        }
        release.release();
        settle_open(&mut app);
        assert!(
            matches!(app.mode(), crate::UiMode::Help),
            "completion must not steal a newer surface's focus"
        );
        app.handle_key(press(KeyCode::Esc, KeyModifiers::NONE));
        if finish == "complete" {
            assert!(right_or_left_has(
                &app,
                PaneSide::Left,
                "held-open-only.txt"
            ));
        } else {
            assert!(
                !pane_facts(&app, PaneSide::Left)
                    .path
                    .contains("held-target"),
                "failed/cancelled/stale work must never navigate"
            );
            if finish == "stale" {
                assert!(
                    app.last_error
                        .as_ref()
                        .is_some_and(|error| error.contains("FolderTargetStale")),
                    "{:?}",
                    app.last_error
                );
            }
            if finish == "missing" {
                assert!(
                    app.last_error
                        .as_ref()
                        .is_some_and(|error| error.contains("Alt+Shift+H")),
                    "late failure retains the actual chord: {:?}",
                    app.last_error
                );
            }
        }
    }
}

#[test]
fn quick_access_6_2_raw_go_validation_precedes_picker_and_preserves_context_mode() {
    let root = tempfile::tempdir().expect("root");
    let dest = root.path().join("other-destination");
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dest.join("captured-other-only.txt"), b"fixture").unwrap();
    let mut app = open_at(root.path());
    add_favorite(&mut app, "Other destination", &dest, None);
    let context = app.query_folder_context().expect("context");
    let before = app.workspace_snapshot().expect("before");
    for args in [
        serde_json::json!([]),
        serde_json::json!("bad"),
        serde_json::json!({"id":3}),
        serde_json::json!({"mode":"nonsense"}),
        serde_json::json!({"path":"/invented"}),
    ] {
        let outcome = app.route_resolved_command("hotlist.go".into(), args.clone());
        assert!(
            matches!(outcome, FeedOutcome::Failed { .. }),
            "invalid {args} must not open a picker: {outcome:?}"
        );
        assert!(matches!(app.mode(), crate::UiMode::Normal));
        assert!(app.favorites.is_none());
        assert_eq!(app.workspace_snapshot().expect("unchanged"), before);
    }
    app.execute_command("panel.switch", serde_json::Value::Null)
        .expect("switch");
    let outcome = app.route_resolved_command(
        "hotlist.go".into(),
        serde_json::json!({"context":context,"mode":"other"}),
    );
    assert!(
        matches!(outcome, FeedOutcome::Pending | FeedOutcome::Executed { .. }),
        "{outcome:?}"
    );
    assert_eq!(app.favorites.as_ref().expect("picker").context(), &context);
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    settle_open(&mut app);
    assert!(right_or_left_has(
        &app,
        PaneSide::Right,
        "captured-other-only.txt"
    ));
    assert!(!right_or_left_has(
        &app,
        PaneSide::Left,
        "captured-other-only.txt"
    ));
}

#[test]
fn quick_access_6_2_shared_favorite_chord_opens_listing_without_picker() {
    let root = tempfile::tempdir().expect("root");
    let dest = root.path().join("shortcut-destination");
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dest.join("favorite-chord-only.txt"), b"fixture").unwrap();
    let mut app = open_at(root.path());
    add_favorite(&mut app, "Quickthorn", &dest, Some(1));
    let id = core_quick_menu(&app).quick_keys[0].id.clone();
    app.shell
        .dispatch_command(quickthorn_api::Command::RebindKey {
            chord: "Alt+Shift+H".into(),
            command: "hotlist.go".into(),
            args: Some(serde_json::json!({"id":id})),
        })
        .expect("shared persisted rebind");
    let outcome = app.handle_key(press(
        KeyCode::Char('H'),
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    ));
    assert!(
        matches!(outcome, FeedOutcome::Pending | FeedOutcome::Executed { .. }),
        "{outcome:?}"
    );
    settle_open(&mut app);
    assert!(right_or_left_has(
        &app,
        PaneSide::Left,
        "favorite-chord-only.txt"
    ));
    assert!(matches!(app.mode(), crate::UiMode::Normal));
    assert!(app.favorites.is_none());
    app.route_resolved_command("ui.help_open".into(), serde_json::Value::Null);
    type_text(&mut app, "hotlist.go");
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    let help = render(&mut app, 120, 24);
    assert!(
        help.lines()
            .any(|line| line.contains("Alt+Shift+H") && line.contains("Quickthorn")),
        "{help}"
    );
}

#[test]
fn quick_access_6_2_help_retains_missing_displaced_and_undeliverable_captures() {
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app_with_keymap(root.path(),
        "[[binding]]\nchord = \"F2, H\"\ncommand = \"hotlist.go\"\nargs = { id = \"missing-prefix\" }\n\n[[binding]]\nchord = \"Meta+H\"\ncommand = \"hotlist.go\"\nargs = { id = \"missing-meta\" }\n");
    let resolved = app
        .resolve_sequence(&["F2".into()])
        .expect("actual terminal prefix");
    assert!(
        matches!(resolved, quickthorn_api::ChordResolution::Command { id, .. } if id == "queue.panel_open"),
        "fixture must really be displaced"
    );
    app.route_resolved_command("ui.help_open".into(), serde_json::Value::Null);
    type_text(&mut app, "hotlist.go");
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    for width in [80, 120] {
        let screen = render(&mut app, width, 24);
        assert!(
            screen.lines().any(|line| line.contains("F2, H")
                && line.contains("missing-prefix")
                && line.contains("displaced")),
            "{screen}"
        );
        assert!(
            screen.lines().any(|line| line.contains("Meta+H")
                && line.contains("missing-meta")
                && line.contains("undeliverable")),
            "{screen}"
        );
        assert!(screen.contains("missing"), "{screen}");
        println!("favorite-help-{width}x24:\n{screen}");
    }
    let mut exact = crate::test_support::open_isolated_app_with_keymap(root.path(),
        "[[binding]]\nchord = \"F2\"\ncommand = \"hotlist.go\"\nargs = { id = \"missing-exact\" }\n");
    assert!(
        matches!(exact.resolve_sequence(&["F2".into()]).unwrap(), quickthorn_api::ChordResolution::Command { id, .. } if id == "hotlist.go")
    );
    exact.route_resolved_command("ui.help_open".into(), serde_json::Value::Null);
    type_text(&mut exact, "hotlist.go");
    exact.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    let screen = render(&mut exact, 80, 24);
    assert!(screen.contains("missing-exact"), "{screen}");
    assert!(
        !screen.contains("displaced"),
        "exact user binding wins: {screen}"
    );
}

#[test]
fn quick_access_6_2_help_scrolls_every_retained_capture_and_returns_from_end() {
    let root = tempfile::tempdir().unwrap();
    let source: String = ('A'..='Z').map(|ch| format!("[[binding]]\nchord = \"Alt+Shift+{ch}\"\ncommand = \"hotlist.go\"\nargs = {{ id = \"missing-{ch}\" }}\n\n")).collect();
    let mut app = crate::test_support::open_isolated_app_with_keymap(root.path(), &source);
    app.route_resolved_command("ui.help_open".into(), serde_json::Value::Null);
    type_text(&mut app, "hotlist.go");
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    render(&mut app, 80, 10);
    app.handle_key(press(KeyCode::End, KeyModifiers::NONE));
    let end = render(&mut app, 80, 10);
    assert!(
        end.contains("missing-Z"),
        "the final retained binding must be inspectable: {end}"
    );
    app.handle_key(press(KeyCode::Up, KeyModifiers::NONE));
    let previous = render(&mut app, 80, 10);
    assert_ne!(
        end, previous,
        "scrolling back from End must move the actual binding cells"
    );
    let last_row = end.lines().rev().nth(1).unwrap().trim();
    assert!(!previous.lines().any(|line| line.trim() == last_row));
}

fn core_row_ids(app: &App, args: FolderSearchArgs) -> Vec<String> {
    app.shell.with_workspace(|ws, reg, km| {
        match quickthorn_core::handle_query(Some(ws), reg, km, Query::FolderSearch { query: args })
            .expect("folder search")
        {
            QueryResult::FolderSearch(window) => {
                window.rows.into_iter().map(|row| row.id).collect()
            }
            other => panic!("expected FolderSearch, got {other:?}"),
        }
    })
}

fn wait_until(mut probe: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !probe() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for favorites work"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn favorites_6_6_ctrl_d_opens_search_and_keeps_the_workspace() {
    let root = tempfile::tempdir().expect("root");
    std::fs::write(root.path().join("alpha.txt"), b"a").unwrap();
    let mut app = open_at(root.path());
    app.handle_resize(100, 24);
    let before = app.workspace_snapshot().expect("before");
    open_picker(&mut app);
    assert_eq!(app.workspace_snapshot().expect("after"), before);
    let screen = render(&mut app, 100, 24);
    assert!(
        screen.contains("Search:"),
        "search-first picker must show the query field: {screen}"
    );
    assert!(
        screen.contains("Ctrl+O") && screen.contains("Ctrl+N") && screen.contains("Ctrl+E"),
        "terminal-safe pane actions must be visible when desktop modifiers are not: {screen}"
    );
    assert!(
        screen.contains("Ctrl+1"),
        "terminal-safe quick keys must be visible: {screen}"
    );
}

#[test]
fn favorites_6_6_other_pane_keeps_source_folder_focus_and_selection() {
    let root = tempfile::tempdir().expect("root");
    let source = root.path().join("source-dir");
    let dest = root.path().join("dest-dir");
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(source.join("keep-selected.txt"), b"keep").unwrap();
    std::fs::write(dest.join("dest-only.txt"), b"dest").unwrap();
    let mut app = open_at(root.path());
    app.handle_resize(100, 24);
    enter(&mut app, "source-dir");
    move_to(&mut app, "keep-selected.txt");
    app.execute_command(
        "select.pattern",
        serde_json::json!({"pattern": "keep-selected.txt"}),
    )
    .expect("select");
    let source_before = pane_facts(&app, PaneSide::Left);
    let active = app.workspace_snapshot().expect("active").active_side;
    add_favorite(&mut app, "Dest Folder", &dest, None);
    open_picker(&mut app);
    type_text(&mut app, "Dest");
    app.handle_key(press(KeyCode::Char('o'), KeyModifiers::CONTROL));
    wait_until(|| {
        app.handle_events([]);
        pane_facts(&app, PaneSide::Right).path.contains("dest-dir")
    });
    settle(&app);
    let right = pane_facts(&app, PaneSide::Right);
    let left = pane_facts(&app, PaneSide::Left);
    assert!(
        right
            .cursor_name
            .as_deref()
            .map(|name| name == "dest-only.txt")
            .unwrap_or(false)
            || right_names_contain(&app, "dest-only.txt"),
        "other pane must list the captured destination, got path {} cursor {:?}",
        right.path,
        right.cursor_name
    );
    assert!(right.path.contains("dest-dir"), "right path {}", right.path);
    assert_eq!(left.path, source_before.path);
    assert_eq!(left.tab, source_before.tab);
    assert_eq!(left.cursor_name, source_before.cursor_name);
    assert_eq!(left.selected, source_before.selected);
    assert_eq!(app.workspace_snapshot().expect("focus").active_side, active);
    assert!(
        left.selected.iter().any(|name| name == "keep-selected.txt"),
        "source selection lost: {:?}",
        left.selected
    );
}

fn right_names_contain(app: &App, name: &str) -> bool {
    let facts = pane_facts(app, PaneSide::Right);
    let snapshot = app.workspace_snapshot().expect("workspace");
    let pane = pane_snapshot(&snapshot, PaneSide::Right);
    let window = app
        .shell
        .with_workspace(|ws, reg, km| {
            query_list_window(
                ws,
                reg,
                km,
                pane.active_tab,
                &WindowRequest { offset: 0, len: 64 },
            )
        })
        .expect("right window");
    let _ = facts;
    window.rows.iter().any(|row| row.name == name)
}

#[test]
fn favorites_6_6_resize_keeps_duplicate_label_and_bounds_the_query() {
    let root = tempfile::tempdir().expect("root");
    let parent = root.path().join("long-favorite-folder-".repeat(4));
    let side_a = parent.join("marker-a-path");
    let side_b = parent.join("marker-b-path");
    std::fs::create_dir_all(&side_a).unwrap();
    std::fs::create_dir_all(&side_b).unwrap();
    std::fs::write(side_a.join("from-a.txt"), b"a").unwrap();
    std::fs::write(side_b.join("from-b.txt"), b"b").unwrap();
    let mut app = open_at(root.path());
    add_favorite(&mut app, "QQ-label", &side_a, None);
    add_favorite(&mut app, "QQ-label", &side_b, None);
    app.handle_resize(90, 12);
    open_picker(&mut app);
    type_text(&mut app, "QQ");
    app.handle_key(press(KeyCode::Down, KeyModifiers::NONE));
    let selected_target = quickthorn_vfs::VPath::from_os_path(&side_b)
        .unwrap()
        .display();
    let target_lines = crate::presentation::wrap(&selected_target, 90 - 4);
    let shows_target = |screen: &str| {
        let lines: Vec<_> = screen.lines().collect();
        lines.windows(target_lines.len()).any(|rows| {
            rows.iter()
                .zip(&target_lines)
                .enumerate()
                .all(|(index, (row, part))| {
                    row.strip_prefix(if index == 0 { "  " } else { "    " })
                        .and_then(|row| row.strip_prefix(part.as_str()))
                        .is_some_and(|padding| padding.chars().all(|ch| ch == ' '))
                })
        })
    };
    let before_resize = render(&mut app, 90, 12);
    assert!(
        shows_target(&before_resize),
        "full target of the second duplicate must be inspectable: {before_resize}"
    );
    assert!(
        before_resize.contains("Search: QQ"),
        "query must stay visible: {before_resize}"
    );
    app.handle_resize(90, 18);
    let after_resize = render(&mut app, 90, 18);
    assert!(
        after_resize.contains("Search: QQ") && shows_target(&after_resize),
        "resize must keep the query and the selected full target: {after_resize}"
    );
    let small = requested_len_from_screen(&before_resize);
    let large = requested_len_from_screen(&after_resize);
    assert_eq!(
        large.saturating_sub(small),
        u32::from(18u16 - 12u16),
        "query length must follow the viewport delta, small {small} large {large}"
    );
    assert!(
        large < 50,
        "a 18-row terminal must not request the default 50-row page, got {large}"
    );
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    wait_until(|| {
        app.handle_events([]);
        pane_facts(&app, PaneSide::Left)
            .path
            .contains("marker-b-path")
    });
    assert!(
        right_or_left_has(&app, PaneSide::Left, "from-b.txt"),
        "opening after resize must reach the selected duplicate, not the other label"
    );
}

fn requested_len_from_screen(screen: &str) -> u32 {
    let line = screen
        .lines()
        .find_map(|line| line.trim().strip_prefix("Rows:"))
        .expect("picker must report the bounded query length it requested");
    line.trim().parse().expect("row length")
}

fn right_or_left_has(app: &App, side: PaneSide, name: &str) -> bool {
    let snapshot = app.workspace_snapshot().expect("workspace");
    let pane = pane_snapshot(&snapshot, side);
    let window = app
        .shell
        .with_workspace(|ws, reg, km| {
            query_list_window(
                ws,
                reg,
                km,
                pane.active_tab,
                &WindowRequest { offset: 0, len: 64 },
            )
        })
        .expect("window");
    window.rows.iter().any(|row| row.name == name)
}

#[test]
fn favorites_6_6_quick_key_opens_off_page_favorite() {
    let root = tempfile::tempdir().expect("root");
    let mut folders = Vec::new();
    for index in 0..4 {
        let folder = root.path().join(format!("fill-{index}"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join(format!("fill-file-{index}.txt")), b"f").unwrap();
        folders.push(folder);
    }
    let slot = root.path().join("slot-dir");
    std::fs::create_dir(&slot).unwrap();
    std::fs::write(slot.join("slot-only.txt"), b"slot").unwrap();
    let mut app = open_at(root.path());
    for (index, folder) in folders.iter().enumerate() {
        add_favorite(&mut app, &format!("Fill{index}"), folder, None);
    }
    add_favorite(&mut app, "SlotTarget", &slot, Some(1));
    app.handle_resize(80, 8);
    open_picker(&mut app);
    let screen = render(&mut app, 80, 8);
    assert!(
        !screen.contains("SlotTarget"),
        "the quick-key favorite must sit outside this viewport: {screen}"
    );
    app.handle_key(press(KeyCode::Char('1'), KeyModifiers::CONTROL));
    wait_until(|| {
        app.handle_events([]);
        pane_facts(&app, PaneSide::Left).path.contains("slot-dir")
    });
    assert!(
        right_or_left_has(&app, PaneSide::Left, "slot-only.txt"),
        "Ctrl+1 must open the saved quick-key target, not the visible row"
    );
}

#[test]
fn favorites_6_6_warm_search_does_not_call_the_target_provider() {
    let root = tempfile::tempdir().expect("root");
    let dest = root.path().join("warm-dest");
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dest.join("warm-file.txt"), b"w").unwrap();
    let mut app = open_at(root.path());
    add_favorite(&mut app, "WarmPlace", &dest, None);
    let counter = mount_counter(&mut app, &dest);
    app.handle_resize(80, 16);
    open_picker(&mut app);
    type_text(&mut app, "Warm");
    let _ = render(&mut app, 80, 16);
    assert_eq!(
        counter.lists.load(Ordering::SeqCst),
        0,
        "warm search must not list the favorite target"
    );
    assert_eq!(
        counter.metadata.load(Ordering::SeqCst),
        0,
        "warm search must not stat the favorite target"
    );
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    wait_until(|| {
        app.handle_events([]);
        counter.lists.load(Ordering::SeqCst) + counter.metadata.load(Ordering::SeqCst) > 0
    });
    let expected_path = VPath::from_os_path(&std::fs::canonicalize(&dest).expect("favorite path"))
        .expect("logical favorite path")
        .display();
    wait_until(|| {
        app.handle_events([]);
        pane_facts(&app, PaneSide::Left).path == expected_path
            && right_or_left_has(&app, PaneSide::Left, "warm-file.txt")
    });
    assert!(
        right_or_left_has(&app, PaneSide::Left, "warm-file.txt"),
        "opening the same favorite must still reach its folder"
    );
}

struct CallCounter {
    inner: Arc<dyn VfsProvider + Send + Sync>,
    base: VPath,
    lists: AtomicUsize,
    metadata: AtomicUsize,
    gate: Option<Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
}

fn mount_counter(app: &mut App, folder: &Path) -> Arc<CallCounter> {
    let canonical = std::fs::canonicalize(folder).expect("canonical");
    let root = VPath::from_os_path(&canonical).expect("vpath");
    let (inner, base) = app
        .shell
        .with_workspace(|ws, _, _| ws.mounted_provider().resolve(&root).expect("provider"));
    let counter = Arc::new(CallCounter {
        inner,
        base,
        lists: AtomicUsize::new(0),
        metadata: AtomicUsize::new(0),
        gate: None,
    });
    app.shell
        .with_workspace_mut(|ws, _| ws.mounted_provider().mount(root, counter.clone()));
    counter
}

impl CallCounter {
    fn absolute(&self, relative: &VPath) -> VPath {
        let mut path = self.base.clone();
        for segment in relative.segments() {
            path.push(segment.clone());
        }
        path
    }
}

impl VfsProvider for CallCounter {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }

    fn list(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        self.inner.list(&self.absolute(path), opts)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.metadata.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.gate {
            let (lock, ready) = &**gate;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = ready.wait(released).unwrap();
            }
        }
        self.inner.metadata(&self.absolute(path))
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.inner.read(&self.absolute(path))
    }

    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::WatchStream> {
        self.inner.watch(&self.absolute(path))
    }

    fn to_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<PathBuf> {
        self.inner.to_os_path(&self.absolute(path))
    }

    fn project_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<PathBuf> {
        self.inner.project_os_path(&self.absolute(path))
    }
}

#[test]
fn favorites_6_6_source_filters_follow_saved_order_not_a_terminal_sort() {
    let root = tempfile::tempdir().expect("root");
    let zeta = root.path().join("zeta-dir");
    let alpha = root.path().join("alpha-dir");
    let recent = root.path().join("recent-only");
    std::fs::create_dir(&zeta).unwrap();
    std::fs::create_dir(&alpha).unwrap();
    std::fs::create_dir(&recent).unwrap();
    std::fs::write(zeta.join("zeta.txt"), b"z").unwrap();
    std::fs::write(alpha.join("alpha.txt"), b"a").unwrap();
    std::fs::write(recent.join("recent.txt"), b"r").unwrap();
    let mut app = open_at(root.path());
    add_favorite(&mut app, "zeta-label", &zeta, None);
    add_favorite(&mut app, "alpha-label", &alpha, None);
    enter(&mut app, "recent-only");
    app.execute_command("nav.parent", serde_json::Value::Null)
        .expect("parent");
    settle(&app);
    app.handle_resize(100, 24);
    open_picker(&mut app);
    let favorites = render(&mut app, 100, 24);
    assert!(
        favorites.contains("[Favorites]") && !favorites.contains("recent-only"),
        "favorites filter must drop the recent-only folder: {favorites}"
    );
    let zeta_at = favorites.find("zeta-label").expect("zeta");
    let alpha_at = favorites.find("alpha-label").expect("alpha");
    assert!(
        zeta_at < alpha_at,
        "favorites filter must not re-sort: {favorites}"
    );
    app.handle_key(press(KeyCode::F(2), KeyModifiers::NONE));
    let recent_screen = render(&mut app, 100, 24);
    assert!(
        recent_screen.contains("[Recent]") && recent_screen.contains("recent-only"),
        "recent filter must show the visited folder: {recent_screen}"
    );
    let picker_ids = row_ids_from_screen(&recent_screen);
    let core_ids = core_row_ids(
        &app,
        FolderSearchArgs {
            context: None,
            alias_len: 20,
            text: String::new(),
            source: FolderSearchSource::Recent,
            offset: 0,
            len: requested_len_from_screen(&recent_screen),
            expected_revision: None,
            mode: quickthorn_api::FolderSearchMode::Browse,
            generation: 0,
            outline: true,
        },
    );
    assert_eq!(
        picker_ids, core_ids,
        "terminal must display core's recent order"
    );
}

fn row_ids_from_screen(screen: &str) -> Vec<String> {
    screen
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Id:"))
        .filter_map(|id| id.split_whitespace().next().map(str::to_string))
        .collect()
}

#[test]
fn favorites_6_6_completion_stays_local_and_does_not_navigate() {
    let root = tempfile::tempdir().expect("root");
    let parent = root.path().join("comp");
    std::fs::create_dir(&parent).unwrap();
    std::fs::create_dir(parent.join("unique-child")).unwrap();
    let mut app = open_at(root.path());
    app.handle_resize(100, 24);
    let before = pane_facts(&app, PaneSide::Left);
    open_picker(&mut app);
    let explicit = format!("{}{}", parent.display(), std::path::MAIN_SEPARATOR);
    type_text(&mut app, &explicit);
    app.handle_key(press(KeyCode::Char('i'), KeyModifiers::CONTROL));
    let mut last = String::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !last.contains("unique-child") {
        last = render(&mut app, 100, 24);
        assert!(
            Instant::now() < deadline,
            "local completion did not return unique-child: {last}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let after = pane_facts(&app, PaneSide::Left);
    assert_eq!(after.path, before.path);
    assert_eq!(after.tab, before.tab);
    assert_eq!(after.cursor_name, before.cursor_name);
}

#[test]
fn favorites_6_6_palette_discovers_the_picker() {
    let root = tempfile::tempdir().expect("root");
    let mut app = open_at(root.path());
    app.handle_resize(100, 30);
    app.handle_chord(Chord::from_str("Ctrl+P").expect("palette"));
    assert!(
        format!("{:?}", app.mode()).contains("Palette"),
        "palette should open first"
    );
    type_text(&mut app, "hotlist.go");
    for _ in 0..40 {
        if app
            .palette
            .as_ref()
            .and_then(|palette| palette.selected_id())
            == Some("hotlist.go")
        {
            break;
        }
        app.handle_key(press(KeyCode::Down, KeyModifiers::NONE));
    }
    assert_eq!(
        app.palette
            .as_ref()
            .and_then(|palette| palette.selected_id()),
        Some("hotlist.go"),
        "command discovery must be able to select hotlist.go"
    );
    let before = app.workspace_snapshot().expect("before");
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        format!("{:?}", app.mode()).contains("Favorites"),
        "palette execution of hotlist.go must open the picker, got {:?}",
        app.mode()
    );
    assert_eq!(app.workspace_snapshot().expect("after"), before);
}

#[test]
fn favorites_6_6_new_tab_and_existing_tab_use_captured_identity() {
    let root = tempfile::tempdir().expect("root");
    let dest = root.path().join("new-tab-dir");
    let other = root.path().join("open-tab-dir");
    std::fs::create_dir(&dest).unwrap();
    std::fs::create_dir(&other).unwrap();
    std::fs::write(dest.join("new-tab-file.txt"), b"n").unwrap();
    std::fs::write(other.join("open-tab-file.txt"), b"o").unwrap();
    let mut app = open_at(root.path());
    app.handle_resize(100, 24);
    enter(&mut app, "open-tab-dir");
    app.execute_command("tab.new", serde_json::Value::Null)
        .expect("tab");
    settle(&app);
    app.execute_command("nav.parent", serde_json::Value::Null)
        .expect("back to root on the new tab");
    settle(&app);
    let source = pane_facts(&app, PaneSide::Left);
    add_favorite(&mut app, "NewTabDest", &dest, None);
    open_picker(&mut app);
    type_text(&mut app, "NewTab");
    app.handle_key(press(KeyCode::Char('n'), KeyModifiers::CONTROL));
    wait_until(|| {
        app.handle_events([]);
        let snapshot = app.workspace_snapshot().expect("tabs");
        snapshot.left.tabs.len() > 2
            && pane_facts(&app, PaneSide::Left)
                .path
                .contains("new-tab-dir")
    });
    let snapshot = app.workspace_snapshot().expect("after new tab");
    let kept = snapshot
        .left
        .tabs
        .iter()
        .find(|tab| tab.tab == source.tab)
        .expect("source tab remains");
    assert_eq!(
        kept.path.as_ref().map(|path| path.as_str()),
        Some(source.path.as_str())
    );
    app.handle_chord(Chord::from_str("Ctrl+D").expect("picker"));
    type_text(&mut app, "open-tab-dir");
    // Favorites, Recent, Open tabs.
    for _ in 0..2 {
        app.handle_key(press(KeyCode::F(2), KeyModifiers::NONE));
    }
    app.handle_key(press(KeyCode::Char('e'), KeyModifiers::CONTROL));
    wait_until(|| {
        app.handle_events([]);
        pane_facts(&app, PaneSide::Left)
            .path
            .contains("open-tab-dir")
    });
    assert!(
        right_or_left_has(&app, PaneSide::Left, "open-tab-file.txt"),
        "existing-tab action must switch to the captured tab"
    );
}

/// favorite-places 3.1: a shortcut bound to a pair opens both sides through
/// the shared dispatch and reports success, never an internal error (full
/// pair presentation is task 6.1).
#[test]
fn bound_pair_shortcut_opens_both_panes_and_reports_success() {
    let root = tempfile::tempdir().expect("root");
    let left = root.path().join("pair-left");
    let right = root.path().join("pair-right");
    for folder in [&left, &right] {
        std::fs::create_dir(folder).unwrap();
    }
    std::fs::write(left.join("left-only.txt"), b"l").unwrap();
    std::fs::write(right.join("right-only.txt"), b"r").unwrap();
    let mut app = open_at(root.path());
    let side = |folder: &Path| {
        quickthorn_api::FavoritePlaceTarget::from(quickthorn_core::favorite_local_target(
            &VPath::from_os_path(&std::fs::canonicalize(folder).unwrap()).unwrap(),
        ))
    };
    let args = quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
        record: Some(quickthorn_api::FavoriteRecord {
            id: String::new(),
            name: "Both".into(),
            place: quickthorn_api::FavoritePlace::Pair {
                left: side(&left),
                right: side(&right),
            },
            group_id: None,
            alias: None,
            quick_key: None,
        }),
        expected_revision: Some(
            app.shell
                .with_workspace(|ws, _, _| ws.hotlist_window(0, 0, None).unwrap().revision),
        ),
        ..Default::default()
    }));
    app.execute_command("hotlist.add", serde_json::to_value(args).unwrap())
        .expect("pair added");
    let id = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist().entries()[0].id.clone());
    app.shell
        .dispatch_command(quickthorn_api::Command::RebindKey {
            chord: "Alt+Shift+P".into(),
            command: "hotlist.go".into(),
            args: Some(serde_json::json!({"id":id})),
        })
        .unwrap();
    let before = app.workspace_snapshot().unwrap();

    let outcome = app.handle_key(press(
        KeyCode::Char('P'),
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    ));
    assert!(
        matches!(&outcome, FeedOutcome::Executed { id } if id == "hotlist.go"),
        "{outcome:?}"
    );
    // Both sides open through asynchronous listing work; wait for it to settle
    // before reading the new tabs' rows.
    settle_open(&mut app);
    let after = app.workspace_snapshot().unwrap();
    assert_eq!(after.left.tabs.len(), before.left.tabs.len() + 1);
    assert_eq!(after.right.tabs.len(), before.right.tabs.len() + 1);
    assert!(right_or_left_has(&app, PaneSide::Left, "left-only.txt"));
    assert!(right_or_left_has(&app, PaneSide::Right, "right-only.txt"));
}
