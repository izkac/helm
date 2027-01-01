//! Task 4.1 (workspace-network-recovery): the bounded recovery/restore
//! snapshots (`Query::RecoverySnapshot` / `Query::RestoreSnapshot`) and the
//! addressed Stop retrying command (`Command::StopRecoveryAttempt`), driven
//! end to end through the real wire dispatch (`handle_command`/
//! `handle_query`) — never a test-only constructor for the Unavailable/retry
//! state itself. A real SFTP fixture server proves the live-retry and Stop
//! paths; the restore-snapshot scenarios need no network at all (an
//! unregistered remote route and a closed TCP port both fail synchronously
//! or near-instantly).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::net::{Ipv4Addr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_api::{
    AffectedTabWindow, Command, ConnectionAttemptWindow, PaneRoute, PaneSide, Query, QueryResult,
    RecoverySnapshotResult, RecoveryStopOutcome, RemoteRouteIdentity, RestoreSnapshotResult,
    TabSnapshot, UnavailableCause, CONNECTION_ATTEMPT_MAX_WINDOW,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, AutoReconnectOptions,
    ConnectionKind, ConnectionStore, Location, PaneSession, SavedConnection, Session, SessionStore,
    TabSession, TaggedEvent, Workspace,
};
use quickthorn_ops::{ConflictPolicy, JobRequest, JobSpec, JobState, WorkTotal};
use quickthorn_platform::credentials::{
    sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
};
use quickthorn_platform::drives::{DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind};
use quickthorn_platform::opener::{FakeOpener, SystemOpener};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{
    DeleteMode, LocalProvider, MountTable, SftpConnectOptions, SftpProvider, SftpReconnectPolicy,
    VPath, VfsName, VfsProvider,
};

fn base_provider() -> Arc<dyn VfsProvider + Send + Sync> {
    Arc::new(FakeVfs::builder().dir("/").build()) as Arc<dyn VfsProvider + Send + Sync>
}

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid test path")
}

fn mounts(vfs: FakeVfs) -> MountTable {
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    table
}

fn entry(root: &str, label: &str, kind: VolumeKind) -> DriveEntry {
    DriveEntry {
        root: std::path::PathBuf::from(root),
        label: label.to_owned(),
        kind,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: quickthorn_platform::drives::DriveAccess::Unknown,
        total_bytes: None,
        available_bytes: None,
        smb_identity: quickthorn_platform::drives::SmbIdentity::from_gvfs_root(
            std::path::Path::new(root),
        )
        .or_else(|| {
            root.strip_prefix("/mnt/").and_then(|source| {
                quickthorn_platform::drives::SmbIdentity::from_unc(&format!("//{source}"))
            })
        }),
    }
}

struct SharedProbe(Arc<Mutex<DriveSnapshot>>);

impl DriveProbe for SharedProbe {
    fn probe(&self) -> DriveSnapshot {
        self.0.lock().expect("probe").clone()
    }
}

fn workspace_with_drives(vfs: FakeVfs, left: &str, right: &str, drives: DriveCache) -> Workspace {
    Workspace::new_with_drives(mounts(vfs), vp(left), vp(right), drives)
        .expect("workspace must open")
}

fn temp_connection_store() -> (tempfile::TempDir, ConnectionStore) {
    let dir = tempfile::tempdir().expect("connection store tempdir");
    let store = ConnectionStore::at(dir.path().join("connections.toml"));
    (dir, store)
}

fn sample_smb(nickname: &str, host: &str, share: &str, auto_reconnect: bool) -> SavedConnection {
    SavedConnection {
        id: String::new(),
        nickname: nickname.to_owned(),
        kind: ConnectionKind::Smb,
        host: host.to_owned(),
        port: 0,
        username: String::new(),
        remote_root: None,
        share: Some(share.to_owned()),
        auto_reconnect,
        auth: Default::default(),
    }
}

fn smb_network_roots(host: &str, share: &str) -> (String, String) {
    let matching = format!("/mnt/{host}/{share}");
    let other = "/mnt/fileserver.lan/docs".to_owned();
    (matching, other)
}

fn left_active_tab(ws: &mut Workspace) -> TabSnapshot {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let snapshot = match handle_query(Some(ws), &registry, &keymap, Query::Workspace)
        .expect("workspace query")
    {
        QueryResult::Workspace(snapshot) => snapshot,
        other => panic!("expected QueryResult::Workspace, got {other:?}"),
    };
    snapshot
        .left
        .tabs
        .into_iter()
        .find(|tab| tab.tab == snapshot.left.active_tab)
        .expect("active tab present in snapshot")
}

fn recovery_snapshot(
    ws: &mut Workspace,
    window: ConnectionAttemptWindow,
) -> RecoverySnapshotResult {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    match handle_query(
        Some(ws),
        &registry,
        &keymap,
        Query::RecoverySnapshot { window },
    )
    .expect("recovery snapshot query")
    {
        QueryResult::RecoverySnapshot(result) => result,
        other => panic!("expected QueryResult::RecoverySnapshot, got {other:?}"),
    }
}

fn restore_snapshot(ws: &mut Workspace) -> RestoreSnapshotResult {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    match handle_query(Some(ws), &registry, &keymap, Query::RestoreSnapshot)
        .expect("restore snapshot query")
    {
        QueryResult::RestoreSnapshot(result) => result,
        other => panic!("expected QueryResult::RestoreSnapshot, got {other:?}"),
    }
}

/// A definitely-closed TCP port: bind then drop, exactly like
/// `quickthorn_vfs::sftp_conn::tests::dead_port_opts` — a connect against it
/// refuses immediately rather than timing out.
fn dead_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    drop(listener);
    port
}

/// Collect every `RecoveryChanged` event delivered within `within` — the
/// bus fans events out through its own background thread
/// (`EventBus::new`'s doc comment), so a publish made just before this call
/// is not necessarily visible to an immediate `drain()` yet; this polls
/// briefly instead of assuming synchronous delivery.
fn drain_recovery_changed(
    events: &quickthorn_core::EventSubscription,
    within: Duration,
) -> Vec<TaggedEvent> {
    let deadline = Instant::now() + within;
    let mut seen = Vec::new();
    loop {
        seen.extend(
            events
                .drain()
                .into_iter()
                .filter(|event| matches!(event, TaggedEvent::RecoveryChanged { .. })),
        );
        if Instant::now() >= deadline {
            return seen;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Every deliverable of task 4.1's recovery snapshot in one real-fixture
/// flow (amortizing the SFTP handshake cost across assertions): bounded
/// window discipline (default/oversize/count-only), generation
/// resynchronization, an Unavailable tab's row, and — the runtime-integrity
/// proof the brief asks for — a real saved credential and real loaded rows
/// that must never appear in the serialized snapshot.
#[test]
fn recovery_snapshot_windows_resynchronizes_and_omits_secrets_and_cached_rows() {
    const CLASSIFIED_MARKER: &str = "classified-report-9f3a.txt";
    let classified_marker = CLASSIFIED_MARKER;
    let server = FixtureServer::start(&[(
        "docs",
        FixtureNode::Dir(&[(CLASSIFIED_MARKER, FixtureNode::File(b"AAA"))]),
    )]);
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), base_provider());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");

    let host = server.addr().ip().to_string();
    let port = server.addr().port();

    // A real saved credential, reachable from this workspace's store — the
    // secret the redaction assertion below must never find in either
    // snapshot's serialized JSON. Distinct from the fixture's own
    // `FIXTURE_PASS` (used only to authenticate the live connect below) so
    // a leak of either string is caught.
    let secret = "sw0rdfish-do-not-leak-4f21";
    let credentials = Arc::new(FakeCredentialStore::new());
    credentials
        .set(
            SFTP_SERVICE,
            &sftp_account(FIXTURE_USER, &host, port),
            secret,
        )
        .expect("seed fixture credential");
    ws.set_credential_store(credentials);

    // Baseline: nothing Unavailable yet.
    let RecoverySnapshotResult::Window(baseline) =
        recovery_snapshot(&mut ws, ConnectionAttemptWindow::default())
    else {
        panic!("expected Window before any failure");
    };
    assert_eq!(baseline.tabs.len(), 0, "no Unavailable tabs yet");
    let generation0 = baseline.generation;

    let location_id = ws
        .connect_sftp(SftpConnectOptions {
            host: host.clone(),
            port,
            username: FIXTURE_USER.to_owned(),
            auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("connect fixture SFTP server");
    let mount_root = VPath::from_os_path(
        &ws.list_locations(false)
            .into_iter()
            .find(|location| location.id == location_id)
            .expect("registered remote location")
            .root,
    )
    .expect("remote mount root VPath");
    let mut target = mount_root;
    target.push(VfsName::from("docs"));
    let target_identity = RemoteRouteIdentity::Sftp {
        host: host.clone(),
        port,
        username: FIXTURE_USER.to_owned(),
        root: "/".to_owned(),
        relative_path: "docs".to_owned(),
    };

    ws.navigate_route(
        PaneSide::Left,
        PaneRoute::File {
            path: target.display().to_string().into(),
            remote: Some(target_identity.clone()),
        },
    )
    .expect("navigation to a real, populated remote folder must succeed");
    let tab_id = left_active_tab(&mut ws).tab;

    // Settle the listing so the marker file has genuinely loaded, then lose
    // the connection permanently so the tab converts to Unavailable with
    // retained stale context (the same production path
    // `connection_lost_after_rows_loaded_becomes_unavailable_with_retained_stale_context`
    // in `unavailable_recovery.rs` proves in isolation).
    {
        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("keymap");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match handle_query(
                Some(&mut ws),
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
                QueryResult::Window(window) if window.complete => break,
                _ => {
                    assert!(Instant::now() < deadline, "listing never settled");
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    server.stop_accepting();
    let vfs = ws.vfs_provider();
    assert!(
        vfs.metadata(&target).is_err(),
        "metadata against a permanently stopped endpoint must exhaust and fail"
    );

    // Poll the same tab until the exhausted retry converts it.
    {
        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("keymap");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match handle_query(
                Some(&mut ws),
                &registry,
                &keymap,
                Query::ListWindow {
                    tab: tab_id,
                    offset: 0,
                    len: 16,
                },
            ) {
                Err(_) => break,
                Ok(_) => {
                    assert!(
                        Instant::now() < deadline,
                        "the tab must settle Unavailable once the provider is lost"
                    );
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    let tab = left_active_tab(&mut ws);
    assert!(
        matches!(tab.route, PaneRoute::Unavailable { .. }),
        "expected the tab to become Unavailable, got {:?}",
        tab.route
    );

    // The window's generation must have moved on from the baseline: the
    // Unavailable-tab set changed.
    let RecoverySnapshotResult::Window(settled) =
        recovery_snapshot(&mut ws, ConnectionAttemptWindow::default())
    else {
        panic!("expected Window after the tab settled Unavailable");
    };
    assert_ne!(
        settled.generation, generation0,
        "the recovery generation must bump when a tab becomes Unavailable"
    );
    assert_eq!(settled.tabs.len(), 1, "exactly one Unavailable tab");
    let row = &settled.tabs[0];
    assert_eq!(row.tab, tab_id);
    assert_eq!(row.pane, PaneSide::Left);
    assert_eq!(row.cause, Some(UnavailableCause::UnreachableHost));
    assert_eq!(row.remote, Some(target_identity));
    assert!(row.has_cached_context, "rows had loaded before the loss");
    assert!(
        row.retry.is_none(),
        "the retry already fully settled and its slot cleared — a resync \
         reads the tab's own retained cause, not a live provider read"
    );

    // "Reconnect observer resynchronizes": a stale generation answers with
    // data (ReAnchor), never an error, and never launches anything — proven
    // by the provider still reporting no live attempt right after.
    let stale = recovery_snapshot(
        &mut ws,
        ConnectionAttemptWindow {
            generation: Some(generation0),
            ..Default::default()
        },
    );
    assert_eq!(
        stale,
        RecoverySnapshotResult::ReAnchor {
            generation: settled.generation
        },
        "a stale generation must re-anchor with the current one, not error"
    );
    assert!(
        ws.vfs_provider().recovery_attempt(&target).is_none(),
        "reading the recovery snapshot must never itself start a retry"
    );

    // "Oversized recovery observation": more than 128 references is refused
    // with the typed bound, before any allocation.
    let oversize = build_registry()
        .ok()
        .and_then(|registry| {
            let keymap = default_keymap().ok()?;
            handle_query(
                Some(&mut ws),
                &registry,
                &keymap,
                Query::RecoverySnapshot {
                    window: ConnectionAttemptWindow {
                        len: Some(CONNECTION_ATTEMPT_MAX_WINDOW + 1),
                        ..Default::default()
                    },
                },
            )
            .err()
        })
        .expect("an oversize window must be refused");
    assert_eq!(
        oversize.kind,
        quickthorn_api::ApiErrorKind::WindowLenExceeded {
            requested: CONNECTION_ATTEMPT_MAX_WINDOW + 1,
            max: CONNECTION_ATTEMPT_MAX_WINDOW,
        }
    );

    // Count-only: `len: 0` answers the true total with no rows.
    let RecoverySnapshotResult::Window(count_only) = recovery_snapshot(
        &mut ws,
        ConnectionAttemptWindow {
            len: Some(0),
            ..Default::default()
        },
    ) else {
        panic!("expected Window for a count-only request");
    };
    assert_eq!(count_only.tabs.len(), 0);
    assert_eq!(count_only.total, 1);

    // Runtime-integrity proof: neither the real saved credential nor the
    // real loaded row name ever appears anywhere in the serialized
    // snapshot — `RecoveryTabSnapshot` carries `has_cached_context: bool`
    // only, never rows, and no snapshot field ever carries a credential.
    let serialized_recovery =
        serde_json::to_string(&settled).expect("recovery snapshot must serialize");
    assert!(
        !serialized_recovery.contains(secret),
        "the saved credential must never appear in a recovery snapshot"
    );
    assert!(
        !serialized_recovery.contains(classified_marker),
        "a loaded row's name must never appear in a recovery snapshot"
    );
    let serialized_restore =
        serde_json::to_string(&restore_snapshot(&mut ws)).expect("restore snapshot must serialize");
    assert!(
        !serialized_restore.contains(secret),
        "the saved credential must never appear in a restore snapshot"
    );
}

/// Task 4.1's own closed finding: a Stop command reaches the real provider
/// through the real dispatch path and reports the attempt's actual settled
/// outcome. Proves the "live" half — catching a genuinely in-flight retry
/// (still `Backoff`, not yet exhausted) on a mount whose tab is ALREADY
/// Unavailable from a prior exhaustion, then stopping that live attempt —
/// and the shared-scope disclosure (`affected_tabs` names the addressed
/// tab; `affected_jobs` is the correctly-typed empty window when no engine
/// is attached). The exact "Stop lands in the settle-vs-clear race and must
/// not report success for a connection that already reconnected" finding is
/// proven at its source in
/// `quickthorn_vfs::sftp_conn::tests::stop_retry_reports_already_reconnected_when_it_loses_the_race_to_a_settling_owner`;
/// this test proves the command layer threads that same real outcome
/// through unmodified, using the simple, deterministic "nothing is
/// retrying" and "genuinely live" cases.
#[test]
fn stop_recovery_attempt_reaches_the_real_provider_and_reports_the_real_outcome() {
    let server = FixtureServer::start(&[("docs", FixtureNode::Dir(&[]))]);
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), base_provider());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");

    let host = server.addr().ip().to_string();
    let port = server.addr().port();
    let location_id = ws
        .connect_sftp(SftpConnectOptions {
            host: host.clone(),
            port,
            username: FIXTURE_USER.to_owned(),
            auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("connect fixture SFTP server");
    let mount_root = VPath::from_os_path(
        &ws.list_locations(false)
            .into_iter()
            .find(|location| location.id == location_id)
            .expect("registered remote location")
            .root,
    )
    .expect("remote mount root VPath");
    let mut target = mount_root;
    target.push(VfsName::from("docs"));
    let target_identity = RemoteRouteIdentity::Sftp {
        host: host.clone(),
        port,
        username: FIXTURE_USER.to_owned(),
        root: "/".to_owned(),
        relative_path: "docs".to_owned(),
    };
    ws.navigate_route(
        PaneSide::Left,
        PaneRoute::File {
            path: target.display().to_string().into(),
            remote: Some(target_identity),
        },
    )
    .expect("navigation must succeed");
    let tab_id = left_active_tab(&mut ws).tab;

    // F3 (group-4 review): an idle/bogus Stop must leave the shared
    // recovery generation exactly as it was and publish no
    // `RecoveryChanged` — "a read that finds nothing new never
    // republishes" (`bump_recovery_generation`'s own doc comment). The CLI
    // test sends a bogus Stop TWICE, so a naive unconditional bump would
    // invalidate every recovery reader on each replay.
    let events = ws.subscribe();
    let generation_before_idle = ws.recovery_generation();

    // Stop against an id nothing recognizes: trivially deterministic,
    // no network involved (no `SftpConnection` is even retrying).
    let idle = match handle_command(
        &mut ws,
        &build_registry().expect("registry"),
        Command::StopRecoveryAttempt {
            path: target.display().to_string().into(),
            attempt: 999_999,
            window: ConnectionAttemptWindow::default(),
        },
    )
    .expect("stop command must dispatch")
    {
        Some(QueryResult::RecoveryStop(result)) => result,
        other => panic!("expected QueryResult::RecoveryStop, got {other:?}"),
    };
    assert_eq!(idle.outcome, RecoveryStopOutcome::UnknownOrStale);
    assert_eq!(idle.affected_jobs.total, 0);
    assert_eq!(idle.affected_tabs.total, 0);
    assert_eq!(
        idle.generation, generation_before_idle,
        "an idle UnknownOrStale Stop must not bump the recovery generation"
    );
    assert_eq!(
        ws.recovery_generation(),
        generation_before_idle,
        "the workspace's own generation must also be untouched"
    );
    let idle_events = drain_recovery_changed(&events, Duration::from_millis(300));
    assert!(
        idle_events.is_empty(),
        "an idle UnknownOrStale Stop must publish no RecoveryChanged, got {idle_events:?}"
    );

    // Exhaust the mount once so the tab is genuinely Unavailable.
    server.stop_accepting();
    assert!(ws.vfs_provider().metadata(&target).is_err());
    {
        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("keymap");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match handle_query(
                Some(&mut ws),
                &registry,
                &keymap,
                Query::ListWindow {
                    tab: tab_id,
                    offset: 0,
                    len: 16,
                },
            ) {
                Err(_) => break,
                Ok(_) => {
                    assert!(Instant::now() < deadline, "must settle Unavailable");
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
    assert!(matches!(
        left_active_tab(&mut ws).route,
        PaneRoute::Unavailable { .. }
    ));

    // Start a SECOND retry cycle on the SAME mount from a background
    // thread — the tab stays Unavailable throughout (nothing reopens it
    // until a NEW connection attempt settles), so this proves a live retry
    // is genuinely observable while its tab is already Unavailable.
    let provider = ws.vfs_provider();
    let worker_target = target.clone();
    let worker = thread::spawn(move || provider.metadata(&worker_target));

    let attempt = {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(observed) = ws.vfs_provider().recovery_attempt(&target) {
                break observed;
            }
            assert!(Instant::now() < deadline, "second retry never became live");
            thread::sleep(Duration::from_millis(2));
        }
    };

    let generation_before_stop = recovery_snapshot(&mut ws, ConnectionAttemptWindow::default());
    let RecoverySnapshotResult::Window(live_window) = generation_before_stop else {
        panic!("expected Window while the second retry is live");
    };
    assert_eq!(live_window.tabs.len(), 1);
    let live_retry = live_window.tabs[0]
        .retry
        .expect("the live retry must be visible on the Unavailable tab's row");
    assert_eq!(live_retry.attempt_id, attempt.attempt_id);

    // F3: isolate exactly the Stop call's own publish — drain whatever the
    // live-retry-start edge already published before this point.
    let _ = drain_recovery_changed(&events, Duration::from_millis(50));
    let pre_stop_generation = ws.recovery_generation();

    let stopped = match handle_command(
        &mut ws,
        &build_registry().expect("registry"),
        Command::StopRecoveryAttempt {
            path: target.display().to_string().into(),
            attempt: attempt.attempt_id,
            window: ConnectionAttemptWindow::default(),
        },
    )
    .expect("stop command must dispatch")
    {
        Some(QueryResult::RecoveryStop(result)) => result,
        other => panic!("expected QueryResult::RecoveryStop, got {other:?}"),
    };
    assert_eq!(
        stopped.outcome,
        RecoveryStopOutcome::Stopped,
        "a genuinely live attempt must report Stopped"
    );
    assert_eq!(
        stopped.generation,
        pre_stop_generation.wrapping_add(1),
        "a real Stopped outcome must bump the recovery generation exactly once"
    );
    assert_eq!(
        ws.recovery_generation(),
        stopped.generation,
        "the workspace's own generation must match what Stop reported"
    );
    let stop_events = drain_recovery_changed(&events, Duration::from_millis(500));
    assert_eq!(
        stop_events.len(),
        1,
        "a real Stopped outcome must publish exactly one RecoveryChanged, got {stop_events:?}"
    );
    assert_eq!(
        stopped.affected_tabs,
        AffectedTabWindow {
            offset: 0,
            len: quickthorn_api::CONNECTION_ATTEMPT_DEFAULT_WINDOW,
            total: 1,
            tabs: vec![tab_id],
        },
        "Stop must disclose the addressed tab in its shared-scope window"
    );
    assert_eq!(
        stopped.affected_jobs.total, 0,
        "no engine is attached, so the job window is correctly empty"
    );

    let _ = worker.join().expect("worker thread must not panic");
    assert!(
        ws.vfs_provider().recovery_attempt(&target).is_none(),
        "the stopped attempt must not still be scheduled"
    );
}

/// Task 4.1's restore snapshot: sanitized reconnect failures and tab
/// failures, bounded and secret-free, reachable purely through the wire —
/// no network wait needed (an unregistered remote route fails
/// synchronously; a closed TCP port refuses near-instantly).
#[test]
fn restore_snapshot_reports_sanitized_failures_and_omits_the_saved_secret() {
    let secret = "restore-secret-7c31-do-not-leak";
    let dead_host = "127.0.0.1";
    let dead_port = dead_port();

    // A saved auto-reconnect connection pointing at a closed port, with a
    // real credential seeded for it.
    let directory = tempfile::tempdir().expect("connection store tempdir");
    let connection_store = ConnectionStore::at(directory.path().join("connections.toml"));
    connection_store
        .save(SavedConnection {
            id: String::new(),
            nickname: "dead-fixture".to_owned(),
            kind: ConnectionKind::Sftp,
            host: dead_host.to_owned(),
            port: dead_port,
            username: FIXTURE_USER.to_owned(),
            remote_root: Some("/".to_owned()),
            share: None,
            auto_reconnect: true,
            auth: Default::default(),
        })
        .expect("save connection");

    let credentials = Arc::new(FakeCredentialStore::new());
    credentials
        .set(
            SFTP_SERVICE,
            &sftp_account(FIXTURE_USER, dead_host, dead_port),
            secret,
        )
        .expect("seed credential");

    // A saved remote File tab with no registered endpoint — restores
    // Unavailable synchronously and records a tab failure (task 2.3).
    let unresolved_identity = RemoteRouteIdentity::Sftp {
        host: "unregistered.example.test".to_owned(),
        port: 22,
        username: "someone".to_owned(),
        root: "/".to_owned(),
        relative_path: "docs".to_owned(),
    };
    let session_dir = tempfile::tempdir().expect("session dir");
    let session_store = SessionStore::at(session_dir.path().join("session.toml"));
    session_store
        .save(&Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: PaneRoute::File {
                        path: "/remote/sftp/unregistered.example.test/22/someone/docs"
                            .to_owned()
                            .into(),
                        remote: Some(unresolved_identity),
                    },
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession::default()],
            },
        })
        .expect("save session fixture");

    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), base_provider());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    ws.set_connection_store(connection_store);
    ws.set_credential_store(credentials);

    let baseline = restore_snapshot(&mut ws);
    let generation0 = baseline.generation;

    let report = ws
        .restore_session_with_auto_reconnect(
            session_store,
            VPath::root(),
            Some(&AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            }),
        )
        .expect("restore must open");
    assert_eq!(
        report.tab_failures.len(),
        1,
        "the unresolved remote tab must be recorded as a restore failure"
    );

    // Poll until the dead-port auto-reconnect attempt settles.
    let deadline = Instant::now() + Duration::from_secs(20);
    let settled = loop {
        let snapshot = restore_snapshot(&mut ws);
        if snapshot.pending == 0 {
            break snapshot;
        }
        assert!(Instant::now() < deadline, "auto-reconnect never settled");
        thread::sleep(Duration::from_millis(10));
    };

    assert_ne!(
        settled.generation, generation0,
        "the recovery generation must bump as restore/reconnect facts settle"
    );
    assert_eq!(settled.connected.len(), 0, "the dead port must not connect");
    assert_eq!(
        settled.reconnect_failures.len(),
        1,
        "the dead-port auto-reconnect must be recorded as a failure"
    );
    assert_eq!(settled.reconnect_failures[0].nickname, "dead-fixture");
    assert_eq!(
        settled.tab_failures.len(),
        1,
        "the tab failure recorded at restore time must be readable afterward"
    );
    assert_eq!(
        settled.tab_failures[0].saved_path,
        "/remote/sftp/unregistered.example.test/22/someone/docs"
    );

    let serialized = serde_json::to_string(&settled).expect("restore snapshot must serialize");
    assert!(
        !serialized.contains(secret),
        "the saved credential must never appear in a restore snapshot"
    );
}

/// Follow-up round: the coordinator's review found `RecoverySnapshot`
/// nested a live retry only under an already-Unavailable tab, so a retry
/// running against a tab that is STILL a live `file` route (mid-operation,
/// not yet exhausted) was invisible — impossible to resynchronize onto
/// (frontend-api spec: "expose … provider-owned retry observations",
/// "Reconnect observer resynchronizes"), and with no attempt ID a UI could
/// never offer Stop retrying on a still-retrying pane (task 5.1's N13).
///
/// Drives a REAL retry against a tab that never converts to Unavailable in
/// this test: the fixture server is permanently stopped, a background
/// thread starts a second `metadata` call on the SAME mount (the tab's own
/// listing already completed earlier, so nothing here re-triggers its
/// enumeration), and this thread polls `Query::RecoverySnapshot` — never
/// `Query::ListWindow` — while that retry is live, so nothing here can
/// itself convert the tab. The row must appear anyway: same attempt id,
/// same stage `recovery_attempt` reports directly, `cause: None` (it is not
/// Unavailable), and the tab's own route must still read `file` through
/// `Query::Workspace`.
#[test]
fn recovery_snapshot_shows_a_live_retry_on_a_tab_that_is_still_a_file_route() {
    let server = FixtureServer::start(&[("docs", FixtureNode::Dir(&[]))]);
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), base_provider());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");

    let host = server.addr().ip().to_string();
    let port = server.addr().port();
    let location_id = ws
        .connect_sftp(SftpConnectOptions {
            host: host.clone(),
            port,
            username: FIXTURE_USER.to_owned(),
            auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("connect fixture SFTP server");
    let mount_root = VPath::from_os_path(
        &ws.list_locations(false)
            .into_iter()
            .find(|location| location.id == location_id)
            .expect("registered remote location")
            .root,
    )
    .expect("remote mount root VPath");
    let mut target = mount_root;
    target.push(VfsName::from("docs"));
    let target_identity = RemoteRouteIdentity::Sftp {
        host: host.clone(),
        port,
        username: FIXTURE_USER.to_owned(),
        root: "/".to_owned(),
        relative_path: "docs".to_owned(),
    };
    ws.navigate_route(
        PaneSide::Left,
        PaneRoute::File {
            path: target.display().to_string().into(),
            remote: Some(target_identity.clone()),
        },
    )
    .expect("navigation must succeed");
    let tab_id = left_active_tab(&mut ws).tab;

    // Settle the initial listing while the server is still up, so nothing
    // below needs to enumerate again — a re-enumeration is the only thing
    // that could touch `enumeration_phase`, and this test must prove the
    // tab never leaves `file` on its own.
    {
        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("keymap");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match handle_query(
                Some(&mut ws),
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
                QueryResult::Window(window) if window.complete => break,
                _ => {
                    assert!(Instant::now() < deadline, "listing never settled");
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    server.stop_accepting();

    // Deliberately NOT primed by an earlier exhaustion: `lost_provider_signal`
    // (the fact `settle_lost_provider_tab` reads) stays true from the moment
    // any retry on this connection exhausts until the NEXT one genuinely
    // reconnects, so a prior exhaustion would make the very next
    // `Query::ListWindow` poll below convert the tab regardless of whether a
    // fresh retry is currently live — defeating the point of this test. This
    // is the tab's first-ever disconnect, so the first internal op against
    // the just-killed session can race real OS-level dead-socket detection
    // before any retry exists to observe; the deadline below is generous
    // enough to absorb that.
    let provider = ws.vfs_provider();
    let worker_target = target.clone();
    let worker = thread::spawn(move || provider.metadata(&worker_target));

    // Poll ONLY `recovery_attempt` (a pure state read, KF4) and
    // `Query::RecoverySnapshot` from here on — never `Query::ListWindow` —
    // so nothing in this test itself can settle or convert the tab.
    let live = {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(observed) = ws.vfs_provider().recovery_attempt(&target) {
                break observed;
            }
            assert!(Instant::now() < deadline, "retry never became live");
            thread::sleep(Duration::from_millis(2));
        }
    };

    let RecoverySnapshotResult::Window(window) =
        recovery_snapshot(&mut ws, ConnectionAttemptWindow::default())
    else {
        panic!("expected Window while the retry is live");
    };
    let row = window
        .tabs
        .iter()
        .find(|row| row.tab == tab_id)
        .unwrap_or_else(|| {
            panic!(
                "expected a row for the live retrying tab, got {:?}",
                window.tabs
            )
        });
    assert_eq!(row.pane, PaneSide::Left);
    assert_eq!(row.remote, Some(target_identity));
    assert_eq!(
        row.cause, None,
        "a live file route mid-retry is not Unavailable"
    );
    let retry = row
        .retry
        .expect("the live retry must be visible on a still-live tab's row");
    assert_eq!(retry.attempt_id, live.attempt_id);
    let generation_before_notice = window.generation;

    // "When a retry starts … against a live tab, publish `RecoveryChanged`"
    // (coordinator review): a single `Query::ListWindow` poll while the
    // retry is live and not yet exhausted is safe here (it neither
    // re-enumerates — the listing already completed — nor exhausts the
    // provider's own retry), and is the one place
    // `settle_retrying_live_tab` runs. This is the first poll ever to see
    // this specific live attempt on this tab, so it must cross the
    // start edge and bump the shared generation.
    {
        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("keymap");
        let result = handle_query(
            Some(&mut ws),
            &registry,
            &keymap,
            Query::ListWindow {
                tab: tab_id,
                offset: 0,
                len: 16,
            },
        );
        assert!(
            matches!(result, Ok(QueryResult::Window(_))),
            "a poll while merely live (not yet exhausted) must not refuse, got {result:?}"
        );
    }
    let RecoverySnapshotResult::Window(after_notice) =
        recovery_snapshot(&mut ws, ConnectionAttemptWindow::default())
    else {
        panic!("expected Window after the start-edge poll");
    };
    assert!(
        after_notice.generation > generation_before_notice,
        "starting a live retry against a still-`file` tab must bump the \
         shared recovery generation so a retrying pane invalidates \
         promptly, before={generation_before_notice} after={}",
        after_notice.generation
    );

    // The tab must genuinely still be a `file` route — `Query::Workspace`
    // never runs the `Query::ListWindow` settle hooks, so this is an
    // independent confirmation nothing here converted it.
    let snapshot_route = {
        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("keymap");
        match handle_query(Some(&mut ws), &registry, &keymap, Query::Workspace)
            .expect("workspace query")
        {
            QueryResult::Workspace(snapshot) => {
                snapshot
                    .left
                    .tabs
                    .into_iter()
                    .find(|tab| tab.tab == tab_id)
                    .expect("tab present")
                    .route
            }
            other => panic!("expected QueryResult::Workspace, got {other:?}"),
        }
    };
    assert!(
        matches!(snapshot_route, PaneRoute::File { .. }),
        "the tab must still be a file route while its retry is merely live, got {snapshot_route:?}"
    );

    let _ = worker.join().expect("worker thread must not panic");
}

/// Coordinator refutation KF3 (task 4.1): `restore_session_with_auto_reconnect`
/// must publish `TaggedEvent::RecoveryChanged` only when the retained
/// restore facts (`restore_tab_failures` / `session_load_error`) actually
/// changed — never unconditionally at either exit
/// (`bump_recovery_generation`'s own doc comment: "publish only when
/// something actually changed"; the same "publish only when a read/write
/// actually applied something" discipline `connection_attempt_wire.rs`
/// documents). A clean restore (no failures, no load error) must not
/// publish at all — this is exactly what
/// `apps/quickthorn-desktop/tests/events.rs::opening_a_workspace_produces_listing_events`
/// caught ("opening a workspace must not emit recovery events").
#[test]
fn restore_publishes_recovery_changed_only_when_restore_facts_actually_changed() {
    // A clean restore: no session file, no saved remote tabs, nothing new
    // to report — must publish nothing.
    {
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), base_provider());
        let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
        let events = ws.subscribe();
        let session_dir = tempfile::tempdir().expect("session dir");
        let store = SessionStore::at(session_dir.path().join("session.toml"));

        ws.restore_session_with_auto_reconnect(store, VPath::root(), None)
            .expect("clean restore must open");

        let recovery_events = drain_recovery_changed(&events, Duration::from_millis(500));
        assert!(
            recovery_events.is_empty(),
            "a clean restore with nothing new to report must not publish \
             RecoveryChanged, got {recovery_events:?}"
        );
    }

    // A restore that DOES produce a tab failure — a known remote route with
    // no registered endpoint — must publish exactly one RecoveryChanged.
    {
        let unresolved_identity = RemoteRouteIdentity::Sftp {
            host: "unregistered.example.test".to_owned(),
            port: 22,
            username: "someone".to_owned(),
            root: "/".to_owned(),
            relative_path: "docs".to_owned(),
        };
        let session_dir = tempfile::tempdir().expect("session dir");
        let session_store = SessionStore::at(session_dir.path().join("session.toml"));
        session_store
            .save(&Session {
                active_side: PaneSide::Left,
                quick_view_enabled: false,
                left: PaneSession {
                    active_tab: 0,
                    tabs: vec![TabSession {
                        route: PaneRoute::File {
                            path: "/remote/sftp/unregistered.example.test/22/someone/docs"
                                .to_owned()
                                .into(),
                            remote: Some(unresolved_identity),
                        },
                        ..TabSession::default()
                    }],
                },
                right: PaneSession {
                    active_tab: 0,
                    tabs: vec![TabSession::default()],
                },
            })
            .expect("save session fixture");

        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), base_provider());
        let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
        let events = ws.subscribe();

        let report = ws
            .restore_session_with_auto_reconnect(session_store, VPath::root(), None)
            .expect("restore must open");
        assert_eq!(
            report.tab_failures.len(),
            1,
            "fixture: exactly one tab failure expected"
        );

        let recovery_events = drain_recovery_changed(&events, Duration::from_millis(500));
        assert_eq!(
            recovery_events.len(),
            1,
            "a restore that produces a new tab failure must publish exactly \
             one RecoveryChanged, got {recovery_events:?}"
        );
    }
}

/// M4 (group-4 review): `Workspace::poll_auto_reconnect` (the public,
/// in-process method CLI/desktop/TUI all call directly) used to fold in a
/// newly-settled completion without bumping the shared recovery generation
/// at all — only the wire-facing `poll_auto_reconnect_for_wire` bumped. An
/// in-process caller reading `poll_auto_reconnect` directly (exactly what
/// `Workspace::restore_session_with_auto_reconnect`'s own best-effort read
/// does) could therefore miss the invalidation a real completion it just
/// folded in should have produced.
#[test]
fn poll_auto_reconnect_bumps_the_recovery_generation_when_it_folds_in_a_completion() {
    let dead_host = "127.0.0.1";
    let dead_port = dead_port();

    let directory = tempfile::tempdir().expect("connection store tempdir");
    let connection_store = ConnectionStore::at(directory.path().join("connections.toml"));
    connection_store
        .save(SavedConnection {
            id: String::new(),
            nickname: "dead-fixture".to_owned(),
            kind: ConnectionKind::Sftp,
            host: dead_host.to_owned(),
            port: dead_port,
            username: FIXTURE_USER.to_owned(),
            remote_root: Some("/".to_owned()),
            share: None,
            auto_reconnect: true,
            auth: Default::default(),
        })
        .expect("save connection");

    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), base_provider());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    ws.set_connection_store(connection_store);
    ws.set_credential_store(Arc::new(FakeCredentialStore::new()));

    let generation0 = ws.recovery_generation();
    ws.begin_auto_reconnect(&AutoReconnectOptions {
        insecure_accept_any_host_key: true,
        accept_new_host_key: false,
        known_hosts_path: None,
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    let settled = loop {
        let settled = ws.poll_auto_reconnect();
        if !settled.failures.is_empty() {
            break settled;
        }
        assert!(
            Instant::now() < deadline,
            "the dead-port attempt never settled"
        );
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        settled.failures.len(),
        1,
        "fixture: exactly one failure expected"
    );
    assert_ne!(
        ws.recovery_generation(),
        generation0,
        "poll_auto_reconnect (the public, in-process method) must bump the \
         recovery generation when it folds in a completion, exactly like \
         poll_auto_reconnect_for_wire already does"
    );
}

/// M1 (group-4 review): `recovery_snapshot` used to check the stale
/// generation before the size bound, so a stale request naming an oversized
/// `len` got `ReAnchor` instead of `WindowLenExceeded` — inconsistent with
/// "reject oversized requests". No network needed: a local-only workspace's
/// baseline generation is a small number, so any large `generation` value is
/// guaranteed stale.
#[test]
fn recovery_snapshot_rejects_an_oversized_window_even_with_a_stale_generation() {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), base_provider());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");

    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let err = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::RecoverySnapshot {
            window: ConnectionAttemptWindow {
                generation: Some(u64::MAX),
                len: Some(CONNECTION_ATTEMPT_MAX_WINDOW + 1),
                ..Default::default()
            },
        },
    )
    .expect_err("an oversized window must be refused even with a stale generation");
    assert_eq!(
        err.kind,
        quickthorn_api::ApiErrorKind::WindowLenExceeded {
            requested: CONNECTION_ATTEMPT_MAX_WINDOW + 1,
            max: CONNECTION_ATTEMPT_MAX_WINDOW,
        },
        "the size bound must be checked before the generation, got {err:?}"
    );
}

/// Deterministic payload of `len` bytes, distinguishable from another
/// `seed`'s output so two concurrent transfers never accidentally share
/// content.
fn seeded_payload(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| ((i as u64).wrapping_mul(31).wrapping_add(seed as u64) % 251) as u8)
        .collect()
}

/// Poll `Engine::observation` until `id`'s current item has genuinely
/// started transferring but is still EARLY (`0 < transferred < total / 10`,
/// both `Known`) — never inferred, never slept for blindly. Deliberately
/// early (not merely "somewhere mid-flight"): catching it too late leaves
/// too little remaining work, and the transfer can race a same-moment
/// disconnect to a clean finish instead of ever seeing a reconnectable
/// error at all — measured flake this test's own build hit before this
/// margin was added.
fn wait_mid_transfer(
    engine: &quickthorn_ops::Engine,
    id: quickthorn_api::JobId,
    deadline: Instant,
) {
    loop {
        if let Some(obs) = engine.observation(id) {
            if let Some(item) = &obs.current_item {
                if let (WorkTotal::Known(done), WorkTotal::Known(total)) =
                    (item.transferred, item.total)
                {
                    if done > 0 && done < total / 10 {
                        return;
                    }
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "job {} never reached early mid-transfer",
            id.get()
        );
        thread::sleep(Duration::from_millis(2));
    }
}

/// `Engine::wait`, bounded: a job that never settles fails the test with its
/// last observation instead of hanging CI until the job-level timeout.
fn wait_settled(engine: &quickthorn_ops::Engine, id: quickthorn_api::JobId) -> Option<JobState> {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let state = engine.job(id).map(|job| job.state);
        if state.is_none_or(|state| state.is_terminal()) {
            return state;
        }
        assert!(
            Instant::now() < deadline,
            "job {} never settled: state {state:?}, observation {:?}",
            id.get(),
            engine.observation(id)
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// G1 (group-4 review): the affected-job disclosure, proven with a REAL
/// engine attached — not the fake provider `quickthorn-ops/tests/retry_recovery.rs`
/// already uses to test `Engine::jobs_waiting_on` in isolation, and not the
/// CLI test, whose JSON answer is lost to an unflushed `std::process::exit`
/// on the live path (see that test's own doc comment).
///
/// Two independent SFTP mounts, each with a real Copy job genuinely
/// mid-transfer, disconnected at (as close to) the same moment: after the
/// F1 fix, `Command::StopRecoveryAttempt` addressed at mount A's attempt
/// discloses exactly the job waiting on mount A — never the job waiting on
/// mount B, even though both connections are retrying their own first-ever
/// attempt at the same time (the exact scenario a per-connection counter
/// would have collided on, both minting "attempt 1"). The stopped job then
/// settles in its real, non-clean state — never a fabricated success.
#[test]
fn stop_recovery_attempt_discloses_only_the_job_genuinely_waiting_on_its_own_connection() {
    const PAYLOAD_LEN: usize = 24 * 1024 * 1024;
    let payload_a = seeded_payload(PAYLOAD_LEN, 1);
    let payload_b = seeded_payload(PAYLOAD_LEN, 2);

    let local = tempfile::tempdir().expect("local tempdir");
    std::fs::write(local.path().join("payload_a.bin"), &payload_a).expect("seed a");
    std::fs::write(local.path().join("payload_b.bin"), &payload_b).expect("seed b");

    let server_a = FixtureServer::start(&[]);
    let server_b = FixtureServer::start(&[]);

    let provider = Arc::new(LocalProvider::new(local.path().to_path_buf()))
        as Arc<dyn VfsProvider + Send + Sync>;
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");

    let vfs = ws.vfs_provider();
    let engine = Arc::new(
        quickthorn_ops::Engine::new(Arc::clone(&vfs), ws.job_event_sink()).with_max_concurrent(2),
    );
    ws.attach_engine(Arc::clone(&engine));
    // A fast machine copies a tenth of a file between two looks at it, and then
    // the early moment below is gone. At this speed it lasts about a second.
    engine
        .set_global_speed_limit(Some(4 * 1024 * 1024))
        .expect("limit the copies");

    // G1 fix (group-4 review, round 2): a wide, deliberately-chosen retry
    // policy on BOTH connections, not the SFTP default — the default
    // schedule exhausts in well under 2s, which squeezed this test's
    // "observe both connections retrying, then act" window between a 10s
    // chunk-I/O detection delay and a sub-2s exhaustion clock, measured
    // flaky (~20-30%) under load. `SftpProvider::connect_with_policy`
    // (already public for exactly this) keeps every attempt "live" for
    // ~10s of backoff, turning "hope the window is still open" into "the
    // window is provably wider than anything this test does inside it".
    // Routed through `Workspace::register_remote` (the same generic
    // provider-mount seam `connect_sftp` itself uses internally) rather
    // than `connect_sftp`, which has no policy parameter to plumb this
    // through — this test needs the wider window, not a new production
    // knob every ordinary caller would also see.
    let retry_policy = SftpReconnectPolicy {
        initial_delay: Duration::from_millis(500),
        max_delay: Duration::from_millis(500),
        max_attempts: 20,
    };
    let connect = |ws: &mut Workspace, server: &FixtureServer| -> VPath {
        let opts = SftpConnectOptions {
            host: server.addr().ip().to_string(),
            port: server.addr().port(),
            username: FIXTURE_USER.to_owned(),
            auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        };
        let provider = Arc::new(
            SftpProvider::connect_with_policy(opts.clone(), retry_policy)
                .expect("connect fixture SFTP server"),
        ) as Arc<dyn VfsProvider + Send + Sync>;
        let location = Location::sftp(&opts.username, &opts.host, opts.port, &opts.remote_root);
        let mount_root = VPath::from_os_path(&location.root).expect("remote mount root VPath");
        ws.register_remote(location, provider)
            .expect("register remote");
        mount_root
    };
    let mount_a = connect(&mut ws, &server_a);
    let mount_b = connect(&mut ws, &server_b);

    let job_a = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![VPath::parse("/payload_a.bin").expect("valid path")],
                destination: mount_a.clone(),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy a");
    let job_b = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![VPath::parse("/payload_b.bin").expect("valid path")],
                destination: mount_b.clone(),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy b");

    let t0 = Instant::now();
    let mid_deadline = Instant::now() + Duration::from_secs(30);
    wait_mid_transfer(&engine, job_a, mid_deadline);
    wait_mid_transfer(&engine, job_b, mid_deadline);
    eprintln!("[diag] t={:?} both mid-transfer", t0.elapsed());

    // Disconnect BOTH endpoints as close to simultaneously as possible:
    // each connection's very first-ever retry is exactly what a
    // per-connection counter would have minted as "attempt 1" for both at
    // once (the F1 bug this test exercises through the command).
    server_a.stop_accepting();
    server_b.stop_accepting();
    eprintln!("[diag] t={:?} both stop_accepting called", t0.elapsed());

    // Poll BOTH mounts in the SAME loop, interleaved — never block fully on
    // one before starting to look at the other. Each write only notices its
    // dead session after its own internal chunk-I/O timeout (10s,
    // `SftpProvider::SFTP_CHUNK_IO_TIMEOUT`); with the wide `retry_policy`
    // above, the reconnect against a permanently-stopped listener then
    // stays "live" in backoff for up to ~10s more (20 attempts × 500ms)
    // instead of exhausting in under ~1s — a real, generous window on both
    // sides now, not a race to catch a narrow one. Still interleaved rather
    // than sequential (A fully observed before B is even checked) purely
    // because there is no reason to give that up now that it is free.
    let retry_deadline = Instant::now() + Duration::from_secs(30);
    let (mut attempt_a, mut attempt_b) = (None, None);
    loop {
        if attempt_a.is_none() {
            attempt_a = ws
                .vfs_provider()
                .recovery_attempt(&mount_a)
                .map(|o| o.attempt_id);
            if attempt_a.is_some() {
                eprintln!("[diag] t={:?} attempt_a observed live", t0.elapsed());
            }
        }
        if attempt_b.is_none() {
            attempt_b = ws
                .vfs_provider()
                .recovery_attempt(&mount_b)
                .map(|o| o.attempt_id);
            if attempt_b.is_some() {
                eprintln!("[diag] t={:?} attempt_b observed live", t0.elapsed());
            }
        }
        if attempt_a.is_some() && attempt_b.is_some() {
            break;
        }
        if Instant::now() >= retry_deadline {
            panic!(
                "connection never started retrying — a: {:?} (job a: {:?}), \
                 b: {:?} (job b: {:?})",
                attempt_a,
                engine.observation(job_a),
                attempt_b,
                engine.observation(job_b)
            );
        }
        thread::sleep(Duration::from_millis(2));
    }
    let (attempt_a, attempt_b) = (
        attempt_a.expect("checked above"),
        attempt_b.expect("checked above"),
    );
    eprintln!(
        "[diag] t={:?} right before Stop: recovery_attempt(a)={:?} recovery_attempt(b)={:?}",
        t0.elapsed(),
        ws.vfs_provider().recovery_attempt(&mount_a),
        ws.vfs_provider().recovery_attempt(&mount_b)
    );
    assert_ne!(
        attempt_a, attempt_b,
        "F1: two connections retrying at the same time must never share an \
         attempt id"
    );

    let stopped = match handle_command(
        &mut ws,
        &build_registry().expect("registry"),
        Command::StopRecoveryAttempt {
            path: mount_a.display().to_string().into(),
            attempt: attempt_a,
            window: ConnectionAttemptWindow::default(),
        },
    )
    .expect("stop command must dispatch")
    {
        Some(QueryResult::RecoveryStop(result)) => result,
        other => panic!("expected QueryResult::RecoveryStop, got {other:?}"),
    };
    assert_eq!(
        stopped.outcome,
        RecoveryStopOutcome::Stopped,
        "the addressed connection's attempt must genuinely be live"
    );
    assert_eq!(
        stopped.affected_jobs.total, 1,
        "exactly the job waiting on THIS connection must be disclosed, got {:?}",
        stopped.affected_jobs
    );
    assert_eq!(
        stopped.affected_jobs.jobs,
        vec![job_a],
        "the disclosed job must be the one genuinely waiting on the \
         addressed connection"
    );
    assert!(
        !stopped.affected_jobs.jobs.contains(&job_b),
        "a job waiting on a DIFFERENT connection must never be disclosed \
         by a Stop addressed at this one, got {:?}",
        stopped.affected_jobs
    );

    // The stopped job must end truthfully — never a fabricated success.
    let state_a = wait_settled(&engine, job_a);
    assert!(
        matches!(
            state_a,
            Some(JobState::Failed) | Some(JobState::CompletedWithErrors)
        ),
        "the stopped job must settle in a truthful, non-clean state, got {state_a:?}"
    );

    // Connection B's own retry was never touched by the Stop above; let it
    // exhaust on its own (its endpoint is gone too) so the test does not
    // leave a background retry loop running past its own scope.
    let state_b = wait_settled(&engine, job_b);
    assert!(
        matches!(
            state_b,
            Some(JobState::Failed) | Some(JobState::CompletedWithErrors)
        ),
        "job B's own connection is also gone, so it too must settle \
         truthfully rather than fabricate success, got {state_b:?}"
    );
}

/// G2 follow-up: the identity-match sweep (`reconnect_unavailable_tabs_for`
/// via `reopen_matching_unavailable_tab`) queues the Unavailable tab's
/// retained cursor/selected BASENAMES as a pending rebind
/// (`Tab::set_pending_rebind`) when it reopens the tab, and
/// `apply_pending_session_rebinds` must resolve ONLY the names the remounted
/// share still serves — a vanished cursor name leaves the cursor absent, a
/// vanished selection name is dropped, and present names bind exactly. A
/// remount of a DIFFERENT share on the same host must not reopen the tab,
/// and a folder that stays present after the remount keeps its real files.
///
/// Uses the same `FakeSmbNetwork` / shared drive-snapshot fakes as
/// `explicit_smb_reconnect_remounts_the_exact_share_and_ignores_a_different_share`
/// (in `connections.rs`): share A opens on the left pane with a real
/// cursor/selection from real fixture files, is deliberately disconnected
/// (Unavailable, retains basenames), share B auto-reconnects first (must not
/// reopen), then share A auto-reconnects silently (no pane open — any
/// reopening can only come from the identity-match sweep) and the left tab
/// must come back File with only the present names rebound.
#[test]
fn smb_remount_rebinds_only_basenames_still_present_on_the_share() {
    let host = "atheneum";
    let share_a = "multimedia";
    let share_b = "backups";
    let (matching_root, other_root) = smb_network_roots(host, share_a);
    let share_b_root = format!("/mnt/{host}/{share_b}");

    const SURVIVES: &str = "album.mp3";
    const GONE: &str = "tempfile.old";
    const SECOND: &str = "notes.txt";

    let snapshot = Arc::new(Mutex::new(DriveSnapshot {
        entries: vec![
            entry("/", "/", VolumeKind::System),
            entry(&other_root, "fileserver.lan", VolumeKind::Network),
            entry(&matching_root, host, VolumeKind::Network),
        ],
        errors: Vec::new(),
    }));
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/home")
        .dir("/mnt")
        .dir("/mnt/fileserver.lan")
        .dir(&other_root)
        .dir(&format!("/mnt/{host}"))
        .dir(&matching_root)
        .file_with_content(&format!("{matching_root}/{SURVIVES}"), "a")
        .file_with_content(&format!("{matching_root}/{GONE}"), "g")
        .file_with_content(&format!("{matching_root}/{SECOND}"), "s")
        .dir(&share_b_root)
        .build();
    let mut ws = workspace_with_drives(
        vfs,
        "/home",
        "/home",
        DriveCache::new(Box::new(SharedProbe(Arc::clone(&snapshot)))),
    );
    ws.set_system_opener(Arc::new(FakeOpener::new()) as Arc<dyn SystemOpener>);

    let (_dir, store) = temp_connection_store();
    store
        .save(sample_smb("media-a", host, share_a, false))
        .expect("save smb a");
    store
        .save(sample_smb("media-b", host, share_b, false))
        .expect("save smb b");
    ws.set_connection_store(store.clone());

    let smb_network = Arc::new(quickthorn_platform::smb_network::FakeSmbNetwork::new());
    let snapshot_for_disconnect = Arc::clone(&snapshot);
    let matching_root_for_disconnect = matching_root.clone();
    smb_network.set_disconnect_handler(move |_target| {
        let mut snap = snapshot_for_disconnect.lock().expect("probe");
        snap.entries
            .retain(|e| e.root != std::path::Path::new(&matching_root_for_disconnect));
        Ok(())
    });
    ws.set_smb_network(
        Arc::clone(&smb_network) as Arc<dyn quickthorn_platform::smb_network::SmbNetwork>
    );

    let location_a = ws
        .connect_saved_with_pane(
            "media-a",
            &AutoReconnectOptions::default(),
            Some(PaneSide::Left),
        )
        .expect("initial smb connect to share A");
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &vp(&matching_root),
        "fixture: the left tab stands on share A before disconnect"
    );

    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(
        session.is_complete(),
        "fixture: share A listing must settle"
    );
    let listing = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, 32);
    let mut names: Vec<&str> = listing.rows.iter().map(|row| row.name.as_str()).collect();
    names.sort_unstable();
    let mut expected: Vec<&str> = vec!["..", GONE, SECOND, SURVIVES];
    expected.sort_unstable();
    assert_eq!(
        names, expected,
        "fixture: share A must serve exactly the three declared files"
    );

    ws.set_active_side(PaneSide::Left);
    for name in [SURVIVES, GONE, SECOND] {
        let index = listing
            .rows
            .iter()
            .position(|row| row.name == name)
            .expect("fixture: selected file must be listed") as u64;
        ws.toggle_selection_at(index)
            .expect("toggle selection of a real row");
    }
    let cursor_index = listing
        .rows
        .iter()
        .position(|row| row.name == SURVIVES)
        .expect("fixture: the surviving file must be listed") as u64;
    ws.cursor_to(cursor_index)
        .expect("cursor onto the surviving file");

    let original_tab_id = ws.column(PaneSide::Left).active().id();
    let original_tab_count = ws.column(PaneSide::Left).tabs().len();
    ws.disconnect_location(&location_a)
        .expect("deliberate disconnect of share A");

    let unavailable_route = ws.column(PaneSide::Left).active().route();
    assert!(
        matches!(
            &unavailable_route,
            quickthorn_api::PaneRoute::Unavailable {
                remote: Some(quickthorn_api::RemoteRouteIdentity::Smb { .. }),
                ..
            }
        ),
        "expected an Unavailable SMB route retaining share A, got {unavailable_route:?}"
    );

    store
        .save(sample_smb("media-b", host, share_b, true))
        .expect("flag smb b for auto-reconnect");
    snapshot
        .lock()
        .expect("probe")
        .entries
        .push(entry(&share_b_root, host, VolumeKind::Network));
    let report_b = ws.run_auto_reconnect(&AutoReconnectOptions::default());
    assert_eq!(
        report_b.connected_nicknames,
        vec!["media-b".to_owned()],
        "fixture: share B's auto-reconnect must succeed, got {report_b:?}"
    );
    assert_eq!(
        ws.column(PaneSide::Left).active().route(),
        unavailable_route,
        "auto-reconnecting a DIFFERENT share on the same host must not \
         reopen a tab retaining a different share's identity"
    );

    ws.vfs_provider()
        .delete(&vp(&format!("{matching_root}/{GONE}")), DeleteMode::Single)
        .expect("staging: the doomed file must delete from the fake share");

    store
        .save(sample_smb("media-a", host, share_a, false))
        .expect("save smb a");
    snapshot
        .lock()
        .expect("probe")
        .entries
        .push(entry(&matching_root, host, VolumeKind::Network));
    ws.connect_saved("media-a", &AutoReconnectOptions::default())
        .expect("explicit reconnect of share A");

    let reopened = ws.column(PaneSide::Left).active().route();
    assert_eq!(
        reopened,
        quickthorn_api::PaneRoute::File {
            path: matching_root.clone().into(),
            remote: Some(quickthorn_api::RemoteRouteIdentity::Smb {
                host: host.to_owned(),
                share: share_a.to_owned(),
                relative_path: String::new(),
            }),
        },
        "the exact-share remount must reopen the Unavailable tab through \
         the identity-match sweep"
    );
    assert_eq!(
        ws.column(PaneSide::Left).active().id(),
        original_tab_id,
        "the remount must reopen the SAME tab in place, never add a new one"
    );
    assert_eq!(
        ws.column(PaneSide::Left).tabs().len(),
        original_tab_count,
        "the pane must keep exactly the tabs it had before the disconnect"
    );

    let reopened_tab = ws.column(PaneSide::Left).active().id();
    {
        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("keymap");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            ws.apply_pending_session_rebinds();
            let complete = match handle_query(
                Some(&mut ws),
                &registry,
                &keymap,
                Query::ListWindow {
                    tab: reopened_tab,
                    offset: 0,
                    len: 32,
                },
            ) {
                Ok(QueryResult::Window(window)) => window.complete,
                _ => false,
            };
            if complete {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "fixture: remounted listing never settled"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // The listing may have ended just after the last request to rebind.
        ws.apply_pending_session_rebinds();
    }
    let rebound = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, 32);
    let mut rebound_names: Vec<&str> = rebound.rows.iter().map(|row| row.name.as_str()).collect();
    rebound_names.sort_unstable();
    let mut expected_rebound: Vec<&str> = vec!["..", SECOND, SURVIVES];
    expected_rebound.sort_unstable();
    assert_eq!(
        rebound_names, expected_rebound,
        "fixture: the remounted share must keep the surviving files and \
         the staged deletion"
    );
    let cursor_row = rebound
        .cursor_index
        .and_then(|index| rebound.rows.get(index as usize))
        .map(|row| row.name.clone());
    assert_eq!(
        cursor_row.as_deref(),
        Some(SURVIVES),
        "the saved cursor must rebind onto its basename when the file \
         survived the remount"
    );
    let selected: Vec<&str> = rebound
        .rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.name.as_str())
        .collect();
    assert_eq!(
        selected,
        vec![SURVIVES, SECOND],
        "only the selection names still present on the remounted share \
         may rebind; the vanished one must be dropped"
    );
}

fn unavailable_intent(ws: &mut Workspace) -> (String, Option<RemoteRouteIdentity>) {
    let snapshot = ws.session_snapshot();
    match snapshot.left.tabs[0].route.clone() {
        quickthorn_api::PaneRoute::Unavailable { path, remote, .. } => {
            (path.as_str().to_owned(), remote)
        }
        other => panic!("expected an Unavailable route, got {other:?}"),
    }
}

#[test]
fn deliberate_disconnect_from_a_local_tab_captures_no_names() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/home")
        .dir("/home/share")
        .file_with_content("/home/share/local-only.txt", "l")
        .build();
    let mut ws = workspace_with_drives(
        vfs,
        "/home/share",
        "/home",
        DriveCache::new(Box::new(SharedProbe(Arc::new(Mutex::new(DriveSnapshot {
            entries: vec![entry("/", "/", VolumeKind::System)],
            errors: Vec::new(),
        }))))),
    );
    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(
        session.is_complete(),
        "fixture: the local listing must settle before a cursor or selection is placed"
    );
    let registry = build_registry().expect("registry");
    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "select.pattern".to_owned(),
            args: serde_json::json!({ "pattern": "local-only.txt" }),
        },
    )
    .expect("select a real local row");
    assert_eq!(
        ws.session_snapshot().left.tabs[0].selected_names,
        vec!["local-only.txt".to_owned()],
        "fixture: the local selection must genuinely hold a name before the conversion"
    );

    handle_command(
        &mut ws,
        &registry,
        Command::NavigateRoute {
            pane: PaneSide::Left,
            route: quickthorn_api::PaneRoute::Unavailable {
                path: "/home/share".to_owned().into(),
                remote: None,
                cause: UnavailableCause::UnreachableHost,
                has_cached_context: false,
            },
        },
    )
    .expect("navigate to an Unavailable route with no remote identity");
    let (path, remote) = unavailable_intent(&mut ws);
    assert_eq!(path, "/home/share");
    assert!(remote.is_none(), "the route carried no endpoint identity");
    let snapshot = ws.session_snapshot();
    assert!(
        snapshot.left.tabs[0].cursor_name.is_none(),
        "a live local tab's cursor must never be captured onto an Unavailable \
         route whose remote identity is None: {snapshot:?}"
    );
    assert!(
        snapshot.left.tabs[0].selected_names.is_empty(),
        "a live local tab's selection must never be captured onto an \
         Unavailable route whose remote identity is None: {snapshot:?}"
    );
}
#[test]
fn unavailable_route_on_a_different_endpoint_or_folder_captures_no_names() {
    let server = FixtureServer::start(&[(
        "docs",
        FixtureNode::Dir(&[("alpha.txt", FixtureNode::File(b"A"))]),
    )]);
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), base_provider());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");

    let host = server.addr().ip().to_string();
    let port = server.addr().port();
    let location_id = ws
        .connect_sftp(SftpConnectOptions {
            host: host.clone(),
            port,
            username: FIXTURE_USER.to_owned(),
            auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.to_owned()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("connect fixture SFTP server");
    let mount_root = VPath::from_os_path(
        &ws.list_locations(false)
            .into_iter()
            .find(|location| location.id == location_id)
            .expect("registered remote location")
            .root,
    )
    .expect("remote mount root VPath");
    let mut target = mount_root.clone();
    target.push(VfsName::from("docs"));
    let target_identity = RemoteRouteIdentity::Sftp {
        host: host.clone(),
        port,
        username: FIXTURE_USER.to_owned(),
        root: "/".to_owned(),
        relative_path: "docs".to_owned(),
    };
    ws.navigate_route(
        PaneSide::Left,
        quickthorn_api::PaneRoute::File {
            path: target.display().to_string().into(),
            remote: Some(target_identity.clone()),
        },
    )
    .expect("navigation must succeed");
    let tab_id = left_active_tab(&mut ws).tab;
    {
        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("keymap");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match handle_query(
                Some(&mut ws),
                &registry,
                &keymap,
                Query::ListWindow {
                    tab: tab_id,
                    offset: 0,
                    len: 16,
                },
            ) {
                Ok(QueryResult::Window(window)) if window.complete => break,
                _ => {
                    assert!(Instant::now() < deadline, "listing never settled");
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
    let alpha = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, 32)
        .rows
        .iter()
        .position(|row| row.name == "alpha.txt" && !row.is_parent)
        .expect("alpha.txt is content") as u64;
    ws.cursor_to(alpha).expect("cursor onto the real row");
    ws.toggle_selection_at(alpha).expect("select the real row");
    assert_eq!(
        ws.session_snapshot().left.tabs[0].selected_names,
        vec!["alpha.txt".to_owned()],
        "fixture: the remote tab's selection must genuinely hold a name first"
    );

    let mut other_folder = mount_root.clone();
    other_folder.push(VfsName::from("elsewhere"));
    let cases: [(&str, quickthorn_api::PaneRoute); 2] = [
        (
            "a different endpoint",
            quickthorn_api::PaneRoute::Unavailable {
                path: "/remote/sftp/other-host.invalid/22/user/docs"
                    .to_owned()
                    .into(),
                remote: Some(RemoteRouteIdentity::Sftp {
                    host: "other-host.invalid".to_owned(),
                    port,
                    username: FIXTURE_USER.to_owned(),
                    root: "/".to_owned(),
                    relative_path: "docs".to_owned(),
                }),
                cause: UnavailableCause::UnreachableHost,
                has_cached_context: false,
            },
        ),
        (
            "the same endpoint in a different folder",
            quickthorn_api::PaneRoute::Unavailable {
                path: other_folder.display().to_string().into(),
                remote: Some(RemoteRouteIdentity::Sftp {
                    host: host.clone(),
                    port,
                    username: FIXTURE_USER.to_owned(),
                    root: "/".to_owned(),
                    relative_path: "elsewhere".to_owned(),
                }),
                cause: UnavailableCause::UnreachableHost,
                has_cached_context: false,
            },
        ),
    ];
    for (label, route) in cases {
        ws.navigate_route(PaneSide::Left, route.clone())
            .expect("navigate to the mismatched Unavailable route");
        let snapshot = ws.session_snapshot();
        let tab = &snapshot.left.tabs[0];
        assert!(
            tab.cursor_name.is_none() && tab.selected_names.is_empty(),
            "{label}: a live tab's cursor/selection must never be captured \
             onto an Unavailable route for {label}: {snapshot:?}"
        );
        assert_eq!(
            snapshot.left.tabs[0].route, route,
            "fixture: {label} conversion must be the requested route"
        );
        assert_eq!(
            ws.column(PaneSide::Left).active().id(),
            tab_id,
            "{label}: the conversion touches the same tab"
        );
    }
}
