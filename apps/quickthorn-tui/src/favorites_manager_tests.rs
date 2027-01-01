//! Favorites management stays on the shared revisioned store.

use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use quickthorn_api::{FavoriteTarget, PaneSide, Query, QueryResult};
use quickthorn_core::Chord;
use quickthorn_vfs::VPath;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::str::FromStr;

use super::App;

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
        assert!(Instant::now() < deadline, "listings must settle");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn open_at(root: &Path) -> crate::test_support::IsolatedApp {
    let app = crate::test_support::open_isolated_app(root);
    settle(&app);
    app
}

fn add_local(app: &mut App, name: &str, folder: &Path) {
    let canonical = std::fs::canonicalize(folder).expect("canonical");
    let path = VPath::from_os_path(&canonical).expect("vpath");
    add_record(app, name, quickthorn_core::favorite_local_target(&path));
}

fn add_record(app: &mut App, name: &str, target: FavoriteTarget) {
    let args = quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
        record: Some(quickthorn_api::FavoriteRecord::folder("", name, target)),
        ..Default::default()
    }));
    app.execute_command("hotlist.add", serde_json::to_value(args).expect("args"))
        .expect("hotlist.add");
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.handle_key(press(KeyCode::Char(ch), KeyModifiers::NONE));
    }
}

fn open_manager(app: &mut App) {
    app.handle_resize(110, 30);
    app.handle_chord(Chord::from_str("Ctrl+P").expect("palette"));
    type_text(app, "hotlist.manage_open");
    for _ in 0..40 {
        if app
            .palette
            .as_ref()
            .and_then(|palette| palette.selected_id())
            == Some("hotlist.manage_open")
        {
            break;
        }
        app.handle_key(press(KeyCode::Down, KeyModifiers::NONE));
    }
    assert_eq!(
        app.palette
            .as_ref()
            .and_then(|palette| palette.selected_id()),
        Some("hotlist.manage_open")
    );
    app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        format!("{:?}", app.mode()).contains("FavoriteManager"),
        "manage_open must open the shared manager, got {:?}",
        app.mode()
    );
}

fn hotlist_names(app: &App) -> Vec<String> {
    app.shell.with_workspace(|ws, reg, km| {
        match quickthorn_core::handle_query(
            Some(ws),
            reg,
            km,
            Query::Hotlist {
                offset: 0,
                len: 200,
                expected_revision: None,
                filter: None,
            },
        )
        .expect("hotlist")
        {
            QueryResult::Hotlist(window) => {
                window.entries.into_iter().map(|entry| entry.name).collect()
            }
            other => panic!("expected Hotlist, got {other:?}"),
        }
    })
}

fn saved_ids(screen: &str) -> Vec<String> {
    screen
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Id:"))
        .filter_map(|rest| rest.split_whitespace().next().map(str::to_string))
        .collect()
}

#[test]
fn favorites_6_7_manager_lists_shared_ids_and_duplicate_labels() {
    let root = tempfile::tempdir().expect("root");
    let first = root.path().join("dup-a");
    let second = root.path().join("dup-b");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let mut app = open_at(root.path());
    add_local(&mut app, "Same", &first);
    add_local(&mut app, "Same", &second);
    open_manager(&mut app);
    let screen = render(&mut app, 110, 30);
    let ids = saved_ids(&screen);
    assert_eq!(
        ids.len(),
        2,
        "both duplicate labels stay addressable: {screen}"
    );
    assert_ne!(ids[0], ids[1]);
    assert!(
        screen.contains("Ctrl+S"),
        "explicit save must be visible: {screen}"
    );
}

#[test]
fn favorites_6_7_dirty_escape_keeps_the_draft() {
    let root = tempfile::tempdir().expect("root");
    let folder = root.path().join("kept");
    std::fs::create_dir(&folder).unwrap();
    let mut app = open_at(root.path());
    add_local(&mut app, "Alpha", &folder);
    open_manager(&mut app);
    type_text(&mut app, "X");
    app.handle_key(press(KeyCode::Esc, KeyModifiers::NONE));
    let screen = render(&mut app, 110, 30);
    assert!(
        format!("{:?}", app.mode()).contains("FavoriteManager"),
        "dirty Esc must not close the editor"
    );
    assert!(
        screen.contains("Discard draft") && screen.contains("AlphaX"),
        "the unsaved name must remain: {screen}"
    );
    app.handle_key(press(KeyCode::Char('n'), KeyModifiers::NONE));
    let kept = render(&mut app, 110, 30);
    assert!(
        kept.contains("AlphaX"),
        "declining discard keeps the draft: {kept}"
    );
    assert_eq!(hotlist_names(&app), vec!["Alpha".to_string()]);
}

#[test]
fn favorites_6_7_stale_save_reports_conflict_and_keeps_both_drafts() {
    let root = tempfile::tempdir().expect("root");
    let folder = root.path().join("alpha");
    let external = root.path().join("external");
    std::fs::create_dir(&folder).unwrap();
    std::fs::create_dir(&external).unwrap();
    let mut app = open_at(root.path());
    add_local(&mut app, "Alpha", &folder);
    open_manager(&mut app);
    type_text(&mut app, "X");
    let path = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().expect("store").path().to_path_buf());
    let store = quickthorn_core::HotlistStore::at(&path);
    let external_path = VPath::from_os_path(&std::fs::canonicalize(&external).unwrap()).unwrap();
    store
        .upsert("FromOther", external_path)
        .expect("external writer");
    app.handle_key(press(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let screen = render(&mut app, 110, 30);
    assert!(
        screen.contains("Reload before saving") && screen.contains("AlphaX"),
        "conflict must keep the draft: {screen}"
    );
    let names: Vec<String> = store
        .load()
        .expect("re-read")
        .entries()
        .iter()
        .map(|record| record.name.clone())
        .collect();
    assert!(
        names.iter().any(|name| name == "Alpha"),
        "stale draft must not rename Alpha: {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "FromOther"),
        "stale save must not replace the newer store: {names:?}"
    );
}

#[test]
fn favorites_6_7_empty_filter_limit_and_failed_store_keep_state() {
    let empty = tempfile::tempdir().expect("empty");
    let mut app = open_at(empty.path());
    open_manager(&mut app);
    let screen = render(&mut app, 110, 30);
    assert!(screen.contains("No favorites"), "empty store: {screen}");

    let root = tempfile::tempdir().expect("root");
    let folder = root.path().join("limited");
    std::fs::create_dir(&folder).unwrap();
    let marker = root.path().join("marker.txt");
    std::fs::write(&marker, b"keep-me").unwrap();
    let mut app = open_at(root.path());
    add_local(&mut app, "Alpha", &folder);
    open_manager(&mut app);
    app.handle_key(press(KeyCode::Char('f'), KeyModifiers::CONTROL));
    type_text(&mut app, "zzz");
    let filtered = render(&mut app, 110, 30);
    assert!(
        filtered.contains("No match") && saved_ids(&filtered).is_empty(),
        "no-match must not invent rows: {filtered}"
    );
    app.handle_key(press(KeyCode::Esc, KeyModifiers::NONE));
    type_text(&mut app, &"a".repeat(257));
    app.handle_key(press(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let limited = render(&mut app, 400, 30);
    assert!(
        limited.contains("limit") && limited.contains(&"a".repeat(257)),
        "limit refusal must keep the draft: {limited}"
    );
    assert_eq!(hotlist_names(&app), vec!["Alpha".to_string()]);

    let path = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().expect("store").path().to_path_buf());
    std::fs::write(&path, "not a favorites document\n").unwrap();
    app.handle_key(press(KeyCode::Char('r'), KeyModifiers::CONTROL));
    let broken = render(&mut app, 110, 30);
    assert!(
        broken.contains("Alpha") && broken.contains("invalid"),
        "a bad refresh must keep the last records and the cause: {broken}"
    );
    let body = std::fs::read_to_string(&path).unwrap();
    assert!(
        body.contains("not a favorites document"),
        "refresh must not overwrite the failed store: {body}"
    );
    assert_eq!(std::fs::read(&marker).unwrap(), b"keep-me");
}

#[test]
fn favorites_6_7_remove_undo_reorder_and_group_are_store_commands() {
    let root = tempfile::tempdir().expect("root");
    let first = root.path().join("first");
    let second = root.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    std::fs::write(first.join("still.txt"), b"file").unwrap();
    let mut app = open_at(root.path());
    add_local(&mut app, "First", &first);
    add_local(&mut app, "Second", &second);
    open_manager(&mut app);
    let before = saved_ids(&render(&mut app, 110, 30));
    app.handle_key(press(KeyCode::Down, KeyModifiers::CONTROL));
    let moved = saved_ids(&render(&mut app, 110, 30));
    assert_eq!(moved, vec![before[1].clone(), before[0].clone()]);
    app.handle_key(press(KeyCode::Char('g'), KeyModifiers::CONTROL));
    type_text(&mut app, "Work");
    app.handle_key(press(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let grouped = render(&mut app, 110, 30);
    assert!(
        grouped.contains("Work"),
        "saved group must be visible: {grouped}"
    );
    app.handle_key(press(KeyCode::Delete, KeyModifiers::NONE));
    assert_eq!(std::fs::read(first.join("still.txt")).unwrap(), b"file");
    assert_eq!(
        hotlist_names(&app).len(),
        1,
        "remove drops one favorite record"
    );
    app.handle_key(press(KeyCode::Char('z'), KeyModifiers::CONTROL));
    let names = hotlist_names(&app);
    assert!(
        names.iter().any(|name| name == "First") && names.iter().any(|name| name == "Second"),
        "favorite undo restores metadata only: {names:?}"
    );
    assert_eq!(std::fs::read(first.join("still.txt")).unwrap(), b"file");
}

#[test]
fn favorites_6_7_remote_repair_is_not_a_missing_folder() {
    let root = tempfile::tempdir().expect("root");
    let mut app = open_at(root.path());
    app.execute_command(
        "connections.create",
        serde_json::json!({
            "nickname": "shelf",
            "kind": "sftp",
            "host": "files.example",
            "username": "ada",
            "port": 22
        }),
    )
    .expect("create connection");
    app.execute_command(
        "connections.create",
        serde_json::json!({
            "nickname": "gone",
            "kind": "sftp",
            "host": "old.example",
            "username": "ada",
            "port": 22
        }),
    )
    .expect("create forgotten connection");
    let (shelf, gone) =
        app.shell.with_workspace(|ws, reg, km| {
            match quickthorn_core::handle_query(Some(ws), reg, km, Query::Connections)
                .expect("connections")
            {
                QueryResult::Connections(rows) => {
                    let shelf = rows
                        .iter()
                        .find(|row| row.nickname == "shelf")
                        .expect("shelf")
                        .id
                        .clone();
                    let gone = rows
                        .iter()
                        .find(|row| row.nickname == "gone")
                        .expect("gone")
                        .id
                        .clone();
                    (shelf, gone)
                }
                other => panic!("expected connections, got {other:?}"),
            }
        });
    add_record(
        &mut app,
        "Disconnected",
        FavoriteTarget::SavedConnection {
            connection_id: shelf,
            relative_path: "docs".into(),
        },
    );
    add_record(
        &mut app,
        "Forgotten",
        FavoriteTarget::SavedConnection {
            connection_id: gone.clone(),
            relative_path: "docs".into(),
        },
    );
    app.execute_command("connections.forget", serde_json::json!({ "id": gone }))
        .expect("forget");
    open_manager(&mut app);
    let screen = render(&mut app, 110, 30);
    assert!(
        screen.contains("Connection required") && screen.contains("forgotten or is unavailable"),
        "disconnected and forgotten stay distinct: {screen}"
    );
    assert!(
        !screen.to_lowercase().contains("missing"),
        "neither state is a missing folder: {screen}"
    );
}

/// favorite-places 3.6 data-loss guard: saving an edited label through the
/// manager keeps a pair's kind, both sides and their presets, and a folder's
/// preset, exactly as stored.
#[test]
fn favorites_places_manager_label_edit_keeps_pair_sides_and_presets() {
    let root = tempfile::tempdir().expect("root");
    let mut targets = Vec::new();
    for name in ["camera", "library"] {
        let folder = root.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        let path = VPath::from_os_path(&std::fs::canonicalize(&folder).unwrap()).unwrap();
        targets.push(quickthorn_core::favorite_local_target(&path));
    }
    let preset = |filter: &str| quickthorn_api::FavoriteViewPreset {
        sort: Some(quickthorn_api::FavoriteViewSort {
            key: quickthorn_api::FavoriteSortKey::Mtime,
            direction: quickthorn_api::FavoriteSortDirection::Desc,
        }),
        filter: Some(filter.into()),
        hidden: Some(quickthorn_api::FavoriteHiddenEntries::Show),
        landing: Some(quickthorn_api::FavoriteLanding::NewestFile),
    };
    let side = |target: &FavoriteTarget, filter: &str| quickthorn_api::FavoritePlaceTarget {
        target: target.clone(),
        view: Some(preset(filter)),
    };
    let pair = quickthorn_api::FavoritePlace::Pair {
        left: side(&targets[0], ".raw"),
        right: side(&targets[1], ".jpg"),
    };
    let folder = quickthorn_api::FavoritePlace::Folder(side(&targets[1], ".png"));
    let mut app = open_at(root.path());
    for (name, place) in [("Import", pair.clone()), ("Library", folder.clone())] {
        let revision = app
            .shell
            .with_workspace(|ws, _, _| ws.hotlist_window(0, 0, None).expect("window").revision);
        let args =
            quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
                record: Some(quickthorn_api::FavoriteRecord {
                    place,
                    ..quickthorn_api::FavoriteRecord::folder("", name, targets[0].clone())
                }),
                expected_revision: Some(revision),
                ..Default::default()
            }));
        app.execute_command("hotlist.add", serde_json::to_value(args).expect("args"))
            .expect("hotlist.add");
    }
    open_manager(&mut app);
    type_text(&mut app, "X");
    app.handle_key(press(KeyCode::Char('s'), KeyModifiers::CONTROL));
    app.handle_key(press(KeyCode::Down, KeyModifiers::NONE));
    type_text(&mut app, "Y");
    app.handle_key(press(KeyCode::Char('s'), KeyModifiers::CONTROL));

    let path = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().expect("store").path().to_path_buf());
    let stored: Vec<(String, quickthorn_api::FavoritePlace)> =
        quickthorn_core::FavoriteStore::at(&path)
            .load()
            .expect("store")
            .entries()
            .iter()
            .map(|record| (record.name.clone(), record.place.clone()))
            .collect();
    assert_eq!(
        stored,
        vec![
            ("ImportX".to_string(), pair),
            ("LibraryY".to_string(), folder)
        ],
        "only the labels changed"
    );
}
