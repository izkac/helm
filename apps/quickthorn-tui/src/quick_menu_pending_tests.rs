//! GROUP7 R13: ordinary opens and dynamic previews have distinct Core owners.
use super::*;
use quickthorn_api::{DynamicResolutionStatus, FolderWorkStatus};

struct Gate(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);
impl Gate {
    fn release(&self) {
        let (lock, ready) = &*self.0;
        *lock.lock().unwrap() = true;
        ready.notify_all();
    }
}
impl Drop for Gate {
    fn drop(&mut self) {
        self.release();
    }
}

fn held_provider(app: &mut App, folder: &Path) -> (Gate, Arc<CallCounter>) {
    let path = VPath::from_os_path(&std::fs::canonicalize(folder).unwrap()).unwrap();
    let (inner, base) = app
        .shell
        .with_workspace(|ws, _, _| ws.mounted_provider().resolve(&path).unwrap());
    let gate = Gate(Arc::new((
        std::sync::Mutex::new(false),
        std::sync::Condvar::new(),
    )));
    let counter = Arc::new(CallCounter {
        inner,
        base,
        lists: AtomicUsize::new(0),
        metadata: AtomicUsize::new(0),
        gate: Some(gate.0.clone()),
    });
    app.shell
        .with_workspace_mut(|ws, _| ws.mounted_provider().mount(path, counter.clone()));
    (gate, counter)
}

fn begin_held(
    app: &mut App,
    path: &Path,
    intent: &str,
) -> Result<quickthorn_api::FolderOpenResult, quickthorn_api::ApiError> {
    let args = serde_json::from_value(serde_json::json!({
        "destination":{"path":path.to_string_lossy()}, "context":app.query_folder_context().unwrap(),
        "intent":intent,
    })).unwrap();
    app.shell.with_workspace_mut(|ws, _| {
        ws.begin_folder_open(args)
            .map_err(quickthorn_api::ApiError::from)
    })
}

fn pump(app: &mut App, predicate: impl Fn(&mut App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        app.handle_events([]);
        render(app, 120, 30);
        if predicate(app) {
            return;
        }
        assert!(Instant::now() < deadline, "{}", render(app, 120, 30));
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn preview_ready(app: &mut App) -> bool {
    app.quick_menu
        .as_ref()
        .and_then(|menu| menu.detail.as_ref())
        .is_some_and(|detail| detail.status == DynamicResolutionStatus::Complete)
}

fn exercise_handoff(action: &str) {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("literal-A");
    let b = root.path().join("2026");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    std::fs::write(a.join("A-only.txt"), b"A").unwrap();
    std::fs::write(b.join("B-only.txt"), b"B").unwrap();
    let c = root.path().join("held-C");
    if action == "capacity" {
        for index in 0..8 {
            std::fs::create_dir_all(c.join(index.to_string())).unwrap();
        }
    }
    let mut app = open_at(root.path());
    add_favorite(&mut app, "A literal", &a, Some(1));
    let calendar = Arc::new(quickthorn_testkit::FakeLocalCalendar::new(
        quickthorn_core::LocalDate::new(2026, 11, 7),
    ));
    app.shell
        .with_workspace_mut(|ws, _| ws.set_local_calendar(calendar.clone()));
    let template = format!(
        "{}/{{yyyy}}",
        root.path().to_string_lossy().replace('\\', "/")
    );
    app.execute_command(
        "hotlist.add",
        serde_json::json!({"record":{
            "id":"", "name":"B date", "target":{"kind":"template","template":template},
            "quick_key":2,
        }}),
    )
    .unwrap();
    let (gate, counter) = held_provider(&mut app, &a);
    let before = app.workspace_snapshot().unwrap();
    let context = app.query_folder_context().unwrap();
    let menu_before = core_quick_menu(&app);
    let store = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().unwrap().path().to_path_buf());
    let bytes = std::fs::read(&store).unwrap();
    let queues = [
        quickthorn_api::QueueView::Active,
        quickthorn_api::QueueView::History,
    ]
    .map(|view| app.query_queue_window(view, 0, 128).unwrap());
    open_quick_menu(&mut app);
    assert_eq!(
        app.handle_key(press(KeyCode::Char('1'), KeyModifiers::NONE)),
        FeedOutcome::Pending
    );
    let intent = app
        .folder_open
        .as_ref()
        .expect("ordinary menu open owner")
        .intent
        .clone();
    wait_until(|| counter.metadata.load(Ordering::SeqCst) == 1);
    assert_eq!(
        app.shell
            .with_workspace_mut(|ws, _| ws.folder_open_result(&intent).unwrap().status),
        FolderWorkStatus::Pending
    );
    assert_eq!(
        calendar.calls(),
        0,
        "the held owner is literal metadata, not a calendar fake"
    );

    match action {
        "selection" | "capacity" => {
            app.handle_key(press(KeyCode::Down, KeyModifiers::NONE));
        }
        "show" => {
            app.handle_key(press(KeyCode::F(9), KeyModifiers::NONE));
        }
        "escape" => {
            app.handle_key(press(KeyCode::Esc, KeyModifiers::NONE));
        }
        "geometry" => app.handle_resize(20, 7),
        "reopen" => open_quick_menu(&mut app),
        "quick-key" => {
            app.handle_key(press(KeyCode::Char('2'), KeyModifiers::NONE));
        }
        _ => unreachable!(),
    }
    assert!(
        app.folder_open.is_none(),
        "R13: retire only the superseded ordinary menu owner before releasing metadata ({action})"
    );
    assert_eq!(
        app.shell
            .with_workspace_mut(|ws, _| ws.folder_open_result(&intent).unwrap().status),
        FolderWorkStatus::Cancelled,
        "R13: cancellation must reach the exact Core intent before provider release"
    );
    if action == "quick-key" {
        pump(&mut app, |app| {
            app.dynamic_work.is_none() && right_or_left_has(app, PaneSide::Left, "B-only.txt")
        });
    } else {
        if matches!(action, "selection" | "capacity") {
            pump(&mut app, preview_ready);
            assert!(render(&mut app, 120, 30).contains("2026"));
        }
        assert_eq!(app.workspace_snapshot().unwrap(), before);
        assert_eq!(app.query_folder_context().unwrap(), context);
        assert_eq!(
            core_quick_menu(&app),
            menu_before,
            "no recents or menu publication"
        );
    }

    // Eight means eight actual pending providers. Cancellation must not free A's
    // permit while its metadata call is still inside the provider.
    let mut other_gate = None;
    if action == "capacity" {
        let (held, c_counter) = held_provider(&mut app, &c);
        for index in 0..7 {
            let result = begin_held(
                &mut app,
                &c.join(index.to_string()),
                &format!("r13-c-{index}"),
            )
            .unwrap();
            assert_eq!(result.status, FolderWorkStatus::Pending);
            assert_eq!(
                result.intent,
                format!("r13-c-{index}"),
                "distinct requests must not coalesce"
            );
        }
        wait_until(|| c_counter.metadata.load(Ordering::SeqCst) == 7);
        assert_eq!(
            begin_held(&mut app, &c.join("7"), "r13-busy-before-A-return")
                .unwrap_err()
                .kind,
            quickthorn_api::ApiErrorKind::FavoriteBusy
        );
        gate.release();
        pump(&mut app, |app| {
            counter.lists.load(Ordering::SeqCst) == 0 &&
            app.shell.with_workspace_mut(|ws, _| {
                let args = serde_json::from_value(serde_json::json!({
                    "destination":{"path":c.join("7").to_string_lossy()}, "context":context, "intent":"r13-eighth-recovered",
                })).unwrap();
                ws.begin_folder_open(args).is_ok_and(|result| result.status == FolderWorkStatus::Pending)
            })
        });
        wait_until(|| c_counter.metadata.load(Ordering::SeqCst) == 8);
        // Change arguments so this is a ninth admission, not a duplicate that
        // Core correctly coalesces with an already-pending open.
        let ninth_args = serde_json::from_value(serde_json::json!({
            "destination":{"path":c.join("7").to_string_lossy()}, "context":context,
            "intent":"r13-ninth-still-busy", "mode":"other",
        }))
        .unwrap();
        let ninth = app.shell.with_workspace_mut(|ws, _| {
            ws.begin_folder_open(ninth_args)
                .map_err(quickthorn_api::ApiError::from)
        });
        assert_eq!(
            ninth.unwrap_err().kind,
            quickthorn_api::ApiErrorKind::FavoriteBusy
        );
        app.shell.with_workspace_mut(|ws, _| {
            for index in 0..7 {
                ws.cancel_folder_work(&format!("r13-c-{index}")).unwrap();
            }
            ws.cancel_folder_work("r13-eighth-recovered").unwrap();
        });
        other_gate = Some(held);
    }
    let landed = app.workspace_snapshot().unwrap();
    let detail = app.quick_menu.as_ref().and_then(|menu| menu.detail.clone());
    gate.release();
    if let Some(held) = &other_gate {
        held.release();
    }
    // Poll the actual Core receiver after A returns; no App owner remains to hide
    // the stale navigation. A can never even begin its listing.
    pump(&mut app, |app| {
        app.shell.with_workspace_mut(|ws, _| ws.poll_folder_work());
        Arc::strong_count(&counter) == 2
    });
    assert_eq!(counter.lists.load(Ordering::SeqCst), 0);
    assert_eq!(app.workspace_snapshot().unwrap(), landed);
    assert_eq!(
        app.quick_menu.as_ref().and_then(|menu| menu.detail.clone()),
        detail
    );
    assert_eq!(
        app.shell
            .with_workspace_mut(|ws, _| ws.folder_open_result(&intent).unwrap().status),
        FolderWorkStatus::Cancelled
    );
    assert_eq!(std::fs::read(&store).unwrap(), bytes);
    assert_eq!(
        [
            quickthorn_api::QueueView::Active,
            quickthorn_api::QueueView::History
        ]
        .map(|view| app.query_queue_window(view, 0, 128).unwrap()),
        queues
    );
    assert!(!right_or_left_has(&app, PaneSide::Left, "A-only.txt"));
    if matches!(action, "selection" | "capacity") {
        app.handle_key(press(KeyCode::Enter, KeyModifiers::NONE));
        // The menu closes before the folder has finished loading.
        pump(&mut app, |app| {
            matches!(app.mode, crate::UiMode::Normal)
                && right_or_left_has(app, PaneSide::Left, "B-only.txt")
        });
        assert!(!right_or_left_has(&app, PaneSide::Left, "A-only.txt"));
    }
}

#[test]
fn group7_r13_selection_cancels_literal_metadata_before_date_preview() {
    exercise_handoff("selection");
}
#[test]
fn group7_r13_show_target_cancels_pending_literal_open() {
    exercise_handoff("show");
}
#[test]
fn group7_r13_escape_cancels_pending_literal_open() {
    exercise_handoff("escape");
}
#[test]
fn group7_r13_geometry_close_cancels_pending_literal_open() {
    exercise_handoff("geometry");
}
#[test]
fn group7_r13_reopen_cancels_previous_menu_generation() {
    exercise_handoff("reopen");
}
#[test]
fn group7_r13_quick_key_supersedes_pending_literal_open() {
    exercise_handoff("quick-key");
}
#[test]
fn group7_r13_cancelled_metadata_retains_eighth_physical_permit() {
    exercise_handoff("capacity");
}

#[test]
fn group7_r13_menu_preview_and_close_preserve_unrelated_open_owner() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("unrelated-A");
    std::fs::create_dir(&a).unwrap();
    std::fs::write(a.join("unrelated-only.txt"), b"unrelated").unwrap();
    let mut app = open_at(root.path());
    add_favorite(&mut app, "Unrelated", &a, None);
    let id = app.query_hotlist("").unwrap().entries[0].id.clone();
    let (gate, counter) = held_provider(&mut app, &a);
    assert_eq!(
        app.route_resolved_command("hotlist.go".into(), serde_json::json!({"id":id})),
        FeedOutcome::Pending
    );
    let intent = app.folder_open.as_ref().unwrap().intent.clone();
    wait_until(|| counter.metadata.load(Ordering::SeqCst) == 1);
    open_quick_menu(&mut app);
    app.handle_key(press(KeyCode::F(9), KeyModifiers::NONE));
    app.handle_key(press(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.folder_open.as_ref().unwrap().intent, intent);
    assert_eq!(
        app.shell
            .with_workspace_mut(|ws, _| ws.folder_open_result(&intent).unwrap().status),
        FolderWorkStatus::Pending
    );
    gate.release();
    settle_open(&mut app);
    assert!(right_or_left_has(
        &app,
        PaneSide::Left,
        "unrelated-only.txt"
    ));
}
