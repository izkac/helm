#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::{Duration, Instant};
fn key(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}
fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        key(app, KeyCode::Char(c));
    }
}
fn jobs(app: &App) -> usize {
    app.shell.with_workspace(|ws, reg, km| {
        match handle_query(Some(ws), reg, km, Query::Jobs).unwrap() {
            QueryResult::Jobs(jobs) => jobs.len(),
            _ => panic!("jobs"),
        }
    })
}
fn settle(app: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        app.poll_transfer();
        if app.transfer_worker.is_none() {
            return;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn screen(app: &mut App) -> String {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 36)).unwrap();
    let frame = t.draw(|f| app.draw(f)).unwrap();
    frame.buffer.content.iter().map(|c| c.symbol()).collect()
}
fn fixture() -> (
    crate::test_support::IsolatedApp,
    tempfile::TempDir,
    std::path::PathBuf,
) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let out = tmp.path().join("out");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&out).unwrap();
    std::fs::write(src.join("chosen"), b"recorded payload").unwrap();
    let mut app = crate::test_support::open_isolated_app(&src);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let complete = app.shell.with_workspace(|ws, _, _| {
            [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
                ws.column(side)
                    .active()
                    .file()
                    .unwrap()
                    .session()
                    .is_complete()
            })
        });
        if complete {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    app.shell
        .with_workspace_mut(|ws, _| ws.select_all().unwrap());
    let path = quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(&out).unwrap()).unwrap();
    let args = quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
        record: Some(quickthorn_api::FavoriteRecord::folder(
            "",
            "Archive",
            quickthorn_core::favorite_local_target(&path),
        )),
        ..Default::default()
    }));
    app.execute_command("hotlist.add", serde_json::to_value(args).unwrap())
        .unwrap();
    (app, tmp, out)
}
fn picker(app: &mut App) {
    app.open_favorites_picker().unwrap();
    type_text(app, "Archive");
}
#[test]
fn group8_picker_copy_confirmation_cancel_and_bytes() {
    let (mut app, tmp, out) = fixture();
    picker(&mut app);
    let selected = app
        .favorites
        .as_ref()
        .unwrap()
        .selected_id()
        .map(str::to_string);
    key(&mut app, KeyCode::F(5));
    assert!(
        app.transfer_dialog.is_some(),
        "picker F5 opens recorded confirmation"
    );
    settle(&mut app);
    assert_eq!(jobs(&app), 0);
    let text = screen(&mut app);
    assert!(text.contains("Left pane"));
    assert!(text.contains("1 item"));
    key(&mut app, KeyCode::Esc);
    assert!(matches!(app.mode, UiMode::Favorites));
    assert_eq!(
        app.favorites.as_ref().unwrap().search_args().text,
        "Archive"
    );
    assert_eq!(
        app.favorites.as_ref().unwrap().selected_id(),
        selected.as_deref()
    );
    assert_eq!(jobs(&app), 0);
    key(&mut app, KeyCode::F(5));
    settle(&mut app);
    key(&mut app, KeyCode::Enter);
    settle(&mut app);
    assert_eq!(jobs(&app), 1);
    assert!(app.favorites.is_none());
    let deadline = Instant::now() + Duration::from_secs(30);
    while !out.join("chosen").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        std::fs::read(out.join("chosen")).unwrap(),
        std::fs::read(tmp.path().join("src/chosen")).unwrap()
    );
}
#[test]
fn group8_picker_multistroke_binding_consumes_prefix_and_cancel_clears_it() {
    let (mut app, tmp, _out) = fixture();
    let store = tmp.path().join("keymap.toml");
    std::fs::write(
        &store,
        "[[binding]]\nchord = \"Ctrl+K, Ctrl+C\"\ncommand = \"folders.copy_here\"\n",
    )
    .unwrap();
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_user_keymap_store(quickthorn_core::UserKeymapStore::at(&store));
        ws.set_keymap_variant(quickthorn_core::KeymapVariant::Terminal);
    });
    picker(&mut app);
    assert_eq!(
        app.favorites
            .as_ref()
            .unwrap()
            .bindings()
            .unwrap()
            .copy_here
            .as_deref(),
        Some("Ctrl+K, Ctrl+C")
    );
    assert!(screen(&mut app).contains("Ctrl+K, Ctrl+C Copy here"));
    key(&mut app, KeyCode::F(5));
    assert!(app.transfer_dialog.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    key(&mut app, KeyCode::Char('x'));
    assert_eq!(
        app.favorites.as_ref().unwrap().search_args().text,
        "Archive",
        "a scoped prefix must not leak its continuation into search"
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(app.transfer_dialog.is_none());
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!app.should_quit);
    assert!(
        app.transfer_dialog.is_some(),
        "safe shared two-stroke binding executes"
    );
    assert_eq!(
        app.favorites.as_ref().unwrap().search_args().text,
        "Archive"
    );
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Esc);
    assert!(app.pending_chords.is_empty());
}
#[test]
fn group8_picker_records_current_chosen_set_only_when_action_is_taken() {
    let (mut app, tmp, out) = fixture();
    picker(&mut app);
    app.shell
        .with_workspace_mut(|ws, _| ws.clear_selection().unwrap());
    let before_context = app.query_folder_context().unwrap();
    let before_generation = app.shell.with_workspace(|ws, reg, km| {
        query_list_window(
            ws,
            reg,
            km,
            before_context.source.tab,
            &WindowRequest { offset: 0, len: 0 },
        )
        .unwrap()
        .generation
    });
    // New row and listing generation before activation must be observed.
    std::fs::write(tmp.path().join("src/later"), b"later selection").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let landed = app.shell.with_workspace(|ws, reg, km| {
            let tab = ws.column(PaneSide::Left).active().id();
            query_list_window(ws, reg, km, tab, &WindowRequest { offset: 0, len: 20 })
                .unwrap()
                .rows
                .iter()
                .any(|r| r.name == "later")
        });
        if landed {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watch update must land before action"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        app.query_folder_context().unwrap(),
        before_context,
        "watch preserves pane/tab/route context"
    );
    let after_generation = app.shell.with_workspace(|ws, reg, km| {
        query_list_window(
            ws,
            reg,
            km,
            before_context.source.tab,
            &WindowRequest { offset: 0, len: 0 },
        )
        .unwrap()
        .generation
    });
    assert_ne!(
        before_generation, after_generation,
        "real watch changed the listing generation"
    );
    eprintln!(
        "GROUP8_WATCH generation {before_generation} -> {after_generation}, same pane/tab/route"
    );
    app.shell
        .with_workspace_mut(|ws, _| ws.select_all().unwrap());
    key(&mut app, KeyCode::F(5));
    assert!(
        app.transfer_dialog.is_some(),
        "use current full source identity at activation: {:?}",
        app.last_error
    );
    assert_eq!(
        app.transfer_dialog.as_ref().unwrap().draft.count,
        std::fs::read_dir(tmp.path().join("src")).unwrap().count() as u64
    );
    // Marks after activation must not replace the recorded set.
    app.shell
        .with_workspace_mut(|ws, _| ws.clear_selection().unwrap());
    settle(&mut app);
    key(&mut app, KeyCode::Enter);
    settle(&mut app);
    assert_eq!(jobs(&app), 1);
    // Both copies are published by the queue; under load the recorded
    // transfer can land after the later one, so wait for both.
    let deadline = Instant::now() + Duration::from_secs(30);
    // Readable, not just present: the copy may still hold the new file open.
    while !["later", "chosen"]
        .iter()
        .all(|name| std::fs::read(out.join(name)).is_ok())
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        std::fs::read(out.join("later")).unwrap(),
        b"later selection"
    );
    assert_eq!(
        std::fs::read(out.join("chosen")).unwrap(),
        b"recorded payload"
    );
}
#[test]
fn group8_field_favorites_fill_only_and_literal_enter_and_escape_list_first() {
    let (mut app, _tmp, out) = fixture();
    picker(&mut app);
    key(&mut app, KeyCode::F(5));
    settle(&mut app);
    assert!(
        !screen(&mut app).contains("Favorites suggestions"),
        "prefill is not a suggestion query"
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    type_text(&mut app, "archive");
    settle(&mut app);
    assert!(
        screen(&mut app).contains("Favorites suggestions"),
        "plain text uses core destination search"
    );
    key(&mut app, KeyCode::Enter);
    settle(&mut app);
    assert_eq!(jobs(&app), 0);
    assert!(
        screen(&mut app).contains("Enter a full path"),
        "unhighlighted Enter keeps literal invalid archive"
    );
    key(&mut app, KeyCode::Esc);
    assert!(
        app.transfer_dialog.is_some(),
        "first Escape closes the list"
    );
    assert!(!screen(&mut app).contains("Favorites suggestions"));
    type_text(&mut app, " ");
    key(&mut app, KeyCode::Backspace);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    settle(&mut app);
    assert_eq!(jobs(&app), 0, "choosing a favorite only fills");
    assert!(screen(&mut app).contains("Directory: items keep"));
    assert!(screen(&mut app).contains(&out.file_name().unwrap().to_string_lossy().to_string()));
    key(&mut app, KeyCode::Enter);
    settle(&mut app);
    assert_eq!(jobs(&app), 1);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !out.join("chosen").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        std::fs::read(out.join("chosen")).unwrap(),
        b"recorded payload"
    );
}
#[test]
fn group8_field_ordinary_f5_retains_literal_rename_and_explicit_paths_have_no_suggestions() {
    let (mut app, tmp, _out) = fixture();
    app.route_resolved_command("file.copy".into(), serde_json::Value::Null);
    settle(&mut app);
    assert!(!screen(&mut app).contains("Favorites suggestions"));
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    type_text(&mut app, "report-v2.docx");
    settle(&mut app);
    assert!(!screen(&mut app).contains("Favorites suggestions"));
    key(&mut app, KeyCode::Enter);
    settle(&mut app);
    assert_eq!(jobs(&app), 0);
    assert!(screen(&mut app).contains("report-v2.docx"));
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    let target = tmp.path().join("report-v2.docx");
    type_text(
        &mut app,
        &quickthorn_vfs::VPath::from_os_path(&target)
            .unwrap()
            .to_string(),
    );
    settle(&mut app);
    assert!(!screen(&mut app).contains("Favorites suggestions"));
    key(&mut app, KeyCode::Enter);
    settle(&mut app);
    assert_eq!(jobs(&app), 1);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !target.exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(std::fs::read(&target).unwrap(), b"recorded payload");
}
#[test]
fn group8_picker_inactive_right_move_records_right_and_restores_focus() {
    let (mut app, tmp, out) = fixture();
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_active_side(PaneSide::Right);
        ws.select_all().unwrap();
    });
    picker(&mut app);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_active_side(PaneSide::Left);
        ws.clear_selection().unwrap();
    });
    key(&mut app, KeyCode::F(6));
    settle(&mut app);
    assert_eq!(
        app.transfer_dialog.as_ref().unwrap().draft.origin,
        quickthorn_api::TransferSourceOrigin::Pane {
            pane: PaneSide::Right
        }
    );
    assert!(screen(&mut app).contains("Right pane"));
    assert_eq!(jobs(&app), 0);
    key(&mut app, KeyCode::Enter);
    settle(&mut app);
    assert_eq!(jobs(&app), 1);
    assert_eq!(
        app.workspace_snapshot().unwrap().active_side,
        PaneSide::Right,
        "confirmation restores invoking pane focus"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while tmp.path().join("src/chosen").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        std::fs::read(out.join("chosen")).unwrap(),
        b"recorded payload"
    );
}
#[test]
fn group8_picker_explicit_refresh_refuses_changed_context() {
    let (mut app, _tmp, out) = fixture();
    picker(&mut app);
    let captured = app.favorites.as_ref().unwrap().context().clone();
    let selected = app
        .favorites
        .as_ref()
        .unwrap()
        .selected_id()
        .unwrap()
        .to_string();
    let destination = app.favorites.as_ref().unwrap().destination_args().unwrap();
    app.execute_command("nav.refresh", serde_json::Value::Null)
        .unwrap();
    let current = app.query_folder_context().unwrap();
    assert_eq!(current.source.pane, captured.source.pane);
    assert_eq!(current.source.tab, captured.source.tab);
    assert_ne!(
        current.source.route_generation,
        captured.source.route_generation
    );
    assert_eq!(current.other, captured.other);
    assert_eq!(app.favorites.as_ref().unwrap().context(), &captured);
    assert_eq!(
        app.favorites.as_ref().unwrap().selected_id(),
        Some(selected.as_str())
    );
    // The captured search context is checked in core before the TUI's
    // fallback source-location check, without delivering an event batch.
    let error = app
        .shell
        .with_workspace_mut(|ws, _| {
            ws.prepare_pick_query(&Query::ResolveTransferDestination { query: destination })
                .err()
        })
        .expect("core must refuse the captured source after explicit refresh");
    let error = ApiError::from(error);
    assert_eq!(error.kind, quickthorn_api::ApiErrorKind::FolderTargetStale);
    let outcome = app.handle_key(KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE));
    assert!(app.transfer_dialog.is_none());
    assert_eq!(jobs(&app), 0);
    assert!(!out.join("chosen").exists());
    assert_eq!(app.mode, UiMode::Favorites);
    assert_eq!(
        outcome,
        FeedOutcome::Failed {
            message: error.reason.clone()
        }
    );
    assert_eq!(app.last_error.as_deref(), Some(error.reason.as_str()));
}
#[test]
fn group8_field_disconnected_favorite_is_labeled_and_cannot_fill_or_connect() {
    let (mut app, _tmp, _out) = fixture();
    app.execute_command("connections.save", serde_json::json!({"nickname":"Offline","kind":"sftp","host":"never-contact.invalid","port":22,"username":"fixture","remote_root":"/","auto_reconnect":false})).unwrap();
    let connection = app.query_connections().unwrap().remove(0);
    app.execute_command("hotlist.add",serde_json::json!({"record":{"id":"","name":"Offline","target":{"kind":"saved_connection","connection_id":connection.id,"relative_path":""}}})).unwrap();
    app.route_resolved_command("file.copy".into(), serde_json::Value::Null);
    settle(&mut app);
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    type_text(&mut app, "Offline");
    settle(&mut app);
    assert!(screen(&mut app).contains("Not connected. Open this favorite first."));
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    settle(&mut app);
    let text = screen(&mut app);
    assert!(text.contains("Destination: Offline"));
    assert!(text.contains("Not connected. Open this favorite first."));
    assert_eq!(jobs(&app), 0);
    assert_eq!(
        app.shell
            .with_workspace(|ws, _, _| ws.connection_attempts().retained_count()),
        0
    );
}
#[test]
fn group8_picker_empty_pane_opens_nothing_and_reports_reason() {
    let (mut app, tmp, out) = fixture();
    app.shell
        .with_workspace_mut(|ws, _| ws.clear_selection().unwrap());
    std::fs::remove_file(tmp.path().join("src/chosen")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let empty = app.shell.with_workspace(|ws, reg, km| {
            let tab = ws.column(PaneSide::Left).active().id();
            query_list_window(ws, reg, km, tab, &WindowRequest { offset: 0, len: 0 })
                .unwrap()
                .total
                == 0
        });
        if empty {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    picker(&mut app);
    key(&mut app, KeyCode::F(5));
    assert!(app.transfer_dialog.is_none());
    assert_eq!(jobs(&app), 0);
    assert!(!out.join("chosen").exists());
    assert!(
        screen(&mut app).contains("nothing"),
        "reason must be visible: {:?}",
        app.last_error
    );
}
#[test]
fn group8_field_narrow_suggestions_keep_the_highlighted_row_visible() {
    let (mut app, tmp, _out) = fixture();
    for index in 0..5 {
        let folder = tmp.path().join(format!("target-{index}"));
        std::fs::create_dir(&folder).unwrap();
        let path =
            quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(&folder).unwrap()).unwrap();
        let args =
            quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
                record: Some(quickthorn_api::FavoriteRecord::folder(
                    "",
                    format!("Archive-{index}-{}", "x".repeat(80)),
                    quickthorn_core::favorite_local_target(&path),
                )),
                ..Default::default()
            }));
        app.execute_command("hotlist.add", serde_json::to_value(args).unwrap())
            .unwrap();
    }
    app.route_resolved_command("file.copy".into(), serde_json::Value::Null);
    settle(&mut app);
    app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    type_text(&mut app, "Archive");
    let rows = app
        .query_folder_search(quickthorn_api::FolderSearchArgs {
            text: "Archive".into(),
            mode: quickthorn_api::FolderSearchMode::Destination,
            source: quickthorn_api::FolderSearchSource::Favorites,
            len: 20,
            ..Default::default()
        })
        .unwrap()
        .rows
        .len();
    assert!(rows > 5, "fixture must scroll the five visible suggestions");
    for _ in 0..rows {
        key(&mut app, KeyCode::Down);
    }
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(48, 30)).unwrap();
    let frame = terminal.draw(|f| app.draw(f)).unwrap();
    let text = frame
        .buffer
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(
        text.contains("> Archive-"),
        "the selected long-label row must be visible above the footer: {text}"
    );
    assert!(text.contains("Enter Copy"));
    assert_eq!(jobs(&app), 0);
}
