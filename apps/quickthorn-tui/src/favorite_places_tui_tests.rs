//! favorite-places 6.1: the terminal picker and manager present pairs, groups,
//! presets and Undo open through the shared commands. Core owns every store,
//! ranking and activation decision; these tests drive keys and read cells.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use quickthorn_api::{
    FavoriteHiddenEntries, FavoriteLanding, FavoritePlace, FavoritePlaceTarget, FavoriteRecord,
    FavoriteSortDirection, FavoriteSortKey, FavoriteTarget, FavoriteViewPreset, FavoriteViewSort,
    PaneSide, Query, QueryResult, TabId,
};
use quickthorn_core::Chord;
use quickthorn_vfs::VPath;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Modifier;
use ratatui::Terminal;
use std::str::FromStr;

use super::{pane_snapshot, query_list_window, App, UiMode, WindowRequest};

fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent {
        code,
        modifiers,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

fn key(app: &mut App, code: KeyCode) {
    app.handle_key(press(code, KeyModifiers::NONE));
}

fn ctrl(app: &mut App, ch: char) {
    app.handle_key(press(KeyCode::Char(ch), KeyModifiers::CONTROL));
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        key(app, KeyCode::Char(ch));
    }
}

fn render_buffer(app: &mut App, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal
        .draw(|frame| app.draw(frame))
        .expect("draw")
        .buffer
        .clone()
}

fn buffer_text(buffer: &Buffer) -> String {
    let mut screen = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            screen.push_str(buffer[(x, y)].symbol());
        }
        screen.push('\n');
    }
    screen
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    buffer_text(&render_buffer(app, width, height))
}

fn row_text(buffer: &Buffer, y: u16) -> String {
    (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol())
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// Row index whose text starts with `prefix`.
fn row_starting(buffer: &Buffer, prefix: &str) -> Option<u16> {
    (0..buffer.area.height).find(|y| row_text(buffer, *y).trim_start().starts_with(prefix))
}

fn is_reversed(buffer: &Buffer, y: u16) -> bool {
    buffer[(0, y)].modifier.contains(Modifier::REVERSED)
}

/// The screen with every whitespace character removed: wrapped detail lines
/// join back into the complete text they carry.
fn squeezed(screen: &str) -> String {
    screen.chars().filter(|ch| !ch.is_whitespace()).collect()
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

fn dir_with(root: &Path, name: &str, files: &[&str]) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir(&dir).unwrap();
    for file in files {
        std::fs::write(dir.join(file), file.as_bytes()).unwrap();
    }
    std::fs::canonicalize(&dir).unwrap()
}

fn target_of(dir: &Path) -> FavoriteTarget {
    quickthorn_core::favorite_local_target(&VPath::from_os_path(dir).expect("vpath"))
}

fn side(dir: &Path, view: Option<FavoriteViewPreset>) -> FavoritePlaceTarget {
    FavoritePlaceTarget {
        target: target_of(dir),
        view,
    }
}

fn newest_preset() -> FavoriteViewPreset {
    FavoriteViewPreset {
        sort: Some(FavoriteViewSort {
            key: FavoriteSortKey::Mtime,
            direction: FavoriteSortDirection::Desc,
        }),
        landing: Some(FavoriteLanding::NewestFile),
        ..Default::default()
    }
}

fn hotlist(app: &App) -> quickthorn_api::HotlistWindow {
    app.shell
        .with_workspace(|ws, _, _| ws.hotlist_window(0, 200, None).expect("hotlist window"))
}

fn add_record(app: &mut App, record: FavoriteRecord) -> String {
    let name = record.name.clone();
    let args = quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
        record: Some(record),
        expected_revision: Some(hotlist(app).revision),
        ..Default::default()
    }));
    app.execute_command("hotlist.add", serde_json::to_value(args).expect("args"))
        .expect("hotlist.add");
    // The new record is last in saved order, however many records precede it.
    app.shell
        .with_workspace(|ws, _, _| {
            let total = ws.hotlist_window(0, 0, None).expect("hotlist total").total;
            ws.hotlist_window(total.saturating_sub(1), 1, None)
                .expect("hotlist tail")
                .entries
        })
        .into_iter()
        .find(|entry| entry.name == name)
        .expect("added entry")
        .id
}

fn pair_record(
    name: &str,
    left: FavoritePlaceTarget,
    right: FavoritePlaceTarget,
) -> FavoriteRecord {
    FavoriteRecord {
        id: String::new(),
        name: name.into(),
        place: FavoritePlace::Pair { left, right },
        group_id: None,
        alias: None,
        quick_key: None,
    }
}

fn add_pair(
    app: &mut App,
    name: &str,
    left: FavoritePlaceTarget,
    right: FavoritePlaceTarget,
) -> String {
    add_record(app, pair_record(name, left, right))
}

fn add_folder(app: &mut App, name: &str, dir: &Path, group: Option<&str>) -> String {
    add_record(
        app,
        FavoriteRecord {
            group_id: group.map(str::to_string),
            ..FavoriteRecord::folder("", name, target_of(dir))
        },
    )
}

fn add_group(app: &mut App, name: &str) -> String {
    let args = quickthorn_api::FavoriteMutationArgs {
        native_variables: Default::default(),
        expected_revision: hotlist(app).revision,
        mutation: quickthorn_api::FavoriteMutation::SaveGroup {
            group: quickthorn_api::FavoriteGroup {
                id: String::new(),
                name: name.into(),
            },
        },
    };
    app.execute_command("hotlist.group_save", serde_json::to_value(args).unwrap())
        .expect("group_save");
    hotlist(app)
        .groups
        .into_iter()
        .find(|group| group.name == name)
        .expect("group")
        .id
}

fn entry(app: &App, id: &str) -> quickthorn_api::HotlistEntry {
    app.shell
        .with_workspace(|ws, _, _| ws.favorite_window(id))
        .expect("favorite window")
        .entries
        .into_iter()
        .next()
        .expect("hotlist entry")
}

fn pair_sides(app: &App, id: &str) -> quickthorn_api::FavoritePairSides {
    entry(app, id).pair.expect("pair entry")
}

fn open_picker(app: &mut App) {
    app.handle_resize(120, 30);
    app.handle_chord(Chord::from_str("Ctrl+D").expect("chord"));
    assert!(matches!(app.mode(), UiMode::Favorites), "{:?}", app.mode());
}

fn open_manager(app: &mut App) {
    app.handle_resize(120, 30);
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
        key(app, KeyCode::Down);
    }
    key(app, KeyCode::Enter);
    assert!(
        matches!(app.mode(), UiMode::FavoriteManager),
        "{:?}",
        app.mode()
    );
}

fn select_entry(app: &mut App, id: &str) {
    for _ in 0..80 {
        if app
            .favorites
            .as_ref()
            .and_then(|picker| picker.selected_entry_id())
            == Some(id)
        {
            return;
        }
        key(app, KeyCode::Down);
    }
    panic!("entry {id} never became selected");
}

/// Fold the group the first entry is in, which leaves its heading selected.
fn fold_first_group(app: &mut App, id: &str) {
    key(app, KeyCode::Left);
    let picker = app.favorites.as_ref().expect("picker");
    assert_eq!(picker.selected_group().expect("heading").id, id);
}

fn tab_paths(app: &App, side: PaneSide) -> Vec<(TabId, String)> {
    settle(app);
    let snapshot = app.workspace_snapshot().expect("workspace");
    pane_snapshot(&snapshot, side)
        .tabs
        .iter()
        .map(|tab| {
            (
                tab.tab,
                tab.path
                    .as_ref()
                    .map(|path| path.as_str().to_string())
                    .unwrap_or_default(),
            )
        })
        .collect()
}

fn active_tab(app: &App, side: PaneSide) -> TabId {
    let snapshot = app.workspace_snapshot().expect("workspace");
    pane_snapshot(&snapshot, side).active_tab
}

/// Row names and selection marks of one tab's listing.
fn listing(app: &App, tab: TabId) -> Vec<(String, bool)> {
    settle(app);
    app.shell
        .with_workspace(|ws, reg, km| {
            query_list_window(ws, reg, km, tab, &WindowRequest { offset: 0, len: 64 })
        })
        .expect("list window")
        .rows
        .iter()
        .map(|row| (row.name.clone(), row.selected))
        .collect()
}

fn names(app: &App, tab: TabId) -> Vec<String> {
    listing(app, tab)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

fn marked(app: &App, tab: TabId) -> Vec<String> {
    listing(app, tab)
        .into_iter()
        .filter(|(_, selected)| *selected)
        .map(|(name, _)| name)
        .collect()
}

fn mark_in_active_pane(app: &mut App, name: &str) {
    let tab = active_tab(app, app.workspace_snapshot().unwrap().active_side);
    let index = names(app, tab)
        .iter()
        .position(|row| row == name)
        .expect("row to mark");
    app.execute_command("cursor.to", serde_json::json!({ "index": index }))
        .expect("cursor");
    app.execute_command("select.toggle", serde_json::Value::Null)
        .expect("mark");
}

struct Places {
    _root: tempfile::TempDir,
    app: crate::test_support::IsolatedApp,
    camera: PathBuf,
    library: PathBuf,
}

/// A root with a marked file, a camera folder and a library folder whose
/// listings differ, the camera side carrying a newest-file preset.
fn places() -> Places {
    let root = tempfile::tempdir().expect("root");
    std::fs::write(root.path().join("mark-me.txt"), b"m").unwrap();
    let camera = dir_with(root.path(), "camera", &["cam-a.raw", "cam-b.raw"]);
    // The camera side sorts newest first, so its order must not depend on
    // which file the disk finished writing first.
    std::fs::File::options()
        .write(true)
        .open(camera.join("cam-a.raw"))
        .and_then(|file| file.set_modified(std::time::SystemTime::now() + Duration::from_secs(60)))
        .unwrap();
    let library = dir_with(root.path(), "library", &["lib-only.txt"]);
    let app = open_at(root.path());
    Places {
        _root: root,
        app,
        camera,
        library,
    }
}

fn import_pair(places: &mut Places) -> String {
    let (camera, library) = (places.camera.clone(), places.library.clone());
    add_pair(
        &mut places.app,
        "Import",
        side(&camera, Some(newest_preset())),
        side(&library, None),
    )
}

#[test]
fn favorite_places_tui_picker_pair_row_names_both_sides_presets_and_visible_hints() {
    let mut places = places();
    let id = import_pair(&mut places);
    let app = &mut *places.app;
    open_picker(app);
    type_text(app, "Import");
    let sides = pair_sides(app, &id);
    let buffer = render_buffer(app, 120, 30);
    let screen = buffer_text(&buffer);

    let row = row_starting(&buffer, &format!("Pair:{id} Import"))
        .unwrap_or_else(|| panic!("pair row missing: {screen}"));
    assert!(is_reversed(&buffer, row), "the pair row is the selection");
    assert!(
        screen.contains(&format!("Left: {}", sides.left.path.as_str()))
            && screen.contains(&format!("Right: {}", sides.right.path.as_str())),
        "both sides in full: {screen}"
    );
    assert!(
        screen.contains("Sort modified descending") && screen.contains("Newest file"),
        "the preset summary: {screen}"
    );
    for hint in [
        "Enter Open",
        "F3 Current tabs",
        "F4 Swapped",
        "F7 Add both panes",
        "F8 Undo open",
    ] {
        assert!(
            screen.contains(hint),
            "hint {hint:?} must be visible: {screen}"
        );
    }
    let hint_row = screen
        .lines()
        .find(|line| line.contains("F3 Current tabs"))
        .expect("place hint row");
    for forbidden in ["Alt+", "Shift+", "Ctrl+Enter", "Ctrl+Shift"] {
        assert!(
            !hint_row.contains(forbidden),
            "no hint depends on a modifier combination a terminal may not send: {hint_row}"
        );
    }
}

#[test]
fn favorite_places_tui_enter_opens_the_pair_in_new_tabs_and_keeps_prior_tabs_and_marks() {
    let mut places = places();
    let id = import_pair(&mut places);
    let app = &mut *places.app;
    mark_in_active_pane(app, "mark-me.txt");
    let left_before = tab_paths(app, PaneSide::Left);
    let right_before = tab_paths(app, PaneSide::Right);
    let prior_left = left_before[0].0;
    assert_eq!(marked(app, prior_left), vec!["mark-me.txt".to_string()]);

    open_picker(app);
    type_text(app, "Import");
    key(app, KeyCode::Enter);

    let left_after = tab_paths(app, PaneSide::Left);
    let right_after = tab_paths(app, PaneSide::Right);
    assert_eq!(left_after.len(), left_before.len() + 1, "{left_after:?}");
    assert_eq!(right_after.len(), right_before.len() + 1, "{right_after:?}");
    assert_eq!(
        left_after[0], left_before[0],
        "the prior left tab keeps its folder"
    );
    assert_eq!(right_after[0], right_before[0]);
    assert_eq!(marked(app, prior_left), vec!["mark-me.txt".to_string()]);
    let (left_active, right_active) = (
        active_tab(app, PaneSide::Left),
        active_tab(app, PaneSide::Right),
    );
    assert_eq!(
        names(app, left_active),
        vec![
            "..".to_string(),
            "cam-a.raw".to_string(),
            "cam-b.raw".to_string()
        ],
        "the left pane shows the camera side"
    );
    assert_eq!(
        names(app, right_active),
        vec!["..".to_string(), "lib-only.txt".to_string()]
    );
    assert!(
        matches!(app.mode(), UiMode::Normal),
        "a clean open closes the picker"
    );
    let screen = render(app, 120, 30);
    assert!(
        screen.contains("Opened pair Import") && screen.contains("Undo open"),
        "outcome feedback names the pair and offers Undo open: {screen}"
    );
    let _ = id;
}

#[test]
fn favorite_places_tui_f3_opens_the_pair_in_the_current_tabs() {
    let mut places = places();
    import_pair(&mut places);
    let app = &mut *places.app;
    let left_before = tab_paths(app, PaneSide::Left);
    let right_before = tab_paths(app, PaneSide::Right);
    open_picker(app);
    type_text(app, "Import");
    key(app, KeyCode::F(3));
    let left_after = tab_paths(app, PaneSide::Left);
    assert_eq!(left_after.len(), left_before.len(), "no tab is added");
    assert_eq!(tab_paths(app, PaneSide::Right).len(), right_before.len());
    assert_eq!(left_after[0].0, left_before[0].0, "the same tab navigates");
    assert_ne!(left_after[0].1, left_before[0].1);
    assert_eq!(
        names(app, active_tab(app, PaneSide::Left)),
        vec![
            "..".to_string(),
            "cam-a.raw".to_string(),
            "cam-b.raw".to_string()
        ]
    );
    assert_eq!(
        names(app, active_tab(app, PaneSide::Right)),
        vec!["..".to_string(), "lib-only.txt".to_string()]
    );
}

#[test]
fn favorite_places_tui_f4_opens_the_pair_swapped() {
    let mut places = places();
    import_pair(&mut places);
    let app = &mut *places.app;
    let left_before = tab_paths(app, PaneSide::Left);
    open_picker(app);
    type_text(app, "Import");
    key(app, KeyCode::F(4));
    assert_eq!(tab_paths(app, PaneSide::Left).len(), left_before.len() + 1);
    assert_eq!(
        names(app, active_tab(app, PaneSide::Left)),
        vec!["..".to_string(), "lib-only.txt".to_string()],
        "the right target lands in the left pane"
    );
    assert_eq!(
        names(app, active_tab(app, PaneSide::Right)),
        vec![
            "..".to_string(),
            "cam-a.raw".to_string(),
            "cam-b.raw".to_string()
        ]
    );
}

#[test]
fn favorite_places_tui_group_row_opens_its_folders_as_tabs_in_saved_order() {
    let root = tempfile::tempdir().expect("root");
    let mut app = open_at(root.path());
    let dirs: Vec<PathBuf> = ["w1", "w2", "w3"]
        .iter()
        .map(|name| dir_with(root.path(), name, &[&format!("{name}-only.txt")]))
        .collect();
    let group = add_group(&mut app, "Work");
    for (index, dir) in dirs.iter().enumerate() {
        add_folder(&mut app, &format!("work-{index}"), dir, Some(&group));
    }
    let other = dir_with(root.path(), "pair-side", &["ps.txt"]);
    add_record(
        &mut app,
        FavoriteRecord {
            group_id: Some(group.clone()),
            ..pair_record("Skipped", side(&other, None), side(&other, None))
        },
    );
    let left_before = tab_paths(&app, PaneSide::Left);
    let right_before = tab_paths(&app, PaneSide::Right);

    open_picker(&mut app);
    fold_first_group(&mut app, &group);
    let buffer = render_buffer(&mut app, 120, 30);
    let row = row_starting(&buffer, "[+] Work (4)")
        .unwrap_or_else(|| panic!("group row: {}", buffer_text(&buffer)));
    assert!(is_reversed(&buffer, row));
    let screen = buffer_text(&buffer);
    assert!(
        screen.contains("Ctrl+G Open Work as tabs (3)"),
        "the pair does not count, and the action is a visible hint: {screen}"
    );

    ctrl(&mut app, 'g');
    let left_after = tab_paths(&app, PaneSide::Left);
    assert_eq!(left_after.len(), left_before.len() + 3, "{left_after:?}");
    for (index, name) in ["w1", "w2", "w3"].iter().enumerate() {
        assert!(
            left_after[left_before.len() + index].1.ends_with(name),
            "tab {index} must be {name}: {left_after:?}"
        );
    }
    assert_eq!(tab_paths(&app, PaneSide::Right), right_before);
}

#[test]
fn favorite_places_tui_group_above_the_limit_asks_before_opening_the_first_sixteen() {
    let root = tempfile::tempdir().expect("root");
    let mut app = open_at(root.path());
    let group = add_group(&mut app, "Big");
    for index in 0..18 {
        let name = format!("big-{index:02}");
        let dir = dir_with(root.path(), &name, &[]);
        add_folder(&mut app, &name, &dir, Some(&group));
    }
    let before = tab_paths(&app, PaneSide::Left);
    open_picker(&mut app);
    fold_first_group(&mut app, &group);
    ctrl(&mut app, 'g');
    let asked = render(&mut app, 120, 30);
    assert!(
        asked.contains("18 folders")
            && asked.contains("first 16")
            && asked.contains("y Open first 16"),
        "truncation confirmation: {asked}"
    );
    assert_eq!(
        tab_paths(&app, PaneSide::Left),
        before,
        "nothing opens before y"
    );

    key(&mut app, KeyCode::Char('n'));
    let cancelled = render(&mut app, 120, 30);
    assert!(!cancelled.contains("y Open first 16"), "{cancelled}");
    assert_eq!(tab_paths(&app, PaneSide::Left), before);
    assert!(matches!(app.mode(), UiMode::Favorites));

    ctrl(&mut app, 'g');
    key(&mut app, KeyCode::Char('y'));
    let after = tab_paths(&app, PaneSide::Left);
    assert_eq!(after.len(), before.len() + 16, "{after:?}");
    assert!(after[before.len()].1.ends_with("big-00"));
    assert!(after[before.len() + 15].1.ends_with("big-15"));
    let result = render(&mut app, 120, 30);
    assert!(
        result.contains("2 more folders were not opened (limit 16)"),
        "the unopened remainder is named: {result}"
    );
}

#[test]
fn favorite_places_tui_f7_adds_both_panes_as_one_pair() {
    let mut places = places();
    let (camera, library) = (places.camera.clone(), places.library.clone());
    let app = &mut *places.app;
    // Left pane into camera, right pane into library.
    for (side, folder) in [(PaneSide::Left, "camera"), (PaneSide::Right, "library")] {
        let active = app.workspace_snapshot().unwrap().active_side;
        if active != side {
            app.execute_command("panel.switch", serde_json::Value::Null)
                .unwrap();
        }
        let tab = active_tab(app, side);
        let index = names(app, tab).iter().position(|n| n == folder).unwrap();
        app.execute_command("cursor.to", serde_json::json!({ "index": index }))
            .unwrap();
        app.execute_command("nav.enter", serde_json::Value::Null)
            .unwrap();
        settle(app);
    }
    open_picker(app);
    key(app, KeyCode::F(7));
    let window = hotlist(app);
    let pair = window
        .entries
        .iter()
        .find(|entry| entry.pair.is_some())
        .unwrap_or_else(|| panic!("a pair record must be stored: {:?}", window.entries));
    let sides = pair.pair.as_ref().unwrap();
    assert_eq!(
        sides.left.target,
        target_of(&camera),
        "left pane is the left side"
    );
    assert_eq!(sides.right.target, target_of(&library));
    assert_eq!(window.entries.len(), 1, "one record, not two folders");
    let screen = render(app, 120, 30);
    assert!(
        screen.contains("Added pair") && screen.contains(&format!("Pair:{}", pair.id)),
        "feedback and the new row: {screen}"
    );
}

#[test]
fn favorite_places_tui_f8_undoes_the_open_and_says_so_when_there_is_nothing() {
    let mut places = places();
    import_pair(&mut places);
    let app = &mut *places.app;
    open_picker(app);
    key(app, KeyCode::F(8));
    let nothing = render(app, 120, 30);
    assert!(nothing.contains("Nothing to undo"), "{nothing}");
    key(app, KeyCode::Esc);

    let left_before = tab_paths(app, PaneSide::Left);
    let right_before = tab_paths(app, PaneSide::Right);
    open_picker(app);
    type_text(app, "Import");
    key(app, KeyCode::Enter);
    assert_eq!(tab_paths(app, PaneSide::Left).len(), left_before.len() + 1);

    open_picker(app);
    key(app, KeyCode::F(8));
    assert_eq!(tab_paths(app, PaneSide::Left), left_before);
    assert_eq!(tab_paths(app, PaneSide::Right), right_before);
    let screen = render(app, 120, 30);
    assert!(
        screen.contains("Undo open") && screen.contains("2 closed"),
        "Undo open feedback: {screen}"
    );
}

#[test]
fn favorite_places_tui_a_failed_side_keeps_the_picker_query_and_names_the_side() {
    let mut places = places();
    let id = import_pair(&mut places);
    std::fs::remove_dir_all(&places.library).unwrap();
    let app = &mut *places.app;
    let before = tab_paths(app, PaneSide::Left);
    open_picker(app);
    type_text(app, "Import");
    key(app, KeyCode::Enter);
    assert!(
        matches!(app.mode(), UiMode::Favorites),
        "the picker stays open"
    );
    assert_eq!(tab_paths(app, PaneSide::Left), before, "nothing changed");
    let sides = pair_sides(app, &id);
    let screen = render(app, 160, 30);
    assert!(
        screen.contains("Search: Import"),
        "the query stays: {screen}"
    );
    assert!(
        screen.contains("Right side")
            && screen.contains(sides.right.path.as_str())
            && screen.contains("nothing changed"),
        "the failing side is named with its target: {screen}"
    );
    assert!(
        !screen.contains("Left side"),
        "the healthy side is not blamed: {screen}"
    );
}

#[test]
fn favorite_places_tui_narrow_resize_keeps_the_selected_pair_and_both_complete_targets() {
    let mut places = places();
    let (camera, library) = (places.camera.clone(), places.library.clone());
    let first = import_pair(&mut places);
    let second = add_pair(
        &mut places.app,
        "Export",
        side(&library, None),
        side(&camera, Some(newest_preset())),
    );
    let app = &mut *places.app;
    open_picker(app);
    select_entry(app, &second);
    let wide = render_buffer(app, 120, 30);
    let wide_row = row_starting(&wide, &format!("Pair:{second} Export")).expect("wide row");
    assert!(is_reversed(&wide, wide_row));
    let other = row_starting(&wide, &format!("Pair:{first} Import")).expect("other pair row");
    assert!(
        !is_reversed(&wide, other),
        "only the selected pair is reversed"
    );

    app.handle_resize(44, 30);
    let narrow = render_buffer(app, 44, 30);
    let screen = buffer_text(&narrow);
    let narrow_row = row_starting(&narrow, &format!("Pair:{second}"))
        .unwrap_or_else(|| panic!("the selected pair survives the resize: {screen}"));
    assert!(
        is_reversed(&narrow, narrow_row),
        "and stays selected: {screen}"
    );
    let sides = pair_sides(app, &second);
    let joined = squeezed(&screen);
    assert!(
        joined.contains(&squeezed(&format!("Left:{}", sides.left.path.as_str())))
            && joined.contains(&squeezed(&format!("Right:{}", sides.right.path.as_str()))),
        "both targets stay complete, wrapped not clipped: {screen}"
    );
    assert!(
        joined.contains("Newestfile") && joined.contains("Sortmodifieddescending"),
        "preset summaries survive: {screen}"
    );
    assert_eq!(
        app.favorites.as_ref().unwrap().selected_entry_id(),
        Some(second.as_str())
    );
    // Typing after the resize still edits the same query, and opening reaches the selection.
    type_text(app, "Export");
    assert!(render(app, 44, 30).contains("Search: Export"));
}

fn open_pair_in_manager() -> (Places, String) {
    let mut places = places();
    let (camera, library) = (places.camera.clone(), places.library.clone());
    let id = add_pair(
        &mut places.app,
        "Import",
        side(&camera, None),
        side(&library, None),
    );
    open_manager(&mut places.app);
    (places, id)
}

fn stored_record(app: &App, id: &str) -> FavoriteRecord {
    let path = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().expect("store").path().to_path_buf());
    quickthorn_core::FavoriteStore::at(&path)
        .load()
        .expect("store")
        .entries()
        .iter()
        .find(|record| record.id == id)
        .cloned()
        .expect("stored record")
}

fn views(record: &FavoriteRecord) -> (Option<FavoriteViewPreset>, Option<FavoriteViewPreset>) {
    match &record.place {
        FavoritePlace::Pair { left, right } => (left.view.clone(), right.view.clone()),
        FavoritePlace::Folder(target) => (target.view.clone(), None),
    }
}

#[test]
fn favorite_places_tui_manager_shows_kind_sides_and_edits_a_newest_file_preset() {
    let (mut places, id) = open_pair_in_manager();
    let app = &mut *places.app;
    let sides = pair_sides(app, &id);
    let screen = render(app, 120, 30);
    assert!(
        screen.contains("Kind: Pair")
            && screen.contains(&format!("Left: {}", sides.left.path.as_str()))
            && screen.contains(&format!("Right: {}", sides.right.path.as_str())),
        "kind and both sides: {screen}"
    );
    for hint in [
        "F2 Side",
        "F3 Sort",
        "F4 Hidden",
        "F5 Newest file",
        "F6 View filter",
        "F7 Swap sides",
        "Ctrl+S Save",
    ] {
        assert!(screen.contains(hint), "manager hint {hint:?}: {screen}");
    }
    let before = stored_record(app, &id);
    key(app, KeyCode::F(5));
    let draft = render(app, 120, 30);
    assert!(
        draft.contains("Newest file"),
        "the draft shows the preset: {draft}"
    );
    assert_eq!(
        stored_record(app, &id),
        before,
        "nothing is stored before Save"
    );
    ctrl(app, 's');
    let saved = stored_record(app, &id);
    let (left, right) = views(&saved);
    assert_eq!(
        left.and_then(|view| view.landing),
        Some(FavoriteLanding::NewestFile)
    );
    assert_eq!(right, None, "only the focused side changed");
    assert_eq!(saved.name, "Import");
    assert_eq!(saved.place, {
        let FavoritePlace::Pair { left, right } = saved.place.clone() else {
            panic!()
        };
        FavoritePlace::Pair { left, right }
    });
    let sides_after = pair_sides(app, &id);
    assert_eq!(sides_after.left.target, sides.left.target);
    assert_eq!(sides_after.right.target, sides.right.target);
}

#[test]
fn favorite_places_tui_manager_targets_the_right_side_and_swaps_sides() {
    let (mut places, id) = open_pair_in_manager();
    let app = &mut *places.app;
    let sides = pair_sides(app, &id);
    key(app, KeyCode::F(2));
    key(app, KeyCode::F(3));
    key(app, KeyCode::F(4));
    ctrl(app, 's');
    let (left, right) = views(&stored_record(app, &id));
    assert_eq!(left, None);
    let right = right.expect("the right side carries the preset");
    assert_eq!(
        right.sort,
        Some(FavoriteViewSort {
            key: FavoriteSortKey::Name,
            direction: FavoriteSortDirection::Asc
        })
    );
    assert_eq!(right.hidden, Some(FavoriteHiddenEntries::Show));

    key(app, KeyCode::F(7));
    let swapped_draft = render(app, 120, 30);
    assert!(swapped_draft.contains("Kind: Pair"));
    ctrl(app, 's');
    let swapped = pair_sides(app, &id);
    assert_eq!(swapped.left.target, sides.right.target, "sides exchange");
    assert_eq!(swapped.right.target, sides.left.target);
    assert!(
        swapped.left.view.is_some(),
        "the preset travels with its target"
    );
    assert_eq!(swapped.right.view, None);
}

#[test]
fn favorite_places_tui_manager_sets_a_folder_preset_with_filter_text() {
    let root = tempfile::tempdir().expect("root");
    let logs = dir_with(root.path(), "logs", &["a.log"]);
    let mut app = open_at(root.path());
    let id = add_folder(&mut app, "Logs", &logs, None);
    open_manager(&mut app);
    let screen = render(&mut app, 120, 30);
    assert!(screen.contains("Kind: Folder"), "{screen}");
    key(&mut app, KeyCode::F(3));
    key(&mut app, KeyCode::F(3));
    key(&mut app, KeyCode::F(6));
    type_text(&mut app, "log");
    let editing = render(&mut app, 120, 30);
    assert!(editing.contains("View filter: log"), "{editing}");
    key(&mut app, KeyCode::Enter);
    ctrl(&mut app, 's');
    let (view, none) = views(&stored_record(&app, &id));
    assert_eq!(none, None);
    assert_eq!(
        view,
        Some(FavoriteViewPreset {
            sort: Some(FavoriteViewSort {
                key: FavoriteSortKey::Name,
                direction: FavoriteSortDirection::Desc
            }),
            filter: Some("log".into()),
            hidden: None,
            landing: None,
        })
    );
}

#[test]
fn favorite_places_tui_manager_keeps_the_draft_after_a_refused_preset_and_across_resize() {
    let (mut places, id) = open_pair_in_manager();
    let app = &mut *places.app;
    let before = stored_record(app, &id);
    key(app, KeyCode::F(5));
    key(app, KeyCode::F(6));
    type_text(app, &"a".repeat(257));
    key(app, KeyCode::Enter);
    ctrl(app, 's');
    let refused = render(app, 400, 30);
    assert!(
        refused.contains("Error:"),
        "the refusal is shown: {refused}"
    );
    assert!(
        refused.contains("Newest file") && refused.contains(&"a".repeat(257)),
        "the draft stays: {refused}"
    );
    assert_eq!(
        stored_record(app, &id),
        before,
        "a refused save writes nothing"
    );
    app.handle_resize(50, 24);
    let narrow = render(app, 50, 24);
    assert!(
        narrow.contains("Kind: Pair") && narrow.contains("Newest file"),
        "the draft and selection survive a resize: {narrow}"
    );
    key(app, KeyCode::Esc);
    assert!(
        render(app, 50, 24).contains("Discard draft"),
        "the unsaved preset is protected"
    );
}

#[test]
fn favorite_places_tui_manager_f8_adds_both_panes_as_a_pair() {
    let mut places = places();
    let app = &mut *places.app;
    open_manager(app);
    key(app, KeyCode::F(8));
    let window = hotlist(app);
    assert_eq!(window.entries.len(), 1);
    assert!(window.entries[0].pair.is_some(), "{:?}", window.entries);
    let screen = render(app, 120, 30);
    assert!(screen.contains("Kind: Pair"), "{screen}");
}

#[test]
fn favorite_places_tui_store_rows_still_decode_for_queries_the_picker_issues() {
    // The picker reads pairs and groups from the same folder search window the
    // other frontends use; a plain folder favorite still appears as a row.
    let root = tempfile::tempdir().expect("root");
    let dir = dir_with(root.path(), "plain", &[]);
    let mut app = open_at(root.path());
    let id = add_folder(&mut app, "Plain", &dir, None);
    open_picker(&mut app);
    type_text(&mut app, "Plain");
    let buffer = render_buffer(&mut app, 120, 30);
    assert!(
        (0..buffer.area.height).any(|y| row_text(&buffer, y).trim_start().starts_with("Id:")),
        "{}",
        buffer_text(&buffer)
    );
    let window = app.shell.with_workspace(|ws, reg, km| {
        match quickthorn_core::handle_query(
            Some(ws),
            reg,
            km,
            Query::FolderSearch {
                query: app.favorites.as_ref().unwrap().search_args(),
            },
        )
        .unwrap()
        {
            QueryResult::FolderSearch(window) => window,
            other => panic!("{other:?}"),
        }
    });
    assert!(window.pairs.is_empty());
    assert!(window
        .rows
        .iter()
        .any(|row| row.favorite_id.as_deref() == Some(id.as_str())));
}

/// Rebind a picker-scoped action; the answer's debug text names what it displaced.
fn rebind(app: &mut App, chord: &str, command: &str) -> Result<String, quickthorn_api::ApiError> {
    app.shell
        .dispatch_command(quickthorn_api::Command::RebindKey {
            chord: chord.into(),
            command: command.into(),
            args: None,
        })
        .map(|answer| format!("{answer:?}"))
}

#[test]
fn favorite_places_tui_hints_and_actions_follow_the_effective_picker_bindings() {
    let mut places = places();
    import_pair(&mut places);
    let app = &mut *places.app;
    // The shared scoped metadata is the only source of the pair keys.
    open_picker(app);
    type_text(app, "Import");
    let defaults = render(app, 120, 30);
    for hint in [
        "F3 Current tabs",
        "F4 Swapped",
        "F7 Add both panes",
        "F8 Undo open",
    ] {
        assert!(defaults.contains(hint), "{hint}: {defaults}");
    }
    key(app, KeyCode::Esc);

    // Moving Current tabs onto F9 moves its hint and its action together.
    rebind(app, "F9", "folders.pair_current_tabs").expect("rebind current tabs");
    let before = tab_paths(app, PaneSide::Left);
    open_picker(app);
    type_text(app, "Import");
    let moved = render(app, 120, 30);
    assert!(
        moved.contains("F9 Current tabs") && !moved.contains("F3 Current tabs"),
        "{moved}"
    );
    key(app, KeyCode::F(3));
    assert!(
        matches!(app.mode(), UiMode::Favorites),
        "F3 no longer opens the pair"
    );
    assert_eq!(tab_paths(app, PaneSide::Left), before);
    key(app, KeyCode::F(9));
    assert_eq!(
        names(app, active_tab(app, PaneSide::Left)),
        vec![
            "..".to_string(),
            "cam-a.raw".to_string(),
            "cam-b.raw".to_string()
        ],
        "F9 opens the pair in the current tabs"
    );
    assert_eq!(tab_paths(app, PaneSide::Left).len(), before.len());

    // F3 is free now, so Copy here may take it; the pair row refuses it.
    rebind(app, "F3", "folders.copy_here").expect("rebind copy here");
    open_picker(app);
    type_text(app, "Import");
    let copy = render(app, 120, 30);
    assert!(
        copy.contains("F3 Copy here") && !copy.contains("F5 Copy here"),
        "{copy}"
    );
    key(app, KeyCode::F(3));
    assert!(render(app, 120, 30).contains("Copy here and Move here need a folder row"));
    key(app, KeyCode::Esc);

    // Taking another picker action's key displaces it, as scoped bindings do.
    let answer = rebind(app, "F7", "folders.undo_open").expect("rebind undo open");
    assert!(
        answer.contains("folders.add_both_panes"),
        "displaced: {answer}"
    );
    let records = hotlist(app).total;
    open_picker(app);
    let displaced = render(app, 120, 30);
    assert!(
        displaced.contains("F7 Undo open") && !displaced.contains("Add both panes"),
        "{displaced}"
    );
    key(app, KeyCode::F(7));
    assert!(
        render(app, 120, 30).contains("returned to their previous folders"),
        "F7 now runs Undo open (of the current-tabs open above), not Add both panes"
    );
    assert_eq!(hotlist(app).total, records);
    // Unbinding removes the hint and the action.
    key(app, KeyCode::Esc);
    app.shell
        .dispatch_command(quickthorn_api::Command::UnbindKey { chord: "F7".into() })
        .expect("unbind F7");
    open_picker(app);
    assert!(!render(app, 120, 30).contains("F7 Undo open"));
    key(app, KeyCode::F(7));
    assert!(
        !render(app, 120, 30).contains("Nothing to undo open"),
        "F7 does nothing once unbound"
    );
}

#[test]
fn favorite_places_tui_height_reduction_keeps_the_selected_pair() {
    let mut places = places();
    let library = places.library.clone();
    let app = &mut *places.app;
    let mut last = String::new();
    for index in 0..25 {
        let dir = dir_with(places._root.path(), &format!("side-{index:02}"), &[]);
        last = add_pair(
            app,
            &format!("Match {index:02}"),
            side(&dir, None),
            side(&library, None),
        );
    }
    open_picker(app);
    type_text(app, "Match");
    select_entry(app, &last);
    let tall = render(app, 120, 30);
    assert!(tall.contains(&format!("Pair:{last} Match 24")), "{tall}");

    app.handle_resize(120, 24);
    let short = render_buffer(app, 120, 24);
    let screen = buffer_text(&short);
    assert_eq!(
        app.favorites.as_ref().unwrap().selected_entry_id(),
        Some(last.as_str()),
        "the 25th pair stays selected on a shorter page: {screen}"
    );
    let row = row_starting(&short, &format!("Pair:{last} Match 24"))
        .unwrap_or_else(|| panic!("selected pair row missing: {screen}"));
    assert!(is_reversed(&short, row));
    let sides = pair_sides(app, &last);
    assert!(
        screen.contains(&format!("Left: {}", sides.left.path.as_str())),
        "and its detail is shown: {screen}"
    );
    key(app, KeyCode::Enter);
    assert!(
        names(app, active_tab(app, PaneSide::Left))
            .iter()
            .all(|name| name == ".."),
        "Enter opens the retained pair (an empty folder)"
    );
}

/// A pair whose two targets wrap to far more rows than a 44x24 terminal has.
fn long_pair(places: &mut Places) -> String {
    let app = &mut *places.app;
    for nickname in ["shelf", "archive"] {
        app.execute_command(
            "connections.create",
            serde_json::json!({"nickname": nickname, "kind": "sftp", "host": format!("{nickname}.example"),
                               "username": "ada", "port": 22}),
        )
        .expect("connection");
    }
    let ids: Vec<String> = app.shell.with_workspace(|ws, reg, km| {
        match quickthorn_core::handle_query(Some(ws), reg, km, Query::Connections)
            .expect("connections")
        {
            QueryResult::Connections(rows) => ["shelf", "archive"]
                .iter()
                .map(|name| {
                    rows.iter()
                        .find(|row| &row.nickname == name)
                        .unwrap()
                        .id
                        .clone()
                })
                .collect(),
            other => panic!("{other:?}"),
        }
    });
    let deep = |tag: &str| {
        (0..22)
            .map(|index| format!("{tag}-segment-{index:02}"))
            .collect::<Vec<_>>()
            .join("/")
    };
    let side = |id: &str, tag: &str, view: FavoriteViewPreset| FavoritePlaceTarget {
        target: FavoriteTarget::SavedConnection {
            connection_id: id.into(),
            relative_path: deep(tag),
        },
        view: Some(view),
    };
    let left = FavoriteViewPreset {
        filter: Some("long-filter-".repeat(6)),
        landing: Some(FavoriteLanding::NewestFile),
        ..newest_preset()
    };
    let right = FavoriteViewPreset {
        sort: Some(FavoriteViewSort {
            key: FavoriteSortKey::Name,
            direction: FavoriteSortDirection::Desc,
        }),
        hidden: Some(FavoriteHiddenEntries::Show),
        ..Default::default()
    };
    add_pair(
        app,
        "Deep",
        side(&ids[0], "left", left),
        side(&ids[1], "right", right),
    )
}

/// Page through a detail view with PageDown and return its rows by position,
/// as the indicator line numbers them.
fn read_details(app: &mut App, width: u16, height: u16) -> Vec<String> {
    let indicator = regex_numbers;
    let mut rows: std::collections::BTreeMap<usize, String> = Default::default();
    let mut total = 0;
    for _ in 0..40 {
        let screen = render(app, width, height);
        let lines: Vec<&str> = screen.lines().collect();
        let at = lines
            .iter()
            .position(|line| line.contains("Details "))
            .unwrap_or_else(|| panic!("no detail indicator: {screen}"));
        let (first, last, of) = indicator(lines[at]).expect("indicator numbers");
        total = of;
        for (offset, line) in lines[at + 1..].iter().take(last - first + 1).enumerate() {
            rows.insert(first + offset, line.trim().to_string());
        }
        if last >= of {
            break;
        }
        key(app, KeyCode::PageDown);
    }
    assert_eq!(
        rows.len(),
        total,
        "every detail row was reachable: {rows:?}"
    );
    rows.into_values().collect()
}

fn regex_numbers(line: &str) -> Option<(usize, usize, usize)> {
    let rest = line.split("Details ").nth(1)?;
    let mut parts = rest
        .split(|ch: char| !ch.is_ascii_digit())
        .filter(|part| !part.is_empty());
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

#[test]
fn favorite_places_tui_picker_details_beyond_the_viewport_are_reachable_by_paging() {
    let mut places = places();
    let id = long_pair(&mut places);
    let app = &mut *places.app;
    let sides = pair_sides(app, &id);
    open_picker(app);
    app.handle_resize(44, 24);
    type_text(app, "Deep");
    let first = render(app, 44, 24);
    assert!(
        first.contains("PgUp/PgDn Details"),
        "visible plain-key control: {first}"
    );
    let rows = read_details(app, 44, 24);
    let joined = squeezed(&rows.join("\n"));
    for side in [&sides.left, &sides.right] {
        assert!(
            joined.contains(&squeezed(side.path.as_str())),
            "the whole target is reachable: {}\n{rows:?}",
            side.path.as_str()
        );
    }
    for summary in [
        "Filter\"long-filter-",
        "Newestfile",
        "Sortnamedescending",
        "Showhiddenfiles",
    ] {
        assert!(joined.contains(summary), "{summary} reachable: {rows:?}");
    }
    assert_eq!(
        app.favorites.as_ref().unwrap().selected_entry_id(),
        Some(id.as_str()),
        "paging keeps the selected pair"
    );
    key(app, KeyCode::PageUp);
    assert!(
        render(app, 44, 24).contains("Details "),
        "PageUp pages back"
    );
}

#[test]
fn favorite_places_tui_manager_details_beyond_the_viewport_are_reachable_and_keep_the_draft() {
    let mut places = places();
    let id = long_pair(&mut places);
    let app = &mut *places.app;
    let sides = pair_sides(app, &id);
    open_manager(app);
    app.handle_resize(44, 24);
    type_text(app, "X");
    let first = render(app, 44, 24);
    assert!(
        first.contains("PgUp/PgDn Details"),
        "visible plain-key control: {first}"
    );
    let rows = read_details(app, 44, 24);
    let joined = squeezed(&rows.join("\n"));
    for side in [&sides.left, &sides.right] {
        assert!(
            joined.contains(&squeezed(side.path.as_str())),
            "the whole target is reachable: {}\n{rows:?}",
            side.path.as_str()
        );
    }
    for summary in ["Newestfile", "Sortnamedescending"] {
        assert!(joined.contains(summary), "{summary} reachable: {rows:?}");
    }
    let after = render(app, 44, 24);
    assert!(
        after.contains("Draft:DeepX"),
        "the draft survives paging: {after}"
    );
    ctrl(app, 's');
    assert_eq!(stored_record(app, &id).name, "DeepX");
}

#[test]
fn favorite_places_tui_feedback_names_come_from_the_ids_not_the_first_page() {
    let root = tempfile::tempdir().expect("root");
    let camera = dir_with(root.path(), "camera", &["a.raw"]);
    let library = dir_with(root.path(), "library", &["b.txt"]);
    // More records than one hotlist page holds, the pair last. The fillers are
    // seeded in the store file: adding 201 through the app one by one took
    // minutes, and adding a record is what the other tests here exercise.
    #[derive(serde::Serialize)]
    struct Seed {
        version: u32,
        revision: u64,
        group: Vec<quickthorn_api::FavoriteGroup>,
        favorite: Vec<FavoriteRecord>,
    }
    let favorite = (0..201)
        .map(|index| {
            let dir = dir_with(root.path(), &format!("filler-{index:03}"), &[]);
            FavoriteRecord::folder(
                format!("filler-{index:03}"),
                format!("Filler {index:03}"),
                target_of(&dir),
            )
        })
        .collect();
    let seed = Seed {
        version: 2,
        revision: 1,
        group: Vec::new(),
        favorite,
    };
    let seed = toml::to_string(&seed).expect("seed hotlist");
    let mut app = crate::test_support::open_isolated_app_with_hotlist(root.path(), &seed);
    settle(&app);
    assert_eq!(hotlist(&app).total, 201, "every seeded filler loaded");
    let id = add_pair(&mut app, "Last", side(&camera, None), side(&library, None));
    let sides = pair_sides(&app, &id);
    let result = quickthorn_api::PairOpenResult {
        resolutions: None,
        id: id.clone(),
        mode: quickthorn_api::PairOpenMode::NewTabs,
        swapped: false,
        left: quickthorn_api::PairSideOutcome {
            pane: PaneSide::Left,
            outcome: quickthorn_api::PlaceOpenOutcome::Opened { tab: TabId::new(1) },
        },
        right: quickthorn_api::PairSideOutcome {
            pane: PaneSide::Right,
            outcome: quickthorn_api::PlaceOpenOutcome::Opened { tab: TabId::new(2) },
        },
        undo_available: true,
    };
    let feedback = app.pair_feedback(&result);
    assert_eq!(feedback.title, "Opened pair Last");
    assert!(
        feedback.lines[0].text.contains(sides.left.path.as_str())
            && feedback.lines[1].text.contains(sides.right.path.as_str()),
        "{feedback:?}"
    );

    // Add both panes names the new pair even past the first page.
    app.handle_resize(120, 30);
    app.handle_chord(Chord::from_str("Ctrl+D").unwrap());
    let before = hotlist(&app).total;
    key(&mut app, KeyCode::F(7));
    let screen = render(&mut app, 120, 30);
    assert_eq!(hotlist(&app).total, before + 1);
    let folder = root
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        screen.contains(&format!("Added pair {folder} + {folder}")),
        "the new pair is named from its own ID: {screen}"
    );
}

fn help_row(app: &mut App, filter: &str) -> String {
    app.handle_resize(160, 30);
    app.open_help().expect("help");
    type_text(app, filter);
    let screen = render(app, 160, 30);
    key(app, KeyCode::Esc);
    assert!(matches!(app.mode(), UiMode::Normal), "{:?}", app.mode());
    screen
}

#[test]
fn favorite_places_tui_keyboard_help_lists_the_scoped_place_actions_with_their_effective_keys() {
    let mut places = places();
    let app = &mut *places.app;
    for (id, key_name) in [
        ("folders.pair_current_tabs", "F3"),
        ("folders.pair_swapped", "F4"),
        ("folders.add_both_panes", "F7"),
        ("folders.undo_open", "F8"),
        ("folders.copy_here", "F5"),
        ("folders.move_here", "F6"),
    ] {
        let defaults = help_row(app, id);
        assert!(
            defaults
                .lines()
                .any(|line| line.contains(id) && line.contains(key_name)),
            "{id} {key_name}: {defaults}"
        );
    }
    rebind(app, "F9", "folders.pair_current_tabs").expect("rebind");
    let moved = help_row(app, "folders.pair_current");
    assert!(
        moved
            .lines()
            .any(|line| line.contains("folders.pair_current_tabs") && line.contains("F9")),
        "{moved}"
    );
    assert!(!moved.contains("F3"), "{moved}");
    // Removing the override restores the default key; unbinding that masks it.
    for chord in ["F9", "F3"] {
        app.shell
            .dispatch_command(quickthorn_api::Command::UnbindKey {
                chord: chord.into(),
            })
            .expect("unbind");
    }
    let unbound = help_row(app, "folders.pair_current");
    assert!(
        unbound
            .lines()
            .any(|line| line.contains("folders.pair_current_tabs") && line.contains("No shortcut")),
        "{unbound}"
    );
}

#[test]
fn favorite_places_tui_outcome_names_the_effective_undo_open_key() {
    let mut places = places();
    import_pair(&mut places);
    let app = &mut *places.app;
    let open_pair = |app: &mut App| {
        open_picker(app);
        type_text(app, "Import");
        key(app, KeyCode::Enter);
        assert!(matches!(app.mode(), UiMode::Normal));
        // Only the message: the random folder name on screen can hold "F9".
        let screen = render(app, 160, 30);
        let line = screen.lines().find(|line| line.contains("Undo open:"));
        line.unwrap_or(&screen).to_owned()
    };
    let default = open_pair(app);
    assert!(
        default.contains("Undo open: F8 in the Favorites picker"),
        "{default}"
    );
    rebind(app, "F9", "folders.undo_open").expect("rebind");
    let moved = open_pair(app);
    assert!(
        moved.contains("Undo open: F9 in the Favorites picker") && !moved.contains("F8"),
        "{moved}"
    );
    for chord in ["F9", "F8"] {
        app.shell
            .dispatch_command(quickthorn_api::Command::UnbindKey {
                chord: chord.into(),
            })
            .expect("unbind");
    }
    let unbound = open_pair(app);
    assert!(
        unbound.contains("Undo open: command search") && !unbound.contains("F9"),
        "{unbound}"
    );
}

/// A pair of long, nonexistent local folders: opening it fails before any pane
/// changes, and its feedback names both targets in full.
fn long_local_pair(places: &mut Places) -> String {
    let deep = |tag: &str| {
        let path = (0..22)
            .map(|index| format!("{tag}-missing-segment-{index:02}"))
            .collect::<Vec<_>>()
            .join("/");
        quickthorn_core::favorite_local_target(&VPath::parse(&format!("/{path}")).expect("path"))
    };
    let preset = FavoriteViewPreset {
        filter: Some("long-filter-".repeat(6)),
        ..newest_preset()
    };
    add_pair(
        &mut places.app,
        "Gone",
        FavoritePlaceTarget {
            target: deep("left"),
            view: Some(preset),
        },
        FavoritePlaceTarget {
            target: deep("right"),
            view: None,
        },
    )
}

fn assert_paged_with_controls(app: &mut App, id: &str, required: &[String]) {
    let screen = render(app, 44, 24);
    assert!(
        screen.contains(&format!("Pair:{id}")) && screen.contains("PgUp/PgDn Details"),
        "the selected pair, its pager and the hints stay visible: {screen}"
    );
    assert!(
        screen.contains("Add both panes") && screen.contains("Undo open"),
        "{screen}"
    );
    let rows = read_details(app, 44, 24);
    let joined = squeezed(&rows.join("\n"));
    for needle in required {
        assert!(
            joined.contains(&squeezed(needle)),
            "{needle} reachable: {rows:?}"
        );
    }
    assert_eq!(
        app.favorites.as_ref().unwrap().selected_entry_id(),
        Some(id),
        "paging keeps the selected pair"
    );
    let after = render(app, 44, 24);
    assert!(after.contains("PgUp/PgDn Details") && after.contains(&format!("Pair:{id}")));
}

#[test]
fn favorite_places_tui_long_failed_feedback_keeps_the_pair_pager_and_hints() {
    let mut places = places();
    let id = long_local_pair(&mut places);
    let app = &mut *places.app;
    let sides = pair_sides(app, &id);
    open_picker(app);
    app.handle_resize(44, 24);
    type_text(app, "Gone");
    key(app, KeyCode::Enter);
    assert!(
        matches!(app.mode(), UiMode::Favorites),
        "a failed open keeps the picker"
    );
    assert_paged_with_controls(
        app,
        &id,
        &[
            "Pair Gone cannot open: nothing changed".to_string(),
            sides.left.path.as_str().to_string(),
            sides.right.path.as_str().to_string(),
            "long-filter-".to_string(),
            "Newest file".to_string(),
        ],
    );
}

#[test]
fn favorite_places_tui_long_pending_feedback_keeps_the_pair_pager_and_hints() {
    let mut places = places();
    let id = long_pair(&mut places);
    let app = &mut *places.app;
    let sides = pair_sides(app, &id);
    open_picker(app);
    app.handle_resize(44, 24);
    type_text(app, "Deep");
    key(app, KeyCode::Enter);
    assert!(
        matches!(app.mode(), UiMode::Favorites),
        "pending sides keep the picker: {:?}",
        app.mode()
    );
    assert_paged_with_controls(
        app,
        &id,
        &[
            sides.left.path.as_str().to_string(),
            sides.right.path.as_str().to_string(),
            "Newest file".to_string(),
            "waiting for the connection".to_string(),
        ],
    );
}

mod wording {
    //! The wording of core's place outcomes: every side, entry and tab is named.

    use crate::places::{self, GroupSummary, Tone};
    use quickthorn_api::{
        ApiError, ApiErrorKind, GroupEntryOutcome, PairOpenMode, PairOpenResult, PairSide,
        PairSideOutcome, PaneSide, PlaceOpenOutcome, PlaceSkipReason, TabId, UndoOpenResult,
        UndoOpenTab, UndoOpenTabOutcome,
    };

    fn tab(raw: u64) -> TabId {
        TabId::new(raw)
    }

    fn error(reason: &str, action: Option<&str>) -> ApiError {
        ApiError {
            kind: ApiErrorKind::Ops,
            target: None,
            reason: reason.into(),
            action: action.map(str::to_string),
        }
    }

    fn pair(left: PlaceOpenOutcome, right: PlaceOpenOutcome, swapped: bool) -> PairOpenResult {
        let (left_pane, right_pane) = if swapped {
            (PaneSide::Right, PaneSide::Left)
        } else {
            (PaneSide::Left, PaneSide::Right)
        };
        PairOpenResult {
            resolutions: None,
            id: "pair-1".into(),
            mode: PairOpenMode::NewTabs,
            swapped,
            left: PairSideOutcome {
                pane: left_pane,
                outcome: left,
            },
            right: PairSideOutcome {
                pane: right_pane,
                outcome: right,
            },
            undo_available: true,
        }
    }

    fn texts(feedback: &places::PlaceFeedback) -> Vec<String> {
        feedback
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect()
    }

    #[test]
    fn favorite_places_tui_wording_names_each_pair_side_and_its_outcome() {
        let clean = places::describe_pair(
            &pair(
                PlaceOpenOutcome::Opened { tab: tab(7) },
                PlaceOpenOutcome::Reused { tab: tab(8) },
                false,
            ),
            "Import",
            ["/camera", "/library"],
        );
        assert_eq!(clean.title, "Opened pair Import");
        assert!(clean.clean() && clean.undo_available);
        assert_eq!(
            texts(&clean),
            vec![
                "Left side (/camera) in the left pane: opened".to_string(),
                "Right side (/library) in the right pane: already open, reused".to_string(),
            ]
        );

        let failed = places::describe_pair(
            &pair(
                PlaceOpenOutcome::Opened { tab: tab(7) },
                PlaceOpenOutcome::Failed {
                    error: error("connection lost", Some("reconnect")),
                    tab: Some(tab(8)),
                },
                true,
            ),
            "Import",
            ["/camera", "/library"],
        );
        assert_eq!(failed.title, "Pair Import opened with problems");
        assert!(!failed.clean());
        assert_eq!(failed.lines[0].tone, Tone::Ok);
        assert_eq!(failed.lines[1].tone, Tone::Failed);
        assert_eq!(
            failed.lines[0].text, "Left side (/camera) in the right pane: opened",
            "a swapped open names the pane each side went to"
        );
        assert_eq!(
            failed.lines[1].text,
            "Right side (/library) in the left pane: failed, connection lost - reconnect; its tab stays open for recovery"
        );

        let other = places::describe_pair(
            &pair(
                PlaceOpenOutcome::PendingConnection {
                    intent: "i".into(),
                    tab: Some(tab(9)),
                    connection_attempt: Some(3),
                },
                PlaceOpenOutcome::Stale { tab: None },
                false,
            ),
            "Import",
            ["/a", "/b"],
        );
        assert_eq!(other.lines[0].tone, Tone::Pending);
        assert!(other.lines[0].text.ends_with("waiting for the connection"));
        assert_eq!(other.lines[1].tone, Tone::Failed);
        assert!(other.lines[1]
            .text
            .ends_with("not opened because the pane changed first"));

        let skipped = places::describe_pair(
            &pair(
                PlaceOpenOutcome::Skipped {
                    reason: PlaceSkipReason::NeedsRepair {
                        reason: "forgotten connection".into(),
                    },
                },
                PlaceOpenOutcome::Opened { tab: tab(1) },
                false,
            ),
            "Import",
            ["/a", "/b"],
        );
        assert_eq!(skipped.lines[0].tone, Tone::Skipped);
        assert!(skipped.lines[0]
            .text
            .ends_with("skipped, needs repair (forgotten connection)"));
    }

    #[test]
    fn favorite_places_tui_wording_counts_unopened_folders_and_names_skipped_pairs() {
        let entries = vec![
            GroupEntryOutcome {
                resolution: None,
                id: "a".into(),
                outcome: PlaceOpenOutcome::Opened { tab: tab(1) },
            },
            GroupEntryOutcome {
                resolution: None,
                id: "b".into(),
                outcome: PlaceOpenOutcome::Failed {
                    error: error("gone", None),
                    tab: None,
                },
            },
        ];
        let summary = GroupSummary {
            entries: &entries,
            not_attempted: 2,
            skipped_pair_ids: &["p1".to_string()],
            skipped_pairs: 3,
            pane: Some(PaneSide::Left),
            undo_available: true,
        };
        let name = |id: &str| format!("name-{id}");
        let feedback = places::describe_group(&summary, &name, "Work");
        assert_eq!(feedback.title, "Group Work opened with problems");
        assert_eq!(
            texts(&feedback),
            vec![
                "1 of 2 folders opened in the left pane".to_string(),
                "name-b: failed, gone".to_string(),
                "2 more folders were not opened (limit 16)".to_string(),
                "Skipped pair name-p1 (pairs open from their own row)".to_string(),
                "2 more pairs were skipped (pairs open from their own rows)".to_string(),
            ]
        );
        let nothing = GroupSummary {
            entries: &entries[1..],
            not_attempted: 0,
            skipped_pair_ids: &[],
            skipped_pairs: 0,
            pane: None,
            undo_available: false,
        };
        assert_eq!(
            places::describe_group(&nothing, &name, "Work").title,
            "Nothing opened from group Work"
        );
    }

    #[test]
    fn favorite_places_tui_wording_counts_a_fully_reused_group_as_success() {
        let entries = vec![
            GroupEntryOutcome {
                resolution: None,
                id: "a".into(),
                outcome: PlaceOpenOutcome::Reused { tab: tab(1) },
            },
            GroupEntryOutcome {
                resolution: None,
                id: "b".into(),
                outcome: PlaceOpenOutcome::Reused { tab: tab(2) },
            },
        ];
        let summary = GroupSummary {
            entries: &entries,
            not_attempted: 0,
            skipped_pair_ids: &[],
            skipped_pairs: 0,
            pane: Some(PaneSide::Left),
            undo_available: true,
        };
        let name = |id: &str| id.to_string();
        let feedback = places::describe_group(&summary, &name, "Work");
        assert_eq!(feedback.title, "Opened group Work");
        assert!(feedback.clean(), "{feedback:?}");
        assert_eq!(feedback.lines[0].tone, Tone::Ok);
        assert_eq!(
            feedback.lines[0].text,
            "2 of 2 folders opened in the left pane"
        );
        assert_eq!(feedback.lines[1].text, "a: already open, reused");
    }

    #[test]
    fn favorite_places_tui_wording_reports_every_undo_open_tab_outcome() {
        let outcome = |tab_id, outcome| UndoOpenTab {
            pane: PaneSide::Left,
            tab: tab(tab_id),
            outcome,
        };
        let result = UndoOpenResult {
            tabs: vec![
                outcome(1, UndoOpenTabOutcome::Closed),
                outcome(2, UndoOpenTabOutcome::Closed),
                outcome(3, UndoOpenTabOutcome::Returned),
                outcome(4, UndoOpenTabOutcome::Changed),
                outcome(5, UndoOpenTabOutcome::KeptLastTab),
                outcome(6, UndoOpenTabOutcome::Gone),
            ],
            reactivated: vec![],
            focus: PaneSide::Left,
        };
        let feedback = places::describe_undo(&result);
        assert_eq!(feedback.title, "Undo open");
        assert_eq!(
            texts(&feedback),
            vec![
                "2 closed, 1 returned to its previous folder".to_string(),
                "Tab 4 in the left pane was left open because it changed".to_string(),
                "Tab 5 in the left pane was kept because it is the last tab in its pane"
                    .to_string(),
                "Tab 6 in the left pane was already closed".to_string(),
            ]
        );
        assert!(!feedback.undo_available);
        assert_eq!(places::nothing_to_undo().title, "Nothing to undo open");
    }

    #[test]
    fn favorite_places_tui_wording_pair_side_invalid_names_every_failing_side() {
        let both = ApiError {
            kind: ApiErrorKind::PairSideInvalid {
                dynamic_errors: Vec::new().into(),
                sides: vec![PairSide::Left, PairSide::Right],
            },
            target: Some("pair-1".into()),
            reason: "Left side: gone; Right side: gone".into(),
            action: None,
        };
        let feedback =
            places::pair_failure(&both, "Import", ["/camera", "/library"]).expect("a pair refusal");
        assert_eq!(feedback.title, "Pair Import cannot open: nothing changed");
        assert_eq!(
            texts(&feedback)[0],
            "Left side (/camera) and Right side (/library) cannot open"
        );
        assert!(places::pair_failure(&error("x", None), "Import", ["/a", "/b"]).is_none());
    }
}
