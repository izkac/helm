//! Task 8.1: real picker cells and action arguments from cached core DTOs.
//! TestBackend proves terminal presentation; it does not prove native PTY delivery.
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    CapturedFolderPane, FavoriteQuickKey, FavoriteTarget, FavoriteViewPreset, FolderAvailability,
    FolderOpenContext, FolderOpenMode, FolderSearchRow, FolderSearchSource, FolderSearchWindow,
    ProjectPlaceIdentity, ProjectPlaceProvenance, ProjectPlacesDiagnostic, ProjectPlacesField,
    ProjectPlacesState, ProjectPlacesStatus, TabId,
};
use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};

const PROJECT_ID: &str = "pp:opaque-native-42";
const FAVORITE_ID: &str = "saved-release";
const HEIGHT: u16 = 30;

fn captured() -> FolderOpenContext {
    FolderOpenContext {
        source: CapturedFolderPane {
            pane: PaneSide::Right,
            tab: TabId::new(27),
            route_generation: 19,
        },
        other: CapturedFolderPane {
            pane: PaneSide::Left,
            tab: TabId::new(4),
            route_generation: 8,
        },
    }
}

fn state(status: ProjectPlacesStatus) -> ProjectPlacesState {
    let known = matches!(
        status,
        ProjectPlacesStatus::Active | ProjectPlacesStatus::Invalid
    );
    ProjectPlacesState {
        status,
        root: known.then(|| "/workspace/quickthorn".into()),
        file: known.then(|| "/workspace/quickthorn/.quickthorn/places.toml".into()),
        revision: "cached-project-3".into(),
        diagnostics: Vec::new(),
    }
}

fn project_row() -> FolderSearchRow {
    FolderSearchRow {
        health: None,
        identity: None,
        project: Some(ProjectPlaceProvenance {
            project_root: "/workspace/quickthorn".into(),
            relative_target: "target/release".into(),
        }),
        dynamic: None,
        alias: None,
        alias_token: None,
        bindings: Vec::new(),
        destination: None,
        availability: FolderAvailability::Ready,
        id: PROJECT_ID.into(),
        name: "Release".into(),
        // Deliberately inconsistent display/typed paths: pure Project execution
        // must re-resolve the opaque ID against core's captured native cache.
        path: "/display-only/do-not-open".into(),
        target: FavoriteTarget::Local {
            segments: vec![
                quickthorn_api::FavoritePathSegment::Text {
                    value: "not".into(),
                },
                quickthorn_api::FavoritePathSegment::Text {
                    value: "an-execution-identity".into(),
                },
            ],
        },
        favorite_id: None,
        group: Some("Build".into()),
        quick_key: None,
        recent: false,
        suggested: false,
        existing_tabs: Vec::new(),
        switch_tab: None,
        view: None,
        connection: None,
    }
}

fn saved_row() -> FolderSearchRow {
    FolderSearchRow {
        health: None,
        identity: None,
        project: None,
        id: FAVORITE_ID.into(),
        name: "Personal docs".into(),
        path: "/personal/docs".into(),
        favorite_id: Some(FAVORITE_ID.into()),
        group: None,
        ..project_row()
    }
}

fn window(status: ProjectPlacesStatus, rows: Vec<FolderSearchRow>) -> FolderSearchWindow {
    FolderSearchWindow {
        project: Some(state(status)),
        entry: None,
        mode: quickthorn_api::FolderSearchMode::Browse,
        generation: 0,
        path_input: false,
        bindings: Default::default(),
        revision: "cached-folders-7".into(),
        store_revision: "saved-5".into(),
        offset: 0,
        total: rows.len() as u64,
        rows,
        diagnostic: None,
        more: false,
        text: String::new(),
        source: FolderSearchSource::All,
        quick_keys: Vec::new(),
        pairs: Vec::new(),
        pairs_total: 0,
        groups: Vec::new(),
        outline: None,
    }
}

fn picker(window: FolderSearchWindow) -> FavoritesPicker {
    let mut picker = FavoritesPicker::new(captured(), favorites_query_len(HEIGHT));
    picker.apply_search(window);
    picker
}

fn render(app: &mut App, width: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, HEIGHT)).expect("terminal");
    let theme = TuiTheme::from_choice_with_truecolor(ThemeChoice::System, false);
    terminal
        .draw(|frame| {
            let area = frame.area();
            app.draw_favorites(frame, area, &theme);
        })
        .expect("draw actual picker")
        .buffer
        .clone()
}

fn lines(buffer: &Buffer) -> Vec<String> {
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

fn text(buffer: &Buffer) -> String {
    lines(buffer).join("\n")
}

fn key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_key(KeyEvent::new(code, modifiers));
}

#[test]
fn project_places_tui_8_1_cells_show_root_marker_relative_target_and_group_at_narrow_widths() {
    let dir = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(dir.path());
    let mut picker = picker(window(ProjectPlacesStatus::Active, vec![project_row()]));
    picker.project_source();
    let mut places = window(ProjectPlacesStatus::Active, vec![project_row()]);
    places.source = FolderSearchSource::Project;
    picker.apply_search(places);
    app.favorites = Some(picker);
    app.mode = UiMode::Favorites;
    let theme = TuiTheme::from_choice_with_truecolor(ThemeChoice::System, false);
    for width in [48, 80] {
        let buffer = render(&mut app, width);
        let rows = lines(&buffer);
        let screen = rows.join("\n");
        let header = rows
            .iter()
            .position(|row| row.contains("Project") && row.contains("quickthorn"))
            .expect(&screen);
        assert_eq!(buffer[(0, header as u16)].fg, theme.muted.fg.unwrap());
        let selected = rows
            .iter()
            .position(|row| row.contains("Release") && row.contains("Project"))
            .expect(&screen);
        assert!(buffer[(0, selected as u16)]
            .modifier
            .contains(Modifier::REVERSED));
        let joined: String = screen.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            joined.contains("target/release"),
            "{width} columns: {screen}"
        );
        assert!(screen.contains("Build"), "{width} columns: {screen}");
        assert!(!screen.contains("Copy here"), "{screen}");
        assert!(!screen.contains("Move here"), "{screen}");
    }
}

/// favorites-only-picker final review: the old "All" view's own heading stayed behind.
#[test]
fn the_project_root_heads_only_the_project_view_and_only_once() {
    let dir = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(dir.path());
    let mut saved = project_row();
    saved.favorite_id = Some(FAVORITE_ID.into());
    let headings = |app: &mut App| {
        text(&render(app, 100))
            .matches("Project · quickthorn")
            .count()
    };
    for (source, expected) in [
        (FolderSearchSource::Favorites, 0),
        (FolderSearchSource::Recent, 0),
        (FolderSearchSource::OpenTabs, 0),
        (FolderSearchSource::Project, 1),
    ] {
        let mut picker = picker(window(ProjectPlacesStatus::Active, vec![saved.clone()]));
        while picker.search_args().source != source {
            picker.cycle_source();
        }
        let mut found = window(ProjectPlacesStatus::Active, vec![saved.clone()]);
        found.source = source;
        found.generation = picker.search_args().generation;
        picker.apply_search(found);
        app.favorites = Some(picker);
        app.mode = UiMode::Favorites;
        assert_eq!(headings(&mut app), expected, "{source:?}");
    }
}

#[test]
fn project_places_tui_8_1_pending_invalid_disabled_have_one_quiet_status_and_keep_favorites() {
    let dir = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(dir.path());
    let theme = TuiTheme::from_choice_with_truecolor(ThemeChoice::System, false);
    for (status, label) in [
        (ProjectPlacesStatus::Pending, "pending"),
        (ProjectPlacesStatus::Invalid, "invalid"),
        (ProjectPlacesStatus::Disabled, "disabled"),
    ] {
        app.favorites = Some(picker(window(status, vec![saved_row()])));
        app.mode = UiMode::Favorites;
        let buffer = render(&mut app, 80);
        let rows = lines(&buffer);
        let matches: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                row.to_lowercase().contains("project") && row.to_lowercase().contains(label)
            })
            .collect();
        assert_eq!(matches.len(), 1, "{status:?}: {}", text(&buffer));
        if status == ProjectPlacesStatus::Invalid {
            assert!(
                matches[0].1.contains("quickthorn"),
                "invalid status must name its project root: {}",
                text(&buffer)
            );
        }
        let cell = &buffer[(0, matches[0].0 as u16)];
        let expected = if status == ProjectPlacesStatus::Invalid {
            theme.warning
        } else {
            theme.muted
        };
        assert_eq!(cell.fg, expected.fg.unwrap(), "{status:?}");
        assert!(!cell.modifier.contains(Modifier::REVERSED));
        assert!(text(&buffer).contains("Personal docs"));
        assert_eq!(
            app.favorites.as_ref().unwrap().selected_id(),
            Some(FAVORITE_ID),
            "project status cannot consume the saved row's selection"
        );
    }
}

#[test]
fn project_places_tui_8_1_invalid_diagnostics_are_disclosed_as_safe_cells() {
    let dir = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(dir.path());
    let mut observed = window(ProjectPlacesStatus::Invalid, vec![saved_row()]);
    observed.project.as_mut().unwrap().diagnostics = vec![ProjectPlacesDiagnostic {
        index: Some(1),
        field: ProjectPlacesField::Target,
        line: Some(4),
        message: "parent segment refused: \u{1b}[31m..\u{7}".into(),
    }];
    app.favorites = Some(picker(observed));
    app.mode = UiMode::Favorites;
    let initial = text(&render(&mut app, 100));
    assert!(initial.contains("Diagnostics"), "{initial}");
    assert!(initial.contains("Show file"), "{initial}");
    // Reuse the existing local actions vocabulary; plain search typing stays free.
    key(&mut app, KeyCode::F(10), KeyModifiers::SHIFT);
    key(&mut app, KeyCode::Char('d'), KeyModifiers::NONE);
    let disclosed = render(&mut app, 100);
    let screen = text(&disclosed);
    assert!(screen.contains("parent segment refused"), "{screen}");
    assert!(
        screen.contains('4') && screen.to_lowercase().contains("target"),
        "{screen}"
    );
    assert!(
        disclosed
            .content
            .iter()
            .all(|cell| cell.symbol().chars().all(|ch| !ch.is_control())),
        "diagnostic text must not pass terminal controls through cells"
    );
    assert_eq!(app.favorites.as_ref().unwrap().search_args().text, "");
    assert_eq!(
        app.favorites.as_ref().unwrap().selected_id(),
        Some(FAVORITE_ID)
    );
}

#[test]
fn project_places_tui_8_1_search_requests_keep_the_invoking_pane_capture() {
    let mut picker = picker(window(ProjectPlacesStatus::Active, vec![project_row()]));
    picker.push_char('r');
    picker.set_len(8);
    assert_eq!(picker.search_args().context, Some(captured().source));
    assert_eq!(picker.search_args().text, "r");
}

#[test]
fn project_places_tui_8_1_ctrl_d_captures_the_actual_invoking_pane_for_queries() {
    let dir = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(dir.path());
    app.shell
        .with_workspace_mut(|ws, _| ws.set_active_side(PaneSide::Right));
    let context = app.query_folder_context().expect("actual invoking pane");
    assert_eq!(context.source.pane, PaneSide::Right);
    app.favorites_height.set(HEIGHT);
    key(&mut app, KeyCode::Char('d'), KeyModifiers::CONTROL);
    let picker = app
        .favorites
        .as_ref()
        .expect("Ctrl+D opens the shipping picker");
    assert_eq!(picker.context(), &context);
    assert_eq!(picker.search_args().context, Some(context.source.clone()));
    app.shell
        .with_workspace_mut(|ws, _| ws.set_active_side(PaneSide::Left));
    let picker = app.favorites.as_ref().unwrap();
    assert_eq!(picker.search_args().context, Some(context.source));
}

#[test]
fn project_places_tui_8_1_source_chip_is_present_only_for_active_or_invalid_projects() {
    for status in [
        ProjectPlacesStatus::Active,
        ProjectPlacesStatus::Invalid,
        ProjectPlacesStatus::Pending,
        ProjectPlacesStatus::Disabled,
        ProjectPlacesStatus::NotApplicable,
        ProjectPlacesStatus::None,
        ProjectPlacesStatus::Unavailable,
    ] {
        let mut picker = picker(window(status, vec![saved_row()]));
        let mut sources = Vec::new();
        for _ in 0..8 {
            picker.cycle_source();
            sources.push(picker.search_args().source);
            if sources.last() == Some(&FolderSearchSource::Favorites) {
                break;
            }
        }
        let mut expected = vec![FolderSearchSource::Recent, FolderSearchSource::OpenTabs];
        if matches!(
            status,
            ProjectPlacesStatus::Active | ProjectPlacesStatus::Invalid
        ) {
            expected.push(FolderSearchSource::Project);
        }
        expected.push(FolderSearchSource::Favorites);
        assert_eq!(sources, expected, "{status:?}");
    }
}

#[test]
fn project_places_tui_8_1_all_four_open_modes_resolve_opaque_identity_and_full_capture() {
    let picker = picker(window(ProjectPlacesStatus::Active, vec![project_row()]));
    for mode in [
        FolderOpenMode::Current,
        FolderOpenMode::NewTab,
        FolderOpenMode::Other,
        FolderOpenMode::OtherNewTab,
    ] {
        let activation = picker.selected_activation(mode).expect("project action");
        assert_eq!(activation.mode, mode);
        let args = picker.to_resolve(&activation);
        assert_eq!(
            args.project,
            Some(ProjectPlaceIdentity(PROJECT_ID.into())),
            "{mode:?}"
        );
        assert_eq!(args.context, Some(captured()), "{mode:?}");
        assert_eq!(args.favorite_id, None);
        assert_eq!(
            args.target, None,
            "display/row targets are not native project identity"
        );
        assert_eq!(args.path, None);
        assert_eq!(args.dynamic_resolution, None);
    }
}

#[test]
fn project_places_tui_8_1_merged_project_row_keeps_saved_identity_keys_preset_and_activation() {
    let mut merged = project_row();
    merged.id = FAVORITE_ID.into();
    merged.favorite_id = Some(FAVORITE_ID.into());
    merged.name = "Personal release".into();
    merged.quick_key = Some(3);
    merged.bindings = vec!["Alt+R".into()];
    merged.view = Some(FavoriteViewPreset {
        filter: Some("*.log".into()),
        ..Default::default()
    });
    let mut observed = window(ProjectPlacesStatus::Active, vec![merged.clone()]);
    observed.quick_keys.push(FavoriteQuickKey {
        slot: 3,
        id: FAVORITE_ID.into(),
        name: merged.name.clone(),
    });
    let picker = picker(observed);
    assert_eq!(picker.selected_row(), Some(&merged));
    for activation in [
        picker.selected_activation(FolderOpenMode::Current).unwrap(),
        picker.quick_activation(3).unwrap(),
    ] {
        let args = picker.to_resolve(&activation);
        assert_eq!(args.favorite_id.as_deref(), Some(FAVORITE_ID));
        assert_eq!(args.project, None);
        assert_eq!(args.target, None);
        assert_eq!(args.path, None);
    }
    assert!(
        picker.destination_args().is_some(),
        "saved rows keep existing transfer actions"
    );
}

#[test]
fn project_places_tui_8_1_pure_project_row_does_not_build_a_transfer_destination() {
    let picker = picker(window(ProjectPlacesStatus::Active, vec![project_row()]));
    assert_eq!(picker.destination_args(), None);
    let screen = picker.lines(HEIGHT).join("\n");
    assert!(!screen.contains("Copy here"), "{screen}");
    assert!(!screen.contains("Move here"), "{screen}");
}

#[test]
fn project_places_tui_8_1_project_that_was_also_learned_keeps_project_action_ownership() {
    let mut row = project_row();
    row.suggested = true;
    let picker = picker(window(ProjectPlacesStatus::Active, vec![row]));
    assert!(picker.pure_project_row().is_some());
    assert!(
        picker.suggestion_row().is_none(),
        "a learned Project place must still Add and activate through opaque project identity"
    );
}

#[test]
fn project_places_tui_8_1_invalid_diagnostics_remain_available_from_suggestion_actions() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app(dir.path());
    let mut row = saved_row();
    row.favorite_id = None;
    row.suggested = true;
    let mut observed = window(ProjectPlacesStatus::Invalid, vec![row]);
    observed
        .project
        .as_mut()
        .unwrap()
        .diagnostics
        .push(ProjectPlacesDiagnostic {
            index: Some(0),
            field: ProjectPlacesField::Target,
            line: Some(4),
            message: "Target must not contain . or .. segments".into(),
        });
    app.favorites = Some(picker(observed));
    app.mode = UiMode::Favorites;
    key(&mut app, KeyCode::F(10), KeyModifiers::SHIFT);
    let menu = text(&render(&mut app, 100));
    assert!(
        menu.contains("Forget") && menu.contains("Never suggest"),
        "{menu}"
    );
    key(&mut app, KeyCode::Char('d'), KeyModifiers::NONE);
    let screen = text(&render(&mut app, 100));
    assert!(screen.contains("Target must not contain"), "{screen}");
    assert_eq!(app.favorites.as_ref().unwrap().search_args().text, "");
}

#[test]
fn project_places_tui_8_1_source_change_selects_the_first_row_in_a_populated_filter() {
    let mut picker = picker(window(
        ProjectPlacesStatus::Active,
        vec![saved_row(), project_row()],
    ));
    picker.move_selection(1);
    assert_eq!(picker.selected_id(), Some(PROJECT_ID));
    picker.cycle_source();
    assert_eq!(picker.search_args().source, FolderSearchSource::Recent);
    let mut recent = window(ProjectPlacesStatus::Active, vec![saved_row()]);
    recent.source = FolderSearchSource::Recent;
    picker.apply_search(recent);
    assert_eq!(picker.selected_id(), Some(FAVORITE_ID));
    assert!(picker
        .selected_activation(FolderOpenMode::Current)
        .is_some());
}

#[test]
fn project_places_tui_8_1_cache_refresh_preserves_selected_id_and_missing_row_is_inert() {
    let mut picker = picker(window(ProjectPlacesStatus::Pending, vec![saved_row()]));
    picker.apply_search(window(
        ProjectPlacesStatus::Active,
        vec![saved_row(), project_row()],
    ));
    assert_eq!(picker.selected_id(), Some(FAVORITE_ID));
    picker.move_selection(1);
    assert_eq!(picker.selected_id(), Some(PROJECT_ID));
    picker.apply_search(window(
        ProjectPlacesStatus::Active,
        vec![project_row(), saved_row()],
    ));
    assert_eq!(picker.selected_id(), Some(PROJECT_ID));
    picker.apply_search(window(ProjectPlacesStatus::Pending, vec![saved_row()]));
    assert_eq!(
        picker.selected_id(),
        Some(PROJECT_ID),
        "pending discovery retains identity without activating a different row"
    );
    assert_eq!(picker.selected_activation(FolderOpenMode::Current), None);
    picker.apply_search(window(
        ProjectPlacesStatus::Active,
        vec![project_row(), saved_row()],
    ));
    assert_eq!(picker.selected_id(), Some(PROJECT_ID));
    picker.apply_search(window(ProjectPlacesStatus::Active, vec![saved_row()]));
    assert_eq!(
        picker.selected_id(),
        None,
        "a vanished place must not select a different folder"
    );
    assert_eq!(picker.selected_activation(FolderOpenMode::Current), None);
}

fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("fixture");
    std::fs::create_dir_all(root.path().join(".quickthorn")).unwrap();
    std::fs::create_dir_all(root.path().join("target/release")).unwrap();
    std::fs::write(
        root.path().join("target/release/PROJECT_WITNESS.txt"),
        "witness",
    )
    .unwrap();
    std::fs::write(
        root.path().join(".quickthorn/places.toml"),
        "version = 1\n[[place]]\nlabel = 'Release'\ntarget = 'target/release'\ngroup = 'Build'\n",
    )
    .unwrap();
    root
}

fn settled(app: &App) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while app.shell.with_workspace(|ws, _, _| {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .any(|side| ws.project_places_state(side).status == ProjectPlacesStatus::Pending)
    }) {
        assert!(
            std::time::Instant::now() < deadline,
            "project discovery did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn open_actual_picker(app: &mut App) {
    settled(app);
    let project = app
        .shell
        .with_workspace(|ws, _, _| ws.project_places_state(ws.active_side()));
    assert_eq!(project.status, ProjectPlacesStatus::Active, "{project:?}");
    app.favorites_height.set(HEIGHT);
    key(app, KeyCode::Char('d'), KeyModifiers::CONTROL);
    assert_eq!(app.mode, UiMode::Favorites);
}

/// Project places have their own view, after Recent and Open tabs.
fn open_project_view(app: &mut App) {
    open_actual_picker(app);
    for _ in 0..3 {
        key(app, KeyCode::F(2), KeyModifiers::NONE);
    }
    let picker = app.favorites.as_ref().unwrap();
    assert_eq!(picker.search_args().source, FolderSearchSource::Project);
}

fn open_project_app(root: &std::path::Path) -> crate::test_support::IsolatedApp {
    let clock = std::sync::Arc::new(quickthorn_testkit::TestClock::new(
        std::time::Duration::ZERO,
    ));
    crate::test_support::open_isolated_app_with_clock(root, clock)
}

fn action(app: &mut App, ch: char) {
    key(app, KeyCode::F(10), KeyModifiers::SHIFT);
    key(app, KeyCode::Char(ch), KeyModifiers::NONE);
}

fn pane_path(app: &App, side: PaneSide) -> String {
    app.shell
        .with_workspace(|ws, _, _| ws.column(side).active().file().unwrap().path().display())
}

#[test]
fn project_places_tui_8_1_add_has_durable_shared_receipt_and_transfers_selection_to_saved_id() {
    let root = fixture();
    let mut app = open_project_app(root.path());
    open_actual_picker(&mut app);
    key(&mut app, KeyCode::Char('R'), KeyModifiers::NONE);
    let project_id = app
        .favorites
        .as_ref()
        .unwrap()
        .selected_id()
        .unwrap()
        .to_string();
    action(&mut app, 'a');
    let picker = app.favorites.as_ref().expect("Add retains picker");
    assert_eq!(picker.search_args().text, "R");
    let row = picker
        .selected_row()
        .expect("returned saved record revealed");
    assert_ne!(
        row.id, project_id,
        "Add must transfer from project identity to saved identity"
    );
    assert_eq!(row.favorite_id.as_deref(), Some(row.id.as_str()));
    assert!(row.project.is_some());
    let id = row.id.clone();
    let path = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().unwrap().path().to_path_buf());
    let bytes = std::fs::read_to_string(path).expect("persisted personal store");
    assert!(bytes.contains(&id) && bytes.contains("Release"), "{bytes}");
    assert!(text(&render(&mut app, 100)).contains("Saved favorite"));
    action(&mut app, 'a');
    assert_eq!(
        app.favorites.as_ref().unwrap().selected_id(),
        Some(id.as_str())
    );
}

#[test]
fn project_places_tui_8_1_failed_add_retains_query_row_and_has_no_saved_feedback() {
    let root = fixture();
    let mut app = open_project_app(root.path());
    open_actual_picker(&mut app);
    let search = app.handle_key(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::NONE));
    assert!(matches!(search, FeedOutcome::Ignored), "{search:?}");
    let before = app
        .favorites
        .as_ref()
        .unwrap()
        .selected_id()
        .unwrap()
        .to_string();
    let path = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().unwrap().path().to_path_buf());
    std::fs::create_dir(&path).expect("make durable store fail");
    action(&mut app, 'a');
    let picker = app.favorites.as_ref().unwrap();
    assert_eq!(picker.selected_id(), Some(before.as_str()));
    assert_eq!(picker.search_args().text, "R");
    let screen = text(&render(&mut app, 100));
    assert!(!screen.contains("Saved favorite"), "{screen}");
    assert!(
        app.last_error.is_some(),
        "failed save must be visible: {screen}"
    );
}

#[test]
fn project_places_tui_8_1_palette_add_chooses_explicit_project_and_show_waits_for_named_file() {
    let root = fixture();
    let mut app = open_project_app(root.path());
    settled(&app);
    let outcome = app.route_resolved_command(
        "hotlist.project_add_favorite".into(),
        serde_json::Value::Null,
    );
    assert!(
        !matches!(outcome, FeedOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(app.mode, UiMode::Favorites);
    assert_eq!(
        app.favorites.as_ref().unwrap().search_args().source,
        FolderSearchSource::Project
    );
    assert!(
        app.query_hotlist("").unwrap().entries.is_empty(),
        "argless Add cannot guess/save a row"
    );
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    let outcome =
        app.route_resolved_command("hotlist.project_show_file".into(), serde_json::Value::Null);
    assert!(
        !matches!(outcome, FeedOutcome::Failed { .. }),
        "{outcome:?}"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while app.folder_open.is_some() {
        app.handle_events(std::iter::empty());
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(pane_path(&app, PaneSide::Left).ends_with("/.quickthorn"));
    let context = app.query_folder_context().unwrap();
    let listed = app
        .shell
        .with_workspace(|ws, reg, km| {
            query_list_window(
                ws,
                reg,
                km,
                context.source.tab,
                &WindowRequest { offset: 0, len: 64 },
            )
        })
        .unwrap();
    assert!(listed.rows.iter().any(|row| row.name == "places.toml"));
}

#[test]
fn project_places_tui_8_1_project_event_requeries_only_captured_pane_and_never_selects_another_id()
{
    let root = fixture();
    let mut app = open_project_app(root.path());
    open_project_view(&mut app);
    let before = app
        .favorites
        .as_ref()
        .unwrap()
        .selected_id()
        .unwrap()
        .to_string();
    app.shell
        .with_workspace_mut(|ws, _| ws.set_active_side(PaneSide::Right));
    std::fs::write(root.path().join(".quickthorn/places.toml"), "version = 1\n").unwrap();
    app.route_resolved_command("hotlist.project_reload".into(), serde_json::Value::Null);
    settled(&app);
    app.handle_events([ApiEvent::ProjectPlacesChanged {
        pane: PaneSide::Right,
        revision: "other".into(),
    }]);
    assert_eq!(
        app.favorites.as_ref().unwrap().selected_id(),
        Some(before.as_str())
    );
    app.handle_events([ApiEvent::ProjectPlacesChanged {
        pane: PaneSide::Left,
        revision: "own".into(),
    }]);
    assert_eq!(app.favorites.as_ref().unwrap().selected_id(), None);
    assert_eq!(
        app.favorites
            .as_ref()
            .unwrap()
            .selected_activation(FolderOpenMode::Current),
        None
    );
}

#[test]
fn project_places_tui_8_1_show_file_error_retains_picker_and_query() {
    let root = fixture();
    let mut app = open_project_app(root.path());
    open_actual_picker(&mut app);
    key(&mut app, KeyCode::Char('R'), KeyModifiers::NONE);
    std::fs::remove_file(root.path().join(".quickthorn/places.toml")).unwrap();
    action(&mut app, 's');
    for _ in 0..100 {
        app.handle_events(std::iter::empty());
        if app.folder_open.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(app.mode, UiMode::Favorites);
    assert_eq!(app.favorites.as_ref().unwrap().search_args().text, "R");
    assert!(
        app.last_error.is_some(),
        "Show must await/refuse missing named file"
    );
}

#[test]
fn project_places_tui_8_1_quick_menu_keeps_snapshot_and_resolves_project_identity() {
    let root = fixture();
    let mut app = open_project_app(root.path());
    settled(&app);
    app.open_quick_menu(serde_json::Value::Null).unwrap();
    let before = app.quick_menu.as_ref().unwrap().model.clone();
    app.handle_events([ApiEvent::ProjectPlacesChanged {
        pane: PaneSide::Left,
        revision: "new".into(),
    }]);
    assert_eq!(app.quick_menu.as_ref().unwrap().model, before);
    // Display target is deliberately wrong; execution must use the cached opaque id.
    for section in &mut app.quick_menu.as_mut().unwrap().model.sections {
        if let quickthorn_api::FolderQuickMenuSection::Project { rows, .. } = section {
            for row in rows {
                row.target = FavoriteTarget::Local {
                    segments: Vec::new(),
                };
                row.path = "/display-only".into();
            }
        }
    }
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while app.folder_open.is_some() {
        app.handle_events(std::iter::empty());
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(
        pane_path(&app, PaneSide::Left).ends_with("/target/release"),
        "{:?}",
        app.last_error
    );
}

#[test]
fn project_places_tui_8_1_explicit_show_binding_keeps_its_own_capture() {
    let root = fixture();
    let mut app = open_project_app(root.path());
    settled(&app);
    app.shell
        .with_workspace_mut(|ws, _| ws.set_active_side(PaneSide::Right));
    let captured = app.query_folder_context().unwrap().source;
    app.shell
        .with_workspace_mut(|ws, _| ws.set_active_side(PaneSide::Left));
    let before = pane_path(&app, PaneSide::Left);
    let outcome = app.route_resolved_command(
        "hotlist.project_show_file".into(),
        serde_json::json!({"context": captured}),
    );
    assert!(
        !matches!(outcome, FeedOutcome::Failed { .. }),
        "{outcome:?}"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while app.folder_open.is_some() {
        app.handle_events(std::iter::empty());
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(pane_path(&app, PaneSide::Left), before);
    assert!(pane_path(&app, PaneSide::Right).ends_with("/.quickthorn"));
}

#[test]
fn project_places_tui_8_1_quick_menu_cells_show_project_root_marker_relative_and_group() {
    let root = fixture();
    let mut app = open_project_app(root.path());
    settled(&app);
    app.open_quick_menu(serde_json::Value::Null).unwrap();
    for width in [80, 120] {
        let mut terminal = Terminal::new(TestBackend::new(width, HEIGHT)).unwrap();
        let buffer = terminal
            .draw(|frame| app.draw(frame))
            .unwrap()
            .buffer
            .clone();
        let screen = text(&buffer);
        assert!(screen.contains("Project ·"), "{screen}");
        assert!(
            lines(&buffer)
                .iter()
                .any(|line| line.contains("Release") && line.contains("Project")),
            "{screen}"
        );
        assert!(
            screen.contains("target/release") && screen.contains("Build"),
            "{screen}"
        );
    }
}

#[test]
fn project_places_tui_8_1_failed_second_add_replaces_prior_saved_feedback() {
    let root = fixture();
    let file = root.path().join(".quickthorn/places.toml");
    let mut document = std::fs::read_to_string(&file).unwrap();
    document.push_str("[[place]]\nlabel = 'Root'\ntarget = '.'\n");
    std::fs::write(file, document).unwrap();
    let mut app = open_project_app(root.path());
    open_project_view(&mut app);
    action(&mut app, 'a');
    assert!(text(&render(&mut app, 100)).contains("Saved favorite"));
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(
        app.favorites
            .as_ref()
            .unwrap()
            .pure_project_row()
            .unwrap()
            .name,
        "Root"
    );
    let path = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().unwrap().path().to_path_buf());
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(path).unwrap();
    action(&mut app, 'a');
    let screen = text(&render(&mut app, 100));
    assert!(
        !screen.contains("Saved favorite"),
        "failed second save must not keep prior success: {screen}"
    );
    assert!(app.last_error.is_some());
    assert_eq!(
        app.favorites
            .as_ref()
            .unwrap()
            .pure_project_row()
            .unwrap()
            .name,
        "Root"
    );
}

#[test]
fn project_places_tui_8_1_show_pending_is_not_arrival_and_escape_retires_only_owned_request() {
    let root = fixture();
    let mut app = open_project_app(root.path());
    open_actual_picker(&mut app);
    action(&mut app, 's');
    assert!(
        app.folder_open.is_some(),
        "actual Show returns pending work"
    );
    assert_eq!(app.mode, UiMode::Favorites, "Pending is not arrival");
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(
        app.folder_open.is_none(),
        "disposing the picker must retire its owned request"
    );
    open_actual_picker(&mut app);
    app.handle_events(std::iter::empty());
    assert_eq!(
        app.mode,
        UiMode::Favorites,
        "a retired receipt must not close another opening"
    );
}

/// go-to-search task 3.3: a saved server row is labelled as a connection.
#[test]
fn go_to_search_connection_rows_are_labelled_by_kind() {
    let dir = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(dir.path());
    let server = |id: &str, name: &str, kind| FolderSearchRow {
        project: None,
        group: None,
        id: id.into(),
        name: name.into(),
        connection: Some(quickthorn_api::FolderConnectionObservation {
            kind,
            connected: false,
        }),
        ..project_row()
    };
    app.favorites = Some(picker(window(
        ProjectPlacesStatus::Active,
        vec![
            server("c1", "nas-backup", quickthorn_api::ConnectionKind::Sftp),
            server("c2", "office-files", quickthorn_api::ConnectionKind::Smb),
        ],
    )));
    app.mode = UiMode::Favorites;
    let screen = text(&render(&mut app, 80));
    assert!(screen.contains("nas-backup  SFTP connection"), "{screen}");
    assert!(screen.contains("office-files  SMB connection"), "{screen}");
}
