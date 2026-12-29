//! Held failing tests for the OpenSpec change `workspace-network-recovery`
//! (group 1, task 1.2): they define the targets the implementing groups land.
//!
//! `unavailable_restored_remote_tab_refuses_stale_file_actions` landed with
//! group 2 (task 2.3), `deliberate_disconnect_retains_destination_intent_without_reconnect`
//! landed with group 2 (task 2.5), and `slow_remote_connect_does_not_hold_local_restore`
//! landed with group 3 (task 3.1, `Workspace::begin_auto_reconnect` +
//! `poll_auto_reconnect`) — none is `#[ignore]`d any more.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, PaneRoute, Query, QueryResult, RemoteRouteIdentity, UnavailableCause,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, AutoReconnectOptions,
    ConnectionKind, ConnectionStore, PaneSession, PaneSide, SavedConnection, Session, SessionStore,
    TabSession, TaggedEvent, Workspace, WorkspaceRestoreReport,
};
use quickthorn_platform::credentials::{
    sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
};
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{LocalProvider, MountTable, VPath, VfsProvider};
use serde_json::Value;

/// How long a test waits for restore to finish *while the remote connect is
/// still held* before concluding local readiness is hostage to the remote
/// attempt. Generous on purpose: the assertion is about blocking structure,
/// not about a tight timing budget.
const LOCAL_READINESS_POLL: Duration = Duration::from_secs(3);
/// Escape hatch for joining the restore thread after the held endpoint is
/// released: releasing fails the connect fast, but the attempt's own SFTP
/// budget (60 s) is the worst case if the release path ever regresses.
const RESTORE_JOIN_BUDGET: Duration = Duration::from_secs(90);

fn local_workspace(root: &std::path::Path) -> Workspace {
    let provider =
        Arc::new(LocalProvider::new(root.to_path_buf())) as Arc<dyn VfsProvider + Send + Sync>;
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    Workspace::new(mounts, VPath::root(), VPath::root()).expect("local workspace")
}

/// One saved SFTP record per unique endpoint, flagged for auto-reconnect,
/// plus the credential the connect needs to reach the network at all.
fn seed_auto_reconnect_record(
    workspace: &mut Workspace,
    nickname: &str,
    host: &str,
    port: u16,
) -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("connection store tempdir");
    let store = ConnectionStore::at(directory.path().join("connections.toml"));
    store
        .save(SavedConnection {
            id: String::new(),
            nickname: nickname.to_owned(),
            kind: ConnectionKind::Sftp,
            host: host.to_owned(),
            port,
            username: FIXTURE_USER.to_owned(),
            remote_root: Some("/".to_owned()),
            share: None,
            auto_reconnect: true,
            auth: Default::default(),
        })
        .expect("save connection");
    workspace.set_connection_store(store);

    let credentials = Arc::new(FakeCredentialStore::new());
    credentials
        .set(
            SFTP_SERVICE,
            &sftp_account(FIXTURE_USER, host, port),
            FIXTURE_PASS,
        )
        .expect("seed fixture credential");
    workspace.set_credential_store(credentials);
    directory
}

fn save_session(directory: &std::path::Path, session: &Session) -> SessionStore {
    let store = SessionStore::at(directory.join("session.toml"));
    store.save(session).expect("save session fixture");
    store
}

fn default_right_pane() -> PaneSession {
    PaneSession {
        active_tab: 0,
        tabs: vec![TabSession::default()],
    }
}

/// workspace-session delta, scenario "A slow remote does not hold local
/// restore": a saved remote connect that stays pending MUST NOT delay local
/// tabs becoming usable.
///
/// The held fixture is a TCP listener that accepts the SSH client and then
/// never speaks: the SFTP connect stays pending until `release` drops the
/// accepted session, which fails the connect. Restore runs on its own thread;
/// the test asserts it completes *before* the release.
#[test]
fn slow_remote_connect_does_not_hold_local_restore() {
    let local = tempfile::tempdir().expect("local tempdir");
    std::fs::create_dir_all(local.path().join("local")).expect("seed local dir");
    std::fs::write(local.path().join("local/notes.txt"), b"notes").expect("seed local file");
    let mut workspace = local_workspace(local.path());

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind held-connect listener");
    let port = listener.local_addr().expect("listener addr").port();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let holder = thread::spawn(move || {
        listener.set_nonblocking(true).expect("nonblocking");
        let mut held = Vec::new();
        loop {
            match listener.accept() {
                Ok((stream, _)) => held.push(stream),
                Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => panic!("held-connect listener accept failed: {err}"),
            }
            if release_rx.try_recv().is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        // Dropping every accepted session fails the pending connect (EOF/RST).
        drop(held);
    });

    let nickname = "Held Vault";
    let _connections_directory =
        seed_auto_reconnect_record(&mut workspace, nickname, "127.0.0.1", port);
    let session_directory = tempfile::tempdir().expect("session store tempdir");
    let session_store = save_session(
        session_directory.path(),
        &Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: PaneRoute::file("/local".to_owned()),
                    ..TabSession::default()
                }],
            },
            right: default_right_pane(),
        },
    );

    let (done_tx, done_rx) =
        mpsc::channel::<(Workspace, quickthorn_core::Result<WorkspaceRestoreReport>)>();
    let restore = thread::spawn(move || {
        let report = workspace.restore_session_with_auto_reconnect(
            session_store,
            VPath::root(),
            Some(&AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            }),
        );
        let _ = done_tx.send((workspace, report));
    });

    let poll_start = Instant::now();
    let completed_while_held_outcome = loop {
        match done_rx.try_recv() {
            Ok(outcome) => break Some(outcome),
            Err(mpsc::TryRecvError::Empty) => {
                if poll_start.elapsed() >= LOCAL_READINESS_POLL {
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                panic!("restore thread died without reporting")
            }
        }
    };

    // Release the held connect whether or not the assertion below will fail,
    // so the restore thread can always settle and join.
    release_tx.send(()).expect("release held connect");
    holder.join().expect("holder thread");
    let completed_while_held = completed_while_held_outcome.is_some();
    let (mut workspace, report) = match completed_while_held_outcome {
        Some(outcome) => outcome,
        None => done_rx
            .recv_timeout(RESTORE_JOIN_BUDGET)
            .expect("restore must settle once the held connect is released"),
    };
    restore.join().expect("restore thread");
    assert!(
        completed_while_held,
        "local restore must complete while the saved remote connect is still held; \
         today restore awaits the remote attempt before opening any tab"
    );

    let _report = report.expect("restore stays non-fatal");

    let tab = workspace.column(PaneSide::Left).active();
    assert_eq!(
        tab.file().expect("local file tab").path(),
        &VPath::parse("/local").expect("local path"),
        "the local tab must restore at its saved path"
    );

    // task 3.1: this is the deliberate rewrite of the original body's
    // contradiction. That version asserted BOTH that restore returns while
    // the connect is still held (`completed_while_held`, just proven above
    // — the heart of this test, and untouched) AND that the SAME return
    // value's `report.auto_reconnect.failures` already names `nickname` —
    // but that failure only exists once the held listener is released,
    // which happens AFTER restore already returned. A synchronous return
    // cannot carry an outcome that has not happened yet; the two could not
    // both hold. The connection-manager delta says failures "MUST remain
    // available to the caller as a bounded, secret-free report" —
    // available, not necessarily in the synchronous return — so the honest
    // fix reads the settled outcome AFTER release, from the retained core
    // fact `Workspace::poll_auto_reconnect` exposes (the same read
    // `remote_pane_identity.rs`'s rewritten auto-reconnect tests use), not
    // from `report`. Assertion 1 (`completed_while_held`) is UNCHANGED.
    let settle_deadline = Instant::now() + RESTORE_JOIN_BUDGET;
    let settled = loop {
        let settled = workspace.poll_auto_reconnect();
        if !settled.failures.is_empty() {
            break settled;
        }
        assert!(
            Instant::now() < settle_deadline,
            "the released connect must settle"
        );
        thread::sleep(Duration::from_millis(5));
    };
    assert!(
        settled.failures.iter().any(|(name, _)| name == nickname),
        "the released-then-failed reconnect must be reported, got {:?}",
        settled.failures
    );

    // Local listing and commands are usable: the listing enumerates the
    // fixture entry and a cursor command dispatch succeeds against it.
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let deadline = Instant::now() + Duration::from_secs(30);
    let listed = loop {
        let tab_id = match handle_query(Some(&mut workspace), &registry, &keymap, Query::Workspace)
            .expect("workspace query")
        {
            QueryResult::Workspace(snapshot) => snapshot.left.active_tab,
            other => panic!("expected QueryResult::Workspace, got {other:?}"),
        };
        match handle_query(
            Some(&mut workspace),
            &registry,
            &keymap,
            Query::ListWindow {
                tab: tab_id,
                offset: 0,
                len: 16,
            },
        )
        .expect("list window query")
        {
            QueryResult::Window(window) if window.complete => {
                break window.rows.iter().any(|row| row.name == "notes.txt")
            }
            QueryResult::Window(_) => {
                assert!(Instant::now() < deadline, "local listing must settle");
                thread::sleep(Duration::from_millis(5));
            }
            other => panic!("expected QueryResult::Window, got {other:?}"),
        }
    };
    assert!(listed, "the restored local listing must contain notes.txt");
    handle_command(
        &mut workspace,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "cursor.to".to_owned(),
            args: serde_json::json!({ "index": 0 }),
        },
    )
    .expect("a local pane command must dispatch while the remote outcome is only a report");
}

/// frontend-api delta, scenario "Unavailable route rejects stale file
/// actions": a restored remote tab whose provider cannot be reached MUST keep
/// its destination intent and refuse file actions with a typed unavailable
/// error, never resolve them against a local listing.
///
/// The fixture plants a LOCAL decoy at the same VPath the saved remote route
/// names, with a file whose basename matches the saved cursor/selection — the
/// collision the restore guard exists for.
#[test]
fn unavailable_restored_remote_tab_refuses_stale_file_actions() {
    const REMOTE_PATH: &str = "/remote/sftp/host.test/22/alice/team";
    let local = tempfile::tempdir().expect("local tempdir");
    let collision = local.path().join("remote/sftp/host.test/22/alice/team");
    std::fs::create_dir_all(&collision).expect("create local collision");
    std::fs::write(collision.join("decoy.txt"), b"local").expect("write local decoy");
    std::fs::create_dir_all(local.path().join("dest")).expect("create destination");

    let provider = Arc::new(LocalProvider::new(local.path().to_path_buf()))
        as Arc<dyn VfsProvider + Send + Sync>;
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::clone(&provider));
    let mut workspace = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    let engine = quickthorn_ops::Engine::new(provider, workspace.job_event_sink());
    workspace.attach_engine(Arc::new(engine));

    let session_directory = tempfile::tempdir().expect("session store tempdir");
    let session_store = save_session(
        session_directory.path(),
        &Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: PaneRoute::file(REMOTE_PATH.to_owned()),
                    cursor_name: Some("decoy.txt".to_owned()),
                    selected_names: vec!["decoy.txt".to_owned()],
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: PaneRoute::file("/dest".to_owned()),
                    ..TabSession::default()
                }],
            },
        },
    );

    workspace
        .restore_session_with_auto_reconnect(session_store, VPath::root(), None)
        .expect("failed remote restore stays non-fatal");

    // Destination intent survives the outage: the tab still names the remote
    // destination instead of silently presenting the safe local root.
    let snapshot = workspace.session_snapshot();
    let restored = &snapshot.left.tabs[0].route;
    assert_eq!(
        restored.file_path(),
        Some(REMOTE_PATH),
        "an unavailable remote route must retain its destination intent, got {restored:?}"
    );

    // A file action against the unavailable tab is refused as unavailable —
    // never resolved against the local decoy listing. Strengthened (task
    // 2.3) from the original placeholder text-match to the real typed
    // variant: this saved route carried no typed remote identity (a bare
    // legacy `/remote/sftp` path), so restore cannot guess an endpoint and
    // the cause is specifically `UnresolvedEndpoint` — never `NothingChosen`
    // or `NotFileRoute`, and never a guessed `UnreachableHost`.
    let registry = build_registry().expect("registry");
    let err = handle_command(
        &mut workspace,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "file.copy".to_owned(),
            args: Value::Null,
        },
    )
    .expect_err("copy against an unavailable remote route must be refused");
    assert_eq!(
        err.kind,
        quickthorn_api::ApiErrorKind::UnavailableRoute {
            cause: quickthorn_api::UnavailableCause::UnresolvedEndpoint
        },
        "expected the typed unavailable-route refusal with the unresolved-endpoint cause, got {err:?}"
    );
    assert!(
        err.reason.contains("unavailable"),
        "expected a typed unavailable-route refusal, got {err:?}"
    );
    assert!(
        !local.path().join("dest/decoy.txt").exists(),
        "the stale selection must never resolve against the local decoy"
    );
}

/// remote-recovery delta, scenario "Deliberate disconnect": explicitly
/// disconnecting a location with an open tab leaves the tab Unavailable with
/// its destination intent retained, and does not reconnect on its own.
///
/// task 2.5 corrected this test's own assertions (not the behavior it
/// targets): a tab that becomes `TabState::Unavailable` never satisfies
/// `Tab::file()` again — `.file()` is the choke point every file command
/// funnels through refusing an unavailable route (task 2.1) — so the
/// original body's `.file().map(...).ok()` check, written before the core
/// Unavailable state existed, could never observe the retained destination
/// through `.file()`. `Tab::route()` is the correct read for a state that is
/// deliberately not a live listing.
#[test]
fn deliberate_disconnect_retains_destination_intent_without_reconnect() {
    let server = FixtureServer::start(&[(
        "team",
        FixtureNode::Dir(&[("marker.txt", FixtureNode::File(b"remote"))]),
    )]);
    let local = tempfile::tempdir().expect("local tempdir");
    let mut workspace = local_workspace(local.path());
    let nickname = "Deliberate Vault";
    let _connections_directory = seed_auto_reconnect_record(
        &mut workspace,
        nickname,
        &server.addr().ip().to_string(),
        server.addr().port(),
    );

    let location_id = workspace
        .connect_saved(
            nickname,
            &AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            },
        )
        .expect("connect saved record");
    let remote_root = VPath::from_os_path(
        &workspace
            .list_locations(false)
            .into_iter()
            .find(|location| location.id == location_id)
            .expect("registered remote location")
            .root,
    )
    .expect("remote root VPath");
    workspace
        .open_location(&location_id, PaneSide::Left)
        .expect("open remote location");
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("remote file tab")
            .path(),
        &remote_root,
        "fixture: the tab stands on the remote root before disconnect"
    );

    workspace
        .disconnect_location(&location_id)
        .expect("deliberate disconnect");

    assert!(
        workspace.column(PaneSide::Left).active().file().is_err(),
        "a deliberately disconnected tab must refuse file actions like any \
         other Unavailable route — never keep serving a live listing over a \
         mount that was just unmounted"
    );
    assert_eq!(
        workspace.column(PaneSide::Left).active().route(),
        PaneRoute::Unavailable {
            path: remote_root.display().into(),
            remote: Some(RemoteRouteIdentity::Sftp {
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                username: FIXTURE_USER.to_owned(),
                root: "/".to_owned(),
                relative_path: String::new(),
            }),
            cause: UnavailableCause::DeliberateDisconnect,
            has_cached_context: false,
        },
        "deliberate disconnect must retain the remote destination intent, \
         with its identity and a DeliberateDisconnect cause, instead of \
         redirecting the tab to a local root"
    );
    assert!(
        !workspace
            .list_locations(false)
            .iter()
            .any(|location| location.id == location_id),
        "deliberate disconnect must stay disconnected until an explicit connect"
    );
}

/// Native 6.2: the desktop pane only re-queries Unavailable on
/// `Event::RecoveryChanged`. Converting a live tab in place without
/// publishing that event leaves Query::Workspace correct and the DOM
/// still showing a listing.
#[test]
fn deliberate_disconnect_publishes_recovery_changed() {
    let server = FixtureServer::start(&[(
        "team",
        FixtureNode::Dir(&[("marker.txt", FixtureNode::File(b"remote"))]),
    )]);
    let local = tempfile::tempdir().expect("local tempdir");
    let mut workspace = local_workspace(local.path());
    let nickname = "Evented Vault";
    let _connections_directory = seed_auto_reconnect_record(
        &mut workspace,
        nickname,
        &server.addr().ip().to_string(),
        server.addr().port(),
    );
    let location_id = workspace
        .connect_saved(
            nickname,
            &AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            },
        )
        .expect("connect saved record");
    workspace
        .open_location(&location_id, PaneSide::Left)
        .expect("open remote location");

    let events = workspace.subscribe();
    let _ = events.drain();
    workspace
        .disconnect_location(&location_id)
        .expect("deliberate disconnect");

    let deadline = Instant::now() + Duration::from_millis(500);
    let mut seen = Vec::new();
    loop {
        seen.extend(
            events
                .drain()
                .into_iter()
                .filter(|event| matches!(event, TaggedEvent::RecoveryChanged { .. })),
        );
        if !seen.is_empty() || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !seen.is_empty(),
        "converting a live tab to Unavailable on deliberate disconnect must \
         publish RecoveryChanged so the desktop pane can re-query; got {seen:?}"
    );
}

/// remote-recovery delta: "Forgetting a saved record MUST NOT erase an open
/// remote route." Preserved from the connections slice, extended to the
/// Unavailable shape task 2.5 introduces: a tab left Unavailable by a
/// deliberate disconnect keeps its destination intent verbatim after the
/// saved record that named it is forgotten.
#[test]
fn forgetting_the_saved_record_does_not_erase_the_tabs_unavailable_route() {
    let server = FixtureServer::start(&[(
        "team",
        FixtureNode::Dir(&[("marker.txt", FixtureNode::File(b"remote"))]),
    )]);
    let local = tempfile::tempdir().expect("local tempdir");
    let mut workspace = local_workspace(local.path());
    let nickname = "Forgettable Vault";
    let _connections_directory = seed_auto_reconnect_record(
        &mut workspace,
        nickname,
        &server.addr().ip().to_string(),
        server.addr().port(),
    );

    let location_id = workspace
        .connect_saved(
            nickname,
            &AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            },
        )
        .expect("connect saved record");
    workspace
        .open_location(&location_id, PaneSide::Left)
        .expect("open remote location");
    workspace
        .disconnect_location(&location_id)
        .expect("deliberate disconnect");
    let unavailable_route_before = workspace.column(PaneSide::Left).active().route();
    let quickthorn_api::PaneRoute::Unavailable { .. } = &unavailable_route_before else {
        panic!(
            "fixture: the tab must be Unavailable before forget, got {:?}",
            unavailable_route_before
        );
    };

    let saved_record_id = workspace
        .list_saved_connections()
        .expect("list saved connections")
        .into_iter()
        .find(|record| record.nickname == nickname)
        .expect("the seeded record is still listed")
        .id;
    workspace
        .forget_saved_connection(&saved_record_id)
        .expect("forget the saved record");

    assert_eq!(
        workspace.column(PaneSide::Left).active().route(),
        unavailable_route_before,
        "forgetting the saved record must not touch the tab's retained \
         Unavailable route at all"
    );
    assert!(
        workspace
            .list_saved_connections()
            .expect("list saved connections")
            .iter()
            .all(|record| record.nickname != nickname),
        "fixture: forget must actually remove the saved record"
    );
}
