use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{JobState, PaneRoute, PaneSide};
use quickthorn_ops::Engine;
use quickthorn_platform::opener::FakeOpener;
use quickthorn_platform::trash::{FakeSeedItem, FakeTrash, TrashSourceState, TrashSourceStatus};
use ratatui::{backend::TestBackend, Terminal};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
    frame
        .buffer
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

pub(super) fn attach_fake_trash(app: &App, trash: Arc<FakeTrash>) -> Arc<Engine> {
    app.shell.with_workspace_mut(|ws, _| {
        let sink = ws.job_event_sink();
        let trash_trait: Arc<dyn quickthorn_platform::trash::Trash> = trash.clone();
        let engine =
            Arc::new(Engine::new(ws.vfs_provider(), sink).with_trash(Arc::clone(&trash_trait)));
        ws.attach_engine(Arc::clone(&engine));
        ws.set_trash(trash_trait);
        engine
    })
}

fn wait_trash_ready(app: &App, side: PaneSide) {
    let tab_id = app
        .shell
        .with_workspace(|ws, _, _| quickthorn_api::TabId::new(ws.column(side).active().id().get()));
    let ready = app.shell.with_workspace(|ws, _, _| {
        ws.wait_trash_ready(tab_id, Duration::from_secs(5))
            .expect("wait_trash_ready")
    });
    assert!(ready, "trash enumeration should settle");
}

fn query_jobs(app: &App) -> Vec<JobInfo> {
    app.shell.with_workspace(|ws, reg, km| {
        match handle_query(Some(ws), reg, km, Query::Jobs).expect("query jobs") {
            QueryResult::Jobs(jobs) => jobs,
            other => panic!("expected Jobs, got {other:?}"),
        }
    })
}

fn wait_all_jobs_settled(_engine: &Engine, app: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let jobs = query_jobs(app);
        if !jobs.is_empty()
            && jobs.iter().all(|j| {
                matches!(
                    j.state,
                    JobState::Completed
                        | JobState::Failed
                        | JobState::Cancelled
                        | JobState::AwaitingDecision
                )
            })
        {
            return;
        }
        assert!(Instant::now() < deadline, "jobs did not settle in time");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn open_trash_app(
    root: &Path,
    trash: Arc<FakeTrash>,
) -> (crate::test_support::IsolatedApp, Arc<Engine>) {
    let app = crate::test_support::open_isolated_app(root);
    let engine = attach_fake_trash(&app, trash);
    (app, engine)
}

#[test]
fn open_trash_from_locations_and_palette_renders_columns_and_source_status() {
    let root = tempfile::tempdir().expect("root");
    let orig = root.path().join("docs").join("report.txt");
    let trash = Arc::new(FakeTrash::new());
    trash.seed_item(
        FakeSeedItem::virtual_file("report.txt", b"hello-trash".to_vec())
            .with_original_path(&orig)
            .with_deleted_at(1_700_000_000),
    );
    trash.set_source_status(TrashSourceStatus {
        id: "fake-home".into(),
        label: "Home Trash".into(),
        state: TrashSourceState::Partial,
        detail: Some("network skipped".into()),
        orphan_info_count: 2,
        malformed_count: 1,
    });
    let (mut app, _engine) = open_trash_app(root.path(), Arc::clone(&trash));

    // Open Locations via Alt+F1 and verify Alt+T Trash hint appears.
    app.handle_key(KeyEvent::new(KeyCode::F(1), KeyModifiers::ALT));
    let loc_screen = render(&mut app, 110, 28);
    assert!(
        loc_screen.contains("Alt+T Trash"),
        "Locations should advertise Alt+T Trash: {loc_screen}"
    );
    let outcome = app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::ALT));
    assert_eq!(
        outcome,
        FeedOutcome::Executed {
            id: "trash.open".into()
        }
    );
    wait_trash_ready(&app, PaneSide::Left);

    let narrow = render(&mut app, 80, 24);
    assert!(
        narrow.contains("Name")
            && narrow.contains("Origin")
            && narrow.contains("Deleted")
            && narrow.contains("Size"),
        "80x24 dual-pane terminal must still render all 4 columns: {narrow}"
    );
    assert!(
        narrow.contains("F8 Purge"),
        "80x24 Trash screen must show F8 Purge: {narrow}"
    );
    assert!(
        narrow.matches("F8 Purge").count() >= 2,
        "80x24 must show F8 Purge in both pane footer and bottom shortcut bar: {narrow}"
    );
    assert!(
        narrow.contains("11B"),
        "80x24 dual-pane row must still show Size value: {narrow}"
    );

    let screen = render(&mut app, 160, 28);
    assert!(
        screen.contains("Trash"),
        "header should mention Trash: {screen}"
    );
    assert!(screen.contains("Name"), "Name column missing: {screen}");
    assert!(
        screen.contains("Original location"),
        "Original location column missing: {screen}"
    );
    assert!(
        screen.contains("Deleted"),
        "Deleted column missing: {screen}"
    );
    assert!(screen.contains("Size"), "Size column missing: {screen}");
    assert!(
        screen.matches("F8 Purge").count() >= 2,
        "160x28 must show F8 Purge in both pane footer and bottom shortcut bar: {screen}"
    );
    assert!(
        screen.contains("report.txt"),
        "seeded item name missing: {screen}"
    );
    assert!(
        screen.contains("Home Trash: Partial"),
        "source status missing: {screen}"
    );
    assert!(
        screen.contains("orphans: 2") && screen.contains("malformed: 1"),
        "orphan/malformed counts missing: {screen}"
    );
    assert!(
        !screen.contains("Delete Trash"),
        "Trash shortcut bar must not advertise Delete Trash: {screen}"
    );

    // Switch to right pane and open Trash via Command Palette.
    app.handle_key(KeyEvent::from(KeyCode::Tab));
    app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    render(&mut app, 120, 28);
    for ch in "Open Trash".chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(ch)));
    }
    let palette_outcome = app.handle_key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(
        palette_outcome,
        FeedOutcome::Executed {
            id: "trash.open".into()
        }
    );
    let right_is_trash = app.shell.with_workspace(|ws, _, _| {
        matches!(
            ws.column(PaneSide::Right).active().route(),
            PaneRoute::Trash { .. }
        )
    });
    assert!(right_is_trash, "Palette should open Trash in active pane");
}

#[test]
fn trash_filter_sort_select_restore_and_restore_to_opposite_pane() {
    let root = tempfile::tempdir().expect("root");
    let orig_dir = root.path().join("orig");
    let dest_dir = root.path().join("dest");
    std::fs::create_dir_all(&orig_dir).expect("orig_dir");
    std::fs::create_dir_all(&dest_dir).expect("dest_dir");
    let orig_a = orig_dir.join("alpha.txt");
    let orig_b = orig_dir.join("beta.txt");

    let trash = Arc::new(FakeTrash::new());
    trash.seed_item(
        FakeSeedItem::virtual_file("alpha.txt", b"alpha-bytes".to_vec())
            .with_original_path(&orig_a)
            .with_deleted_at(1_700_000_200),
    );
    trash.seed_item(
        FakeSeedItem::virtual_file("beta.txt", b"beta-bytes".to_vec())
            .with_original_path(&orig_b)
            .with_deleted_at(1_700_000_100),
    );
    let (mut app, engine) = open_trash_app(root.path(), Arc::clone(&trash));

    // Point right pane at dest_dir before opening Trash on left pane.
    app.shell
        .with_workspace_mut(|ws, _| {
            let vpath = quickthorn_vfs::VPath::from_os_path(&dest_dir).expect("dest vpath");
            ws.navigate(PaneSide::Right, vpath)
        })
        .expect("nav right");
    app.dispatch_execute("trash.open", serde_json::json!({ "pane": "left" }))
        .expect("open trash");
    wait_trash_ready(&app, PaneSide::Left);
    render(&mut app, 120, 28);

    // Filter with '/' to narrow to beta.txt.
    app.handle_key(KeyEvent::from(KeyCode::Char('/')));
    for ch in "beta".chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(ch)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let filtered = render(&mut app, 120, 28);
    assert!(
        filtered.contains("beta.txt"),
        "filtered should show beta.txt: {filtered}"
    );
    assert!(
        !filtered.contains("alpha.txt"),
        "filtered should hide alpha.txt: {filtered}"
    );
    assert!(
        filtered.contains("1/2 (0 sel)") || filtered.contains("1/2 |"),
        "filtered count missing: {filtered}"
    );

    // Clear filter with Esc, cycle sort with 's' and 'S'.
    app.handle_key(KeyEvent::from(KeyCode::Esc));
    let cleared = render(&mut app, 120, 28);
    assert!(cleared.contains("alpha.txt") && cleared.contains("beta.txt"));
    app.handle_key(KeyEvent::from(KeyCode::Char('s')));
    let sorted = render(&mut app, 120, 28);
    assert!(
        sorted.contains("Name v"),
        "sort field should cycle to Name: {sorted}"
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('S'), KeyModifiers::SHIFT));
    let asc = render(&mut app, 120, 28);
    assert!(asc.contains("Name ^"), "sort direction should flip: {asc}");

    // Restore alpha.txt (first row in Name ^) to original path with 'r'.
    app.handle_key(KeyEvent::from(KeyCode::Home));
    render(&mut app, 120, 28);
    let restore_outcome = app.handle_key(KeyEvent::from(KeyCode::Char('r')));
    assert_eq!(
        restore_outcome,
        FeedOutcome::Executed {
            id: "trash.restore".into()
        }
    );
    wait_all_jobs_settled(&engine, &mut app);
    assert_eq!(
        std::fs::read(&orig_a).expect("restored alpha"),
        b"alpha-bytes"
    );

    // Refresh Trash and restore beta.txt to opposite pane (dest_dir) via F6.
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    wait_trash_ready(&app, PaneSide::Left);
    render(&mut app, 120, 28);
    app.handle_key(KeyEvent::from(KeyCode::Home));
    app.handle_key(KeyEvent::from(KeyCode::Char(' ')));
    let f6_outcome = app.handle_key(KeyEvent::from(KeyCode::F(6)));
    assert_eq!(
        f6_outcome,
        FeedOutcome::Executed {
            id: "trash.restore_to".into()
        }
    );
    wait_all_jobs_settled(&engine, &mut app);
    assert_eq!(
        std::fs::read(dest_dir.join("beta.txt")).expect("restored beta to dest"),
        b"beta-bytes"
    );
}

#[test]
fn f8_refuses_already_in_trash_and_shift_delete_and_empty_confirm_then_purge() {
    let root = tempfile::tempdir().expect("root");
    let orig1 = root.path().join("one.txt");
    let orig2 = root.path().join("two.txt");
    let trash = Arc::new(FakeTrash::new());
    trash.seed_item(
        FakeSeedItem::virtual_file("one.txt", b"1".to_vec())
            .with_original_path(&orig1)
            .with_deleted_at(1_700_000_200),
    );
    trash.seed_item(
        FakeSeedItem::virtual_file("two.txt", b"2".to_vec())
            .with_original_path(&orig2)
            .with_deleted_at(1_700_000_100),
    );
    let (mut app, engine) = open_trash_app(root.path(), Arc::clone(&trash));
    app.dispatch_execute("trash.open", serde_json::json!({ "pane": "left" }))
        .expect("open trash");
    wait_trash_ready(&app, PaneSide::Left);
    render(&mut app, 120, 28);

    // F8 parks behind ConfirmDelete for trash.purge (same as Shift+Delete); 'n' cancels.
    let f8 = app.handle_key(KeyEvent::from(KeyCode::F(8)));
    assert_eq!(
        f8,
        FeedOutcome::NeedsConfirmation {
            id: "trash.purge".into()
        }
    );
    let f8_dialog = render(&mut app, 120, 28);
    assert!(
        f8_dialog.contains("Delete permanently from Trash"),
        "F8 Trash purge title missing: {f8_dialog}"
    );
    assert_eq!(
        app.handle_key(KeyEvent::from(KeyCode::Char('n'))),
        FeedOutcome::ConfirmationCancelled {
            id: "trash.purge".into()
        }
    );
    assert_eq!(trash.purge_call_count(), 0);

    // Shift+Delete parks behind ConfirmDelete with Trash-specific text; 'n' cancels.
    let purge_prompt = app.handle_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::SHIFT));
    assert_eq!(
        purge_prompt,
        FeedOutcome::NeedsConfirmation {
            id: "trash.purge".into()
        }
    );
    let dialog_screen = render(&mut app, 120, 28);
    assert!(
        dialog_screen.contains("Delete permanently from Trash"),
        "Trash purge title missing: {dialog_screen}"
    );
    assert!(
        !dialog_screen.contains("Skips Trash"),
        "Trash purge must never say 'Skips Trash': {dialog_screen}"
    );
    let cancelled = app.handle_key(KeyEvent::from(KeyCode::Char('n')));
    assert_eq!(
        cancelled,
        FeedOutcome::ConfirmationCancelled {
            id: "trash.purge".into()
        }
    );
    assert_eq!(trash.purge_call_count(), 0);

    // Shift+Delete + 'y' permanently deletes one.txt.
    app.handle_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::SHIFT));
    let confirmed = app.handle_key(KeyEvent::from(KeyCode::Char('y')));
    assert_eq!(
        confirmed,
        FeedOutcome::Executed {
            id: "trash.purge".into()
        }
    );
    wait_all_jobs_settled(&engine, &mut app);
    assert_eq!(trash.purge_call_count(), 1);

    // Refresh, then 'e' opens Empty Trash confirmation (mentioning hidden items) and 'y' empties.
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    wait_trash_ready(&app, PaneSide::Left);
    render(&mut app, 120, 28);
    let empty_prompt = app.handle_key(KeyEvent::from(KeyCode::Char('e')));
    assert_eq!(
        empty_prompt,
        FeedOutcome::NeedsConfirmation {
            id: "trash.empty".into()
        }
    );
    let empty_screen = render(&mut app, 120, 28);
    assert!(
        empty_screen.contains("Empty Trash permanently"),
        "Empty Trash title missing: {empty_screen}"
    );
    let empty_ok = app.handle_key(KeyEvent::from(KeyCode::Char('y')));
    assert_eq!(
        empty_ok,
        FeedOutcome::Executed {
            id: "trash.empty".into()
        }
    );
    wait_all_jobs_settled(&engine, &mut app);
    assert_eq!(trash.purge_call_count(), 2);
}

#[test]
fn restore_collision_conflict_dialog_hides_overwrite_and_allows_rename() {
    let root = tempfile::tempdir().expect("root");
    let orig = root.path().join("collide.txt");
    std::fs::write(&orig, b"existing-keep-me").expect("write existing");

    let trash = Arc::new(FakeTrash::new());
    trash.seed_item(
        FakeSeedItem::virtual_file("collide.txt", b"from-trash".to_vec())
            .with_original_path(&orig)
            .with_deleted_at(1_700_000_200),
    );
    let (mut app, engine) = open_trash_app(root.path(), Arc::clone(&trash));
    app.dispatch_execute("trash.open", serde_json::json!({ "pane": "left" }))
        .expect("open trash");
    wait_trash_ready(&app, PaneSide::Left);
    render(&mut app, 120, 28);

    // Restore hits collision and parks in AwaitingDecision.
    assert_eq!(
        app.handle_key(KeyEvent::from(KeyCode::Char('r'))),
        FeedOutcome::Executed {
            id: "trash.restore".into()
        }
    );
    wait_all_jobs_settled(&engine, &mut app);
    let parked = query_jobs(&app)
        .into_iter()
        .find(|j| j.state == JobState::AwaitingDecision)
        .expect("parked restore job");
    assert!(app.open_collision(parked.clone()));

    let conflict_screen = render(&mut app, 120, 28);
    assert!(
        conflict_screen.contains("Overwrite unavailable"),
        "Conflict dialog must explain Overwrite is unavailable: {conflict_screen}"
    );
    assert!(
        !conflict_screen.contains("o/1 Overwrite"),
        "Conflict dialog must omit Overwrite choice button: {conflict_screen}"
    );
    assert!(
        conflict_screen.contains("r/3 Rename"),
        "Conflict dialog must offer Rename: {conflict_screen}"
    );

    // Pressing 'o' or '1' is ignored; pressing 'r' resolves via Rename.
    assert_eq!(
        app.handle_key(KeyEvent::from(KeyCode::Char('o'))),
        FeedOutcome::Ignored
    );
    assert_eq!(
        app.handle_key(KeyEvent::from(KeyCode::Char('1'))),
        FeedOutcome::Ignored
    );
    assert_eq!(
        app.handle_key(KeyEvent::from(KeyCode::Char('r'))),
        FeedOutcome::ConflictResolved { job: parked.id }
    );
    wait_all_jobs_settled(&engine, &mut app);
    assert_eq!(
        std::fs::read(&orig).expect("existing untouched"),
        b"existing-keep-me"
    );
    let entries: Vec<String> = std::fs::read_dir(root.path())
        .expect("read_dir")
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect();
    assert!(
        entries
            .iter()
            .any(|name| name != "collide.txt" && name.starts_with("collide")),
        "renamed restored file should sit beside collide.txt: {entries:?}"
    );
}

#[test]
fn unsupported_trash_renders_reason_and_open_in_finder_invokes_opener() {
    let root = tempfile::tempdir().expect("root");
    let trash = Arc::new(FakeTrash::unsupported(
        "macOS Trash cannot be browsed in Quickthorn; open Trash in Finder.",
    ));
    let opener = Arc::new(FakeOpener::new());
    let (mut app, _engine) = open_trash_app(root.path(), Arc::clone(&trash));
    app.shell.with_workspace_mut(|ws, _| {
        let opener_trait: Arc<dyn quickthorn_platform::opener::SystemOpener> = opener.clone();
        ws.set_system_opener(opener_trait);
    });

    app.dispatch_execute("trash.open", serde_json::json!({ "pane": "left" }))
        .expect("open trash");
    wait_trash_ready(&app, PaneSide::Left);
    let screen = render(&mut app, 120, 28);
    assert!(
        screen.contains("macOS Trash cannot be browsed in Quickthorn"),
        "unsupported reason missing: {screen}"
    );
    assert!(
        screen.contains("Open Trash in Finder"),
        "Finder handoff hint missing: {screen}"
    );

    let outcome = app.handle_key(KeyEvent::from(KeyCode::Char('o')));
    assert_eq!(
        outcome,
        FeedOutcome::Executed {
            id: "trash.open_os".into()
        }
    );
    assert_eq!(
        opener.opened().len() + opener.opened_urls().len(),
        1,
        "pressing 'o' must invoke SystemOpener once"
    );
}

#[test]
fn truncated_trash_shows_banner_and_refuses_empty() {
    let root = tempfile::tempdir().expect("root");
    let trash = Arc::new(FakeTrash::new());
    trash.seed_many((0..100_005u64).map(|i| {
        FakeSeedItem::virtual_file(format!("item-{i:06}.txt"), Vec::new())
            .with_deleted_at(1_700_000_000 + i as i64)
    }));
    let (mut app, _engine) = open_trash_app(root.path(), Arc::clone(&trash));
    app.dispatch_execute("trash.open", serde_json::json!({ "pane": "left" }))
        .expect("open trash");
    wait_trash_ready(&app, PaneSide::Left);

    let screen = render(&mut app, 120, 28);
    assert!(
        screen.contains("Truncated: 100000/100005 newest shown."),
        "truncation banner missing: {screen}"
    );
    assert!(
        screen.contains("Empty Trash is disabled."),
        "disabled Empty Trash note missing: {screen}"
    );
    match app.handle_key(KeyEvent::from(KeyCode::Char('e'))) {
        FeedOutcome::Failed { message } => assert!(
            message.contains("100,000")
                || message.contains("truncated")
                || message.contains("Empty"),
            "Empty Trash should fail when truncated: {message}"
        ),
        other => panic!("expected truncated Empty refusal, got {other:?}"),
    }
}

#[test]
fn palette_file_delete_permanent_freezes_capture_and_file_in_trash_dir_keeps_normal_title() {
    let root = tempfile::tempdir().expect("root");
    let trash_named_dir = root.path().join("Trash");
    std::fs::create_dir_all(&trash_named_dir).expect("Trash dir");
    let normal_file = trash_named_dir.join("notes.txt");
    std::fs::write(&normal_file, b"ordinary file").expect("write notes.txt");

    let trash = Arc::new(FakeTrash::new());
    trash.seed_item(
        FakeSeedItem::virtual_file("victim.txt", b"v1".to_vec())
            .with_original_path(root.path().join("victim.txt"))
            .with_deleted_at(1_700_000_200),
    );
    trash.seed_item(
        FakeSeedItem::virtual_file("bystander.txt", b"v2".to_vec())
            .with_original_path(root.path().join("bystander.txt"))
            .with_deleted_at(1_700_000_100),
    );
    let (mut app, _engine) = open_trash_app(root.path(), Arc::clone(&trash));

    // 1. On a File route inside a directory literally named "Trash",
    // file.delete_permanent MUST keep the normal "Permanently delete" title.
    app.shell
        .with_workspace_mut(|ws, _| {
            let vpath = quickthorn_vfs::VPath::from_os_path(&trash_named_dir).expect("vpath");
            ws.navigate(PaneSide::Left, vpath)
        })
        .expect("nav to Trash dir");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let ready = app.shell.with_workspace(|ws, _, _| {
            ws.column(PaneSide::Left)
                .active()
                .file()
                .ok()
                .is_some_and(|f| f.session().is_complete())
        });
        if ready {
            break;
        }
        assert!(Instant::now() < deadline, "listing did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
    render(&mut app, 120, 28);
    app.handle_key(KeyEvent::from(KeyCode::Down));
    let normal_confirm =
        app.route_resolved_command("file.delete_permanent".into(), serde_json::Value::Null);
    assert_eq!(
        normal_confirm,
        FeedOutcome::NeedsConfirmation {
            id: "file.delete_permanent".into()
        }
    );
    let normal_dialog = render(&mut app, 120, 28);
    assert!(
        normal_dialog.contains("Permanently delete"),
        "normal file inside a folder named Trash must use Permanently delete: {normal_dialog}"
    );
    assert!(
        !normal_dialog.contains("Delete permanently from Trash"),
        "normal file inside a folder named Trash must NOT use Trash purge title: {normal_dialog}"
    );
    app.handle_key(KeyEvent::from(KeyCode::Esc));

    // 2. On the Trash route, invoking file.delete_permanent (as Palette does)
    // must freeze the TrashCapture at prompt time so a background refresh before
    // pressing 'y' is refused as stale instead of silently purging new state.
    app.dispatch_execute("trash.open", serde_json::json!({ "pane": "left" }))
        .expect("open trash");
    wait_trash_ready(&app, PaneSide::Left);
    render(&mut app, 120, 28);

    let confirm =
        app.route_resolved_command("file.delete_permanent".into(), serde_json::Value::Null);
    assert_eq!(
        confirm,
        FeedOutcome::NeedsConfirmation {
            id: "trash.purge".into()
        }
    );
    // Simulate a background refresh changing the inventory generation while
    // the confirmation dialog is open.
    trash.seed_item(
        FakeSeedItem::virtual_file("newer.txt", b"v3".to_vec())
            .with_original_path(root.path().join("newer.txt"))
            .with_deleted_at(1_700_000_300),
    );
    app.shell
        .with_workspace_mut(|ws, reg| {
            let tab_id = quickthorn_api::TabId::new(ws.column(PaneSide::Left).active().id().get());
            handle_command(
                ws,
                reg,
                Command::RefreshTrash {
                    pane: PaneSide::Left,
                    tab: tab_id,
                },
            )
        })
        .expect("refresh trash");
    wait_trash_ready(&app, PaneSide::Left);

    match app.handle_key(KeyEvent::from(KeyCode::Char('y'))) {
        FeedOutcome::Failed { message } => assert!(
            message.to_lowercase().contains("stale") || message.to_lowercase().contains("changed"),
            "stale capture must fail on confirm: {message}"
        ),
        other => panic!("expected stale failure on changed inventory, got {other:?}"),
    }
    assert_eq!(
        trash.purge_call_count(),
        0,
        "stale confirm must never purge"
    );
}

#[test]
fn palette_trash_commands_and_ctrl_f_filter_work_on_trash_route() {
    let root = tempfile::tempdir().expect("root");
    let orig_dir = root.path().join("orig");
    let dest_dir = root.path().join("dest");
    std::fs::create_dir_all(&orig_dir).expect("orig");
    std::fs::create_dir_all(&dest_dir).expect("dest");

    let trash = Arc::new(FakeTrash::new());
    trash.seed_item(
        FakeSeedItem::virtual_file("doc1.txt", b"doc1".to_vec())
            .with_original_path(orig_dir.join("doc1.txt"))
            .with_deleted_at(1_700_000_200),
    );
    trash.seed_item(
        FakeSeedItem::virtual_file("doc2.txt", b"doc2".to_vec())
            .with_original_path(orig_dir.join("doc2.txt"))
            .with_deleted_at(1_700_000_100),
    );
    let (mut app, engine) = open_trash_app(root.path(), Arc::clone(&trash));
    app.shell
        .with_workspace_mut(|ws, _| {
            let vpath = quickthorn_vfs::VPath::from_os_path(&dest_dir).expect("vpath");
            ws.navigate(PaneSide::Right, vpath)
        })
        .expect("nav right");
    app.dispatch_execute("trash.open", serde_json::json!({ "pane": "left" }))
        .expect("open trash");
    wait_trash_ready(&app, PaneSide::Left);
    render(&mut app, 120, 28);

    // Ctrl+F (ui.quick_filter_open) opens Trash filter mode instead of file quick filter.
    app.route_resolved_command("ui.quick_filter_open".into(), serde_json::Value::Null);
    assert_eq!(*app.mode(), UiMode::Normal);
    for ch in "doc2".chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(ch)));
    }
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let filtered = render(&mut app, 120, 28);
    assert!(filtered.contains("doc2.txt") && !filtered.contains("doc1.txt"));
    app.handle_key(KeyEvent::from(KeyCode::Esc));
    render(&mut app, 120, 28);

    // Palette file.trash routes to trash.purge confirmation on Trash; 'n' cancels.
    assert_eq!(
        app.route_resolved_command("file.trash".into(), serde_json::Value::Null),
        FeedOutcome::NeedsConfirmation {
            id: "trash.purge".into()
        }
    );
    assert_eq!(
        app.handle_key(KeyEvent::from(KeyCode::Char('n'))),
        FeedOutcome::ConfirmationCancelled {
            id: "trash.purge".into()
        }
    );

    // Palette file.move restores doc1.txt to opposite pane (dest_dir) without TransferDialog.
    assert_eq!(
        app.route_resolved_command("file.move".into(), serde_json::Value::Null),
        FeedOutcome::Executed {
            id: "file.move".into()
        }
    );
    wait_all_jobs_settled(&engine, &mut app);
    assert_eq!(
        std::fs::read(dest_dir.join("doc1.txt")).expect("moved to dest"),
        b"doc1"
    );

    // Refresh, then palette trash.restore restores doc2.txt to its original path.
    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    wait_trash_ready(&app, PaneSide::Left);
    render(&mut app, 120, 28);
    assert_eq!(
        app.route_resolved_command("trash.restore".into(), serde_json::Value::Null),
        FeedOutcome::Executed {
            id: "trash.restore".into()
        }
    );
    wait_all_jobs_settled(&engine, &mut app);
    assert_eq!(
        std::fs::read(orig_dir.join("doc2.txt")).expect("restored to orig"),
        b"doc2"
    );
}
