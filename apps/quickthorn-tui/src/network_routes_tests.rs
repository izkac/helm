use super::*;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{backend::TestBackend, Terminal};
use std::sync::Arc;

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

fn settle(app: &App) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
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
            std::time::Instant::now() < deadline,
            "fixture listings must settle before strict snapshots"
        );
        std::thread::yield_now();
    }
}

#[test]
fn network_routes_minimum_inspection_preserves_full_address_and_escaped_mount_facts() {
    let root = tempfile::tempdir().expect("root");
    let mount = root.path().join("mount");
    std::fs::create_dir(&mount).expect("mount");
    let label = "台帳e\u{301}\u{1b}[31m\nsecond\tName";
    let mut app = crate::test_support::open_isolated_app(root.path());
    mounted_fixture(&app, &[(&mount, label, "Storage")]);
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    let expected = app
        .shell
        .with_workspace(|ws, _, _| {
            ws.network_catalogue(
                quickthorn_api::NetworkRouteView::SavedConnected,
                &quickthorn_api::CatalogueQuery::default(),
            )
        })
        .expect("catalogue");
    let quickthorn_api::CatalogueResult::Window(expected) = expected else {
        panic!("window")
    };
    let address = &expected.rows[0].address;
    app.handle_key(KeyEvent::from(KeyCode::Char('a')));
    let mut inspected = String::new();
    for _ in 0..80 {
        let mut terminal = Terminal::new(TestBackend::new(24, 6)).expect("terminal");
        let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
        assert!(
            frame
                .buffer
                .content()
                .iter()
                .all(|cell| !cell.symbol().chars().any(char::is_control)),
            "raw controls never reach cells"
        );
        for y in 1..4 {
            let mut line = String::new();
            let mut x = 0;
            while x < 24 {
                let symbol = frame.buffer[(x, y)].symbol();
                line.push_str(symbol);
                x += u16::try_from(presentation::width(symbol).max(1)).expect("width");
            }
            inspected.push_str(line.trim_end());
        }
        app.handle_key(KeyEvent::from(KeyCode::PageDown));
    }
    assert!(
        inspected.contains(address),
        "all exact address cells remain inspectable at minimum: {inspected}"
    );
    assert!(
        inspected.contains(&presentation::escape(label)),
        "complete escaped CJK/combining/control facts: {inspected}"
    );
}

fn mounted_fixture(app: &App, roots: &[(&std::path::Path, &str, &str)]) {
    use quickthorn_platform::drives::*;
    struct Probe(DriveSnapshot);
    impl DriveProbe for Probe {
        fn probe(&self) -> DriveSnapshot {
            self.0.clone()
        }
    }
    let entries = roots
        .iter()
        .map(|(root, label, share)| DriveEntry {
            root: root.to_path_buf(),
            label: (*label).into(),
            kind: VolumeKind::Network,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: SmbIdentity::new("fixture-nas", share),
        })
        .collect();
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_drive_cache(DriveCache::new(Box::new(Probe(DriveSnapshot {
            entries,
            errors: Vec::new(),
        }))));
        ws.set_smb_network(Arc::new(
            quickthorn_platform::smb_network::FakeSmbNetwork::new(),
        ));
        ws.list_locations(true);
    });
}

#[test]
fn network_routes_actual_mount_rows_cursor_and_open_preserve_sibling() {
    let root = tempfile::tempdir().expect("root");
    let storage = root.path().join("storage");
    let public = root.path().join("public");
    std::fs::create_dir(&storage).expect("storage");
    std::fs::create_dir(&public).expect("public");
    std::fs::write(storage.join("storage-only.txt"), b"storage").expect("marker");
    std::fs::write(public.join("public-only.txt"), b"public").expect("marker");
    let mut app = crate::test_support::open_isolated_app(root.path());
    mounted_fixture(
        &app,
        &[
            (&storage, "Storage mount", "Storage"),
            (&public, "Public mount", "Public"),
        ],
    );
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    let before = app.workspace_snapshot().expect("before");
    let text = render(&mut app, 120, 36);
    assert!(
        text.contains("Storage") && text.contains("Public"),
        "real mounts must render: {text}"
    );
    app.handle_key(KeyEvent::from(KeyCode::Down));
    let selected = app.workspace_snapshot().expect("cursor");
    let route = &selected
        .left
        .tabs
        .iter()
        .find(|tab| tab.tab == selected.left.active_tab)
        .expect("tab")
        .route;
    assert!(
        matches!(
            route,
            quickthorn_api::PaneRoute::Network {
                cursor: Some(_),
                ..
            }
        ),
        "stable catalogue cursor: {route:?}"
    );
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let text = loop {
        let text = render(&mut app, 120, 36);
        if text.contains("storage-only.txt") || std::time::Instant::now() >= deadline {
            break text;
        }
        std::thread::yield_now();
    };
    assert!(
        text.contains("storage-only.txt"),
        "chosen share's provider contents: {text}"
    );
    let after = app.workspace_snapshot().expect("after");
    assert_eq!(after.right, before.right, "exact sibling state");
    assert_eq!(
        after.left.active_tab, before.left.active_tab,
        "same Network-origin tab"
    );
    assert_eq!(
        std::fs::read(storage.join("storage-only.txt")).expect("bytes"),
        b"storage"
    );
    assert_eq!(
        std::fs::read(public.join("public-only.txt")).expect("bytes"),
        b"public"
    );
}

#[test]
fn network_routes_locations_refuses_replacement_tab() {
    let root = tempfile::tempdir().expect("root");
    std::fs::write(root.path().join("sibling.txt"), b"sibling").expect("fixture");
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.open_locations_picker(serde_json::json!({"pane":"left"}))
        .expect("picker");
    app.dispatch_execute("tab.new", serde_json::Value::Null)
        .expect("new tab");
    settle(&app);
    let before = app.workspace_snapshot().expect("before");
    let outcome = app.handle_key(KeyEvent::from(KeyCode::Enter));
    assert!(
        matches!(outcome, FeedOutcome::Failed { .. }),
        "captured picker must refuse a replacement: {outcome:?}"
    );
    let after = app.workspace_snapshot().expect("after");
    assert_eq!(after, before, "no pane/tab/route changes after refusal");
    assert!(app.locations.is_some(), "retain selection for inspection");
}

#[test]
fn network_routes_two_mounts_choose_exact_human_location() {
    let root = tempfile::tempdir().expect("root");
    let one = root.path().join("desktop");
    let two = root.path().join("system");
    std::fs::create_dir(&one).expect("one");
    std::fs::create_dir(&two).expect("two");
    std::fs::write(one.join("desktop-only.txt"), b"one").expect("one marker");
    std::fs::write(two.join("system-only.txt"), b"two").expect("two marker");
    let mut app = crate::test_support::open_isolated_app(root.path());
    mounted_fixture(
        &app,
        &[
            (&one, "Desktop session", "Storage"),
            (&two, "System session", "Storage"),
        ],
    );
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    let before = app.workspace_snapshot().expect("before");
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let text = render(&mut app, 60, 20);
    assert!(
        text.contains("Choose mount")
            && text.contains("Desktop session")
            && text.contains("System session"),
        "explicit human choice: {text}"
    );
    app.handle_key(KeyEvent::from(KeyCode::Down));
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let after = app.workspace_snapshot().expect("after");
    assert_eq!(after.right, before.right);
    let chosen = after
        .left
        .tabs
        .iter()
        .find(|tab| tab.tab == after.left.active_tab)
        .expect("active")
        .path
        .as_ref()
        .expect("path");
    assert_eq!(
        chosen.as_str(),
        quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(&two).expect("canonical"))
            .expect("vpath")
            .display()
    );
}

#[test]
fn network_routes_server_retains_known_shares_after_browse_failure() {
    let root = tempfile::tempdir().expect("root");
    let share = root.path().join("storage");
    std::fs::create_dir(&share).expect("share");
    std::fs::write(share.join("storage-only.txt"), b"known").expect("marker");
    let mut app = crate::test_support::open_isolated_app(root.path());
    mounted_fixture(&app, &[(&share, "Known Storage", "Storage")]);
    let service = Arc::new(quickthorn_platform::smb_network::FakeSmbNetwork::new());
    service.push_browse(Err(
        quickthorn_platform::smb_network::SmbNetworkError::AuthenticationRequired,
    ));
    app.shell
        .with_workspace_mut(|ws, _| ws.set_smb_network(service));
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::from(KeyCode::Char('b')));
    let snapshot = app.workspace_snapshot().expect("server");
    let route = &snapshot
        .left
        .tabs
        .iter()
        .find(|tab| tab.tab == snapshot.left.active_tab)
        .expect("active")
        .route;
    assert!(
        matches!(route, quickthorn_api::PaneRoute::Server {host,..} if host == "fixture-nas"),
        "real server route: {route:?}"
    );
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::from(KeyCode::Char('r')));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let text = loop {
        let text = render(&mut app, 120, 36);
        if text.contains("Sign in using the OS") || std::time::Instant::now() >= deadline {
            break text;
        }
        std::thread::yield_now();
    };
    assert!(
        text.contains("Storage") && text.contains("Incomplete: Sign in using the OS"),
        "retain shared known rows and actual OS reason: {text}"
    );
    assert!(
        text.contains("Manual") && text.contains("Refresh") && text.contains("Back"),
        "visible recovery actions: {text}"
    );
    app.handle_key(KeyEvent::from(KeyCode::Char('m')));
    app.handle_key(KeyEvent::from(KeyCode::Char('q')));
    assert!(!app.should_quit, "manual address owns q");
    app.handle_key(KeyEvent::from(KeyCode::Esc));
    assert_eq!(
        app.workspace_snapshot().expect("unchanged").left.active_tab,
        snapshot.left.active_tab
    );
}

#[test]
fn network_routes_filter_q_and_paging_use_real_catalogue_rows() {
    use crossterm::event::KeyModifiers;
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    for index in 0..70 {
        app.dispatch_execute("connections.create", serde_json::json!({"nickname":format!("q-server-{index:03}"),"kind":"smb","host":format!("server-{index:03}"),"share":"Storage"})).expect("saved fixture");
    }
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 60, 20);
    app.handle_key(KeyEvent::from(KeyCode::PageDown));
    let text = render(&mut app, 60, 20);
    assert!(
        !text.contains("> q-server-000"),
        "page changes actual endpoint: {text}"
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
    app.handle_key(KeyEvent::from(KeyCode::Char('q')));
    assert!(!app.should_quit, "filter owns q");
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let snapshot = app.workspace_snapshot().expect("filtered");
    assert!(
        snapshot.left.tabs.iter().any(
            |tab| matches!(&tab.route, quickthorn_api::PaneRoute::Network {filter,..} if filter == "q")
        ),
        "core filter holds draft: {snapshot:?}"
    );
    assert_eq!(app.query_jobs().expect("jobs").len(), 0);
}

#[test]
fn network_routes_explicit_discovery_partial_empty_and_unsupported_details() {
    use quickthorn_platform::discovery::*;
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    let probe = FakeDiscovery::scripted(vec![
        DiscoverySnapshot {
            services: vec![DiscoveredService {
                instance_name: "FTP advisory".into(),
                service_type: SERVICE_TYPE_FTP.into(),
                host: "ftp-fixture".into(),
                port: 21,
                txt: Default::default(),
            }],
            errors: vec![DiscoveryError::BrowseFailed {
                service_type: SERVICE_TYPE_SMB.into(),
                reason: "fixture SMB unavailable".into(),
            }],
        },
        DiscoverySnapshot::default(),
    ]);
    app.shell
        .with_workspace_mut(|ws, _| ws.set_discovery_probe(Arc::new(probe.clone())));
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::from(KeyCode::Char('v')));
    let text = render(&mut app, 120, 36);
    assert!(
        text.contains("Idle"),
        "typed idle before explicit work: {text}"
    );
    assert_eq!(probe.browse_count(), 0, "reads never initiate discovery");
    app.handle_key(KeyEvent::from(KeyCode::Char('r')));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let text = loop {
        let text = render(&mut app, 120, 36);
        // The other pane says "Partial" too while its folder is still loading.
        let found = text.contains("Partial") && text.contains("FTP advisory");
        if found || std::time::Instant::now() >= deadline {
            break text;
        }
        std::thread::yield_now();
    };
    assert!(
        text.contains("Partial") && text.contains("FTP advisory") && text.contains("Found nearby"),
        "typed partial keeps observations: {text}"
    );
    let before_unsupported = app.workspace_snapshot().expect("before unsupported");
    let unsupported = app.handle_key(KeyEvent::from(KeyCode::Char('b')));
    assert!(
        matches!(unsupported, FeedOutcome::Failed { .. }),
        "unsupported protocol must not become an SMB server: {unsupported:?}"
    );
    assert_eq!(
        app.workspace_snapshot().expect("after unsupported"),
        before_unsupported
    );
    app.handle_key(KeyEvent::from(KeyCode::Char('a')));
    let text = render(&mut app, 60, 20);
    assert!(
        text.contains("ftp://ftp-fixture") && text.contains("external"),
        "real canonical address and capability reason: {text}"
    );
    assert!(
        text.contains("Copy address"),
        "honest address action visible: {text}"
    );
    app.handle_key(KeyEvent::from(KeyCode::Esc));
    app.handle_key(KeyEvent::from(KeyCode::Char('r')));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let text = loop {
        let text = render(&mut app, 120, 36);
        // The status can arrive one frame before the rows.
        let settled = text.contains("Complete-empty") && text.contains("Previously seen");
        if settled || std::time::Instant::now() >= deadline {
            break text;
        }
        std::thread::yield_now();
    };
    assert!(
        text.contains("Complete-empty") && text.contains("Previously seen"),
        "successful empty distinct from outage: {text}"
    );
    assert_eq!(probe.browse_count(), 2);
    assert!(app.query_jobs().expect("jobs").is_empty());
}

#[test]
fn network_routes_query_bounds_hidden_minimum_and_details() {
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.dispatch_execute("connections.create",serde_json::json!({"nickname":"saved fixture","kind":"smb","host":"fixture","share":"Storage"})).expect("save");
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    for (width, height) in [(120, 36), (80, 24), (60, 20), (24, 6)] {
        app.reset_query_counts();
        render(&mut app, width, height);
        let counts = app.query_counts();
        assert!(
            counts.network_catalogue > 0,
            "actual production catalogue query counted"
        );
        assert!(
            counts.network_rows_requested <= u32::from(height),
            "rows from final visible body: {counts:?}"
        );
    }
    app.reset_query_counts();
    render(&mut app, 23, 5);
    assert_eq!(
        app.query_counts().network_catalogue,
        0,
        "minimum skips content"
    );
    app.shell
        .with_workspace_mut(|ws, _| ws.toggle_active_side());
    app.reset_query_counts();
    render(&mut app, 60, 20);
    assert_eq!(
        app.query_counts().network_catalogue,
        0,
        "hidden pane skips content"
    );
    app.shell
        .with_workspace_mut(|ws, _| ws.toggle_active_side());
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::from(KeyCode::Char('a')));
    app.reset_query_counts();
    render(&mut app, 60, 20);
    assert_eq!(
        app.query_counts().network_catalogue,
        0,
        "details hold exact painted address without hidden polling"
    );
}

#[test]
fn network_routes_locations_search_groups_and_pinned_browse_target() {
    use crossterm::event::KeyModifiers;
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.dispatch_execute(
        "connections.create",
        serde_json::json!({"nickname":"q-saved","kind":"smb","host":"fixture","share":"Storage"}),
    )
    .expect("save");
    app.open_locations_picker(serde_json::json!({"pane":"right"}))
        .expect("picker");
    let text = render(&mut app, 80, 24);
    assert!(
        text.contains("This device")
            && text.contains("Saved")
            && text.contains("Browse network")
            && text.contains("Connect")
            && text.contains("Manage"),
        "known groups and pinned entrances: {text}"
    );
    app.handle_key(KeyEvent::from(KeyCode::Char('q')));
    let text = render(&mut app, 80, 24);
    assert!(
        text.contains("q-saved") && !text.contains("This device"),
        "search filters known rows: {text}"
    );
    assert!(!app.should_quit);
    let before = app.workspace_snapshot().expect("before browse");
    app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT));
    let after = app.workspace_snapshot().expect("after browse");
    assert_eq!(
        after.left, before.left,
        "invoking right picker preserves left"
    );
    assert!(
        after
            .right
            .tabs
            .iter()
            .any(|tab| matches!(tab.route, quickthorn_api::PaneRoute::Network { .. })),
        "right Network-origin route"
    );
}

#[test]
fn network_routes_saved_manager_keeps_record_id_after_rename_and_inspects_details() {
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    for name in ["alpha", "bravo", "charlie"] {
        app.dispatch_execute("connections.create",serde_json::json!({"nickname":name,"kind":"smb","host":format!("{name}-host"),"share":"Storage"})).expect("saved");
    }
    app.execute_or_confirm("connections.manager_open", serde_json::Value::Null);
    app.handle_key(KeyEvent::from(KeyCode::Down));
    let selected = app
        .connections
        .as_ref()
        .expect("manager")
        .selected_connection()
        .expect("selected")
        .clone();
    let preceding = app.connections.as_ref().expect("manager").connections()[0]
        .id
        .clone();
    assert_eq!(selected.nickname, "bravo");
    app.dispatch_execute(
        "connections.rename",
        serde_json::json!({"id":selected.id,"name":"zulu"}),
    )
    .expect("background rename");
    app.dispatch_execute("connections.forget", serde_json::json!({"id":preceding}))
        .expect("preceding record removed");
    app.handle_key(KeyEvent::from(KeyCode::Char('r')));
    assert_eq!(
        app.connections
            .as_ref()
            .expect("manager")
            .selected_connection()
            .expect("selected")
            .id,
        selected.id,
        "stable record survives reordered nickname"
    );
    app.handle_key(KeyEvent::from(KeyCode::Char('a')));
    let text = render(&mut app, 80, 24);
    assert!(
        text.contains(&selected.id)
            && text.contains("zulu")
            && text.contains("bravo-host")
            && text.contains("Storage"),
        "actual addressed record details: {text}"
    );
}

#[test]
fn network_routes_manual_share_opens_exact_existing_mount() {
    let root = tempfile::tempdir().expect("root");
    let public = root.path().join("public");
    std::fs::create_dir(&public).expect("public");
    std::fs::write(public.join("public-only.txt"), b"public").expect("marker");
    let mut app = crate::test_support::open_isolated_app(root.path());
    mounted_fixture(&app, &[(&public, "Public mount", "Public")]);
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::from(KeyCode::Char('b')));
    render(&mut app, 120, 36);
    let before = app.workspace_snapshot().expect("before");
    app.handle_key(KeyEvent::from(KeyCode::Char('m')));
    app.handle_key(KeyEvent::from(KeyCode::Tab));
    for character in "Public".chars() {
        app.handle_key(KeyEvent::from(KeyCode::Char(character)));
    }
    let outcome = app.handle_key(KeyEvent::from(KeyCode::Enter));
    assert!(
        matches!(outcome, FeedOutcome::Executed { .. }),
        "manual exact mount opens: {outcome:?}"
    );
    let after = app.workspace_snapshot().expect("after");
    assert_eq!(after.right, before.right);
    assert!(
        after
            .left
            .tabs
            .iter()
            .any(|tab| matches!(tab.route, quickthorn_api::PaneRoute::File { .. })),
        "file route"
    );
    let active = after
        .left
        .tabs
        .iter()
        .find(|tab| tab.tab == after.left.active_tab)
        .expect("active");
    assert_eq!(
        active.path.as_ref().expect("mounted path").as_str(),
        quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(public).expect("canonical"))
            .expect("vpath")
            .display()
    );
}

#[test]
fn network_routes_actions_stale_generation_refuses_live_mount_open() {
    let root = tempfile::tempdir().expect("root");
    let mount = root.path().join("mount");
    std::fs::create_dir(&mount).expect("mount");
    let mut app = crate::test_support::open_isolated_app(root.path());
    mounted_fixture(&app, &[(&mount, "Live mount", "Storage")]);
    app.dispatch_execute("connections.create",serde_json::json!({"nickname":"old-label","kind":"smb","host":"fixture-nas","share":"Storage"})).expect("save");
    let record = app.query_connections().expect("records").remove(0);
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::from(KeyCode::Char('a')));
    render(&mut app, 60, 20);
    app.dispatch_execute(
        "connections.rename",
        serde_json::json!({"id":record.id,"name":"new-label"}),
    )
    .expect("rename");
    let before = app.workspace_snapshot().expect("before");
    let outcome = app.handle_key(KeyEvent::from(KeyCode::Char('o')));
    assert!(
        matches!(outcome, FeedOutcome::Failed { .. }),
        "old painted generation refuses still-live mount: {outcome:?}"
    );
    assert_eq!(app.workspace_snapshot().expect("after"), before);
    assert!(app.query_jobs().expect("jobs").is_empty());
}

#[test]
fn network_routes_disconnect_busy_then_retained_unavailable_has_no_file_jobs() {
    use quickthorn_platform::drives::*;
    struct MutableProbe(Arc<std::sync::Mutex<DriveSnapshot>>);
    impl DriveProbe for MutableProbe {
        fn probe(&self) -> DriveSnapshot {
            self.0.lock().expect("snapshot").clone()
        }
    }
    let root = tempfile::tempdir().expect("root");
    let mount = root.path().join("mount");
    std::fs::create_dir(&mount).expect("mount");
    std::fs::write(mount.join("remote-only.txt"), b"remote").expect("marker");
    let entry = DriveEntry {
        root: mount.clone(),
        label: "Storage".into(),
        kind: VolumeKind::Network,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: SmbIdentity::new("fixture-nas", "Storage"),
    };
    let snapshot = Arc::new(std::sync::Mutex::new(DriveSnapshot {
        entries: vec![entry],
        errors: Vec::new(),
    }));
    let service = Arc::new(quickthorn_platform::smb_network::FakeSmbNetwork::new());
    service.push_disconnect(Err(quickthorn_platform::smb_network::SmbNetworkError::Busy));
    let changed = Arc::clone(&snapshot);
    service.set_disconnect_handler(move |target| {
        changed
            .lock()
            .expect("snapshot")
            .entries
            .retain(|entry| entry.root != target.root);
        Ok(())
    });
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_drive_cache(DriveCache::new(Box::new(MutableProbe(snapshot))));
        ws.set_smb_network(service.clone());
        ws.list_locations(true);
    });
    let location = app
        .query_locations()
        .expect("locations")
        .into_iter()
        .find(|location| location.label == "Storage")
        .expect("location");
    app.dispatch_execute(
        "locations.open",
        serde_json::json!({"id":location.id,"pane":"right"}),
    )
    .expect("right mount");
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("left network");
    render(&mut app, 120, 36);
    // The snapshots below must not differ by a listing that finishes in between.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !app.shell.with_workspace(|ws, _, _| {
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("right file route")
            .session()
            .is_complete()
    }) {
        assert!(std::time::Instant::now() < deadline, "right listing");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let before = app.workspace_snapshot().expect("before");
    let refusal = app.handle_key(KeyEvent::from(KeyCode::Char('x')));
    assert!(
        matches!(refusal, FeedOutcome::Failed { .. }),
        "real OS busy refusal: {refusal:?}"
    );
    assert_eq!(app.workspace_snapshot().expect("refused"), before);
    let outcome = app.handle_key(KeyEvent::from(KeyCode::Char('x')));
    assert!(
        matches!(outcome, FeedOutcome::Executed { .. }),
        "exact eligible mount disconnect: {outcome:?}"
    );
    assert_eq!(service.disconnects().len(), 2);
    let after = app.workspace_snapshot().expect("after");
    let unavailable = &after
        .right
        .tabs
        .iter()
        .find(|tab| tab.tab == after.right.active_tab)
        .expect("right")
        .route;
    assert!(
        matches!(
            unavailable,
            quickthorn_api::PaneRoute::Unavailable {
                cause: quickthorn_api::UnavailableCause::DeliberateDisconnect,
                ..
            }
        ),
        "retained typed route: {unavailable:?}"
    );
    app.shell
        .with_workspace_mut(|ws, _| ws.set_active_side(PaneSide::Right));
    let text = render(&mut app, 60, 20);
    assert!(
        text.contains("Disconnected") && !text.contains("remote-only.txt"),
        "truthful cause and no stale rows: {text}"
    );
    app.handle_key(KeyEvent::from(KeyCode::F(5)));
    assert!(app.query_jobs().expect("jobs").is_empty());
    assert_eq!(
        std::fs::read(mount.join("remote-only.txt")).expect("bytes"),
        b"remote"
    );
}

#[test]
fn network_routes_narrow_theme_cells_keep_name_markers_and_actions() {
    for (name, choice, truecolor) in [
        ("system", ThemeChoice::System, false),
        ("dark", ThemeChoice::Dark, false),
        ("light", ThemeChoice::Light, true),
        ("night-quickthorn", ThemeChoice::NightQuickthorn, true),
        ("light", ThemeChoice::Light, false),
        ("night-quickthorn", ThemeChoice::NightQuickthorn, false),
    ] {
        let root = tempfile::tempdir().expect("root");
        let mount = root.path().join("mount");
        std::fs::create_dir(&mount).expect("mount");
        let mut app = crate::test_support::open_isolated_app_with_settings(
            root.path(),
            &format!("version=1\n[ui]\ntheme=\"{name}\"\n"),
        );
        mounted_fixture(&app, &[(&mount, "Storage", "Storage")]);
        app.dispatch_execute(
            "locations.browse_network",
            serde_json::json!({"pane":"left"}),
        )
        .expect("network");
        let theme = TuiTheme::from_choice_with_truecolor(choice, truecolor);
        for (width, height) in [(120, 36), (80, 24), (60, 20), (24, 6)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
            let text: String = frame
                .buffer
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(
                text.contains("Storage"),
                "useful name at {width}x{height}: {text}"
            );
            assert!(
                text.contains("a Actions"),
                "fixed action entrance at {width}x{height}: {text}"
            );
            let selected = (0..height)
                .map(|y| &frame.buffer[(0, y)])
                .find(|cell| cell.symbol() == ">")
                .expect("left catalogue cursor marker");
            assert!(
                selected.modifier.contains(ratatui::style::Modifier::BOLD),
                "name/cursor hierarchy uses weight for {name}"
            );
            assert!(!selected.modifier.contains(ratatui::style::Modifier::DIM));
        }
        // The production route renderer also accepts deterministic RGB/ANSI
        // semantic roles without relying on the test process COLORTERM.
        let snapshot = app.workspace_snapshot().expect("snapshot");
        let tab = snapshot
            .left
            .tabs
            .iter()
            .find(|tab| tab.tab == snapshot.left.active_tab)
            .expect("tab");
        let pane = PaneRender {
            tab: tab.tab,
            path: "Network".into(),
            filter: None,
            active: true,
            window: None,
            catalogue: Some(tab.route.clone()),
            request: WindowRequest { offset: 0, len: 0 },
            scroll_top: 0,
            body_height: 16,
            tabs: Vec::new(),
            chrome: None,
            summary: None,
        };
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).expect("terminal");
        let frame = terminal
            .draw(|frame| {
                app.draw_network_pane(
                    frame,
                    PaneSide::Left,
                    &pane,
                    calculate_pane_layout(Rect::new(0, 0, 60, 20), false),
                    &theme,
                );
            })
            .expect("draw roles");
        assert_eq!(
            frame.buffer[(0, 4)].fg,
            theme.cursor.fg.unwrap_or(ratatui::style::Color::Reset)
        );
    }
}

#[test]
fn network_routes_copy_disabled_keeps_exact_address_target_and_no_jobs() {
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.dispatch_execute("connections.create",serde_json::json!({"nickname":"saved","kind":"smb","host":"fixture-long-host-for-address-inspection","share":"Storage"})).expect("save");
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::from(KeyCode::Char('a')));
    let before = app.workspace_snapshot().expect("before");
    let failure = app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    assert!(
        matches!(failure,FeedOutcome::Failed {ref message} if message.contains("TUI clipboard writer unavailable")),
        "truthful disabled activation: {failure:?}"
    );
    assert_eq!(app.workspace_snapshot().expect("after"), before);
    assert!(app.query_jobs().expect("jobs").is_empty());
    let text = render(&mut app, 80, 24);
    assert!(
        text.contains("smb://fixture-long-host-for-address-inspection/Storage"),
        "same exact address retained: {text}"
    );
}

#[test]
fn network_routes_real_discovery_invalidation_requests_redraw_without_content_reads() {
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    let events = app.shell.subscribe();
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_discovery_probe(Arc::new(
            quickthorn_platform::discovery::FakeDiscovery::with_services(vec![
                quickthorn_platform::discovery::DiscoveredService {
                    instance_name: "Observed fixture".into(),
                    service_type: quickthorn_platform::discovery::SERVICE_TYPE_SMB.into(),
                    host: "observed-fixture".into(),
                    port: 445,
                    txt: Default::default(),
                },
            ]),
        ))
    });
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    events.drain();
    app.dispatch_execute(
        "locations.refresh_discovery",
        serde_json::json!({"subscriber":99}),
    )
    .expect("refresh");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let invalidation = loop {
        let batch = events
            .drain()
            .into_iter()
            .filter_map(quickthorn_core::to_api_event)
            .filter(|event| matches!(event, ApiEvent::LocationsChanged { .. }))
            .collect::<Vec<_>>();
        if !batch.is_empty() || std::time::Instant::now() >= deadline {
            break batch;
        }
        std::thread::yield_now();
    };
    assert!(
        !invalidation.is_empty(),
        "actual producer published location invalidation"
    );
    app.reset_query_counts();
    assert!(
        app.handle_events(invalidation),
        "visible route needs redraw from actual shared invalidation"
    );
    assert_eq!(
        app.query_counts().network_catalogue,
        0,
        "event is only a hint"
    );
}

#[test]
fn network_routes_filter_refuses_active_pane_drift_without_touching_sibling() {
    use crossterm::event::KeyModifiers;
    let root = tempfile::tempdir().expect("root");
    std::fs::write(root.path().join("sibling.txt"), b"sibling").expect("fixture");
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
    app.handle_key(KeyEvent::from(KeyCode::Char('q')));
    app.shell
        .with_workspace_mut(|ws, _| ws.toggle_active_side());
    settle(&app);
    let before = app.workspace_snapshot().expect("before");
    let failure = app.handle_key(KeyEvent::from(KeyCode::Enter));
    assert!(
        matches!(failure, FeedOutcome::Failed { .. }),
        "active-only filter cannot retarget sibling: {failure:?}"
    );
    assert_eq!(app.workspace_snapshot().expect("after"), before);
    assert!(
        render(&mut app, 24, 6).contains("q"),
        "draft remains inspectable"
    );
}

#[test]
fn network_routes_server_paging_moves_stable_share_and_returns_back() {
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    let service = Arc::new(quickthorn_platform::smb_network::FakeSmbNetwork::new());
    service.push_browse(Ok(quickthorn_platform::smb_network::SmbBrowseResult {
        shares: (0..35)
            .map(|index| {
                quickthorn_platform::drives::SmbIdentity::new(
                    "fixture",
                    &format!("Share{index:03}"),
                )
                .expect("identity")
            })
            .collect(),
        truncated: true,
    }));
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_smb_network(service);
        ws.navigate_route(
            PaneSide::Left,
            quickthorn_api::PaneRoute::Server {
                host: "fixture".into(),
                filter: String::new(),
                cursor: None,
            },
        )
        .expect("server");
    });
    render(&mut app, 60, 20);
    app.handle_key(KeyEvent::from(KeyCode::Char('r')));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let text = render(&mut app, 60, 20);
        if text.contains("Share000") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "browse");
        std::thread::yield_now();
    }
    let before = app.workspace_snapshot().expect("before page");
    let first = before
        .left
        .tabs
        .iter()
        .find(|tab| tab.tab == before.left.active_tab)
        .expect("active")
        .route
        .clone();
    app.handle_key(KeyEvent::from(KeyCode::PageDown));
    let text = render(&mut app, 60, 20);
    let after = app.workspace_snapshot().expect("after page");
    let route = &after
        .left
        .tabs
        .iter()
        .find(|tab| tab.tab == after.left.active_tab)
        .expect("active")
        .route;
    assert_ne!(route, &first, "page changes actual stable share cursor");
    assert!(
        text.contains("> Share") && text.contains("Partial"),
        "paged cursor and typed truncation: {text}"
    );
    app.handle_key(KeyEvent::from(KeyCode::Char('b')));
    assert!(
        app.workspace_snapshot()
            .expect("back")
            .left
            .tabs
            .iter()
            .any(|tab| matches!(tab.route, quickthorn_api::PaneRoute::Network { .. })),
        "Back is an actual Network route"
    );
}

#[test]
fn network_routes_actions_arrows_and_enter_browse_the_selected_server() {
    let root = tempfile::tempdir().expect("root");
    let mount = root.path().join("mount");
    std::fs::create_dir(&mount).expect("mount");
    let mut app = crate::test_support::open_isolated_app(root.path());
    mounted_fixture(&app, &[(&mount, "Storage", "Storage")]);
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::from(KeyCode::Char('a')));
    render(&mut app, 24, 6);
    app.handle_key(KeyEvent::from(KeyCode::Down));
    let text = render(&mut app, 24, 6);
    assert!(
        text.contains("Browse server"),
        "selected fixed menu action inspectable: {text}"
    );
    let outcome = app.handle_key(KeyEvent::from(KeyCode::Enter));
    assert!(
        matches!(outcome, FeedOutcome::Executed { .. }),
        "real menu action: {outcome:?}"
    );
    assert!(app
        .workspace_snapshot()
        .expect("server")
        .left
        .tabs
        .iter()
        .any(
            |tab| matches!(&tab.route,quickthorn_api::PaneRoute::Server {host,..} if host=="fixture-nas")
        ));
}

#[test]
fn network_routes_actions_open_two_mounts_uses_real_chooser() {
    let root = tempfile::tempdir().expect("root");
    let one = root.path().join("desktop");
    let two = root.path().join("system");
    std::fs::create_dir(&one).expect("one");
    std::fs::create_dir(&two).expect("two");
    let mut app = crate::test_support::open_isolated_app(root.path());
    mounted_fixture(
        &app,
        &[
            (&one, "Desktop session", "Storage"),
            (&two, "System session", "Storage"),
        ],
    );
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::from(KeyCode::Char('a')));
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    let text = render(&mut app, 60, 20);
    assert!(
        text.contains("Choose mount")
            && text.contains("Desktop session")
            && text.contains("System session"),
        "menu Open uses complete concrete choice: {text}"
    );
}

#[test]
fn network_routes_unavailable_connect_captures_destination_without_network_work() {
    let root = tempfile::tempdir().expect("root");
    let mount = root.path().join("mount");
    std::fs::create_dir(&mount).expect("mount");
    let mut app = crate::test_support::open_isolated_app(root.path());
    mounted_fixture(&app, &[(&mount, "Storage", "Storage")]);
    let location = app.query_locations().expect("locations").remove(0);
    app.dispatch_execute(
        "locations.open",
        serde_json::json!({"id":location.id,"pane":"left"}),
    )
    .expect("learn mounted identity");
    let snapshot = app.workspace_snapshot().expect("learned");
    let file = &snapshot
        .left
        .tabs
        .iter()
        .find(|tab| tab.tab == snapshot.left.active_tab)
        .expect("file")
        .route;
    let quickthorn_api::PaneRoute::File { path, remote } = file else {
        panic!("file route")
    };
    app.shell
        .with_workspace_mut(|ws, reg| {
            handle_command(
                ws,
                reg,
                Command::NavigateRoute {
                    pane: PaneSide::Left,
                    route: quickthorn_api::PaneRoute::Unavailable {
                        path: path.clone(),
                        remote: remote.clone(),
                        cause: quickthorn_api::UnavailableCause::DeliberateDisconnect,
                        has_cached_context: false,
                    },
                },
            )
        })
        .expect("actual core unavailable route");
    settle(&app);
    render(&mut app, 60, 20);
    let before = app.workspace_snapshot().expect("before Connect");
    app.handle_key(KeyEvent::from(KeyCode::Char('c')));
    assert_eq!(
        app.mode(),
        &UiMode::Connections,
        "explicit entrance opens real manager"
    );
    let captured = app
        .network_connection_entry
        .as_ref()
        .expect("captured entrance");
    assert_eq!(captured.pane, PaneSide::Left);
    assert_eq!(captured.tab, before.left.active_tab);
    assert_eq!(
        app.workspace_snapshot().expect("unchanged"),
        before,
        "opening entrance doesn't reconnect or replace destination"
    );
    assert!(app.query_jobs().expect("jobs").is_empty());
}

#[test]
fn network_routes_name_type_status_columns_align_for_different_states() {
    let root = tempfile::tempdir().expect("root");
    let mount = root.path().join("mount");
    std::fs::create_dir(&mount).expect("mount");
    let mut app = crate::test_support::open_isolated_app(root.path());
    mounted_fixture(&app, &[(&mount, "Storage", "Storage")]);
    app.dispatch_execute("connections.create",serde_json::json!({"nickname":"A-saved","kind":"smb","host":"fixture-nas","share":"Public"})).expect("save");
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).expect("terminal");
    let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
    let lines = (0..36)
        .map(|y| {
            (0..59)
                .map(|x| frame.buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>();
    let positions = lines
        .iter()
        .filter(|line| line.contains("A-saved") || line.contains("Storage"))
        .map(|line| line.find("Smb").expect("Type column"))
        .collect::<Vec<_>>();
    assert_eq!(positions.len(), 2);
    assert_eq!(
        positions[0], positions[1],
        "metadata starts at fixed cells for Saved and Mounted"
    );
}

#[test]
fn network_routes_stop_abandons_only_its_held_discovery_subscriber() {
    use quickthorn_platform::discovery::*;
    struct Gate {
        entered: std::sync::atomic::AtomicBool,
        released: std::sync::Mutex<bool>,
        changed: std::sync::Condvar,
        calls: std::sync::atomic::AtomicUsize,
    }
    impl DiscoveryProbe for Gate {
        fn browse(&self, _: std::time::Duration) -> DiscoverySnapshot {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.entered
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let mut released = self.released.lock().expect("released");
            while !*released {
                released = self.changed.wait(released).expect("wait");
            }
            DiscoverySnapshot::default()
        }
    }
    struct Release(Arc<Gate>);
    impl Drop for Release {
        fn drop(&mut self) {
            *self.0.released.lock().expect("release") = true;
            self.0.changed.notify_all();
        }
    }
    let gate = Arc::new(Gate {
        entered: Default::default(),
        released: Default::default(),
        changed: Default::default(),
        calls: Default::default(),
    });
    let release = Release(gate.clone());
    let root = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.shell
        .with_workspace_mut(|ws, _| ws.set_discovery_probe(gate.clone()));
    app.dispatch_execute(
        "locations.browse_network",
        serde_json::json!({"pane":"left"}),
    )
    .expect("network");
    render(&mut app, 120, 36);
    app.handle_key(KeyEvent::from(KeyCode::Char('r')));
    app.dispatch_execute(
        "locations.refresh_discovery",
        serde_json::json!({"subscriber":99}),
    )
    .expect("other subscriber");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !gate.entered.load(std::sync::atomic::Ordering::SeqCst) {
        assert!(std::time::Instant::now() < deadline, "entered");
        std::thread::yield_now();
    }
    assert!(render(&mut app, 60, 20).contains("Looking"));
    let before = app.workspace_snapshot().expect("before Stop");
    app.handle_key(KeyEvent::from(KeyCode::Char('s')));
    drop(release);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let other = loop {
        let answer = app
            .shell
            .with_workspace(|ws, reg, km| {
                handle_query(
                    Some(ws),
                    reg,
                    km,
                    Query::DiscoveryStatus {
                        subscriber: Some(99),
                    },
                )
            })
            .expect("status");
        let QueryResult::DiscoveryStatus(status) = answer else {
            panic!("status")
        };
        if status.completion.is_some() {
            break status;
        }
        assert!(std::time::Instant::now() < deadline, "other completion");
        std::thread::yield_now();
    };
    assert!(matches!(
        other.status,
        quickthorn_api::DiscoveryStatus::Complete { empty: true, .. }
    ));
    assert_eq!(
        gate.calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "coalesced single provider work"
    );
    assert_eq!(
        app.workspace_snapshot().expect("after"),
        before,
        "stopped observation never navigates"
    );
}
