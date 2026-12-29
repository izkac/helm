use quickthorn_api::{NetworkRouteView, PaneRoute, RemoteRouteIdentity};
use quickthorn_core::{Session, SessionStore, TabSession};

#[test]
fn session_routes_v2_round_trip_and_legacy_reads() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::at(dir.path().join("session.toml"));
    let mut session = Session {
        quick_view_enabled: true,
        ..Session::default()
    };
    session.left.tabs[0].route = PaneRoute::File {
        path: "/mnt/team/reports".into(),
        remote: Some(RemoteRouteIdentity::Smb {
            host: "nas.example".into(),
            share: "Team".into(),
            relative_path: "reports".into(),
        }),
    };
    session.left.tabs[0].cursor_name = Some("budget.csv".into());
    session.left.tabs[0].selected_names = vec!["budget.csv".into()];
    session.left.tabs[0].sort_key = quickthorn_api::SortKey::Size;
    session.left.tabs[0].show_hidden = true;
    session.left.tabs[0].history_back = vec![PaneRoute::Network {
        view: NetworkRouteView::Nearby,
        filter: "nas".into(),
        cursor: Some("server:nas.example".into()),
    }];
    session.right.tabs.push(TabSession {
        route: PaneRoute::Server {
            host: "nas.example".into(),
            filter: "team".into(),
            cursor: Some("share:team".into()),
        },
        ..TabSession::default()
    });
    session.right.active_tab = 1;
    let encoded = store.encode_v2(&session).unwrap();
    assert!(encoded.contains("version = 2"));
    store.save(&session).unwrap();
    assert_eq!(store.load().unwrap(), session);
    store.save(&session).unwrap();
    assert_eq!(store.load().unwrap(), session);
    std::fs::write(store.path(), "version = 1\n[[left.tabs]]\npath = '/legacy'\nhistory_back = ['/older']\ncursor_name = 'x'\nshow_hidden = true\n").unwrap();
    let legacy = store.load().unwrap();
    assert_eq!(legacy.left.tabs[0].route, PaneRoute::file("/legacy"));
    assert_eq!(
        legacy.left.tabs[0].history_back,
        vec![PaneRoute::file("/older")]
    );
    assert!(legacy.left.tabs[0].show_hidden);
    assert_eq!(legacy.left.tabs[0].cursor_name.as_deref(), Some("x"));
}

#[test]
fn session_routes_v2_rejects_unknown_and_malformed_routes() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::at(dir.path().join("session.toml"));
    for route in [
        "kind = 'unknown'",
        "kind = 'server'\nhost = 'user@nas'\nfilter = ''",
        "kind = 'file'\npath = '/a'\npassword = 'secret'",
    ] {
        std::fs::write(
            store.path(),
            format!("version = 2\n[[left.tabs]]\n[left.tabs.route]\n{route}\n"),
        )
        .unwrap();
        assert!(store.load().is_err(), "accepted {route}");
    }
}

#[test]
fn session_routes_v2_bounds_history_and_preserves_existing_store_on_refused_save() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::at(dir.path().join("session.toml"));
    let history: Vec<_> = (0..137)
        .map(|i| PaneRoute::file(format!("/entry-{i}")))
        .collect();
    let mut session = Session::default();
    session.left.tabs[0].history_back = history.clone();
    session.left.tabs[0].history_forward = history.clone();
    let encoded = store.encode_v2(&session).unwrap();
    std::fs::write(store.path(), &encoded).unwrap();
    let loaded = store.load().unwrap();
    let expected = &history[history.len() - 100..];
    assert_eq!(loaded.left.tabs[0].history_back, expected);
    assert_eq!(loaded.left.tabs[0].history_forward, expected);
    store.save(&loaded).unwrap();
    assert_eq!(store.load().unwrap(), loaded);
    for source in ["version = 99\n", "version = ["] {
        std::fs::write(store.path(), source).unwrap();
        assert!(store.load().is_err());
        assert!(store.save(&Session::default()).is_err());
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), source);
    }
}

#[test]
fn session_routes_v2_route_without_version_two_is_not_a_legacy_path() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::at(dir.path().join("session.toml"));
    for prefix in ["version = 1\n", ""] {
        let source = format!(
            "{prefix}[[left.tabs]]\n[left.tabs.route]\nkind = 'network'\nview = 'nearby'\n"
        );
        std::fs::write(store.path(), &source).unwrap();
        assert!(
            store.load().is_err(),
            "typed route without v2 must not become root"
        );
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), source);
    }
}

#[test]
fn session_routes_v2_review_unreadable_bytes_are_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::at(dir.path().join("session.toml"));
    let original = b"version = 1\n\xff\xfe";
    std::fs::write(store.path(), original).unwrap();
    let result = store.save(&Session::default());
    assert!(
        matches!(result, Err(quickthorn_core::SessionError::Io { .. })),
        "unreadable store must fail with Io, got {result:?}"
    );
    assert_eq!(std::fs::read(store.path()).unwrap(), original);
}

fn assert_typed_remote_decoy_refused(position: &str) -> Result<(), Box<dyn std::error::Error>> {
    use quickthorn_core::Workspace;
    use quickthorn_vfs::{MountTable, VPath};
    use std::sync::Arc;
    let dir = tempfile::tempdir()?;
    let store = SessionStore::at(dir.path().join("session.toml"));
    let remote = PaneRoute::File {
        path: "/mnt/team".into(),
        remote: Some(RemoteRouteIdentity::Smb {
            host: "nas.example".into(),
            share: "Team".into(),
            relative_path: "".into(),
        }),
    };
    let mut session = Session::default();
    session.left.tabs[0].cursor_name = Some("budget.csv".into());
    session.left.tabs[0].selected_names = vec!["budget.csv".into()];
    match position {
        "current" => session.left.tabs[0].route = remote,
        "back" => session.left.tabs[0].history_back.push(remote),
        "forward" => session.left.tabs[0].history_forward.push(remote),
        _ => unreachable!("fixture position"),
    }
    let encoded = store.encode_v2(&session)?;
    std::fs::write(store.path(), &encoded)?;
    let local_decoy = quickthorn_testkit::FakeVfs::builder()
        .dir("/")
        .dir("/mnt")
        .dir("/mnt/team")
        .file_with_content("/mnt/team/budget.csv", b"unrelated local document".to_vec())
        .file_with_content("/budget.csv", b"unrelated root document".to_vec())
        .build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(local_decoy));
    let mut workspace = Workspace::open_from_session(mounts, store.clone(), VPath::root())?;
    if position == "back" {
        assert!(
            workspace.history_back().is_err(),
            "unmounted remote history cannot become local"
        );
    } else if position == "forward" {
        assert!(
            workspace.history_forward().is_err(),
            "unmounted remote history cannot become local"
        );
    }
    let tab = workspace.column(quickthorn_core::PaneSide::Left).active();
    if position == "current" {
        // remote-recovery task 2.3: a typed remote route with no registered
        // location becomes Unavailable — retaining the SAME endpoint
        // identity, destination and basename intent it saved — instead of
        // opening the local decoy at the same VPath (the superseded
        // safe-root fallback both risked that AND dropped the cursor/
        // selection; the Unavailable contract does neither).
        assert!(
            tab.file().is_err(),
            "remote current must never open the local decoy path: no live listing exists at all"
        );
        let route = tab.route();
        let quickthorn_api::PaneRoute::Unavailable {
            path,
            remote: retained_remote,
            cause,
            has_cached_context,
        } = &route
        else {
            return Err(format!("expected the tab to become Unavailable, got {route:?}").into());
        };
        let tab_id = tab.id();
        assert_eq!(
            path.as_str(),
            "/mnt/team",
            "the destination intent is retained verbatim"
        );
        assert_eq!(
            retained_remote,
            &Some(RemoteRouteIdentity::Smb {
                host: "nas.example".into(),
                share: "Team".into(),
                relative_path: "".into(),
            }),
            "the typed endpoint identity is retained, never dropped or guessed anew"
        );
        assert_eq!(cause, &quickthorn_api::UnavailableCause::UnreachableHost);
        assert!(!has_cached_context, "a cold restore invents no cached rows");

        // Basename intent is RETAINED, never resolved against the decoy —
        // the stronger guarantee this contract makes over the superseded
        // fallback, which dropped the cursor/selection instead.
        let snapshot = workspace.session_snapshot();
        let restored = &snapshot.left.tabs[0];
        assert_eq!(restored.cursor_name.as_deref(), Some("budget.csv"));
        assert_eq!(restored.selected_names, vec!["budget.csv".to_owned()]);

        // Direct proof no local resolution occurred: the query panels poll
        // for rows refuses instead of ever serving the decoy's contents.
        let registry = quickthorn_core::build_registry()?;
        let keymap = quickthorn_core::default_keymap()?;
        match quickthorn_core::handle_query(
            Some(&mut workspace),
            &registry,
            &keymap,
            quickthorn_api::Query::ListWindow {
                tab: tab_id,
                offset: 0,
                len: 16,
            },
        ) {
            Ok(result) => {
                return Err(format!(
                    "ListWindow must refuse an unavailable tab, never serve the decoy's \
                     contents, got {result:?}"
                )
                .into())
            }
            Err(err) => assert!(
                matches!(
                    err.kind,
                    quickthorn_api::ApiErrorKind::UnavailableRoute { .. }
                ),
                "got {err:?}"
            ),
        }
    } else {
        assert_eq!(
            tab.file()?.path(),
            &VPath::root(),
            "remote {position} must never open the local decoy path"
        );
        assert_eq!(
            tab.file()?.session().path(),
            &VPath::root(),
            "no decoy listing is opened"
        );
    }
    assert_eq!(std::fs::read_to_string(store.path())?, encoded);
    Ok(())
}

#[test]
fn session_routes_v2_review_remote_current_cannot_open_local_decoy() {
    assert_typed_remote_decoy_refused("current").unwrap();
}
#[test]
fn session_routes_v2_review_remote_back_cannot_become_local_history() {
    assert_typed_remote_decoy_refused("back").unwrap();
}
#[test]
fn session_routes_v2_review_remote_forward_cannot_become_local_history() {
    assert_typed_remote_decoy_refused("forward").unwrap();
}

#[test]
fn session_routes_v2_migration_backup_and_interrupted_retry() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::at(dir.path().join("session.toml"));
    let backup = dir.path().join("session.toml.v1.bak");
    let original = "# retain original comments\n[[left.tabs]]\npath = '/legacy'\n";
    std::fs::write(store.path(), original).unwrap();
    let session = store.load().unwrap();
    // An interrupted temporary write must leave the legacy store readable.
    let tmp = dir.path().join("session.toml.tmp");
    std::fs::create_dir(&tmp).unwrap();
    assert!(store.save(&session).is_err());
    assert_eq!(std::fs::read_to_string(store.path()).unwrap(), original);
    std::fs::remove_dir(&tmp).unwrap();
    // A partial backup temp is replaceable; an unrelated published backup is not.
    std::fs::write(dir.path().join("session.toml.v1.bak.tmp"), "partial").unwrap();
    std::fs::write(&backup, "unrelated").unwrap();
    assert!(store.save(&session).is_err());
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), "unrelated");
    assert_eq!(std::fs::read_to_string(store.path()).unwrap(), original);
    std::fs::remove_file(&backup).unwrap();
    let backup_tmp = dir.path().join("session.toml.v1.bak.tmp");
    std::fs::remove_file(&backup_tmp).unwrap();
    std::fs::create_dir(&backup_tmp).unwrap();
    assert!(store.save(&session).is_err());
    assert_eq!(std::fs::read_to_string(store.path()).unwrap(), original);
    assert!(!backup.exists());
    std::fs::remove_dir(&backup_tmp).unwrap();
    store.save(&session).unwrap();
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
    assert!(std::fs::read_to_string(store.path())
        .unwrap()
        .contains("version = 2"));
    assert_eq!(SessionStore::at(store.path()).load().unwrap(), session);
    // Retry after the backup was published but before session replacement.
    std::fs::write(store.path(), original).unwrap();
    store.save(&session).unwrap();
    store.save(&Session::default()).unwrap();
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
}

#[test]
fn session_routes_v2_invalid_route_save_cannot_persist_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::at(dir.path().join("session.toml"));
    store.save(&Session::default()).unwrap();
    let original = std::fs::read(store.path()).unwrap();
    let mut session = Session::default();
    session.left.tabs[0].route = PaneRoute::Server {
        host: "user:password@nas.example".into(),
        filter: String::new(),
        cursor: None,
    };
    assert!(store.save(&session).is_err());
    assert_eq!(std::fs::read(store.path()).unwrap(), original);
    assert!(!dir.path().join("session.toml.tmp").exists());
}

/// Task 2.3 wiring: a LIVE workspace — file pane on the left, catalogue on the
/// right — must save a version-2 store through its own session writer and give
/// both routes back on restart. The fixture VFS contains only the left folder,
/// so any attempt to resolve the catalogue against the filesystem falls back to
/// the safe root and the route assertions below fail.
#[test]
fn session_routes_v2_live_catalogue_and_file_panes_survive_a_restart() {
    use quickthorn_core::{build_registry, PaneSide, Workspace};
    use quickthorn_vfs::{MountTable, VPath};
    use std::sync::Arc;

    let fixture = || {
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(
                quickthorn_testkit::FakeVfs::builder()
                    .dir("/")
                    .dir("/left")
                    .file_with_content("/left/alpha.txt", b"alpha".to_vec())
                    .build(),
            ),
        );
        mounts
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.toml");
    let left_root = VPath::parse("/left").unwrap();

    let mut ws = Workspace::new(fixture(), left_root.clone(), left_root.clone()).unwrap();
    ws.set_session_store(SessionStore::at(&path));
    let registry = build_registry().unwrap();
    registry
        .dispatch(
            &mut ws,
            "locations.browse_network",
            serde_json::json!({"pane":"right"}),
        )
        .unwrap();
    let server = PaneRoute::Server {
        host: "nas.example".into(),
        filter: "team".into(),
        cursor: Some("share:team".into()),
    };
    ws.navigate_route(PaneSide::Right, server.clone()).unwrap();
    let saved_left = ws.column(PaneSide::Left).active().route();
    let saved_history = ws
        .column(PaneSide::Right)
        .active()
        .history()
        .back()
        .to_vec();
    assert!(
        !saved_history.is_empty(),
        "the catalogue must have walked at least one route for this test to prove history"
    );
    ws.flush_session()
        .expect("a live workspace saves its routes");
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(
        written.contains("version = 2"),
        "a live save writes the version-2 store, got {written}"
    );
    drop(ws);

    let restarted =
        Workspace::open_from_session(fixture(), SessionStore::at(&path), VPath::root()).unwrap();
    let right = restarted.column(PaneSide::Right).active();
    assert_eq!(right.route(), server, "the catalogue route comes back");
    assert!(
        right.file().is_err(),
        "a restored catalogue owns no file listing"
    );
    assert_eq!(
        right.history().back(),
        saved_history.as_slice(),
        "bounded catalogue history survives the restart"
    );
    let left = restarted.column(PaneSide::Left).active();
    assert_eq!(
        left.route(),
        saved_left,
        "the file pane restores its own route, not a fallback"
    );
    assert_eq!(
        left.file().expect("file route").path(),
        &left_root,
        "the file pane still owns a real listing"
    );
}
