#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{NetworkRouteView, PaneRoute};
use quickthorn_core::{build_registry, PaneSide, Workspace};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// UX-17 (NW12): Browse network opens the Network view in the invoking
/// pane's active tab like any other location — no extra tab — and history
/// Back returns to the folder it came from.
#[test]
fn browse_network_navigates_the_active_tab_in_place() {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    let original = ws.column(PaneSide::Left).active().id();
    let file_route = ws.column(PaneSide::Left).active().route();
    let opposite = ws.column(PaneSide::Right).active().id();
    let registry = build_registry().expect("registry");
    registry
        .dispatch(&mut ws, "locations.browse_network", json!({"pane":"left"}))
        .expect("browse network");
    let network = PaneRoute::Network {
        view: NetworkRouteView::SavedConnected,
        filter: String::new(),
        cursor: None,
    };
    assert_eq!(ws.column(PaneSide::Left).tabs().len(), 1, "no extra tab");
    assert_eq!(ws.column(PaneSide::Left).active().id(), original);
    assert_eq!(ws.column(PaneSide::Left).active().route(), network);
    assert!(ws.column(PaneSide::Left).active().file().is_err());
    // Again while already there: nothing changes, history gains nothing.
    registry
        .dispatch(&mut ws, "locations.browse_network", json!({"pane":"left"}))
        .expect("browse network again");
    assert_eq!(ws.column(PaneSide::Left).tabs().len(), 1);
    ws.history_back().expect("back");
    assert_eq!(ws.column(PaneSide::Left).active().route(), file_route);
    assert_eq!(ws.column(PaneSide::Right).active().id(), opposite);
}

#[test]
fn catalogue_restore_keeps_typed_history_without_opening_a_listing() {
    let dir = tempfile::tempdir().expect("directory");
    let store = quickthorn_core::SessionStore::at(dir.path().join("session.toml"));
    let route = PaneRoute::Server {
        host: "nas.example".into(),
        filter: "team".into(),
        cursor: Some("share:team".into()),
    };
    let back = PaneRoute::Network {
        view: NetworkRouteView::Nearby,
        filter: "nas".into(),
        cursor: Some("server:nas.example".into()),
    };
    let mut saved = quickthorn_core::Session::default();
    saved.left.tabs[0].route = route.clone();
    saved.left.tabs[0].history_back = vec![back.clone()];
    store.save(&saved).expect("save");
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    let mut ws =
        Workspace::open_from_session(mounts, store, VPath::root()).expect("restore catalogue");
    assert_eq!(ws.column(PaneSide::Left).active().route(), route);
    assert!(ws.column(PaneSide::Left).active().file().is_err());
    ws.history_back().expect("back");
    assert_eq!(ws.column(PaneSide::Left).active().route(), back);
    ws.history_forward().expect("forward");
    assert_eq!(ws.column(PaneSide::Left).active().route(), route);
    assert_eq!(ws.session_snapshot().left.tabs[0].route, route);
}

/// remote-recovery task 2.3: a typed SMB identity with no registered
/// location becomes Unavailable — retaining the endpoint identity,
/// destination and basename intent it saved — instead of opening the local
/// decoy at the same VPath. This supersedes the earlier safe-root fallback
/// (which risked exactly that collision and, even when it didn't collide,
/// dropped the cursor/selection); the name stays accurate to the property
/// this test has always proven: a local decoy at the saved VPath is never
/// read.
#[test]
fn typed_remote_restore_falls_back_without_reading_a_local_decoy() {
    let dir = tempfile::tempdir().expect("directory");
    let store = quickthorn_core::SessionStore::at(dir.path().join("session.toml"));
    let mut saved = quickthorn_core::Session::default();
    saved.left.tabs[0].route = PaneRoute::File {
        path: "/decoy".into(),
        remote: Some(quickthorn_api::RemoteRouteIdentity::Smb {
            host: "nas.example".into(),
            share: "Team".into(),
            relative_path: String::new(),
        }),
    };
    saved.left.tabs[0].cursor_name = Some("victim".into());
    saved.left.tabs[0].selected_names = vec!["victim".into()];
    store.save(&saved).expect("save");
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(
            quickthorn_testkit::FakeVfs::builder()
                .dir("/")
                .dir("/decoy")
                .file_with_content("/decoy/victim", b"local".to_vec())
                .build(),
        ),
    );
    let mut ws = Workspace::open_from_session(mounts, store, VPath::root())
        .expect("restore stays non-fatal");
    let tab = ws.column(PaneSide::Left).active();

    // Never opened: no live listing sits behind the route at all, so the
    // local decoy's rows can never be served — stronger than the old
    // "opened the safe root instead" proof.
    assert!(
        tab.file().is_err(),
        "an unavailable remote route must never open the local decoy directory"
    );
    let quickthorn_api::PaneRoute::Unavailable {
        path,
        remote,
        cause,
        has_cached_context,
    } = tab.route()
    else {
        panic!(
            "expected the tab to become Unavailable, got {:?}",
            tab.route()
        );
    };
    let tab_id = tab.id();
    assert_eq!(
        path.as_str(),
        "/decoy",
        "destination intent is retained verbatim"
    );
    assert_eq!(
        remote,
        Some(quickthorn_api::RemoteRouteIdentity::Smb {
            host: "nas.example".into(),
            share: "Team".into(),
            relative_path: String::new(),
        }),
        "the typed endpoint identity is retained, never dropped or guessed anew"
    );
    assert_eq!(cause, quickthorn_api::UnavailableCause::UnreachableHost);
    assert!(!has_cached_context, "a cold restore invents no cached rows");

    // Basename intent is RETAINED (not resolved against the decoy) — the
    // stronger guarantee this contract makes over the superseded fallback,
    // which used to drop the cursor/selection outright.
    let snapshot = ws.session_snapshot();
    let restored = &snapshot.left.tabs[0];
    assert_eq!(restored.cursor_name.as_deref(), Some("victim"));
    assert_eq!(restored.selected_names, vec!["victim".to_owned()]);

    // Direct proof no local resolution occurred: the row-window query
    // refuses instead of ever serving `victim` from the local decoy.
    let registry = build_registry().expect("registry");
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    let err = quickthorn_core::handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        quickthorn_api::Query::ListWindow {
            tab: tab_id,
            offset: 0,
            len: 16,
        },
    )
    .expect_err("ListWindow must refuse an unavailable tab, never serve the decoy's rows");
    assert!(
        matches!(
            err.kind,
            quickthorn_api::ApiErrorKind::UnavailableRoute { .. }
        ),
        "got {err:?}"
    );
}

#[test]
fn connected_sftp_route_captures_endpoint_and_relative_path() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let server = FixtureServer::start(&[("child", FixtureNode::Dir(&[]))]);
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    let host = server.addr().ip().to_string();
    let port = server.addr().port();
    let id = ws
        .connect_sftp(quickthorn_vfs::SftpConnectOptions {
            host: host.clone(),
            port,
            username: FIXTURE_USER.into(),
            auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.into()),
            remote_root: "/".into(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("connect");
    ws.open_location(&id, PaneSide::Left)
        .expect("open mounted endpoint");
    let mut child = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file route")
        .path()
        .clone();
    child.push(quickthorn_vfs::VfsName::from("child"));
    ws.navigate(PaneSide::Left, child.clone())
        .expect("navigate within endpoint");
    let expected = PaneRoute::File {
        path: child.display().into(),
        remote: Some(quickthorn_api::RemoteRouteIdentity::Sftp {
            host,
            port,
            username: FIXTURE_USER.into(),
            root: "/".into(),
            relative_path: "child".into(),
        }),
    };
    assert_eq!(ws.session_snapshot().left.tabs[0].route, expected);
    ws.new_tab(PaneSide::Left).expect("duplicate remote tab");
    assert_eq!(ws.session_snapshot().left.tabs[1].route, expected);
}

/// From a server drill-in, Browse network goes back up to the Network view
/// in the same tab; a duplicated catalogue tab is an ordinary tab.
#[test]
fn browse_network_from_a_server_route_stays_in_the_same_tab() {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    ws.browse_network(PaneSide::Left).expect("network");
    let tab = ws.column(PaneSide::Left).active().id();
    let server = PaneRoute::Server {
        host: "nas.example".into(),
        filter: "team".into(),
        cursor: Some("share:team".into()),
    };
    ws.navigate_route(PaneSide::Left, server.clone())
        .expect("server");
    ws.new_tab(PaneSide::Left).expect("duplicate");
    let duplicate = ws.column(PaneSide::Left).active().id();
    assert_ne!(tab, duplicate);
    ws.browse_network(PaneSide::Left)
        .expect("network in the duplicate");
    assert_eq!(ws.column(PaneSide::Left).active().id(), duplicate);
    assert!(matches!(
        ws.column(PaneSide::Left).active().route(),
        PaneRoute::Network { .. }
    ));
    ws.history_back().expect("back to server");
    assert_eq!(ws.column(PaneSide::Left).active().route(), server);
    assert_eq!(ws.column(PaneSide::Left).tabs()[0].route(), server);
}

#[test]
fn remote_disconnect_clears_find_overlays_without_refusing_unrelated_catalogue() {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    let remote = quickthorn_core::Location::sftp("user", "nas.example", 22, "/");
    let id = remote.id.clone();
    ws.register_remote(
        remote,
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    )
    .expect("remote provider");
    let registry = build_registry().expect("registry");
    registry
        .dispatch(&mut ws, "find.start", json!({"root":"/", "name":"needle"}))
        .expect("find");
    ws.browse_network(PaneSide::Right).expect("catalogue");
    registry
        .dispatch(&mut ws, "locations.disconnect", json!({"id":id}))
        .expect("disconnect despite catalogue");
    assert!(ws.find_session().is_none());
    assert!(matches!(
        ws.column(PaneSide::Right).active().route(),
        PaneRoute::Network { .. }
    ));
    assert!(ws
        .list_locations(false)
        .iter()
        .all(|location| location.id != id));
}

#[test]
fn remote_disconnect_review_rust_003_checks_later_find_roots_and_clears_local_fed_tabs() {
    for uses_remote in [false, true] {
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(
                quickthorn_testkit::FakeVfs::builder()
                    .dir("/")
                    .dir("/local")
                    .file("/local/needle.txt", 1)
                    .build(),
            ),
        );
        let local = VPath::parse("/local").expect("local path");
        let mut ws = Workspace::new(mounts, local.clone(), local).expect("workspace");
        let remote = quickthorn_core::Location::sftp("user", "nas.example", 22, "/");
        let id = remote.id.clone();
        let remote_root = VPath::from_os_path(&remote.root)
            .expect("remote path")
            .display();
        ws.register_remote(
            remote,
            Arc::new(
                quickthorn_testkit::FakeVfs::builder()
                    .dir("/")
                    .file("/needle.txt", 1)
                    .build(),
            ),
        )
        .expect("remote provider");
        let registry = build_registry().expect("registry");
        let mut roots = vec![json!({ "path": "/local" })];
        if uses_remote {
            roots.push(json!({ "path": remote_root }));
        }
        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({ "roots": roots, "name": "needle" }),
            )
            .expect("multi-root find");
        let search = ws.find_session().expect("find");
        let session = search.source_id();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !search.is_complete() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(search.is_complete(), "find must settle");
        assert_eq!(search.status().total, if uses_remote { 2 } else { 1 });
        ws.feed_find_to_listbox().expect("feed local tab");
        let tab = ws.column(PaneSide::Left).active().id();
        let keymap = quickthorn_core::default_keymap().expect("keymap");
        let window = |ws: &mut Workspace| match quickthorn_core::handle_query(
            Some(ws),
            &registry,
            &keymap,
            quickthorn_api::Query::ListWindow {
                tab,
                offset: 0,
                len: 16,
            },
        )
        .expect("window")
        {
            quickthorn_api::QueryResult::Window(window) => window,
            other => panic!("expected window, got {other:?}"),
        };
        assert_eq!(window(&mut ws).source_id, session);
        registry
            .dispatch(&mut ws, "locations.disconnect", json!({ "id": id }))
            .expect("disconnect later root");

        if uses_remote {
            assert!(
                ws.find_session().is_none(),
                "later remote root must cancel the session"
            );
            // The tab lists its directory again in the background.
            wait_listing(&ws, PaneSide::Left);
            let restored = window(&mut ws);
            assert_ne!(
                restored.source_id, session,
                "local tab returns to its directory"
            );
            assert_eq!(
                restored
                    .rows
                    .iter()
                    .map(|row| row.name.as_str())
                    .collect::<Vec<_>>(),
                ["..", "needle.txt"]
            );
        } else {
            assert_eq!(
                ws.find_session()
                    .expect("unrelated search retained")
                    .source_id(),
                session
            );
            assert_eq!(
                window(&mut ws).source_id,
                session,
                "unrelated fed view retained"
            );
        }
    }
}

#[test]
fn mounted_smb_identity_survives_initial_tab_duplicate_and_navigation() {
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, SmbIdentity, VolumeKind,
    };
    struct Probe;
    impl DriveProbe for Probe {
        fn probe(&self) -> DriveSnapshot {
            DriveSnapshot {
                entries: vec![DriveEntry {
                    root: "/mnt/team".into(),
                    label: "Team".into(),
                    kind: VolumeKind::Network,
                    media: quickthorn_platform::drives::MediaKind::Unknown,
                    access: DriveAccess::Reachable,
                    total_bytes: None,
                    available_bytes: None,
                    smb_identity: SmbIdentity::new("nas.example", "Team"),
                }],
                errors: vec![],
            }
        }
    }
    let drives = DriveCache::new(Box::new(Probe));
    drives.read();
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(
            quickthorn_testkit::FakeVfs::builder()
                .dir("/")
                .dir("/mnt/team")
                .dir("/mnt/team/child")
                .build(),
        ),
    );
    let root = VPath::parse("/mnt/team").expect("root");
    let mut ws =
        Workspace::new_with_drives(mounts, root, VPath::root(), drives).expect("workspace");
    let expected = |relative: &str| {
        Some(quickthorn_api::RemoteRouteIdentity::Smb {
            host: "nas.example".into(),
            share: "Team".into(),
            relative_path: relative.into(),
        })
    };
    assert_eq!(
        ws.column(PaneSide::Left).active().route(),
        PaneRoute::File {
            path: "/mnt/team".into(),
            remote: expected("")
        }
    );
    ws.new_tab(PaneSide::Left).expect("duplicate");
    ws.navigate(
        PaneSide::Left,
        VPath::parse("/mnt/team/child").expect("child"),
    )
    .expect("navigate");
    let saved = ws.session_snapshot();
    assert_eq!(
        saved.left.tabs[0].route,
        PaneRoute::File {
            path: "/mnt/team".into(),
            remote: expected("")
        }
    );
    assert_eq!(
        saved.left.tabs[1].route,
        PaneRoute::File {
            path: "/mnt/team/child".into(),
            remote: expected("child")
        }
    );
    assert_eq!(
        saved.left.tabs[1].history_back,
        vec![saved.left.tabs[0].route.clone()]
    );
}

#[test]
fn typed_gateway_preserves_catalogue_cursor_through_file_and_back() {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    let registry = build_registry().expect("registry");
    ws.browse_network(PaneSide::Left).expect("network");
    let server = PaneRoute::Server {
        host: "nas.example".into(),
        filter: String::new(),
        cursor: None,
    };
    quickthorn_core::handle_command(
        &mut ws,
        &registry,
        quickthorn_api::Command::NavigateRoute {
            pane: PaneSide::Left,
            route: server,
        },
    )
    .expect("typed server navigation");
    quickthorn_core::handle_command(
        &mut ws,
        &registry,
        quickthorn_api::Command::SetCatalogueCursor {
            pane: PaneSide::Left,
            cursor: Some("share:team".into()),
        },
    )
    .expect("stable row cursor");
    let before = ws.column(PaneSide::Left).active().route();
    assert!(matches!(&before, PaneRoute::Server { cursor: Some(key), .. } if key == "share:team"));
    ws.navigate(PaneSide::Left, VPath::root()).expect("file");
    ws.history_back().expect("back");
    assert_eq!(ws.column(PaneSide::Left).active().route(), before);
}

#[test]
fn catalogue_filter_preserves_cursor_and_history() {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    ws.browse_network(PaneSide::Left).expect("network");
    ws.set_catalogue_cursor(PaneSide::Left, Some("server:nas".into()))
        .expect("cursor");
    let history = ws.column(PaneSide::Left).active().history().back().to_vec();
    ws.quick_filter("nas").expect("catalogue filter");
    assert!(
        matches!(ws.column(PaneSide::Left).active().route(), PaneRoute::Network { filter, cursor: Some(key), .. } if filter == "nas" && key == "server:nas")
    );
    assert_eq!(ws.column(PaneSide::Left).active().history().back(), history);
}

/// Task 2.1: opening Network must not disturb the other pane, other tabs or focus.
fn ws_with_files() -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(
            quickthorn_testkit::FakeVfs::builder()
                .dir("/")
                .dir("/right")
                .file_with_content("/right/keep", b"keep".to_vec())
                .dir("/other")
                .file_with_content("/other/mine", b"mine".to_vec())
                .build(),
        ),
    );
    Workspace::new(
        mounts,
        VPath::root(),
        VPath::parse("/right").expect("right"),
    )
    .expect("ws")
}

fn wait_listing(ws: &Workspace, side: PaneSide) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if ws
            .column(side)
            .active()
            .file()
            .expect("file route")
            .session()
            .is_complete()
        {
            return;
        }
        std::thread::yield_now();
    }
    panic!("listing never completed");
}

#[test]
fn browse_network_leaves_the_opposite_pane_and_unrelated_tabs_untouched() {
    let mut ws = ws_with_files();
    let registry = build_registry().expect("registry");
    // Left gets a second, unrelated file tab with its own selection.
    ws.navigate(PaneSide::Left, VPath::parse("/other").expect("other"))
        .expect("nav");
    wait_listing(&ws, PaneSide::Left);
    registry
        .dispatch(&mut ws, "cursor.first", json!(null))
        .expect("cursor");
    registry
        .dispatch(&mut ws, "cursor.down", json!(null))
        .expect("first content row");
    registry
        .dispatch(&mut ws, "select.toggle", json!(null))
        .expect("select");
    let left_file_tab = ws.column(PaneSide::Left).active().id();
    let left_selection = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("f")
        .selection()
        .clone();
    assert_eq!(left_selection.len(), 1);
    // Right pane: own selection and cursor.
    registry
        .dispatch(&mut ws, "panel.switch", json!(null))
        .expect("switch");
    assert_eq!(ws.active_side(), PaneSide::Right);
    wait_listing(&ws, PaneSide::Right);
    registry
        .dispatch(&mut ws, "cursor.first", json!(null))
        .expect("cursor");
    registry
        .dispatch(&mut ws, "cursor.down", json!(null))
        .expect("first content row");
    registry
        .dispatch(&mut ws, "select.toggle", json!(null))
        .expect("select");
    let right_tab = ws.column(PaneSide::Right).active().id();
    let right_route = ws.column(PaneSide::Right).active().route();
    let right_selection = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("f")
        .selection()
        .clone();
    let right_cursor = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("f")
        .cursor();
    let right_tabs = ws.column(PaneSide::Right).tabs().len();
    assert_eq!(right_selection.len(), 1);
    // Browse network navigates the left pane's active tab in place
    // (UX-17), so give it a second tab and keep the marked one unrelated.
    ws.new_tab(PaneSide::Left).expect("second left tab");

    registry
        .dispatch(&mut ws, "locations.browse_network", json!({"pane":"left"}))
        .expect("browse network");

    assert_eq!(
        ws.column(PaneSide::Right).tabs().len(),
        right_tabs,
        "opposite pane tab count"
    );
    assert_eq!(
        ws.column(PaneSide::Right).active().id(),
        right_tab,
        "opposite pane tab identity"
    );
    assert_eq!(
        ws.column(PaneSide::Right).active().route(),
        right_route,
        "opposite pane route"
    );
    assert_eq!(
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("f")
            .selection(),
        &right_selection,
        "opposite pane selection"
    );
    assert_eq!(
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("f")
            .cursor(),
        right_cursor,
        "opposite pane cursor"
    );
    assert_eq!(
        ws.active_side(),
        PaneSide::Right,
        "browse of the other pane must not steal focus"
    );
    let unrelated = ws
        .column(PaneSide::Left)
        .tabs()
        .iter()
        .find(|t| t.id() == left_file_tab)
        .expect("unrelated left tab retained");
    assert_eq!(
        unrelated.file().expect("f").selection(),
        &left_selection,
        "unrelated file tab selection"
    );
}

#[test]
fn live_catalogue_navigation_keeps_history_bounded_and_walks_both_ways() {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("ws");
    ws.browse_network(PaneSide::Left).expect("network");
    let mut pushed = vec![ws.column(PaneSide::Left).active().route()];
    for i in 0..200u32 {
        let route = PaneRoute::Server {
            host: format!("nas{i}.example"),
            filter: String::new(),
            cursor: Some(format!("share:{i}")),
        };
        ws.navigate_route(PaneSide::Left, route.clone())
            .expect("server");
        pushed.push(route);
    }
    let back = ws.column(PaneSide::Left).active().history().back().to_vec();
    assert!(
        back.len() < pushed.len() - 1,
        "catalogue back stack must be bounded, held {} of {} visited routes",
        back.len(),
        pushed.len() - 1
    );
    let visited = &pushed[..pushed.len() - 1];
    assert_eq!(
        back.as_slice(),
        &visited[visited.len() - back.len()..],
        "bounded stack keeps the most recent catalogue routes"
    );
    let current = pushed.last().expect("current").clone();
    ws.history_back().expect("back");
    assert_eq!(
        ws.column(PaneSide::Left).active().route(),
        *back.last().expect("back target")
    );
    ws.history_forward().expect("forward");
    assert_eq!(ws.column(PaneSide::Left).active().route(), current);
}
