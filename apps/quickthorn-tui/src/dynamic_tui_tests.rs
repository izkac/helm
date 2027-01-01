//! Task 7.1: keys and rendered output at the shipping terminal callers.
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{FavoriteRecord, FavoriteTarget};
use ratatui::{backend::TestBackend, Terminal};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn key(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}
fn ctrl(app: &mut App, ch: char) {
    app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL));
}
fn screen(app: &mut App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(140, 44)).unwrap();
    let frame = terminal.draw(|f| app.draw(f)).unwrap();
    frame.buffer.content.iter().map(|c| c.symbol()).collect()
}
fn pump_until(app: &mut App, predicate: impl Fn(&mut App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        app.handle_events([]);
        screen(app);
        if predicate(app) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "terminal did not settle: {}",
            screen(app)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn recorded_missing_hotlist(
    app: &mut App,
    mut expected: quickthorn_api::HotlistWindow,
) -> quickthorn_api::HotlistWindow {
    app.shell
        .with_workspace(|ws, _, _| ws.favorite_health_flush_handle().unwrap())
        .flush(Duration::from_secs(5))
        .unwrap();
    app.shell
        .with_workspace_mut(|ws, _| ws.poll_favorite_health_cache());
    let observed = app.query_hotlist("").unwrap();
    assert!(expected.entries[0].health.is_none());
    let health = observed.entries[0].health.clone().unwrap();
    assert_eq!(
        health.last_outcome,
        quickthorn_api::FavoriteHealthOutcome::Failure
    );
    assert_eq!(
        health.last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::NotFound)
    );
    assert!(health.last_failure.is_some());
    assert!(health.last_success.is_none());
    expected.entries[0].health = Some(health);
    assert_eq!(expected, observed, "only recorded health may change");
    expected
}
fn add(app: &mut App, target: FavoriteTarget) -> String {
    let args = quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
        record: Some(FavoriteRecord::folder("", "Dynamic test", target)),
        ..Default::default()
    }));
    app.execute_command("hotlist.add", serde_json::to_value(args).unwrap())
        .unwrap();
    app.query_hotlist("")
        .unwrap()
        .entries
        .last()
        .unwrap()
        .id
        .clone()
}
fn refresh_fixture(app: &mut App, dir: &std::path::Path) {
    // Windows and macOS report the new files a moment late. A report that comes
    // after a copy was prepared makes that copy out of date.
    if cfg!(not(target_os = "linux")) {
        std::thread::sleep(Duration::from_millis(500));
    }
    let expected = std::fs::read_dir(dir).unwrap().count() as u64;
    for side in [PaneSide::Left, PaneSide::Right] {
        app.shell
            .with_workspace_mut(|ws, _| ws.set_active_side(side));
        app.execute_command("nav.refresh", serde_json::Value::Null)
            .unwrap();
    }
    app.shell
        .with_workspace_mut(|ws, _| ws.set_active_side(PaneSide::Left));
    pump_until(app, |app| {
        let snapshot = app.workspace_snapshot().unwrap();
        [snapshot.left, snapshot.right]
            .iter()
            .all(|pane| pane.tabs.iter().all(|tab| tab.total == Some(expected)))
            && app.shell.with_workspace(|ws, _, _| {
                [PaneSide::Left, PaneSide::Right].iter().all(|side| {
                    ws.column(*side)
                        .active()
                        .file()
                        .unwrap()
                        .session()
                        .is_complete()
                })
            })
    });
}
fn setup(
    template: &str,
) -> (
    tempfile::TempDir,
    crate::test_support::IsolatedApp,
    String,
    Arc<quickthorn_testkit::FakeLocalCalendar>,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app(dir.path());
    let calendar = Arc::new(quickthorn_testkit::FakeLocalCalendar::new(
        quickthorn_core::LocalDate::new(2026, 11, 5),
    ));
    app.shell
        .with_workspace_mut(|ws, _| ws.set_local_calendar(calendar.clone()));
    let template = template.replace("ROOT", &dir.path().to_string_lossy().replace('\\', "/"));
    let id = add(&mut app, FavoriteTarget::Template { template });
    (dir, app, id, calendar)
}

#[test]
fn dynamic_tui_explicit_selection_displays_native_target_but_open_and_search_do_not_resolve() {
    let (_dir, mut app, _, calendar) = setup("ROOT/{yyyy}");
    app.open_favorites_picker().unwrap();
    assert!(screen(&mut app).contains("Dynamic"));
    assert_eq!(calendar.calls(), 0);
    key(&mut app, KeyCode::Down);
    pump_until(&mut app, |app| screen(app).contains("Resolved:"));
    assert_eq!(calendar.calls(), 1);
    key(&mut app, KeyCode::Char('x'));
    assert_eq!(calendar.calls(), 1);
}

#[test]
fn dynamic_tui_filesystem_selection_waits_for_effective_show_target() {
    let (dir, mut app, _, calendar) = setup("ROOT/{newest:*}");
    std::fs::create_dir(dir.path().join("winner")).unwrap();
    app.open_favorites_picker().unwrap();
    key(&mut app, KeyCode::Down);
    assert_eq!(calendar.calls(), 0);
    assert!(screen(&mut app).contains("Show target"));
    key(&mut app, KeyCode::F(9));
    pump_until(&mut app, |app| screen(app).contains("Resolved:"));
    assert!(screen(&mut app).contains("winner"));
}

#[test]
fn dynamic_tui_missing_no_and_escape_preserve_original_plan_then_yes_runs_ordinary_jobs() {
    let (dir, mut app, _, _) = setup("ROOT/{yyyy}/{mm}");
    app.open_favorites_picker().unwrap();
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| screen(app).contains("Create folder"));
    let before = app.workspace_snapshot().unwrap();
    key(&mut app, KeyCode::F(7));
    assert!(matches!(app.mode, UiMode::NamePrompt { .. }));
    key(&mut app, KeyCode::Char('n'));
    assert!(matches!(app.mode, UiMode::Favorites));
    assert!(!dir.path().join("2026").exists());
    assert_eq!(before, app.workspace_snapshot().unwrap());
    key(&mut app, KeyCode::F(7));
    key(&mut app, KeyCode::Esc);
    assert!(!dir.path().join("2026").exists());
    key(&mut app, KeyCode::F(7));
    key(&mut app, KeyCode::Char('y'));
    pump_until(&mut app, |app| matches!(app.mode, UiMode::Normal));
    assert!(dir.path().join("2026/11").is_dir());
    let path = app.shell.with_workspace(|ws, _, _| {
        ws.column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .path()
            .display()
    });
    assert!(
        path.ends_with("2026/11") || path.ends_with("2026\\11"),
        "{path}"
    );
    let notice = app.place_notice.as_deref().unwrap();
    assert!(
        notice.contains("2026/11") && notice.contains("created prefix"),
        "{notice}"
    );
}

#[test]
fn dynamic_tui_manager_exposes_dynamic_type_without_reinterpreting_loaded_canonical_text() {
    let (_dir, mut app, id, _) = setup("ROOT/{yyyy}");
    app.open_favorites_manager().unwrap();
    let view = screen(&mut app);
    assert!(view.contains("Dynamic"), "{view}");
    assert!(view.contains("Ctrl+P Target"), "{view}");
    ctrl(&mut app, 'p');
    key(&mut app, KeyCode::Esc);
    ctrl(&mut app, 's');
    assert_eq!(app.query_hotlist("").unwrap().entries[0].id, id);
    assert!(matches!(
        app.query_hotlist("").unwrap().entries[0].target,
        FavoriteTarget::Template { .. }
    ));
}

#[test]
fn dynamic_tui_creation_failure_renders_actual_created_prefix_and_job_inside_picker() {
    let (_dir, mut app, _, _) = setup("ROOT/{yyyy}/{mm}");
    app.open_favorites_picker().unwrap();
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| screen(app).contains("Create folder"));
    let intent = format!("tui-open-{}", app.folder_intent);
    key(&mut app, KeyCode::F(7));
    let mut release = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    release.kind = crossterm::event::KeyEventKind::Release;
    app.handle_key(release);
    assert!(matches!(app.mode, UiMode::NamePrompt { .. }));
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
    key(&mut app, KeyCode::Char('y'));
    pump_until(&mut app, |app| matches!(app.mode, UiMode::Normal));
    let mut result = app
        .shell
        .with_workspace_mut(|ws, _| ws.missing_folder_creation_status(&intent).unwrap());
    assert_eq!(result.created.len(), 2);
    let last = result.created.last().unwrap();
    let path = quickthorn_core::favorite_target_display(&last.target);
    let job = format!("{:?}", last.job);
    // Render a failed final-open result using the real ordinary-job prefix.
    result.status = quickthorn_api::MissingFolderCreationStatus::Failed;
    result.error = Some(api_internal("Captured open refused after creation".into()));
    app.open_favorites_picker().unwrap();
    app.apply_dynamic_answer(Ok(Some(QueryResult::MissingFolderCreation(Box::new(
        result,
    )))));
    let view = screen(&mut app);
    assert!(
        view.contains("Created prefix:") && view.contains(&path) && view.contains(&job),
        "{view}"
    );
    assert!(
        view.contains("Captured open refused after creation"),
        "{view}"
    );
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        2
    );
}

#[test]
fn dynamic_tui_pair_rechecks_displayed_saved_sides_before_current_tabs_or_swap() {
    let (dir, mut app, first, calendar) = setup("ROOT/{yyyy}");
    let target = app.favorite_entry(&first).unwrap().target;
    for name in ["2026", "2027"] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
    }
    refresh_fixture(&mut app, dir.path());
    let args = quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
        expected_revision: Some(app.query_hotlist("").unwrap().revision),
        record: Some(quickthorn_api::FavoriteRecord {
            id: String::new(),
            name: "Pair dynamic".into(),
            place: quickthorn_api::FavoritePlace::Pair {
                left: quickthorn_api::FavoritePlaceTarget {
                    target: target.clone(),
                    view: None,
                },
                right: quickthorn_api::FavoritePlaceTarget { target, view: None },
            },
            group_id: None,
            alias: None,
            quick_key: None,
        }),
        ..Default::default()
    }));
    app.execute_command("hotlist.add", serde_json::to_value(args).unwrap())
        .unwrap();
    app.open_favorites_picker().unwrap();
    for ch in "Pair dynamic".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::Down);
    pump_until(&mut app, |app| {
        screen(app).contains("Left Resolved:") && screen(app).contains("Right Resolved:")
    });
    let before = app.workspace_snapshot().unwrap();
    calendar.set(quickthorn_core::LocalDate::new(2027, 1, 1));
    key(&mut app, KeyCode::F(3));
    pump_until(&mut app, |app| app.dynamic_work.is_none());
    assert!(matches!(app.mode, UiMode::Favorites));
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert!(screen(&mut app).contains("2027"));
}

#[test]
fn dynamic_tui_filesystem_alias_show_target_composes_final_typed_destination() {
    let (dir, mut app, id, _) = setup("ROOT/{newest:*}");
    std::fs::create_dir_all(dir.path().join("winner/child")).unwrap();
    refresh_fixture(&mut app, dir.path());
    let mut record = quickthorn_api::FavoriteRecord::folder(
        id,
        "Alias dynamic",
        app.query_hotlist("").unwrap().entries[0].target.clone(),
    );
    record.alias = Some("build".into());
    let args = quickthorn_api::FavoriteMutationArgs {
        expected_revision: app.query_hotlist("").unwrap().revision,
        native_variables: Default::default(),
        mutation: quickthorn_api::FavoriteMutation::Edit { record },
    };
    app.execute_command("hotlist.edit", serde_json::to_value(args).unwrap())
        .unwrap();
    app.open_favorites_picker().unwrap();
    for ch in "@build/child".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    let before = app.workspace_snapshot().unwrap();
    key(&mut app, KeyCode::F(9));
    pump_until(&mut app, |app| {
        app.favorites
            .as_ref()
            .and_then(|p| p.displayed_alias())
            .is_some()
    });
    let alias = app.favorites.as_ref().unwrap().displayed_alias().unwrap();
    assert!(alias.dynamic_resolution.is_some());
    assert!(alias.display.ends_with("child"));
    assert_eq!(before, app.workspace_snapshot().unwrap());
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| matches!(app.mode, UiMode::Normal));
    let path = app.shell.with_workspace(|ws, _, _| {
        ws.column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .path()
            .display()
    });
    assert!(path.ends_with("winner/child"), "{path}");
}

#[test]
fn dynamic_tui_quick_menu_presents_cached_canonical_template() {
    let template = "{env:QUICKTHORN_TUI_TEMPLATE}/{yyyy}";
    let (_dir, mut app, _, calendar) = setup(template);
    app.open_quick_menu(serde_json::Value::Null).unwrap();
    let view = screen(&mut app);
    assert!(view.contains(&format!("Dynamic: {template}")), "{view}");
    assert_eq!(calendar.calls(), 0);
}

#[test]
fn dynamic_tui_bound_dynamic_command_keeps_actual_shortcut_in_typed_failure() {
    let (_dir, mut app, id, _) = setup("{env:QUICKTHORN_TUI_UNDEFINED_TEST}/reports");
    app.run_folder_command(
        "hotlist.go",
        serde_json::json!({"id":id}),
        Some("Alt+Shift+H".into()),
    )
    .unwrap();
    pump_until(&mut app, |app| {
        app.dynamic_work.is_none() && app.last_error.is_some()
    });
    let error = app.last_error.as_deref().unwrap();
    assert!(
        error.contains("Alt+Shift+H") && error.contains("QUICKTHORN_TUI_UNDEFINED_TEST"),
        "{error}"
    );
}

fn replace_target(app: &mut App, input: &str) {
    let count = app
        .manager
        .as_ref()
        .unwrap()
        .target_input
        .as_ref()
        .unwrap()
        .chars()
        .count();
    for _ in 0..count {
        key(app, KeyCode::Backspace);
    }
    for ch in input.chars() {
        key(app, KeyCode::Char(ch));
    }
}

#[test]
fn dynamic_tui_manager_converts_entered_native_input_and_warns_before_explicit_save() {
    let (_dir, mut app, _, _) = setup("ROOT/{yyyy}");
    app.open_favorites_manager().unwrap();
    ctrl(&mut app, 'p');
    let entered = if cfg!(windows) {
        "%QUICKTHORN_TUI_UNDEFINED_TEST%/č/{yyyy}"
    } else {
        "$QUICKTHORN_TUI_UNDEFINED_TEST/č/{yyyy}"
    };
    replace_target(&mut app, entered);
    pump_until(&mut app, |app| {
        app.manager
            .as_ref()
            .unwrap()
            .target_preview
            .as_ref()
            .is_some_and(|p| p.status == quickthorn_api::DynamicResolutionStatus::Complete)
    });
    let canonical = "{env:QUICKTHORN_TUI_UNDEFINED_TEST}/č/{yyyy}";
    let result = app
        .manager
        .as_ref()
        .unwrap()
        .target_preview
        .as_ref()
        .unwrap();
    assert_eq!(result.canonical_template.as_deref(), Some(canonical));
    assert!(!result.warnings.is_empty());
    assert_ne!(
        app.query_hotlist("").unwrap().entries[0].target,
        quickthorn_api::FavoriteTarget::Template {
            template: canonical.into()
        }
    );
    ctrl(&mut app, 's');
    assert!(
        app.manager.as_ref().unwrap().target_input.is_some(),
        "Save must not bypass target review"
    );
    key(&mut app, KeyCode::Enter);
    ctrl(&mut app, 's');
    assert_eq!(
        app.query_hotlist("").unwrap().entries[0].target,
        quickthorn_api::FavoriteTarget::Template {
            template: canonical.into()
        }
    );
}

#[test]
fn dynamic_tui_manager_policy_only_change_repreviews_the_original_native_input() {
    let native = if cfg!(windows) {
        "%QUICKTHORN_TUI_UNDEFINED_TEST%"
    } else {
        "$QUICKTHORN_TUI_UNDEFINED_TEST"
    };
    let (_dir, mut app, _, _) = setup(&format!("ROOT/{native}/{{yyyy}}"));
    let current = app.query_hotlist("").unwrap();
    let entry = &current.entries[0];
    let FavoriteTarget::Template { template } = &entry.target else {
        panic!("dynamic fixture")
    };
    let record = quickthorn_api::FavoriteRecord::folder(
        entry.id.clone(),
        entry.name.clone(),
        FavoriteTarget::Template {
            template: template.replace("{env:QUICKTHORN_TUI_UNDEFINED_TEST}", native),
        },
    );
    let args = quickthorn_api::FavoriteMutationArgs {
        expected_revision: current.revision,
        native_variables: quickthorn_api::NativeVariablePolicy::Literal,
        mutation: quickthorn_api::FavoriteMutation::Edit { record },
    };
    app.execute_command("hotlist.edit", serde_json::to_value(args).unwrap())
        .unwrap();
    app.open_favorites_manager().unwrap();
    ctrl(&mut app, 'p');
    ctrl(&mut app, 'l');
    ctrl(&mut app, 'l');
    pump_until(&mut app, |app| {
        app.manager
            .as_ref()
            .unwrap()
            .target_preview
            .as_ref()
            .is_some_and(|p| p.status == quickthorn_api::DynamicResolutionStatus::Complete)
    });
    let manager = app.manager.as_ref().unwrap();
    assert_eq!(
        manager.native_variables,
        quickthorn_api::NativeVariablePolicy::Convert
    );
    let canonical = manager
        .target_preview
        .as_ref()
        .unwrap()
        .canonical_template
        .as_ref()
        .unwrap();
    assert!(
        canonical.contains("{env:QUICKTHORN_TUI_UNDEFINED_TEST}"),
        "{canonical}"
    );
    assert!(screen(&mut app).contains("Type: Dynamic"));
}

fn alias_setup() -> (tempfile::TempDir, crate::test_support::IsolatedApp) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("builds/winner/child")).unwrap();
    std::fs::create_dir(dir.path().join("source")).unwrap();
    std::fs::write(
        dir.path().join("source/chosen.txt"),
        b"dynamic transfer witness",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("builds/winner/child/find-witness.txt"),
        b"find witness",
    )
    .unwrap();
    let mut app = crate::test_support::open_isolated_app(&dir.path().join("source"));
    refresh_fixture(&mut app, &dir.path().join("source"));
    let template = format!(
        "{}/builds/{{newest:*}}",
        dir.path().to_string_lossy().replace('\\', "/")
    );
    let id = add(&mut app, FavoriteTarget::Template { template });
    let mut record = quickthorn_api::FavoriteRecord::folder(
        id,
        "Build alias",
        app.query_hotlist("").unwrap().entries[0].target.clone(),
    );
    record.alias = Some("build".into());
    let args = quickthorn_api::FavoriteMutationArgs {
        expected_revision: app.query_hotlist("").unwrap().revision,
        native_variables: Default::default(),
        mutation: quickthorn_api::FavoriteMutation::Edit { record },
    };
    app.execute_command("hotlist.edit", serde_json::to_value(args).unwrap())
        .unwrap();
    (dir, app)
}

#[test]
fn dynamic_tui_transfer_show_target_retains_filesystem_alias_through_real_copy() {
    let (dir, mut app) = alias_setup();
    app.shell
        .with_workspace_mut(|ws, _| ws.select_by_pattern("chosen.txt").unwrap());
    app.open_transfer(quickthorn_api::TransferOperation::Copy);
    assert!(
        matches!(app.mode, UiMode::TransferRequest),
        "{:?}",
        app.last_error
    );
    let source_scope = app
        .shell
        .with_workspace(|ws, _, _| ws.capture_chosen_scope().unwrap());
    ctrl(&mut app, 'u');
    for ch in "@build/child/".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    assert_eq!(
        source_scope,
        app.shell
            .with_workspace(|ws, _, _| ws.capture_chosen_scope().unwrap())
    );
    key(&mut app, KeyCode::F(9));
    pump_until(&mut app, |app| {
        let view = screen(app);
        view.contains("Build alias | @build/child/") && view.contains("Directory:")
    });
    assert_eq!(
        source_scope,
        app.shell
            .with_workspace(|ws, _, _| ws.capture_chosen_scope().unwrap())
    );
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| {
        app.transfer_dialog.is_none() && dir.path().join("builds/winner/child/chosen.txt").exists()
    });
    assert_eq!(
        std::fs::read(dir.path().join("builds/winner/child/chosen.txt")).unwrap(),
        b"dynamic transfer witness"
    );
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        1
    );
}

#[test]
fn dynamic_tui_favorite_as_destination_pick_is_responsive_before_its_final_native_recheck() {
    let (dir, mut app, _, _) = setup("ROOT/{yyyy}");
    std::fs::create_dir(dir.path().join("2026")).unwrap();
    std::fs::write(dir.path().join("chosen.txt"), b"captured source").unwrap();
    refresh_fixture(&mut app, dir.path());
    app.shell
        .with_workspace_mut(|ws, _| ws.select_by_pattern("chosen.txt").unwrap());
    app.open_favorites_picker().unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
    let ui = std::thread::spawn(move || {
        key(&mut app, KeyCode::F(5));
        done_tx
            .send(app)
            .unwrap_or_else(|_| panic!("UI owner disappeared"));
    });
    assert!(entered_rx.recv_timeout(Duration::from_secs(30)).is_ok());
    let response = done_rx.recv_timeout(Duration::from_secs(5));
    if response.is_err() {
        release_tx.send(()).unwrap();
    }
    let mut app =
        response.expect("favorite-as-destination pick must return while native work is blocked");
    ui.join().unwrap();
    assert!(app.transfer_dialog.is_none());
    key(&mut app, KeyCode::Esc);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| app.favorite_transfer_pick.is_none());
    assert!(app.transfer_dialog.is_none());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
}

#[test]
fn dynamic_tui_favorite_as_destination_alias_keeps_final_child_and_reference_through_copy() {
    let (dir, mut app) = alias_setup();
    app.shell
        .with_workspace_mut(|ws, _| ws.select_by_pattern("chosen.txt").unwrap());
    app.open_favorites_picker().unwrap();
    for ch in "@build/child/".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::F(9));
    pump_until(&mut app, |app| {
        app.favorites
            .as_ref()
            .unwrap()
            .displayed_alias()
            .is_some_and(|a| a.dynamic_resolution.is_some())
    });
    key(&mut app, KeyCode::F(5));
    pump_until(&mut app, |app| {
        matches!(app.mode, UiMode::TransferRequest) && screen(app).contains("Directory:")
    });
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| {
        app.transfer_dialog.is_none() && dir.path().join("builds/winner/child/chosen.txt").exists()
    });
    assert_eq!(
        std::fs::read(dir.path().join("builds/winner/child/chosen.txt")).unwrap(),
        b"dynamic transfer witness"
    );
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        1
    );
}

#[test]
fn dynamic_tui_transfer_no_io_alias_owns_native_progress_and_cancels_before_late_reply() {
    assert_transfer_native_owner(false);
}

#[test]
fn dynamic_tui_transfer_no_io_suggestion_owns_native_progress_and_cancels_before_late_reply() {
    assert_transfer_native_owner(true);
}

fn assert_transfer_native_owner(suggestion: bool) {
    let (dir, mut app, id, _) = setup("ROOT/{yyyy}");
    std::fs::create_dir(dir.path().join("2026")).unwrap();
    std::fs::write(dir.path().join("chosen.txt"), b"captured source").unwrap();
    refresh_fixture(&mut app, dir.path());
    let current = app.query_hotlist("").unwrap();
    let mut record =
        FavoriteRecord::folder(id, "Date destination", current.entries[0].target.clone());
    record.alias = Some("date".into());
    let args = quickthorn_api::FavoriteMutationArgs {
        expected_revision: current.revision,
        native_variables: Default::default(),
        mutation: quickthorn_api::FavoriteMutation::Edit { record },
    };
    app.execute_command("hotlist.edit", serde_json::to_value(args).unwrap())
        .unwrap();
    app.shell
        .with_workspace_mut(|ws, _| ws.select_by_pattern("chosen.txt").unwrap());
    app.open_transfer(quickthorn_api::TransferOperation::Copy);
    pump_until(&mut app, |app| app.transfer_worker.is_none());
    ctrl(&mut app, 'u');
    if suggestion {
        for ch in "Date destination".chars() {
            key(&mut app, KeyCode::Char(ch));
        }
        key(&mut app, KeyCode::Down);
        pump_until(&mut app, |app| app.transfer_worker.is_none());
    }
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
    let ui = std::thread::spawn(move || {
        if suggestion {
            key(&mut app, KeyCode::Enter);
        } else {
            for ch in "@date/".chars() {
                key(&mut app, KeyCode::Char(ch));
            }
        }
        // A check still running at the last key makes the next one wait for a
        // later turn of the event loop, so keep turning until the date is asked for.
        pump_until(&mut app, |_| entered_rx.try_recv().is_ok());
        done_tx
            .send(app)
            .unwrap_or_else(|_| panic!("UI owner disappeared"));
    });
    let mut app = match done_rx.recv_timeout(Duration::from_secs(60)) {
        Ok(app) => app,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            // The terminal gave up and says what it showed.
            ui.join().unwrap();
            panic!("the date in the typed target was never looked up");
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            release_tx.send(()).unwrap();
            panic!("typed no-I/O alias must not block the terminal on native input");
        }
    };
    ui.join().unwrap();
    assert!(screen(&mut app).contains("Resolving target:"));
    key(&mut app, KeyCode::Esc);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| {
        app.transfer_pick.is_none() && app.transfer_worker.is_none()
    });
    assert!(app.transfer_dialog.is_none());
    assert!(!dir.path().join("2026/chosen.txt").exists());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
}

#[test]
fn dynamic_tui_find_show_target_retains_final_alias_expectation_before_start() {
    let (_dir, mut app) = alias_setup();
    app.open_search_form().unwrap();
    app.mode = UiMode::Search;
    {
        let search = app.search.as_mut().unwrap();
        search.focus = SearchFocus::Root;
        search.drafts.root.clear();
    }
    for ch in "@build/child".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::F(9));
    pump_until(&mut app, |app| screen(app).contains("winner/child"));
    let window = &app.search.as_ref().unwrap().controls.alias_roots[0];
    assert!(
        matches!(&window.entry, Some(quickthorn_api::FolderEntryObservation::Alias { outcome, .. }) if matches!(&**outcome, quickthorn_api::AliasPathOutcome::Resolved { resolution } if resolution.dynamic_resolution.is_some()))
    );
    assert!(app.search.as_ref().unwrap().session.is_none());
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| {
        app.search.as_ref().unwrap().session.is_some()
    });
    let submitted = app.shell.with_workspace(|ws, _, _| {
        serde_json::to_string(&ws.find_session().unwrap().submitted()).unwrap()
    });
    assert!(!submitted.contains("@build"));
    assert!(submitted.contains("child"));
}

#[test]
fn dynamic_tui_manager_group_commands_keep_their_default_native_policy() {
    let (_dir, mut app, _, _) = setup("ROOT/{yyyy}");
    app.open_favorites_manager().unwrap();
    let result = app.manager_mutate(
        "hotlist.group_save",
        quickthorn_api::FavoriteMutation::SaveGroup {
            group: quickthorn_api::FavoriteGroup {
                id: String::new(),
                name: "Reports".into(),
            },
        },
    );
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn dynamic_tui_quick_explicit_selection_displays_target_without_opening() {
    let (_dir, mut app, _, calendar) = setup("ROOT/{yyyy}");
    app.open_quick_menu(serde_json::Value::Null).unwrap();
    assert_eq!(calendar.calls(), 0);
    key(&mut app, KeyCode::Home);
    pump_until(&mut app, |app| screen(app).contains("Resolved:"));
    assert_eq!(calendar.calls(), 1);
    assert!(matches!(app.mode, UiMode::FolderQuickMenu));
}

#[test]
fn group7_r1_quick_changed_target_is_displayed_and_second_enter_opens_it() {
    let (dir, mut app, _, calendar) = setup("ROOT/{yyyy}");
    for year in ["2026", "2027"] {
        std::fs::create_dir(dir.path().join(year)).unwrap();
    }
    std::fs::write(dir.path().join("2027/fresh-quick-witness.txt"), b"fresh").unwrap();
    refresh_fixture(&mut app, dir.path());
    app.open_quick_menu(serde_json::Value::Null).unwrap();
    key(&mut app, KeyCode::Home);
    pump_until(&mut app, |app| screen(app).contains("Resolved:"));
    let old = app.quick_menu.as_ref().unwrap().detail.clone().unwrap();
    let before = app.workspace_snapshot().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    calendar.set(quickthorn_core::LocalDate::new(2027, 1, 1));
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| app.dynamic_work.is_none());
    assert!(matches!(app.mode, UiMode::FolderQuickMenu));
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    let fresh = app.quick_menu.as_ref().unwrap().detail.as_ref().unwrap();
    assert_ne!(
        old.outcome, fresh.outcome,
        "R1 must replace the displayed expectation"
    );
    let Some(quickthorn_api::DynamicResolutionOutcome::Resolved { destination }) = &fresh.outcome
    else {
        panic!("changed result must display its concrete destination");
    };
    let expected = destination.target.clone();
    assert!(screen(&mut app).contains("2027"));
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| {
        matches!(app.mode, UiMode::Normal) && screen(app).contains("fresh-quick-witness.txt")
    });
    assert_eq!(
        app.shell.with_workspace(|ws, _, _| {
            quickthorn_core::favorite_local_target(
                ws.column(PaneSide::Left).active().file().unwrap().path(),
            )
        }),
        expected
    );
}

#[test]
fn group7_r1_quick_long_target_is_reviewable_at_80_columns() {
    let (dir, mut app, _, _) = setup("ROOT/{yyyy}/initial-leaf");
    // Fill the production twelve-favorite window, keeping the dynamic target last.
    for index in 0..10 {
        add(
            &mut app,
            FavoriteTarget::Template {
                template: format!(
                    "{}/prior-{index}/{{yyyy}}",
                    dir.path().to_string_lossy().replace('\\', "/")
                ),
            },
        );
    }
    add(
        &mut app,
        FavoriteTarget::Template {
            template: format!(
                "{}/{{yyyy}}/reviewed-leaf",
                dir.path().to_string_lossy().replace('\\', "/")
            ),
        },
    );
    app.open_quick_menu(serde_json::Value::Null).unwrap();
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Up);
    pump_until(&mut app, |app| {
        app.quick_menu
            .as_ref()
            .unwrap()
            .detail
            .as_ref()
            .is_some_and(|d| d.outcome.is_some())
    });
    let Some(quickthorn_api::DynamicResolutionOutcome::Resolved { destination }) = &app
        .quick_menu
        .as_ref()
        .unwrap()
        .detail
        .as_ref()
        .unwrap()
        .outcome
    else {
        panic!("resolved");
    };
    let path = destination.path.as_str().to_string();
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let layout = calculate_layout(
        Rect::new(0, 0, 80, 24),
        ShellSurface::Browse(PaneSide::Left),
    );
    let anchor = layout.pane_area(PaneSide::Left).unwrap();
    let theme = TuiTheme::from_choice_with_truecolor(ThemeChoice::System, false);
    let frame = terminal
        .draw(|frame| app.draw_quick_menu(frame, layout, &theme))
        .unwrap();
    let visible = (anchor.y..anchor.bottom())
        .map(|y| {
            (anchor.x + 1..anchor.x + anchor.width.min(72) - 1)
                .map(|x| frame.buffer[(x, y)].symbol())
                .collect::<String>()
                .trim()
                .to_string()
        })
        .collect::<String>();
    assert!(
        visible.contains(&path),
        "the resolved path must wrap before the activation decision: {visible}"
    );
}

#[test]
fn dynamic_tui_manager_remote_pair_sides_save_core_canonical_targets_and_presets() {
    let (_dir, mut app, _, _) = setup("ROOT/{yyyy}");
    app.execute_command("connections.create", serde_json::json!({"nickname":"server", "kind":"sftp", "host":"server.example", "username":"ada", "port":22})).unwrap();
    let connection_id = app.shell.with_workspace(|ws, reg, km| {
        match handle_query(Some(ws), reg, km, Query::Connections).unwrap() {
            QueryResult::Connections(rows) => rows[0].id.clone(),
            other => panic!("{other:?}"),
        }
    });
    let mut record = quickthorn_api::FavoriteRecord {
        id: String::new(),
        name: "Remote pair".into(),
        place: quickthorn_api::FavoritePlace::Pair {
            left: quickthorn_api::FavoritePlaceTarget {
                target: FavoriteTarget::SavedConnection {
                    connection_id: connection_id.clone(),
                    relative_path: "left".into(),
                },
                view: Some(quickthorn_api::FavoriteViewPreset {
                    hidden: Some(quickthorn_api::FavoriteHiddenEntries::Show),
                    ..Default::default()
                }),
            },
            right: quickthorn_api::FavoritePlaceTarget {
                target: FavoriteTarget::SavedConnection {
                    connection_id: connection_id.clone(),
                    relative_path: "right".into(),
                },
                view: None,
            },
        },
        group_id: None,
        alias: Some("pair".into()),
        quick_key: Some(3),
    };
    let args = quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
        record: Some(record.clone()),
        expected_revision: Some(app.query_hotlist("").unwrap().revision),
        ..Default::default()
    }));
    app.execute_command("hotlist.add", serde_json::to_value(args).unwrap())
        .unwrap();
    let id = app
        .query_hotlist("")
        .unwrap()
        .entries
        .last()
        .unwrap()
        .id
        .clone();
    record.id = id.clone();
    app.open_favorites_manager().unwrap();
    key(&mut app, KeyCode::Down);
    for entered in ["/logs/č/{yyyy}", "/reports/{yyyy-mm}"] {
        ctrl(&mut app, 't');
        replace_target(&mut app, entered);
        pump_until(&mut app, |app| {
            app.manager
                .as_ref()
                .unwrap()
                .target_preview
                .as_ref()
                .is_some_and(|p| p.status == quickthorn_api::DynamicResolutionStatus::Complete)
        });
        assert_eq!(
            app.manager
                .as_ref()
                .unwrap()
                .target_preview
                .as_ref()
                .unwrap()
                .canonical_template
                .as_deref(),
            Some(&entered[1..])
        );
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::F(2));
    }
    ctrl(&mut app, 's');
    let entry = app.favorite_entry(&id).unwrap();
    let pair = entry.pair.unwrap();
    assert_eq!(
        pair.left.target,
        FavoriteTarget::RemoteTemplate {
            connection_id: connection_id.clone(),
            template: "logs/č/{yyyy}".into()
        }
    );
    assert_eq!(
        pair.right.target,
        FavoriteTarget::RemoteTemplate {
            connection_id,
            template: "reports/{yyyy-mm}".into()
        }
    );
    assert_eq!(
        pair.left.view,
        match record.place {
            quickthorn_api::FavoritePlace::Pair { left, .. } => left.view,
            _ => unreachable!(),
        }
    );
    assert_eq!(entry.quick_key, record.quick_key);
    assert_eq!(entry.alias, record.alias);
}

#[test]
fn dynamic_tui_manager_reports_original_utf8_error_offset_without_saving() {
    let (_dir, mut app, _, _) = setup("ROOT/{yyyy}");
    app.open_favorites_manager().unwrap();
    let before = app.query_hotlist("").unwrap();
    ctrl(&mut app, 'p');
    let entered = if cfg!(windows) {
        "%QUICKTHORN_TUI_UNDEFINED_TEST%/č/{YYYY}"
    } else {
        "$QUICKTHORN_TUI_UNDEFINED_TEST/č/{YYYY}"
    };
    replace_target(&mut app, entered);
    pump_until(&mut app, |app| {
        app.manager
            .as_ref()
            .unwrap()
            .target_preview
            .as_ref()
            .is_some_and(|p| p.status == quickthorn_api::DynamicResolutionStatus::Complete)
    });
    let result = app
        .manager
        .as_ref()
        .unwrap()
        .target_preview
        .as_ref()
        .unwrap();
    assert!(
        matches!(&result.outcome, Some(quickthorn_api::DynamicResolutionOutcome::Error { error }) if matches!(&error.kind, quickthorn_api::ApiErrorKind::DynamicTarget { error } if matches!(&**error, quickthorn_api::DynamicTargetError::InvalidTemplate { offset, .. } if *offset as usize == entered.find("{YYYY}").unwrap())))
    );
    key(&mut app, KeyCode::Enter);
    ctrl(&mut app, 's');
    assert_eq!(before.revision, app.query_hotlist("").unwrap().revision);
    assert!(app.manager.as_ref().unwrap().target_input.is_some());
}

struct CalendarGate {
    entered: std::sync::mpsc::SyncSender<()>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}
struct FailingCalendarGate(CalendarGate);
impl quickthorn_core::LocalCalendar for FailingCalendarGate {
    fn snapshot(&self) -> Result<quickthorn_core::LocalDate, quickthorn_core::LocalDateError> {
        quickthorn_core::LocalCalendar::snapshot(&self.0)?;
        Err(quickthorn_core::LocalDateError::Unavailable)
    }
}
impl quickthorn_core::LocalCalendar for CalendarGate {
    fn snapshot(&self) -> Result<quickthorn_core::LocalDate, quickthorn_core::LocalDateError> {
        self.entered.send(()).unwrap();
        self.release.lock().unwrap().recv().unwrap();
        quickthorn_core::LocalDate::new(2026, 11, 6)
    }
}

#[test]
fn dynamic_tui_find_commit_is_responsive_and_cancelled_native_reply_cannot_start_find() {
    assert_pending_find_is_cancelled(KeyCode::Esc, false);
}
#[test]
fn dynamic_tui_editing_root_retires_pending_find_commit_before_late_native_return() {
    assert_pending_find_is_cancelled(KeyCode::Char('x'), false);
}
#[test]
fn dynamic_tui_find_no_io_alias_commit_owns_native_work_before_any_resolution_reference() {
    assert_pending_find_is_cancelled(KeyCode::Esc, true);
}
fn assert_pending_find_is_cancelled(cancel: KeyCode, no_io: bool) {
    let (_dir, mut app) = if no_io {
        let (dir, mut app, id, _) = setup("ROOT/{yyyy}");
        std::fs::create_dir(dir.path().join("2026")).unwrap();
        refresh_fixture(&mut app, dir.path());
        let current = app.query_hotlist("").unwrap();
        let mut record = FavoriteRecord::folder(id, "Date root", current.entries[0].target.clone());
        record.alias = Some("date".into());
        let args = quickthorn_api::FavoriteMutationArgs {
            expected_revision: current.revision,
            native_variables: Default::default(),
            mutation: quickthorn_api::FavoriteMutation::Edit { record },
        };
        app.execute_command("hotlist.edit", serde_json::to_value(args).unwrap())
            .unwrap();
        (dir, app)
    } else {
        alias_setup()
    };
    app.open_search_form().unwrap();
    app.mode = UiMode::Search;
    {
        let s = app.search.as_mut().unwrap();
        s.focus = SearchFocus::Root;
        s.drafts.root.clear();
    }
    for ch in (if no_io { "@date/" } else { "@build/child" }).chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    if !no_io {
        key(&mut app, KeyCode::F(9));
        pump_until(&mut app, |app| screen(app).contains("winner/child"));
    }
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
    let ui = std::thread::spawn(move || {
        key(&mut app, KeyCode::Enter);
        done_tx
            .send(app)
            .unwrap_or_else(|_| panic!("UI owner disappeared"));
    });
    assert!(entered_rx.recv_timeout(Duration::from_secs(30)).is_ok());
    let response = done_rx.recv_timeout(Duration::from_secs(5));
    // Always unblock the native seam before any assertion can fail.
    if response.is_err() {
        release_tx.send(()).unwrap();
    }
    let mut app = response.expect("Enter must return while native work remains blocked");
    ui.join().unwrap();
    assert!(app.dynamic_work.is_some());
    key(&mut app, cancel);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| app.dynamic_work.is_none());
    assert!(app
        .shell
        .with_workspace(|ws, _, _| ws.find_session().is_none()));
}

#[test]
fn dynamic_tui_delayed_pair_preview_cannot_replace_missing_plan_for_either_saved_side() {
    for missing_side in [
        quickthorn_api::PairSide::Left,
        quickthorn_api::PairSide::Right,
    ] {
        let (dir, mut app, first, _) = setup("ROOT/{yyyy}");
        let dynamic = app.favorite_entry(&first).unwrap().target;
        let literal = app.shell.with_workspace(|ws, _, _| {
            quickthorn_core::favorite_local_target(
                ws.column(PaneSide::Left).active().file().unwrap().path(),
            )
        });
        let side = |target| quickthorn_api::FavoritePlaceTarget { target, view: None };
        let record = quickthorn_api::FavoriteRecord {
            id: String::new(),
            name: "Pair delayed".into(),
            place: quickthorn_api::FavoritePlace::Pair {
                left: side(if missing_side == quickthorn_api::PairSide::Left {
                    dynamic.clone()
                } else {
                    literal.clone()
                }),
                right: side(if missing_side == quickthorn_api::PairSide::Right {
                    dynamic
                } else {
                    literal
                }),
            },
            group_id: None,
            alias: None,
            quick_key: None,
        };
        let args =
            quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
                record: Some(record),
                expected_revision: Some(app.query_hotlist("").unwrap().revision),
                ..Default::default()
            }));
        app.execute_command("hotlist.add", serde_json::to_value(args).unwrap())
            .unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        app.shell.with_workspace_mut(|ws, _| {
            ws.set_local_calendar(Arc::new(CalendarGate {
                entered: entered_tx,
                release: std::sync::Mutex::new(release_rx),
            }))
        });
        app.open_favorites_picker().unwrap();
        for ch in "Pair delayed".chars() {
            key(&mut app, KeyCode::Char(ch));
        }
        key(&mut app, KeyCode::Down);
        assert!(entered_rx.recv_timeout(Duration::from_secs(30)).is_ok());
        app.shell.with_workspace_mut(|ws, _| {
            ws.set_local_calendar(Arc::new(quickthorn_testkit::FakeLocalCalendar::new(
                quickthorn_core::LocalDate::new(2026, 11, 6),
            )))
        });
        key(&mut app, KeyCode::F(3));
        pump_until(&mut app, |app| app.dynamic_missing.is_some());
        release_tx.send(()).unwrap();
        key(&mut app, KeyCode::F(7));
        key(&mut app, KeyCode::Char('n'));
        assert!(!dir.path().join("2026").exists());
        for _ in 0..10 {
            app.handle_events([]);
            screen(&mut app);
        }
        assert!(screen(&mut app).contains("Create folder"));
        key(&mut app, KeyCode::F(7));
        key(&mut app, KeyCode::Char('y'));
        pump_until(&mut app, |app| matches!(app.mode, UiMode::Normal));
        assert!(dir.path().join("2026").is_dir());
        let sides = app.shell.with_workspace(|ws, _, _| {
            [PaneSide::Left, PaneSide::Right]
                .map(|p| ws.column(p).active().file().unwrap().path().clone())
        });
        let expected = quickthorn_vfs::VPath::from_os_path(&dir.path().join("2026")).unwrap();
        assert_eq!(
            sides[if missing_side == quickthorn_api::PairSide::Left {
                0
            } else {
                1
            }],
            expected
        );
    }
}

#[test]
fn dynamic_tui_scoped_show_target_rebind_and_unbind_are_effective_in_the_picker() {
    let (dir, mut app, _, calendar) = setup("ROOT/{newest:*}");
    std::fs::create_dir(dir.path().join("winner")).unwrap();
    app.shell
        .dispatch_command(Command::RebindKey {
            args: None,
            chord: "Ctrl+K, Ctrl+T".into(),
            command: "folders.show_target".into(),
        })
        .unwrap();
    app.open_favorites_picker().unwrap();
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::F(9));
    // A lookup runs on its own thread, so ask for a started one, not its effect.
    assert!(app.favorites.as_ref().unwrap().resolutions.is_empty());
    assert_eq!(calendar.calls(), 0);
    ctrl(&mut app, 'k');
    ctrl(&mut app, 't');
    pump_until(&mut app, |app| screen(app).contains("Resolved:"));
    assert_eq!(calendar.calls(), 1);
    key(&mut app, KeyCode::Esc);
    app.shell
        .dispatch_command(Command::UnbindKey {
            chord: "Ctrl+K, Ctrl+T".into(),
        })
        .unwrap();
    app.open_favorites_picker().unwrap();
    key(&mut app, KeyCode::Down);
    ctrl(&mut app, 'k');
    ctrl(&mut app, 't');
    assert!(app.favorites.as_ref().unwrap().resolutions.is_empty());
    assert_eq!(calendar.calls(), 1);
    // Without the custom chord the default key works again.
    key(&mut app, KeyCode::F(9));
    pump_until(&mut app, |app| screen(app).contains("Resolved:"));
    assert_eq!(calendar.calls(), 2);
}

#[test]
fn dynamic_tui_missing_diagnostic_is_shown_once() {
    let (_dir, mut app, _, _) = setup("ROOT/{yyyy}/{mm}");
    app.open_favorites_picker().unwrap();
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| app.dynamic_missing.is_some());
    let view = screen(&mut app);
    assert_eq!(view.matches("Folder is missing:").count(), 1, "{view}");
    assert!(!view.contains("MissingFolderPlan"));
}

#[test]
fn dynamic_tui_transfer_dynamic_favorite_suggestion_resolves_explicitly_and_copies() {
    let (dir, mut app) = alias_setup();
    app.shell
        .with_workspace_mut(|ws, _| ws.select_by_pattern("chosen.txt").unwrap());
    app.open_transfer(quickthorn_api::TransferOperation::Copy);
    ctrl(&mut app, 'u');
    for ch in "Build alias".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::F(9));
    pump_until(&mut app, |app| {
        screen(app).contains("winner") && screen(app).contains("Directory:")
    });
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| {
        app.transfer_dialog.is_none() && dir.path().join("builds/winner/chosen.txt").exists()
    });
    assert_eq!(
        std::fs::read(dir.path().join("builds/winner/chosen.txt")).unwrap(),
        b"dynamic transfer witness"
    );
}

#[test]
fn group7_r2_transfer_suggestion_shows_no_match_and_retires_pending_feedback() {
    assert_transfer_suggestion_error(
        "ROOT/builds/{newest:absent-*}",
        "No folder matches absent-*",
    );
}

#[test]
fn group7_r2_transfer_suggestion_shows_undefined_variable_without_effects() {
    assert_transfer_suggestion_error(
        "{env:QUICKTHORN_TUI_UNDEFINED_TEST}/reports",
        "Environment variable QUICKTHORN_TUI_UNDEFINED_TEST is undefined",
    );
}

fn assert_transfer_suggestion_error(template: &str, expected_error: &str) {
    let (dir, mut app) = alias_setup();
    let current = app.query_hotlist("").unwrap();
    let mut record = FavoriteRecord::folder(
        current.entries[0].id.clone(),
        "Build alias",
        FavoriteTarget::Template {
            template: template.replace("ROOT", &dir.path().to_string_lossy().replace('\\', "/")),
        },
    );
    record.alias = Some("build".into());
    app.execute_command(
        "hotlist.edit",
        serde_json::to_value(quickthorn_api::FavoriteMutationArgs {
            expected_revision: current.revision,
            native_variables: Default::default(),
            mutation: quickthorn_api::FavoriteMutation::Edit { record },
        })
        .unwrap(),
    )
    .unwrap();
    app.shell
        .with_workspace_mut(|ws, _| ws.select_by_pattern("chosen.txt").unwrap());
    app.open_transfer(quickthorn_api::TransferOperation::Copy);
    ctrl(&mut app, 'u');
    for ch in "Build alias".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::Down);
    pump_until(&mut app, |app| app.transfer_worker.is_none());
    let before = app.workspace_snapshot().unwrap();
    let scope = app
        .shell
        .with_workspace(|ws, _, _| ws.capture_chosen_scope().unwrap());
    let text = app.transfer_alias_field().unwrap();
    key(&mut app, KeyCode::F(9));
    pump_until(&mut app, |app| app.field_resolution.is_none());
    let view = screen(&mut app);
    assert!(
        view.contains(expected_error),
        "R2 typed cause missing: {view}"
    );
    assert!(
        !view.contains("Resolving target:"),
        "terminal progress must retire: {view}"
    );
    assert!(!app
        .place_notice
        .as_deref()
        .unwrap_or("")
        .contains("Resolving target:"));
    assert_eq!(text, app.transfer_alias_field().unwrap());
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(
        scope,
        app.shell
            .with_workspace(|ws, _, _| ws.capture_chosen_scope().unwrap())
    );
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
    assert!(!dir.path().join("builds/winner/chosen.txt").exists());
}

#[test]
fn dynamic_tui_partial_pair_preview_requires_both_displayed_targets_before_opening() {
    let (dir, mut app, id, _) = setup("ROOT/{yyyy}");
    std::fs::create_dir_all(dir.path().join("builds/winner")).unwrap();
    std::fs::create_dir(dir.path().join("2026")).unwrap();
    refresh_fixture(&mut app, dir.path());
    let record = quickthorn_api::FavoriteRecord {
        id: String::new(),
        name: "Pair partial".into(),
        place: quickthorn_api::FavoritePlace::Pair {
            left: quickthorn_api::FavoritePlaceTarget {
                target: app.favorite_entry(&id).unwrap().target,
                view: None,
            },
            right: quickthorn_api::FavoritePlaceTarget {
                target: FavoriteTarget::Template {
                    template: format!(
                        "{}/builds/{{newest:*}}",
                        dir.path().to_string_lossy().replace('\\', "/")
                    ),
                },
                view: None,
            },
        },
        group_id: None,
        alias: None,
        quick_key: None,
    };
    let revision = app.query_hotlist("").unwrap().revision;
    app.execute_command(
        "hotlist.add",
        serde_json::to_value(quickthorn_api::HotlistAddArgs::Fields(Box::new(
            quickthorn_api::HotlistAddFields {
                record: Some(record),
                expected_revision: Some(revision),
                ..Default::default()
            },
        )))
        .unwrap(),
    )
    .unwrap();
    app.open_favorites_picker().unwrap();
    for ch in "Pair partial".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::Down);
    pump_until(&mut app, |app| screen(app).contains("Left Resolved:"));
    let before = app.workspace_snapshot().unwrap();
    key(&mut app, KeyCode::Enter);
    assert!(
        app.dynamic_work.is_none(),
        "partial displayed identity must not be silently dropped"
    );
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert!(screen(&mut app).contains("Show both targets"));
}

#[test]
fn dynamic_tui_manager_retries_current_draft_after_real_bounded_admission_is_released() {
    let (_dir, mut app, _, _) = setup("ROOT/{yyyy}");
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(8);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(8);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    let context = app.query_folder_context().unwrap();
    for i in 0..8 {
        app.shell.with_workspace_mut(|ws, _| {
            ws.begin_dynamic_resolution(quickthorn_api::DynamicResolveArgs {
                source: quickthorn_api::DynamicResolveSource::Draft {
                    target: FavoriteTarget::Template {
                        template: "{home}/{yyyy}".into(),
                    },
                },
                context: context.clone(),
                intent: format!("held-native-{i}"),
                generation: 1,
                allow_filesystem: false,
                native_variables: Default::default(),
                current_folder: None,
            })
            .unwrap()
        });
    }
    for _ in 0..8 {
        assert!(entered_rx.recv_timeout(Duration::from_secs(30)).is_ok());
    }
    app.open_favorites_manager().unwrap();
    ctrl(&mut app, 'p');
    for i in 0..8 {
        app.shell.with_workspace_mut(|ws, _| {
            ws.cancel_folder_work(&format!("held-native-{i}")).unwrap()
        });
        release_tx.send(()).unwrap();
    }
    // The editor owns the still-current request; the user need not retype it.
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| {
        app.manager
            .as_ref()
            .unwrap()
            .target_preview
            .as_ref()
            .is_some_and(|r| r.status == quickthorn_api::DynamicResolutionStatus::Complete)
    });
    assert!(app
        .manager
        .as_ref()
        .unwrap()
        .target_preview
        .as_ref()
        .unwrap()
        .canonical_template
        .as_ref()
        .unwrap()
        .contains("{yyyy}"));
}

#[test]
fn dynamic_tui_find_changed_filesystem_alias_shows_new_target_before_second_activation() {
    let (dir, mut app) = alias_setup();
    app.open_search_form().unwrap();
    app.mode = UiMode::Search;
    {
        let s = app.search.as_mut().unwrap();
        s.focus = SearchFocus::Root;
        s.drafts.root.clear();
    }
    for ch in "@build/child".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::F(9));
    pump_until(&mut app, |app| screen(app).contains("winner/child"));
    std::fs::create_dir_all(dir.path().join("builds/zz-new/child")).unwrap();
    std::fs::write(
        dir.path().join("builds/zz-new/child/fresh-witness.txt"),
        b"fresh root",
    )
    .unwrap();
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| {
        app.dynamic_work.is_none() && app.search.as_ref().unwrap().stale_error.is_some()
    });
    assert!(app.search.as_ref().unwrap().session.is_none());
    let entry = &app.search.as_ref().unwrap().controls.alias_roots[0].entry;
    assert!(
        matches!(entry, Some(quickthorn_api::FolderEntryObservation::Alias { outcome, .. }) if matches!(&**outcome, quickthorn_api::AliasPathOutcome::Resolved { resolution } if resolution.display.contains("zz-new/child") && resolution.dynamic_resolution.is_some())),
        "{entry:?}"
    );
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| {
        app.search.as_ref().unwrap().session.is_some() && screen(app).contains("fresh-witness.txt")
    });
}

#[test]
fn dynamic_tui_dynamic_group_exposes_exact_status_and_cancels_before_installing_tabs() {
    assert_dynamic_group_cancel(false);
}

#[test]
fn dynamic_tui_explicit_group_command_uses_the_same_off_lock_owner() {
    assert_dynamic_group_cancel(true);
}

fn assert_dynamic_group_cancel(direct: bool) {
    let (_dir, mut app, id, _) = setup("ROOT/{yyyy}");
    let args = quickthorn_api::FavoriteMutationArgs {
        native_variables: Default::default(),
        expected_revision: app.query_hotlist("").unwrap().revision,
        mutation: quickthorn_api::FavoriteMutation::SaveGroup {
            group: quickthorn_api::FavoriteGroup {
                id: String::new(),
                name: "Controlled group".into(),
            },
        },
    };
    app.execute_command("hotlist.group_save", serde_json::to_value(args).unwrap())
        .unwrap();
    let group = app.query_hotlist("").unwrap().groups[0].id.clone();
    let mut record = quickthorn_api::FavoriteRecord::folder(
        id,
        "Dynamic test",
        app.query_hotlist("").unwrap().entries[0].target.clone(),
    );
    record.group_id = Some(group.clone());
    let args = quickthorn_api::FavoriteMutationArgs {
        native_variables: Default::default(),
        expected_revision: app.query_hotlist("").unwrap().revision,
        mutation: quickthorn_api::FavoriteMutation::Edit { record },
    };
    app.execute_command("hotlist.edit", serde_json::to_value(args).unwrap())
        .unwrap();
    app.open_favorites_picker().unwrap();
    assert!(app.favorites.as_ref().unwrap().group_in_reach().is_some());
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    let before = app.workspace_snapshot().unwrap();
    let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
    let ui = std::thread::spawn(move || {
        if direct {
            app.run_folder_command(
                "hotlist.open_group",
                serde_json::json!({"group_id":group}),
                None,
            )
            .unwrap();
        } else {
            ctrl(&mut app, 'g');
        }
        done_tx
            .send(app)
            .unwrap_or_else(|_| panic!("UI owner disappeared"));
    });
    assert!(entered_rx.recv_timeout(Duration::from_secs(30)).is_ok());
    let response = done_rx.recv_timeout(Duration::from_secs(5));
    if response.is_err() {
        release_tx.send(()).unwrap();
    }
    let mut app = response.expect("group command must return while native work is blocked");
    ui.join().unwrap();
    let intent = format!(
        "tui-{}-{}",
        if direct { "command" } else { "group" },
        app.folder_intent
    );
    let generation = app.folder_intent;
    let status = app
        .shell
        .with_workspace_mut(|ws, _| ws.group_open_status(&intent, generation).unwrap());
    assert_eq!(
        status.status,
        quickthorn_api::DynamicResolutionStatus::Pending
    );
    assert!(screen(&mut app).contains("Opening group:"));
    key(&mut app, KeyCode::Esc);
    release_tx.send(()).unwrap();
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(
        app.shell
            .with_workspace_mut(|ws, _| ws.group_open_status(&intent, generation).unwrap())
            .status,
        quickthorn_api::DynamicResolutionStatus::Cancelled
    );
}

fn bind_dynamic_shortcut(app: &App, id: &str) {
    app.shell
        .dispatch_command(quickthorn_api::Command::RebindKey {
            chord: "Alt+Shift+H".into(),
            command: "hotlist.go".into(),
            args: Some(serde_json::json!({"id": id})),
        })
        .unwrap();
}

fn dynamic_shortcut(app: &mut App) {
    app.handle_key(KeyEvent::new(
        KeyCode::Char('H'),
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    ));
}

#[test]
fn group7_r3_normal_shortcut_escape_cancels_exact_owner_before_late_return() {
    assert_normal_dynamic_escape(false);
}

#[test]
fn group7_r3_normal_group_escape_cancels_exact_owner_before_late_return() {
    assert_normal_dynamic_escape(true);
}

fn assert_normal_dynamic_escape(group: bool) {
    let (dir, mut app, id, _) = setup("ROOT/{yyyy}");
    std::fs::create_dir(dir.path().join("2026")).unwrap();
    std::fs::write(dir.path().join("2026/normal-successor.txt"), b"successor").unwrap();
    refresh_fixture(&mut app, dir.path());
    bind_dynamic_shortcut(&app, &id);
    let group_id = if group {
        let expected_revision = app.query_hotlist("").unwrap().revision;
        app.execute_command(
            "hotlist.group_save",
            serde_json::to_value(quickthorn_api::FavoriteMutationArgs {
                native_variables: Default::default(),
                expected_revision,
                mutation: quickthorn_api::FavoriteMutation::SaveGroup {
                    group: quickthorn_api::FavoriteGroup {
                        id: String::new(),
                        name: "Normal group".into(),
                    },
                },
            })
            .unwrap(),
        )
        .unwrap();
        let current = app.query_hotlist("").unwrap();
        let group_id = current.groups[0].id.clone();
        let mut record = FavoriteRecord::folder(
            id.clone(),
            "Dynamic test",
            current.entries[0].target.clone(),
        );
        record.group_id = Some(group_id.clone());
        app.execute_command(
            "hotlist.edit",
            serde_json::to_value(quickthorn_api::FavoriteMutationArgs {
                native_variables: Default::default(),
                expected_revision: current.revision,
                mutation: quickthorn_api::FavoriteMutation::Edit { record },
            })
            .unwrap(),
        )
        .unwrap();
        Some(group_id)
    } else {
        None
    };
    let before = app.workspace_snapshot().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    if let Some(group_id) = group_id {
        app.run_folder_command(
            "hotlist.open_group",
            serde_json::json!({"group_id": group_id}),
            None,
        )
        .unwrap();
    } else {
        dynamic_shortcut(&mut app);
    }
    let entered = entered_rx.recv_timeout(Duration::from_secs(30)).is_ok();
    if !entered {
        let _ = release_tx.send(());
    }
    assert!(entered, "normal-mode caller must enter actual native work");
    assert!(matches!(app.mode, UiMode::Normal));
    let generation = app.folder_intent;
    let intent = format!("tui-command-{generation}");
    let query = Query::ResolveTransferDestination {
        query: quickthorn_api::FolderDestinationArgs {
            input: quickthorn_api::FolderDestinationInput::Favorite { id, side: None },
            context: None,
            generation: 0,
        },
    };
    let held = app.shell.with_workspace_mut(|ws, _| {
        (0..7)
            .map(|_| ws.prepare_pick_query(&query).unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    key(&mut app, KeyCode::Esc);
    let retired = app.dynamic_work.is_none();
    let still_busy = app.shell.with_workspace_mut(|ws, _| {
        ws.prepare_pick_query(&query)
            .map_err(ApiError::from)
            .err()
            .map(|e| e.kind)
    });
    drop(held);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| {
        app.dynamic_work.is_none()
            && app.shell.with_workspace_mut(|ws, _| {
                let mut released = Vec::new();
                for _ in 0..8 {
                    match ws.prepare_pick_query(&query) {
                        Ok(Some(prepared)) => released.push(prepared),
                        _ => return false,
                    }
                }
                true
            })
    });
    assert!(
        retired,
        "R3 normal Escape must retire the exact activation owner"
    );
    assert_eq!(
        still_busy,
        Some(quickthorn_api::ApiErrorKind::FavoriteBusy),
        "cancel must retain physical admission until worker exit"
    );
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
    if group {
        assert_eq!(
            app.shell
                .with_workspace_mut(|ws, _| ws.group_open_status(&intent, generation).unwrap())
                .status,
            quickthorn_api::DynamicResolutionStatus::Cancelled
        );
    }
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(quickthorn_testkit::FakeLocalCalendar::new(
            quickthorn_core::LocalDate::new(2026, 11, 6),
        )))
    });
    dynamic_shortcut(&mut app);
    pump_until(&mut app, |app| {
        app.dynamic_work.is_none() && screen(app).contains("normal-successor.txt")
    });
    assert!(matches!(app.mode, UiMode::Normal));
}

#[test]
fn group7_r4_normal_shortcut_missing_f7_preserves_original_plan_cancel_and_confirm() {
    let (dir, mut app, id, _) = setup("ROOT/{yyyy}/{mm}");
    let context = app.query_folder_context().unwrap();
    // Per-favorite binding arguments are ID-only; the normal caller captures Current mode.
    bind_dynamic_shortcut(&app, &id);
    let before = app.workspace_snapshot().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    dynamic_shortcut(&mut app);
    pump_until(&mut app, |app| {
        app.dynamic_work.is_none() && app.dynamic_missing.is_some()
    });
    assert!(matches!(app.mode, UiMode::Normal));
    let intent = format!("tui-command-{}", app.folder_intent);
    let failed = app
        .shell
        .with_workspace_mut(|ws, _| ws.folder_open_result(&intent).unwrap());
    let quickthorn_api::ApiErrorKind::DynamicTarget { error } = failed.error.unwrap().kind else {
        panic!("shortcut must return a typed dynamic missing-folder cause");
    };
    let quickthorn_api::DynamicTargetError::MissingFolder { plan } = *error else {
        panic!("shortcut must retain a missing-folder plan");
    };
    let hotlist = recorded_missing_hotlist(&mut app, hotlist);
    for cancel in [KeyCode::Char('n'), KeyCode::Esc] {
        key(&mut app, KeyCode::F(7));
        assert!(
            matches!(&app.mode, UiMode::NamePrompt { command_id } if command_id == "hotlist.create_missing_folder"),
            "R4 F7 must confirm the retained plan, not an editable file.mkdir: {:?}",
            app.mode
        );
        let view = screen(&mut app);
        assert!(
            view.contains(plan.resolved.path.as_str())
                && view.contains("1. 2026")
                && view.contains("2. 11"),
            "{view}"
        );
        key(&mut app, cancel);
        assert!(matches!(app.mode, UiMode::Normal));
        assert_eq!(before, app.workspace_snapshot().unwrap());
        assert_eq!(hotlist, app.query_hotlist("").unwrap());
        assert!(!dir.path().join("2026").exists());
        assert_eq!(
            app.shell
                .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
            0
        );
    }
    // A focus change must not rebuild the shortcut's original source/other capture.
    app.shell
        .with_workspace_mut(|ws, _| ws.set_active_side(PaneSide::Right));
    key(&mut app, KeyCode::F(7));
    key(&mut app, KeyCode::Char('y'));
    pump_until(&mut app, |app| {
        app.dynamic_work.is_none() && dir.path().join("2026/11").is_dir()
    });
    let result = app
        .shell
        .with_workspace_mut(|ws, _| ws.missing_folder_creation_status(&intent).unwrap());
    assert_eq!(
        result.status,
        quickthorn_api::MissingFolderCreationStatus::Opened
    );
    assert_eq!(result.intent, intent);
    assert_eq!(result.plan, *plan);
    assert_eq!(result.created.len(), plan.missing.len());
    assert_eq!(result.created.last().unwrap().target, plan.resolved.target);
    let jobs = app
        .shell
        .with_workspace(|ws, _, _| ws.engine().unwrap().jobs());
    assert_eq!(jobs.len(), plan.missing.len());
    assert!(jobs
        .iter()
        .all(|job| job.verb == "mkdir" && job.state == quickthorn_ops::JobState::Completed));
    assert!(result
        .created
        .iter()
        .all(|created| jobs.iter().any(|job| job.id == created.job)));
    // Both panes listed this parent: ordinary Mkdir legitimately refreshes its child count.
    let root_count = std::fs::read_dir(dir.path()).unwrap().count() as u64;
    pump_until(&mut app, |app| {
        app.workspace_snapshot().unwrap().right.tabs[0].total == Some(root_count)
    });
    let after = app.workspace_snapshot().unwrap();
    let mut expected_right = before.right.tabs.clone();
    expected_right[0].total = Some(root_count);
    assert_eq!(expected_right, after.right.tabs);
    assert_eq!(after.left.tabs.len(), before.left.tabs.len());
    assert_eq!(result.open.unwrap().tab, Some(context.source.tab));
    assert_eq!(
        app.shell.with_workspace(|ws, _, _| {
            quickthorn_core::favorite_local_target(
                ws.column(PaneSide::Left).active().file().unwrap().path(),
            )
        }),
        plan.resolved.target
    );
    assert_eq!(
        app.query_hotlist("").unwrap().entries[0].target,
        hotlist.entries[0].target
    );
    assert_eq!(app.query_hotlist("").unwrap().revision, hotlist.revision);
}

#[test]
fn group7_r5_unpreviewed_quick_activation_is_retired_when_selection_moves() {
    let (dir, mut app, id, calendar) = setup("ROOT/{yyyy}");
    for child in ["2026", "literal"] {
        std::fs::create_dir(dir.path().join(child)).unwrap();
    }
    std::fs::write(dir.path().join("2026/A_LATE_WITNESS.txt"), b"retired A").unwrap();
    std::fs::write(
        dir.path().join("literal/B_SELECTED_WITNESS.txt"),
        b"selected B",
    )
    .unwrap();
    let literal = quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&dir.path().join("literal")).unwrap(),
    );
    app.execute_command(
        "hotlist.add",
        serde_json::to_value(quickthorn_api::HotlistAddArgs::Fields(Box::new(
            quickthorn_api::HotlistAddFields {
                record: Some(FavoriteRecord::folder("", "Literal B", literal)),
                ..Default::default()
            },
        )))
        .unwrap(),
    )
    .unwrap();
    refresh_fixture(&mut app, dir.path());
    app.open_quick_menu(serde_json::Value::Null).unwrap();
    assert_eq!(calendar.calls(), 0);
    assert!(app.quick_menu.as_ref().unwrap().detail.is_none());
    let before = app.workspace_snapshot().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    key(&mut app, KeyCode::Enter);
    let entered = entered_rx.recv_timeout(Duration::from_secs(30)).is_ok();
    if !entered {
        let _ = release_tx.send(());
    }
    assert!(
        entered,
        "initial Enter must start real work without a preview"
    );
    assert!(app.quick_menu.as_ref().unwrap().detail.is_none());
    let query = Query::ResolveTransferDestination {
        query: quickthorn_api::FolderDestinationArgs {
            input: quickthorn_api::FolderDestinationInput::Favorite { id, side: None },
            context: None,
            generation: 0,
        },
    };
    let held = app.shell.with_workspace_mut(|ws, _| {
        (0..7)
            .map(|_| ws.prepare_pick_query(&query).unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    key(&mut app, KeyCode::Down);
    let retired = app.dynamic_work.is_none();
    let busy = app.shell.with_workspace_mut(|ws, _| {
        ws.prepare_pick_query(&query)
            .map_err(ApiError::from)
            .err()
            .map(|error| error.kind)
    });
    drop(held);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| {
        app.dynamic_work.is_none()
            && app.shell.with_workspace_mut(|ws, _| {
                let mut released = Vec::new();
                for _ in 0..8 {
                    match ws.prepare_pick_query(&query) {
                        Ok(Some(prepared)) => released.push(prepared),
                        _ => return false,
                    }
                }
                true
            })
    });
    assert!(
        retired,
        "R5 moving away from an unpreviewed activation must retire its exact owner"
    );
    assert_eq!(busy, Some(quickthorn_api::ApiErrorKind::FavoriteBusy));
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
    let view = screen(&mut app);
    assert!(
        matches!(app.mode, UiMode::FolderQuickMenu) && view.contains("> Literal B"),
        "{view}"
    );
    assert!(!view.contains("A_LATE_WITNESS.txt"));
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| {
        matches!(app.mode, UiMode::Normal) && screen(app).contains("B_SELECTED_WITNESS.txt")
    });
}

#[test]
fn group7_r6_noncreatable_plan_does_not_swallow_ordinary_normal_f7() {
    let (dir, mut app, id, _) = setup("ROOT/{env:PART}");
    refresh_fixture(&mut app, dir.path());
    let environment = Arc::new(quickthorn_testkit::FakeEnvLookup::default());
    environment.set("PART", Some(std::ffi::OsString::from("foreign")));
    app.shell
        .with_workspace_mut(|ws, _| ws.set_env_lookup(environment));
    bind_dynamic_shortcut(&app, &id);
    let before = app.workspace_snapshot().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    dynamic_shortcut(&mut app);
    pump_until(&mut app, |app| {
        app.dynamic_work.is_none() && app.last_error.is_some()
    });
    let intent = format!("tui-command-{}", app.folder_intent);
    let result = app
        .shell
        .with_workspace_mut(|ws, _| ws.folder_open_result(&intent).unwrap());
    let quickthorn_api::ApiErrorKind::DynamicTarget { error } = result.error.unwrap().kind else {
        panic!("typed dynamic error required");
    };
    let quickthorn_api::DynamicTargetError::MissingFolder { plan } = *error else {
        panic!("missing environment-supplied suffix required");
    };
    assert!(!plan.creatable);
    assert_eq!(
        plan.blocked_by,
        Some(quickthorn_api::MissingFolderBlockedBy::NonLiteralOrDate)
    );
    let hotlist = recorded_missing_hotlist(&mut app, hotlist);
    assert!(matches!(app.mode, UiMode::Normal));
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
    key(&mut app, KeyCode::F(7));
    assert!(
        matches!(&app.mode, UiMode::NamePrompt { command_id } if command_id == "file.mkdir"),
        "R6 noncreatable dynamic plan must leave ordinary F7 available: {:?}",
        app.mode
    );
    let view = screen(&mut app);
    assert!(!view.contains("Create folder? y Confirm"), "{view}");
    key(&mut app, KeyCode::Esc);
    assert!(matches!(app.mode, UiMode::Normal));
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    assert!(!dir.path().join("foreign").exists());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
}

#[test]
fn group7_r7_literal_digit_retires_older_dynamic_same_folder_activation() {
    assert_literal_quick_key_retires_dynamic(false, false, false);
}

#[test]
fn group7_r7_literal_scoped_quick_key_retires_older_dynamic_same_folder_activation() {
    assert_literal_quick_key_retires_dynamic(true, false, false);
}

#[test]
fn group7_r7_picker_control_digit_retires_older_dynamic_same_folder_activation() {
    assert_literal_quick_key_retires_dynamic(false, true, false);
}

#[test]
fn group7_r7_picker_alt_digit_retires_older_dynamic_same_folder_activation() {
    assert_literal_quick_key_retires_dynamic(true, true, false);
}

#[test]
fn group7_r8_r9_literal_digit_cancels_outgoing_quick_preview() {
    assert_literal_quick_key_retires_dynamic(false, false, true);
}

#[test]
fn group7_r8_r9_scoped_digit_cancels_outgoing_quick_preview() {
    assert_literal_quick_key_retires_dynamic(true, false, true);
}

#[test]
fn group7_r8_r9_control_digit_cancels_outgoing_picker_preview() {
    assert_literal_quick_key_retires_dynamic(false, true, true);
}

#[test]
fn group7_r8_r9_alt_digit_cancels_outgoing_picker_preview() {
    assert_literal_quick_key_retires_dynamic(true, true, true);
}

#[test]
fn group7_r8_r9_show_target_supersedes_pending_main_picker_activation() {
    let (dir, mut app, id, calendar) = setup("ROOT/{yyyy}");
    for (year, witness) in [
        ("2026", "A_LATE_WITNESS.txt"),
        ("2030", "B_REVIEWED_WITNESS.txt"),
    ] {
        std::fs::create_dir(dir.path().join(year)).unwrap();
        std::fs::write(dir.path().join(year).join(witness), year).unwrap();
    }
    refresh_fixture(&mut app, dir.path());
    let before = app.workspace_snapshot().unwrap();
    let context = app.query_folder_context().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    app.open_favorites_picker().unwrap();
    assert_eq!(calendar.calls(), 0);
    assert!(app.favorites.as_ref().unwrap().resolutions.is_empty());
    assert_eq!(
        app.picker_bindings().unwrap().show_target.as_deref(),
        Some("F9")
    );
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    key(&mut app, KeyCode::Enter);
    let entered = entered_rx.recv_timeout(Duration::from_secs(30)).is_ok();
    if !entered {
        let _ = release_tx.send(());
    }
    assert!(entered);
    let old_intent = app.dynamic_work.as_ref().unwrap().intent().to_owned();
    assert_eq!(
        app.shell
            .with_workspace_mut(|ws, _| ws.folder_open_result(&old_intent).unwrap().status),
        quickthorn_api::FolderWorkStatus::Pending,
        "R8 fixture must own an actual pending Core activation"
    );
    let query = Query::ResolveTransferDestination {
        query: quickthorn_api::FolderDestinationArgs {
            input: quickthorn_api::FolderDestinationInput::Favorite { id, side: None },
            context: None,
            generation: 0,
        },
    };
    let newer_calendar = Arc::new(quickthorn_testkit::FakeLocalCalendar::new(
        quickthorn_core::LocalDate::new(2030, 2, 3),
    ));
    app.shell
        .with_workspace_mut(|ws, _| ws.set_local_calendar(newer_calendar.clone()));
    key(&mut app, KeyCode::F(9));
    let cancelled = app
        .shell
        .with_workspace_mut(|ws, _| ws.folder_open_result(&old_intent).unwrap().status);
    let retired = app.dynamic_work.is_none();
    if !retired || cancelled != quickthorn_api::FolderWorkStatus::Cancelled {
        app.cancel_dynamic_command();
        app.shell
            .with_workspace_mut(|ws, _| ws.cancel_folder_work(&old_intent).unwrap());
        release_tx.send(()).unwrap();
        pump_until(&mut app, |app| {
            app.shell.with_workspace_mut(|ws, _| {
                ws.folder_open_result(&old_intent).unwrap().status
                    != quickthorn_api::FolderWorkStatus::Pending
            })
        });
        assert!(
            retired,
            "R8 Show target must retire its older activation owner before preview"
        );
        assert_eq!(
            cancelled,
            quickthorn_api::FolderWorkStatus::Cancelled,
            "R8 explicit main-picker Show target must cancel the older activation in Core"
        );
        return;
    }
    let new_intent = format!("tui-detail-{}", app.folder_intent);
    let expected_path = quickthorn_vfs::VPath::from_os_path(&dir.path().join("2030"))
        .unwrap()
        .to_string();
    pump_until(&mut app, |app| {
        app.favorites.as_ref().is_some_and(|picker| picker.resolutions.iter().any(|r|
        r.intent == new_intent && matches!(&r.outcome,
            Some(quickthorn_api::DynamicResolutionOutcome::Resolved { destination }) if destination.path.as_str() == expected_path.as_str())))
    });
    let reviewed = app.favorites.as_ref().unwrap().resolutions.clone();
    assert!(app.dynamic_work.is_none());
    assert!(screen(&mut app).contains("2030"));
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(context, app.query_folder_context().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    let held = app.shell.with_workspace_mut(|ws, _| {
        (0..7)
            .map(|_| ws.prepare_pick_query(&query).unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        app.shell.with_workspace_mut(|ws, _| ws
            .prepare_pick_query(&query)
            .map_err(ApiError::from)
            .err()
            .map(|e| e.kind)),
        Some(quickthorn_api::ApiErrorKind::FavoriteBusy)
    );
    drop(held);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| {
        app.shell.with_workspace_mut(|ws, _| {
            assert_eq!(
                ws.folder_open_result(&old_intent).unwrap().status,
                quickthorn_api::FolderWorkStatus::Cancelled
            );
            let mut admitted = Vec::new();
            for _ in 0..8 {
                match ws.prepare_pick_query(&query) {
                    Ok(Some(p)) => admitted.push(p),
                    _ => return false,
                }
            }
            true
        })
    });
    assert!(matches!(app.mode, UiMode::Favorites));
    assert_eq!(reviewed, app.favorites.as_ref().unwrap().resolutions);
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(context, app.query_folder_context().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
    assert!(!screen(&mut app).contains("A_LATE_WITNESS.txt"));
    let calls = newer_calendar.calls();
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| {
        matches!(app.mode, UiMode::Normal) && screen(app).contains("B_REVIEWED_WITNESS.txt")
    });
    assert_eq!(
        newer_calendar.calls(),
        calls + 1,
        "deliberate activation must freshly validate B"
    );
}

#[test]
fn group7_r8_r9_resize_close_cancels_pending_quick_preview() {
    let (dir, mut app, id, _) = setup("ROOT/{yyyy}");
    refresh_fixture(&mut app, dir.path());
    let before = app.workspace_snapshot().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    app.open_quick_menu(serde_json::Value::Null).unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    key(&mut app, KeyCode::F(9));
    let entered = entered_rx.recv_timeout(Duration::from_secs(30)).is_ok();
    if !entered {
        let _ = release_tx.send(());
    }
    assert!(entered);
    let old = app
        .quick_menu
        .as_ref()
        .unwrap()
        .detail
        .as_ref()
        .unwrap()
        .clone();
    let query = Query::ResolveTransferDestination {
        query: quickthorn_api::FolderDestinationArgs {
            input: quickthorn_api::FolderDestinationInput::Favorite { id, side: None },
            context: None,
            generation: 0,
        },
    };
    let held = app.shell.with_workspace_mut(|ws, _| {
        (0..7)
            .map(|_| ws.prepare_pick_query(&query).unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    app.handle_resize(20, 6);
    let closed = matches!(app.mode, UiMode::Normal) && app.quick_menu.is_none();
    let status = app.shell.with_workspace_mut(|ws, _| {
        ws.dynamic_resolution_status(&old.intent, old.generation)
            .unwrap()
            .status
    });
    let busy = app.shell.with_workspace_mut(|ws, _| {
        ws.prepare_pick_query(&query)
            .map_err(ApiError::from)
            .err()
            .map(|e| e.kind)
    });
    drop(held);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| {
        app.shell.with_workspace_mut(|ws, _| {
            ws.dynamic_resolution_status(&old.intent, old.generation)
                .unwrap();
            let mut admitted = Vec::new();
            for _ in 0..8 {
                match ws.prepare_pick_query(&query) {
                    Ok(Some(p)) => admitted.push(p),
                    _ => return false,
                }
            }
            true
        })
    });
    assert!(closed);
    assert_eq!(
        status,
        quickthorn_api::DynamicResolutionStatus::Cancelled,
        "R9 geometry-driven close must cancel its preview in Core"
    );
    assert_eq!(busy, Some(quickthorn_api::ApiErrorKind::FavoriteBusy));
    assert_eq!(
        app.shell.with_workspace_mut(|ws, _| ws
            .dynamic_resolution_status(&old.intent, old.generation)
            .unwrap()
            .status),
        quickthorn_api::DynamicResolutionStatus::Cancelled
    );
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
}

fn assert_literal_quick_key_retires_dynamic(modified: bool, picker: bool, preview: bool) {
    let (dir, mut app, id, calendar) = setup("ROOT/{yyyy}");
    std::fs::create_dir(dir.path().join("2026")).unwrap();
    std::fs::write(dir.path().join("2026/A_LATE_WITNESS.txt"), b"retired A").unwrap();
    std::fs::write(dir.path().join("B_CURRENT_WITNESS.txt"), b"current B").unwrap();
    let target = quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(dir.path()).unwrap(),
    );
    let mut record = FavoriteRecord::folder("", "Current literal B", target);
    record.quick_key = Some(2);
    app.execute_command(
        "hotlist.add",
        serde_json::to_value(quickthorn_api::HotlistAddArgs::Fields(Box::new(
            quickthorn_api::HotlistAddFields {
                record: Some(record),
                ..Default::default()
            },
        )))
        .unwrap(),
    )
    .unwrap();
    refresh_fixture(&mut app, dir.path());
    let before = app.workspace_snapshot().unwrap();
    let context = app.query_folder_context().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    if picker {
        app.open_favorites_picker().unwrap();
    } else {
        app.open_quick_menu(serde_json::Value::Null).unwrap();
    }
    assert_eq!(calendar.calls(), 0);
    assert!(app
        .quick_menu
        .as_ref()
        .is_none_or(|menu| menu.detail.is_none()));
    let mut modifiers = if picker {
        if modified {
            KeyModifiers::ALT
        } else {
            KeyModifiers::CONTROL
        }
    } else {
        KeyModifiers::NONE
    };
    if modified && !picker {
        let chord = format!(
            "{}+2",
            app.quick_menu
                .as_ref()
                .unwrap()
                .model
                .bindings
                .quick_key_modifier
        )
        .parse::<Chord>()
        .unwrap();
        for (enabled, flag) in [
            (chord.modifiers.ctrl, KeyModifiers::CONTROL),
            (chord.modifiers.alt, KeyModifiers::ALT),
            (chord.modifiers.shift, KeyModifiers::SHIFT),
            (chord.modifiers.meta, KeyModifiers::SUPER),
        ] {
            if enabled {
                modifiers |= flag;
            }
        }
    }
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    key(
        &mut app,
        if preview {
            KeyCode::F(9)
        } else {
            KeyCode::Enter
        },
    );
    let entered = entered_rx.recv_timeout(Duration::from_secs(30)).is_ok();
    if !entered {
        let _ = release_tx.send(());
    }
    assert!(
        entered,
        "A must enter real native work through the input handler"
    );
    if !preview {
        assert!(app
            .quick_menu
            .as_ref()
            .is_none_or(|menu| menu.detail.is_none()));
    } else {
        assert!(
            app.dynamic_work.is_none(),
            "R9 must exercise a preview owner alone"
        );
    }
    let intent_prefix = match (preview, picker) {
        (true, true) => "tui-detail",
        (true, false) => "tui-quick-detail",
        (false, true) => "tui-open",
        (false, false) => "tui-command",
    };
    let old_intent = if preview {
        format!("{intent_prefix}-{}", app.folder_intent)
    } else {
        app.dynamic_work.as_ref().unwrap().intent().to_owned()
    };
    let generation = app.folder_intent;
    if preview {
        let observed = if picker {
            app.favorites.as_ref().unwrap().resolutions.first().unwrap()
        } else {
            app.quick_menu.as_ref().unwrap().detail.as_ref().unwrap()
        };
        assert_eq!(observed.intent, old_intent);
        assert_eq!(observed.generation, generation);
    }
    let query = Query::ResolveTransferDestination {
        query: quickthorn_api::FolderDestinationArgs {
            input: quickthorn_api::FolderDestinationInput::Favorite { id, side: None },
            context: None,
            generation: 0,
        },
    };
    let held = app.shell.with_workspace_mut(|ws, _| {
        (0..7)
            .map(|_| ws.prepare_pick_query(&query).unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    let result = app.handle_key(KeyEvent::new(KeyCode::Char('2'), modifiers));
    let retired = app.dynamic_work.is_none();
    let after_b = app.workspace_snapshot().unwrap();
    let after_context = app.query_folder_context().unwrap();
    let closed =
        matches!(app.mode, UiMode::Normal) && app.quick_menu.is_none() && app.favorites.is_none();
    let preview_status_before_release = preview.then(|| {
        app.shell.with_workspace_mut(|ws, _| {
            ws.dynamic_resolution_status(&old_intent, generation)
                .unwrap()
                .status
        })
    });
    let busy = app.shell.with_workspace_mut(|ws, _| {
        ws.prepare_pick_query(&query)
            .map_err(ApiError::from)
            .err()
            .map(|error| error.kind)
    });
    drop(held);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| {
        let terminal = app.shell.with_workspace_mut(|ws, _| {
            if preview {
                ws.dynamic_resolution_status(&old_intent, generation)
                    .unwrap()
                    .status
                    != quickthorn_api::DynamicResolutionStatus::Pending
            } else {
                ws.folder_open_result(&old_intent).unwrap().status
                    != quickthorn_api::FolderWorkStatus::Pending
            }
        });
        terminal
            && app.dynamic_work.is_none()
            && app.shell.with_workspace_mut(|ws, _| {
                let mut released = Vec::new();
                for _ in 0..8 {
                    match ws.prepare_pick_query(&query) {
                        Ok(Some(prepared)) => released.push(prepared),
                        _ => return false,
                    }
                }
                true
            })
    });
    assert!(
        retired,
        "R7 literal quick-key activation must retire the older dynamic owner"
    );
    let command_id = if picker { "folders.open" } else { "hotlist.go" };
    assert!(matches!(result, FeedOutcome::Executed { id } if id == command_id));
    assert!(closed, "B must actually complete and close the picker");
    assert_eq!(before, after_b);
    assert_eq!(
        context, after_context,
        "same-folder B must preserve the captures that would otherwise authorize late A"
    );
    assert_eq!(busy, Some(quickthorn_api::ApiErrorKind::FavoriteBusy));
    if preview {
        assert_eq!(
            preview_status_before_release,
            Some(quickthorn_api::DynamicResolutionStatus::Cancelled),
            "R9 outgoing preview must be cancelled in Core before native return"
        );
        assert_eq!(
            app.shell.with_workspace_mut(|ws, _| {
                ws.dynamic_resolution_status(&old_intent, generation)
                    .unwrap()
                    .status
            }),
            quickthorn_api::DynamicResolutionStatus::Cancelled
        );
    } else {
        assert_eq!(
            app.shell
                .with_workspace_mut(|ws, _| ws.folder_open_result(&old_intent).unwrap().status),
            quickthorn_api::FolderWorkStatus::Cancelled
        );
    }
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
    let view = screen(&mut app);
    assert!(
        view.contains("B_CURRENT_WITNESS.txt") && !view.contains("A_LATE_WITNESS.txt"),
        "{view}"
    );
}

#[test]
fn group7_r10_r11_transfer_selection_retires_explicit_preview_success() {
    assert_transfer_selection_retires_work(false, false);
}

#[test]
fn group7_r10_r11_transfer_selection_retires_explicit_preview_error() {
    assert_transfer_selection_retires_work(false, true);
}

#[test]
fn group7_r10_r11_transfer_selection_retires_prepared_suggestion() {
    assert_transfer_selection_retires_work(true, false);
}

fn assert_transfer_selection_retires_work(prepared: bool, fails: bool) {
    let (dir, mut app, id, _) = setup("ROOT/{yyyy}");
    for child in ["2026", "B"] {
        std::fs::create_dir(dir.path().join(child)).unwrap();
    }
    std::fs::write(dir.path().join("chosen.txt"), b"chosen transfer scope").unwrap();
    let current = app.query_hotlist("").unwrap();
    let record = FavoriteRecord::folder(
        id.clone(),
        "Destination A",
        current.entries[0].target.clone(),
    );
    app.execute_command(
        "hotlist.edit",
        serde_json::to_value(quickthorn_api::FavoriteMutationArgs {
            expected_revision: current.revision,
            native_variables: Default::default(),
            mutation: quickthorn_api::FavoriteMutation::Edit { record },
        })
        .unwrap(),
    )
    .unwrap();
    let target = quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&dir.path().join("B")).unwrap(),
    );
    app.execute_command(
        "hotlist.add",
        serde_json::to_value(quickthorn_api::HotlistAddArgs::Fields(Box::new(
            quickthorn_api::HotlistAddFields {
                record: Some(FavoriteRecord::folder("", "Destination B", target)),
                ..Default::default()
            },
        )))
        .unwrap(),
    )
    .unwrap();
    refresh_fixture(&mut app, dir.path());
    app.shell
        .with_workspace_mut(|ws, _| ws.select_by_pattern("chosen.txt").unwrap());
    app.open_transfer(quickthorn_api::TransferOperation::Copy);
    pump_until(&mut app, |app| app.transfer_worker.is_none());
    ctrl(&mut app, 'u');
    for ch in "Destination".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::Down);
    pump_until(&mut app, |app| app.transfer_worker.is_none());
    assert_eq!(app.transfer_dynamic_suggestion(), Some(id.clone()));
    assert!(screen(&mut app).contains("> Destination A"));
    let field = app.transfer_alias_field().unwrap();
    let chosen = serde_json::to_value(&app.transfer_dialog.as_ref().unwrap().draft).unwrap();
    let before = app.workspace_snapshot().unwrap();
    let context = app.query_folder_context().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    let gate = CalendarGate {
        entered: entered_tx,
        release: std::sync::Mutex::new(release_rx),
    };
    let calendar: Arc<dyn quickthorn_core::LocalCalendar> = if fails {
        Arc::new(FailingCalendarGate(gate))
    } else {
        Arc::new(gate)
    };
    app.shell
        .with_workspace_mut(|ws, _| ws.set_local_calendar(calendar));
    key(
        &mut app,
        if prepared {
            KeyCode::Enter
        } else {
            KeyCode::F(9)
        },
    );
    let entered = entered_rx.recv_timeout(Duration::from_secs(30)).is_ok();
    if !entered {
        let _ = release_tx.send(());
    }
    assert!(
        entered,
        "A must own real native input before selection changes"
    );
    let preview = app
        .field_resolution
        .as_ref()
        .map(|p| p.observation().clone());
    assert_eq!(preview.is_none(), prepared);
    assert_eq!(app.transfer_pick.is_some(), prepared);
    let query = Query::ResolveTransferDestination {
        query: quickthorn_api::FolderDestinationArgs {
            input: quickthorn_api::FolderDestinationInput::Favorite { id, side: None },
            context: None,
            generation: 0,
        },
    };
    let held = app.shell.with_workspace_mut(|ws, _| {
        (0..7)
            .map(|_| ws.prepare_pick_query(&query).unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    key(&mut app, KeyCode::Down);
    let retired = app.field_resolution.is_none() && app.transfer_pick.is_none();
    let cancellation = preview.as_ref().map(|p| {
        app.shell.with_workspace_mut(|ws, _| {
            ws.dynamic_resolution_status(&p.intent, p.generation)
                .unwrap()
                .status
        })
    });
    let selected_b = screen(&mut app).contains("> Destination B");
    let immediate_field = app.transfer_alias_field().unwrap();
    let busy = app.shell.with_workspace_mut(|ws, _| {
        ws.prepare_pick_query(&query)
            .map_err(ApiError::from)
            .err()
            .map(|e| e.kind)
    });
    drop(held);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| {
        if let Some(p) = &preview {
            app.shell.with_workspace_mut(|ws, _| {
                ws.dynamic_resolution_status(&p.intent, p.generation)
                    .unwrap()
            });
        }
        app.transfer_pick.is_none()
            && app.transfer_worker.is_none()
            && app.shell.with_workspace_mut(|ws, _| {
                let mut admitted = Vec::new();
                for _ in 0..8 {
                    match ws.prepare_pick_query(&query) {
                        Ok(Some(p)) => admitted.push(p),
                        _ => return false,
                    }
                }
                true
            })
    });
    assert!(
        retired,
        "R10 selection change must retire the outgoing suggestion publisher"
    );
    if !prepared {
        assert_eq!(
            cancellation,
            Some(quickthorn_api::DynamicResolutionStatus::Cancelled)
        );
    }
    assert!(selected_b);
    assert_eq!(field, immediate_field);
    assert_eq!(field, app.transfer_alias_field().unwrap());
    assert!(screen(&mut app).contains("> Destination B"));
    assert!(!screen(&mut app).contains("Local calendar date is unavailable"));
    assert_eq!(busy, Some(quickthorn_api::ApiErrorKind::FavoriteBusy));
    assert_eq!(
        chosen,
        serde_json::to_value(&app.transfer_dialog.as_ref().unwrap().draft).unwrap()
    );
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(context, app.query_folder_context().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
    key(&mut app, KeyCode::Enter);
    pump_until(&mut app, |app| {
        app.transfer_pick.is_none() && app.transfer_worker.is_none()
    });
    let chosen_b = app.transfer_alias_field().unwrap().2.replace('\\', "/");
    assert_eq!(
        chosen_b.trim_end_matches('/'),
        dir.path().join("B").to_string_lossy().replace('\\', "/")
    );
    assert_eq!(
        chosen,
        serde_json::to_value(&app.transfer_dialog.as_ref().unwrap().draft).unwrap()
    );
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
}

#[test]
fn group7_r10_r11_find_escape_cancels_preview_without_a_find_session() {
    assert_find_field_handoff(FindFieldHandoff::Escape);
}

#[test]
fn group7_r10_r11_find_commit_supersedes_pending_preview() {
    assert_find_field_handoff(FindFieldHandoff::Commit);
}

#[test]
fn group7_r10_r11_find_hide_cancels_preview_and_preserves_draft() {
    assert_find_field_handoff(FindFieldHandoff::Hide);
}

enum FindFieldHandoff {
    Escape,
    Commit,
    Hide,
}

#[test]
fn group7_r10_r11_find_escape_preserves_unpreviewed_failure_contract() {
    assert_find_draft_escape(false);
}

#[test]
fn group7_r10_r11_find_escape_closes_completed_preview() {
    assert_find_draft_escape(true);
}

fn assert_find_draft_escape(preview: bool) {
    let (dir, mut app, id, _) = setup("ROOT/{yyyy}");
    std::fs::create_dir(dir.path().join("2026")).unwrap();
    // The snapshot must start after both listings observe the fixture change.
    refresh_fixture(&mut app, dir.path());
    let current = app.query_hotlist("").unwrap();
    let mut record = FavoriteRecord::folder(id, "Date root", current.entries[0].target.clone());
    record.alias = Some("date".into());
    app.execute_command(
        "hotlist.edit",
        serde_json::to_value(quickthorn_api::FavoriteMutationArgs {
            expected_revision: current.revision,
            native_variables: Default::default(),
            mutation: quickthorn_api::FavoriteMutation::Edit { record },
        })
        .unwrap(),
    )
    .unwrap();
    let before = app.workspace_snapshot().unwrap();
    let context = app.query_folder_context().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    app.open_search_form().unwrap();
    app.search.as_mut().unwrap().focus = SearchFocus::Root;
    app.search.as_mut().unwrap().drafts.root.clear();
    for ch in "@date/".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    if preview {
        key(&mut app, KeyCode::F(9));
        pump_until(&mut app, |app| {
            let resolved = app.search.as_ref().is_some_and(|search| {
                search.controls.alias_roots.first().is_some_and(|window| {
                    matches!(
                        &window.entry,
                        Some(quickthorn_api::FolderEntryObservation::Alias { outcome, .. })
                            if matches!(
                                &**outcome,
                                quickthorn_api::AliasPathOutcome::Resolved { resolution }
                                    if resolution.display.contains("2026")
                            )
                    )
                })
            });
            app.field_resolution.is_none() && resolved && screen(app).contains("2026")
        });
    }
    assert!(app
        .shell
        .with_workspace(|ws, _, _| ws.find_session().is_none()));
    let draft = app.search.as_ref().unwrap().drafts.clone();
    let outcome = app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    if preview {
        assert!(
            app.search.is_none(),
            "R11 Escape must close its completed preview"
        );
        assert!(matches!(app.mode, UiMode::Normal));
        assert!(app.last_error.is_none());
    } else {
        assert!(matches!(outcome, FeedOutcome::Failed { .. }));
        assert!(matches!(app.mode, UiMode::Search));
        let retained = app.search.as_ref().unwrap();
        assert_eq!(retained.drafts, draft);
        assert_eq!(retained.focus, SearchFocus::Root);
        assert_eq!(
            retained.stale_error.as_ref().map(|error| &error.kind),
            Some(&quickthorn_api::ApiErrorKind::NoFindSession)
        );
    }
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(context, app.query_folder_context().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
}

fn assert_find_field_handoff(action: FindFieldHandoff) {
    let start = matches!(action, FindFieldHandoff::Commit);
    let hide = matches!(action, FindFieldHandoff::Hide);
    let (dir, mut app, id, _) = setup("ROOT/{yyyy}");
    std::fs::create_dir(dir.path().join("2026")).unwrap();
    std::fs::create_dir(dir.path().join("2030")).unwrap();
    std::fs::write(dir.path().join("2030/B_FIND_WITNESS.txt"), b"new root").unwrap();
    refresh_fixture(&mut app, dir.path());
    let current = app.query_hotlist("").unwrap();
    let mut record =
        FavoriteRecord::folder(id.clone(), "Date root", current.entries[0].target.clone());
    record.alias = Some("date".into());
    app.execute_command(
        "hotlist.edit",
        serde_json::to_value(quickthorn_api::FavoriteMutationArgs {
            expected_revision: current.revision,
            native_variables: Default::default(),
            mutation: quickthorn_api::FavoriteMutation::Edit { record },
        })
        .unwrap(),
    )
    .unwrap();
    let before = app.workspace_snapshot().unwrap();
    let context = app.query_folder_context().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    app.open_search_form().unwrap();
    app.mode = UiMode::Search;
    app.search.as_mut().unwrap().focus = SearchFocus::Root;
    app.search.as_mut().unwrap().drafts.root.clear();
    for ch in "@date/".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    key(&mut app, KeyCode::F(9));
    let entered = entered_rx.recv_timeout(Duration::from_secs(30)).is_ok();
    if !entered {
        let _ = release_tx.send(());
    }
    assert!(entered);
    let preview = app.field_resolution.as_ref().unwrap().observation().clone();
    assert_eq!(
        preview.status,
        quickthorn_api::DynamicResolutionStatus::Pending
    );
    assert!(app.dynamic_work.is_none());
    assert!(app
        .shell
        .with_workspace(|ws, _, _| ws.find_session().is_none()));
    let query = Query::ResolveTransferDestination {
        query: quickthorn_api::FolderDestinationArgs {
            input: quickthorn_api::FolderDestinationInput::Favorite { id, side: None },
            context: None,
            generation: 0,
        },
    };
    if start {
        app.shell.with_workspace_mut(|ws, _| {
            ws.set_local_calendar(Arc::new(quickthorn_testkit::FakeLocalCalendar::new(
                quickthorn_core::LocalDate::new(2030, 2, 3),
            )))
        });
        key(&mut app, KeyCode::Enter);
    } else if hide {
        app.handle_key(KeyEvent::new(KeyCode::F(7), KeyModifiers::ALT));
    } else {
        key(&mut app, KeyCode::Esc);
    }
    let retired = app.field_resolution.is_none();
    let cancelled = app.shell.with_workspace_mut(|ws, _| {
        ws.dynamic_resolution_status(&preview.intent, preview.generation)
            .unwrap()
            .status
    });
    if !retired {
        release_tx.send(()).unwrap();
        assert!(
            retired,
            "R11 Find action must retire the outgoing field preview publisher"
        );
        return;
    }
    if start {
        pump_until(&mut app, |app| app.dynamic_work.is_none());
        assert!(app
            .shell
            .with_workspace(|ws, _, _| ws.find_session().is_none()));
        let refused = app.search.as_ref().unwrap().stale_error.as_ref().unwrap();
        assert!(
            matches!(&refused.kind, quickthorn_api::ApiErrorKind::FavoriteValidation { field } if field == "alias_expectations")
        );
        assert_eq!(app.search.as_ref().unwrap().focus, SearchFocus::Root);
        key(&mut app, KeyCode::F(9));
        pump_until(&mut app, |app| {
            app.field_resolution.is_none() && screen(app).contains("2030")
        });
        key(&mut app, KeyCode::Enter);
        pump_until(&mut app, |app| {
            app.dynamic_work.is_none() && app.search.as_ref().is_some_and(|s| s.session.is_some())
        });
    }
    let roots_after_handoff = app
        .search
        .as_ref()
        .map(|s| serde_json::to_value(&s.controls.alias_roots).unwrap());
    let held = app.shell.with_workspace_mut(|ws, _| {
        (0..7)
            .map(|_| ws.prepare_pick_query(&query).unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    let busy = app.shell.with_workspace_mut(|ws, _| {
        ws.prepare_pick_query(&query)
            .map_err(ApiError::from)
            .err()
            .map(|e| e.kind)
    });
    drop(held);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| {
        app.shell.with_workspace_mut(|ws, _| {
            ws.dynamic_resolution_status(&preview.intent, preview.generation)
                .unwrap();
            let mut admitted = Vec::new();
            for _ in 0..8 {
                match ws.prepare_pick_query(&query) {
                    Ok(Some(p)) => admitted.push(p),
                    _ => return false,
                }
            }
            true
        })
    });
    assert!(
        retired,
        "R11 Escape must retire the Find field preview publisher"
    );
    assert_eq!(
        cancelled,
        quickthorn_api::DynamicResolutionStatus::Cancelled
    );
    assert_eq!(
        app.shell.with_workspace_mut(|ws, _| ws
            .dynamic_resolution_status(&preview.intent, preview.generation)
            .unwrap()
            .status),
        quickthorn_api::DynamicResolutionStatus::Cancelled
    );
    assert_eq!(busy, Some(quickthorn_api::ApiErrorKind::FavoriteBusy));
    assert!(app.field_resolution.is_none());
    assert_eq!(
        roots_after_handoff,
        app.search
            .as_ref()
            .map(|s| serde_json::to_value(&s.controls.alias_roots).unwrap())
    );
    if start {
        let intended = quickthorn_vfs::VPath::from_os_path(&dir.path().join("2030"))
            .unwrap()
            .display();
        let submitted = app
            .shell
            .with_workspace(|ws, _, _| ws.find_session().unwrap().submitted().unwrap().clone());
        assert_eq!(submitted.root.text, intended);
        assert_eq!(submitted.roots.len(), 1);
        assert_eq!(submitted.roots[0].path.text, intended);
    } else {
        if hide {
            assert_eq!(app.search.as_ref().unwrap().drafts.root, "@date/");
        } else {
            assert!(app.search.is_none());
        }
        assert!(matches!(app.mode, UiMode::Normal));
        assert!(app
            .shell
            .with_workspace(|ws, _, _| ws.find_session().is_none()));
    }
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(context, app.query_folder_context().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
}

#[test]
fn group7_r10_r11_transfer_preview_supersedes_prepared_suggestion() {
    assert_transfer_field_handoff(true);
}

#[test]
fn group7_r10_r11_transfer_prepared_suggestion_supersedes_preview() {
    assert_transfer_field_handoff(false);
}

fn assert_transfer_field_handoff(prepared_first: bool) {
    let (dir, mut app, id, _) = setup("ROOT/{yyyy}");
    for child in ["2026", "2030"] {
        std::fs::create_dir(dir.path().join(child)).unwrap();
    }
    std::fs::write(dir.path().join("chosen.txt"), b"frozen chosen source").unwrap();
    refresh_fixture(&mut app, dir.path());
    app.shell
        .with_workspace_mut(|ws, _| ws.select_by_pattern("chosen.txt").unwrap());
    app.open_transfer(quickthorn_api::TransferOperation::Copy);
    pump_until(&mut app, |app| app.transfer_worker.is_none());
    ctrl(&mut app, 'u');
    for ch in "Dynamic test".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    key(&mut app, KeyCode::Down);
    pump_until(&mut app, |app| app.transfer_worker.is_none());
    assert_eq!(app.transfer_dynamic_suggestion(), Some(id.clone()));
    let before = app.workspace_snapshot().unwrap();
    let hotlist = app.query_hotlist("").unwrap();
    let chosen = serde_json::to_value(&app.transfer_dialog.as_ref().unwrap().draft).unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(CalendarGate {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        }))
    });
    key(
        &mut app,
        if prepared_first {
            KeyCode::Enter
        } else {
            KeyCode::F(9)
        },
    );
    let entered = entered_rx.recv_timeout(Duration::from_secs(30)).is_ok();
    if !entered {
        let _ = release_tx.send(());
    }
    assert!(entered);
    let preview = app
        .field_resolution
        .as_ref()
        .map(|p| p.observation().clone());
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_local_calendar(Arc::new(quickthorn_testkit::FakeLocalCalendar::new(
            quickthorn_core::LocalDate::new(2030, 2, 3),
        )))
    });
    key(
        &mut app,
        if prepared_first {
            KeyCode::F(9)
        } else {
            KeyCode::Enter
        },
    );
    let retired = if prepared_first {
        app.transfer_pick.is_none()
    } else {
        app.field_resolution.is_none()
    };
    let cancelled = preview.as_ref().map(|p| {
        app.shell.with_workspace_mut(|ws, _| {
            ws.dynamic_resolution_status(&p.intent, p.generation)
                .unwrap()
                .status
        })
    });
    if !retired {
        release_tx.send(()).unwrap();
        assert!(
            retired,
            "new field request must retire the outgoing preview or prepared suggestion"
        );
        return;
    }
    let expected = dir.path().join("2030").to_string_lossy().replace('\\', "/");
    pump_until(&mut app, |app| {
        app.transfer_alias_field()
            .is_some_and(|(_, _, t)| t.replace('\\', "/").trim_end_matches('/') == expected)
    });
    let current = app.transfer_alias_field().unwrap();
    let query = Query::ResolveTransferDestination {
        query: quickthorn_api::FolderDestinationArgs {
            input: quickthorn_api::FolderDestinationInput::Favorite { id, side: None },
            context: None,
            generation: 0,
        },
    };
    let held = app.shell.with_workspace_mut(|ws, _| {
        (0..7)
            .map(|_| ws.prepare_pick_query(&query).unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    let busy = app.shell.with_workspace_mut(|ws, _| {
        ws.prepare_pick_query(&query)
            .map_err(ApiError::from)
            .err()
            .map(|e| e.kind)
    });
    drop(held);
    release_tx.send(()).unwrap();
    pump_until(&mut app, |app| {
        if let Some(p) = &preview {
            app.shell.with_workspace_mut(|ws, _| {
                ws.dynamic_resolution_status(&p.intent, p.generation)
                    .unwrap()
            });
        }
        app.transfer_pick.is_none()
            && app.transfer_worker.is_none()
            && app.shell.with_workspace_mut(|ws, _| {
                let mut admitted = Vec::new();
                for _ in 0..8 {
                    match ws.prepare_pick_query(&query) {
                        Ok(Some(p)) => admitted.push(p),
                        _ => return false,
                    }
                }
                true
            })
    });
    assert!(
        retired,
        "new field request must retire the outgoing preview or prepared suggestion"
    );
    if !prepared_first {
        assert_eq!(
            cancelled,
            Some(quickthorn_api::DynamicResolutionStatus::Cancelled)
        );
    }
    assert_eq!(busy, Some(quickthorn_api::ApiErrorKind::FavoriteBusy));
    assert_eq!(current, app.transfer_alias_field().unwrap());
    assert_eq!(before, app.workspace_snapshot().unwrap());
    assert_eq!(hotlist, app.query_hotlist("").unwrap());
    assert_eq!(
        chosen,
        serde_json::to_value(&app.transfer_dialog.as_ref().unwrap().draft).unwrap()
    );
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.engine().unwrap().jobs().len()),
        0
    );
}
