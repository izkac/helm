//! favorites-only-picker group 6: the terminal draws core's outline and only
//! follows it when moving, folding and changing views.

use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    FolderOutlineItem, FolderOutlineSectionKind, FolderSearchArgs, FolderSearchSource,
    FolderSearchWindow, PairSide, PaneSide, Query, QueryResult,
};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

use super::{pane_snapshot, App, UiMode};
use crate::test_support::{open_isolated_app_with_hotlist, IsolatedApp};

fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_key(KeyEvent::new(code, modifiers));
}

fn key(app: &mut App, code: KeyCode) {
    press(app, code, KeyModifiers::NONE);
}

fn ctrl(app: &mut App, ch: char) {
    press(app, KeyCode::Char(ch), KeyModifiers::CONTROL);
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        key(app, KeyCode::Char(ch));
    }
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
    let mut screen = String::new();
    for y in 0..height {
        for x in 0..width {
            screen.push_str(frame.buffer[(x, y)].symbol());
        }
        screen.push('\n');
    }
    screen
}

/// A favorites document: groups by name, then `(name, group, target)` records.
struct Seed(String);

impl Seed {
    fn new(groups: &[&str]) -> Self {
        let mut text = String::from("version = 4\nrevision = 0\n");
        for group in groups {
            text += &format!("[[group]]\nid = \"g-{group}\"\nname = \"{group}\"\n");
        }
        Self(text)
    }

    fn record(mut self, name: &str, group: Option<&str>) -> Self {
        self.0 += &format!("[[favorite]]\nid = \"f-{name}\"\nname = \"{name}\"\n");
        if let Some(group) = group {
            self.0 += &format!("group_id = \"g-{group}\"\n");
        }
        self
    }

    fn local(path: &str) -> String {
        let segments: Vec<_> = path
            .split('/')
            .filter(|part| !part.is_empty())
            .map(|part| format!("{{ kind = \"text\", value = {part:?} }}"))
            .collect();
        format!(
            "{{ kind = \"local\", segments = [{}] }}",
            segments.join(", ")
        )
    }

    fn at(self, name: &str, group: Option<&str>, path: &str) -> Self {
        let mut seed = self.record(name, group);
        seed.0 += &format!("target = {}\n", Self::local(path));
        seed
    }

    fn folder(self, name: &str, group: Option<&str>) -> Self {
        let path = format!("/made-up/{name}");
        self.at(name, group, &path)
    }

    fn pair(self, name: &str, group: Option<&str>, left: &str) -> Self {
        let mut seed = self.record(name, group);
        let right = Self::local("/made-up/right");
        seed.0 += &format!("kind = \"pair\"\nleft = {left}\nright = {right}\n");
        seed
    }

    fn open(self, root: &Path) -> IsolatedApp {
        let mut app = open_isolated_app_with_hotlist(root, &self.0);
        app.handle_resize(120, 30);
        ctrl(&mut app, 'd');
        assert!(matches!(app.mode(), UiMode::Favorites), "{:?}", app.mode());
        app
    }
}

fn settle(app: &App) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let complete = || {
        app.shell.with_workspace(|ws, _, _| {
            let tabs = ws.column(PaneSide::Left).tabs();
            tabs.iter()
                .all(|tab| tab.file().map_or(true, |file| file.session().is_complete()))
        })
    };
    while !complete() {
        assert!(std::time::Instant::now() < deadline, "listing must settle");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn grouped() -> Seed {
    Seed::new(&["Media", "Work"])
        .folder("client", Some("Work"))
        .folder("films", Some("Media"))
        .pair("mirror", Some("Media"), &Seed::local("/made-up/left"))
        .folder("music", Some("Media"))
        .folder("inbox", None)
}

fn outline(app: &App, text: &str) -> FolderSearchWindow {
    let query = FolderSearchArgs {
        text: text.into(),
        source: FolderSearchSource::Favorites,
        outline: true,
        len: 200,
        ..Default::default()
    };
    app.shell
        .with_workspace(|ws, registry, keymap| {
            super::handle_query(Some(ws), registry, keymap, Query::FolderSearch { query })
        })
        .map(|answer| match answer {
            QueryResult::FolderSearch(window) => window,
            other => panic!("{other:?}"),
        })
        .expect("outline")
}

/// Core's outline as the text each drawn line must start with.
fn expected(window: &FolderSearchWindow) -> Vec<String> {
    let outline = window.outline.as_ref().expect("outline");
    let line = |item: &FolderOutlineItem| match *item {
        FolderOutlineItem::Heading { section } => {
            let section = &outline.sections[section as usize];
            match section.kind {
                FolderOutlineSectionKind::Elsewhere => {
                    format!("Not in favorites ({})", section.count)
                }
                _ => format!(
                    "[{}] {} ({})",
                    if section.folded { '+' } else { '-' },
                    section.name.as_deref().expect("name"),
                    section.count
                ),
            }
        }
        FolderOutlineItem::Folder { row } => {
            let row = &window.rows[row as usize];
            format!("Id:{} {}", row.id, row.name)
        }
        FolderOutlineItem::Pair { pair } => {
            let pair = &window.pairs[pair as usize];
            format!("Pair:{} {}", pair.id, pair.name)
        }
    };
    outline.items.iter().map(line).collect()
}

/// The drawn list lines, without the details of the selected one.
fn drawn(screen: &str) -> Vec<String> {
    let entry = |line: &&str| {
        ["Id:", "Pair:", "[+] ", "[-] ", "Not in favorites ("]
            .iter()
            .any(|start| line.starts_with(start))
    };
    let lines = screen.lines().map(str::trim).filter(entry);
    lines.map(str::to_owned).collect()
}

fn assert_drawn_like_core(app: &mut App, text: &str, width: u16) {
    let expected = expected(&outline(app, text));
    let screen = render(app, width, 30);
    let drawn = drawn(&screen);
    assert_eq!(drawn.len(), expected.len(), "{expected:?}\n{screen}");
    for (drawn, expected) in drawn.iter().zip(&expected) {
        assert!(drawn.starts_with(expected.as_str()), "{expected}\n{screen}");
    }
}

fn selected(app: &App) -> Option<String> {
    let picker = app.favorites.as_ref().expect("picker");
    picker.selected_entry_id().map(str::to_owned)
}

fn view(app: &App) -> FolderSearchSource {
    app.favorites.as_ref().expect("picker").search_args().source
}

#[test]
fn outline_6_1_draws_core_order_with_headings_pairs_and_counts_at_80_and_120() {
    let root = tempfile::tempdir().expect("root");
    let mut app = grouped().open(root.path());
    for width in [80, 120] {
        assert_drawn_like_core(&mut app, "", width);
    }
    let screen = render(&mut app, 100, 30);
    let names: Vec<_> = drawn(&screen);
    assert!(names[0].contains("inbox"), "{screen}");
    assert_eq!(names[1], "[-] Media (3)");
    assert!(names[3].contains("mirror  Pair"), "{screen}");
    assert_eq!(names[5], "[-] Work (1)");
}

#[test]
fn outline_6_1_typed_text_lists_other_folders_under_their_own_heading() {
    let root = tempfile::tempdir().expect("root");
    let visited = root.path().join("filmstrip-notes");
    std::fs::create_dir(&visited).expect("folder");
    let mut app = grouped().open(root.path());
    key(&mut app, KeyCode::Esc);
    let visited = std::fs::canonicalize(visited).expect("canonical");
    let path = quickthorn_vfs::VPath::from_os_path(&visited).expect("path");
    app.shell.with_workspace_mut(|ws, _| {
        ws.navigate(PaneSide::Left, path).expect("navigate");
    });
    settle(&app);
    ctrl(&mut app, 'd');
    assert!(!render(&mut app, 100, 30).contains("filmstrip-notes"));
    type_text(&mut app, "film");
    assert_drawn_like_core(&mut app, "film", 100);
    let screen = render(&mut app, 100, 30);
    let list = drawn(&screen);
    assert!(list[0].contains("films"), "{screen}");
    assert_eq!(list[1], "Not in favorites (1)");
    assert!(list[2].contains("filmstrip-notes"), "{screen}");
    // The heading is passed over: one Down is the folder below it.
    key(&mut app, KeyCode::Down);
    let picker = app.favorites.as_ref().expect("picker");
    assert_eq!(picker.selected_row().expect("row").name, "filmstrip-notes");
}

#[test]
fn outline_6_1_an_empty_store_says_how_to_start() {
    let root = tempfile::tempdir().expect("root");
    let mut app = Seed::new(&[]).open(root.path());
    let screen = render(&mut app, 100, 30);
    assert!(screen.contains("No favorites yet."), "{screen}");
}

#[test]
fn outline_6_1_an_unreadable_store_says_why_and_not_that_it_is_empty() {
    let root = tempfile::tempdir().expect("root");
    let mut app = Seed("malformed [".into()).open(root.path());
    let screen = render(&mut app, 100, 30);
    assert!(screen.contains("Favorites unavailable: "), "{screen}");
    assert!(screen.contains("hotlist.toml"), "{screen}");
    assert!(!screen.contains("No favorites yet."), "{screen}");
}

#[test]
fn outline_6_2_f2_and_the_live_shortcut_go_through_the_same_views() {
    let root = tempfile::tempdir().expect("root");
    let mut app = grouped().open(root.path());
    let order = [
        FolderSearchSource::Recent,
        FolderSearchSource::OpenTabs,
        FolderSearchSource::Favorites,
    ];
    assert_eq!(view(&app), FolderSearchSource::Favorites);
    for expected in order {
        key(&mut app, KeyCode::F(2));
        assert_eq!(view(&app), expected);
    }
    for expected in order {
        ctrl(&mut app, 'd');
        assert_eq!(view(&app), expected);
    }
    let screen = render(&mut app, 120, 30);
    assert!(
        screen.contains("[Favorites]  Recent  Open tabs"),
        "{screen}"
    );
    assert!(screen.contains("F2/Ctrl+D Next view"), "{screen}");
}

#[test]
fn outline_6_2_a_rebound_shortcut_changes_views_and_a_favorite_chord_does_not() {
    let root = tempfile::tempdir().expect("root");
    let keymap = r#"
[[binding]]
chord = "Ctrl+D"
command = "hotlist.go"
args = { id = "f-inbox" }
[[binding]]
chord = "Ctrl+U"
command = "hotlist.go"
"#;
    let mut app = crate::test_support::open_isolated_app_with_keymap(root.path(), keymap);
    app.handle_resize(120, 30);
    ctrl(&mut app, 'u');
    assert_eq!(view(&app), FolderSearchSource::Favorites);
    ctrl(&mut app, 'd');
    assert_eq!(view(&app), FolderSearchSource::Favorites);
    ctrl(&mut app, 'u');
    assert_eq!(view(&app), FolderSearchSource::Recent);
}

#[test]
fn outline_6_2_the_footer_names_only_shortcuts_that_change_the_view() {
    let root = tempfile::tempdir().expect("root");
    let keymap = ["Ctrl+N", "Ctrl+U", "F2"]
        .map(|chord| format!("[[binding]]\nchord = \"{chord}\"\ncommand = \"hotlist.go\"\n"))
        .concat();
    let mut app = crate::test_support::open_isolated_app_with_keymap(root.path(), &keymap);
    app.handle_resize(160, 30);
    ctrl(&mut app, 'u');
    let screen = render(&mut app, 160, 30);
    assert!(screen.contains("Ctrl+U Next view"), "{screen}");
    assert!(!screen.contains("F2/F2"), "{screen}");
    assert!(!screen.contains("Ctrl+N/"), "{screen}");
}

#[test]
fn outline_6_1_a_typed_match_names_its_group_and_only_grouped_rows_are_indented() {
    let root = tempfile::tempdir().expect("root");
    let mut app = Seed::new(&["Media"])
        .folder("inbox", None)
        .folder("music", Some("Media"))
        .open(root.path());
    let line = |screen: &str, id: &str| {
        let found = screen.lines().find(|line| line.contains(id));
        found.expect("row").trim_end().to_owned()
    };
    let screen = render(&mut app, 100, 30);
    let column = |id| line(&screen, id).find("Id:").expect("row");
    assert_eq!(column("Id:f-music"), column("Id:f-inbox") + 2, "{screen}");
    assert!(
        !line(&screen, "Id:f-music").contains("Media"),
        "under its heading"
    );
    // The next page is asked for, but the drawn rows are still this page's.
    app.favorites.as_mut().expect("picker").seek(500);
    let waiting = render(&mut app, 100, 30);
    assert_eq!(
        line(&waiting, "Id:f-inbox").find("Id:"),
        Some(column("Id:f-inbox"))
    );
    app.favorites.as_mut().expect("picker").seek(1);
    // Only spaces are not a search: the group headings are still there.
    type_text(&mut app, " ");
    let screen = render(&mut app, 100, 30);
    assert!(!line(&screen, "Id:f-music").contains("Media"), "{screen}");
    key(&mut app, KeyCode::Backspace);
    app.execute_command(
        "hotlist.fold_groups",
        serde_json::json!({"folded": true, "group_ids": ["g-Media"]}),
    )
    .expect("fold");
    type_text(&mut app, "music");
    let screen = render(&mut app, 100, 30);
    assert!(line(&screen, "Id:f-music").contains("· Media"), "{screen}");
}

#[test]
fn outline_6_2_folding_is_cores_and_the_selection_stays_with_the_group() {
    let root = tempfile::tempdir().expect("root");
    let mut app = grouped().open(root.path());
    assert_eq!(selected(&app).as_deref(), Some("f-inbox"));
    key(&mut app, KeyCode::Down);
    assert_eq!(
        selected(&app).as_deref(),
        Some("f-films"),
        "headings are skipped"
    );
    assert!(render(&mut app, 100, 30).contains("Left Fold group"));

    key(&mut app, KeyCode::Left);
    assert_eq!(selected(&app).as_deref(), Some("g-Media"));
    let sections = outline(&app, "").outline.expect("outline").sections;
    assert!(sections
        .iter()
        .any(|s| s.id.as_deref() == Some("g-Media") && s.folded));
    assert_drawn_like_core(&mut app, "", 100);
    assert!(render(&mut app, 100, 30).contains("Enter or Right Unfold group"));

    // A folded heading is one stop between its neighbors.
    key(&mut app, KeyCode::Down);
    assert_eq!(selected(&app).as_deref(), Some("f-client"));
    key(&mut app, KeyCode::Up);
    assert_eq!(selected(&app).as_deref(), Some("g-Media"));

    key(&mut app, KeyCode::Enter);
    assert!(matches!(app.mode(), UiMode::Favorites), "Enter unfolds");
    assert_eq!(selected(&app).as_deref(), Some("f-films"));
    key(&mut app, KeyCode::Left);
    key(&mut app, KeyCode::Right);
    assert_eq!(selected(&app).as_deref(), Some("f-films"));
    assert_drawn_like_core(&mut app, "", 100);

    // Without a group there is nothing to fold.
    key(&mut app, KeyCode::Up);
    key(&mut app, KeyCode::Left);
    assert_eq!(selected(&app).as_deref(), Some("f-inbox"));
}

#[test]
fn outline_6_2_ctrl_up_and_down_move_by_group() {
    let root = tempfile::tempdir().expect("root");
    let mut app = grouped().open(root.path());
    for (code, id) in [
        (KeyCode::Down, "f-films"),
        (KeyCode::Down, "f-client"),
        (KeyCode::Down, "f-client"),
        (KeyCode::Up, "f-films"),
        (KeyCode::Up, "f-inbox"),
    ] {
        press(&mut app, code, KeyModifiers::CONTROL);
        assert_eq!(selected(&app).as_deref(), Some(id));
    }
}

#[test]
fn outline_6_2_a_pair_with_a_dynamic_side_keeps_left_and_right() {
    let root = tempfile::tempdir().expect("root");
    let template = "{ kind = \"template\", template = \"{home}/{yyyy}\" }";
    let mut app = Seed::new(&["Media"])
        .pair("dated", Some("Media"), template)
        .pair("plain", Some("Media"), &Seed::local("/made-up/left"))
        .open(root.path());
    assert_eq!(selected(&app).as_deref(), Some("f-dated"));
    key(&mut app, KeyCode::Right);
    assert_eq!(
        app.favorites.as_ref().expect("picker").dynamic_side,
        PairSide::Right
    );
    key(&mut app, KeyCode::Left);
    assert_eq!(
        app.favorites.as_ref().expect("picker").dynamic_side,
        PairSide::Left
    );
    assert_eq!(selected(&app).as_deref(), Some("f-dated"), "not folded");
    let screen = render(&mut app, 120, 30);
    assert!(screen.contains("Left/Right select side"), "{screen}");
    assert!(!screen.contains("Left Fold group"), "{screen}");
    key(&mut app, KeyCode::Down);
    let screen = render(&mut app, 120, 30);
    assert!(screen.contains("Left Fold group"), "{screen}");
    assert!(!screen.contains("Left/Right select side"), "{screen}");
    key(&mut app, KeyCode::Left);
    assert_eq!(
        selected(&app).as_deref(),
        Some("g-Media"),
        "a plain pair folds"
    );
}

fn left_tabs(app: &App) -> usize {
    let snapshot = app.workspace_snapshot().expect("workspace");
    pane_snapshot(&snapshot, PaneSide::Left).tabs.len()
}

#[test]
fn outline_6_2_a_group_opens_as_tabs_from_its_heading_and_from_a_member() {
    let root = tempfile::tempdir().expect("root");
    let base = std::fs::canonicalize(root.path()).expect("canonical");
    let mut seed = Seed::new(&["Work"]);
    for name in ["alpha", "beta"] {
        std::fs::create_dir(base.join(name)).expect("folder");
        let path = quickthorn_vfs::VPath::from_os_path(&base.join(name)).expect("path");
        seed = seed.at(name, Some("Work"), &path.display().to_string());
    }
    for from_heading in [false, true] {
        let mut app = Seed(seed.0.clone()).open(root.path());
        let before = left_tabs(&app);
        assert!(render(&mut app, 100, 30).contains("Ctrl+G Open Work as tabs (2)"));
        if from_heading {
            key(&mut app, KeyCode::Left);
            ctrl(&mut app, 'n');
        } else {
            ctrl(&mut app, 'g');
        }
        assert!(matches!(app.mode(), UiMode::Normal), "{:?}", app.mode());
        assert_eq!(left_tabs(&app), before + 2);
    }
}

#[test]
fn outline_6_2_a_group_over_the_tab_limit_still_asks_first() {
    let root = tempfile::tempdir().expect("root");
    let mut seed = Seed::new(&["Many"]);
    for index in 0..17 {
        seed = seed.folder(&format!("place-{index:02}"), Some("Many"));
    }
    let mut app = seed.open(root.path());
    let before = left_tabs(&app);
    ctrl(&mut app, 'g');
    assert!(render(&mut app, 100, 30).contains("only the first 16 open as tabs"));
    key(&mut app, KeyCode::Char('n'));
    assert_eq!(left_tabs(&app), before);
}

/// 300 favorites in 3 groups are many pages at this height.
fn large() -> Seed {
    let mut seed = Seed::new(&["One", "Two", "Three"]);
    for group in ["One", "Two", "Three"] {
        for index in 0..100 {
            seed = seed.folder(&format!("{group}-{index:02}"), Some(group));
        }
    }
    seed
}

#[test]
fn outline_6_2_moving_past_the_page_reaches_every_favorite_and_keeps_queries_small() {
    let root = tempfile::tempdir().expect("root");
    let mut app = large().open(root.path());
    app.handle_resize(80, 20);
    for (index, group) in ["One", "Two", "Three"].into_iter().enumerate() {
        for step in 0..100 {
            if index + step > 0 {
                key(&mut app, KeyCode::Down);
            }
            let id = format!("f-{group}-{step:02}");
            assert_eq!(selected(&app).as_deref(), Some(id.as_str()));
            assert!(render(&mut app, 80, 20).contains(&id), "{id} is drawn");
        }
    }
    key(&mut app, KeyCode::Down);
    assert_eq!(
        selected(&app).as_deref(),
        Some("f-Three-99"),
        "the end stops"
    );
    let len = app.favorites.as_ref().expect("picker").search_args().len;
    assert!(len <= 30, "pages stay as small as the terminal: {len}");
    for _ in 0..150 {
        key(&mut app, KeyCode::Up);
    }
    assert_eq!(selected(&app).as_deref(), Some("f-Two-49"));
    press(&mut app, KeyCode::Up, KeyModifiers::CONTROL);
    assert_eq!(selected(&app).as_deref(), Some("f-One-00"));
    press(&mut app, KeyCode::Down, KeyModifiers::CONTROL);
    press(&mut app, KeyCode::Down, KeyModifiers::CONTROL);
    assert_eq!(selected(&app).as_deref(), Some("f-Three-00"));
    // Folding keeps the group although its heading is above this page.
    for _ in 0..60 {
        key(&mut app, KeyCode::Down);
    }
    key(&mut app, KeyCode::Left);
    assert_eq!(selected(&app).as_deref(), Some("g-Three"));
    assert!(render(&mut app, 80, 20).contains("[+] Three (100)"));
}

#[test]
fn outline_6_2_resize_and_an_outside_change_keep_the_selected_favorite() {
    let root = tempfile::tempdir().expect("root");
    let mut app = large().open(root.path());
    app.handle_resize(80, 20);
    for _ in 0..40 {
        key(&mut app, KeyCode::Down);
    }
    assert_eq!(selected(&app).as_deref(), Some("f-One-40"));
    for (width, height) in [(80, 12), (120, 40), (60, 14)] {
        app.handle_resize(width, height);
        let screen = render(&mut app, width, height);
        assert_eq!(selected(&app).as_deref(), Some("f-One-40"));
        assert!(screen.contains("/made-up/One-40"), "{screen}");
        let picker = app.favorites.as_ref().expect("picker");
        assert_eq!(picker.search_args().len, picker.requested_len().max(1));
        assert!(picker.search_args().len <= u32::from(height));
    }
    // Folding the group above moves the selection to another page.
    press(&mut app, KeyCode::Down, KeyModifiers::CONTROL);
    assert_eq!(selected(&app).as_deref(), Some("f-Two-00"));
    app.execute_command(
        "hotlist.fold_groups",
        serde_json::json!({"folded": true, "group_ids": ["g-One"]}),
    )
    .expect("fold");
    app.refresh_favorites_search().expect("refresh");
    assert_eq!(selected(&app).as_deref(), Some("f-Two-00"));
}
