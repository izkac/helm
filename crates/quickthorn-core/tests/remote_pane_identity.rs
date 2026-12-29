#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{ProviderKind, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_query, sftp_location_id, sftp_mount_root,
    AutoReconnectOptions, AutoReconnectReport, ConnectionKind, ConnectionStore, Location,
    LocationKind, PaneSession, PaneSide, SavedConnection, Session, SessionStore, TabSession,
    Workspace, WorkspaceRestoreReport,
};
use quickthorn_platform::credentials::{
    sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
};
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{LocalProvider, MountTable, SftpConnectOptions, VPath, VfsName, VfsProvider};

fn local_workspace() -> (tempfile::TempDir, Workspace) {
    let local = tempfile::tempdir().expect("local tempdir");
    let provider = Arc::new(LocalProvider::new(local.path().to_path_buf()));
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        provider as Arc<dyn VfsProvider + Send + Sync>,
    );
    let workspace = Workspace::new(mounts, VPath::root(), VPath::root()).expect("local workspace");
    (local, workspace)
}

fn saved_connection(
    nickname: &str,
    server: &FixtureServer,
    remote_root: &str,
    auto_reconnect: bool,
) -> SavedConnection {
    SavedConnection {
        id: String::new(),
        nickname: nickname.to_owned(),
        kind: ConnectionKind::Sftp,
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        remote_root: Some(remote_root.to_owned()),
        share: None,
        auto_reconnect,
        auth: Default::default(),
    }
}

fn seed_saved_connection(
    workspace: &mut Workspace,
    server: &FixtureServer,
    saved: SavedConnection,
) -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("connection store tempdir");
    let store = ConnectionStore::at(directory.path().join("connections.toml"));
    store.save(saved).expect("save connection");
    workspace.set_connection_store(store);

    let credentials = Arc::new(FakeCredentialStore::new());
    credentials
        .set(
            SFTP_SERVICE,
            &sftp_account(
                FIXTURE_USER,
                &server.addr().ip().to_string(),
                server.addr().port(),
            ),
            FIXTURE_PASS,
        )
        .expect("seed fixture credential");
    workspace.set_credential_store(credentials);
    directory
}

fn query_pane_chrome(
    workspace: &mut Workspace,
    tab: quickthorn_api::TabId,
) -> quickthorn_api::PaneChromeSnapshot {
    let result = handle_query(
        Some(workspace),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::PaneChrome { tab },
    )
    .expect("pane chrome query");
    match result {
        QueryResult::PaneChrome(chrome) => chrome,
        other => panic!("expected PaneChrome, got {other:?}"),
    }
}

#[test]
fn reconnect_diagnostic_names_the_saved_connection_without_field_syntax() {
    let report = WorkspaceRestoreReport {
        auto_reconnect: AutoReconnectReport {
            connected_nicknames: Vec::new(),
            failures: vec![("Offline Vault".to_owned(), "host is unreachable".to_owned())],
        },
        tab_failures: Vec::new(),
    };

    assert_eq!(
        report.failure_messages(),
        ["Saved connection \"Offline Vault\" could not reconnect: host is unreachable"]
    );
    assert!(!report.failure_messages()[0].contains("nickname="));
}

#[test]
fn reconnect_diagnostic_says_when_the_saved_connection_needs_credentials() {
    let report = WorkspaceRestoreReport {
        auto_reconnect: AutoReconnectReport {
            connected_nicknames: Vec::new(),
            failures: vec![(
                "Work Server".to_owned(),
                "no credential found for SFTP account `alice@host.test:22`".to_owned(),
            )],
        },
        tab_failures: Vec::new(),
    };

    assert_eq!(
        report.failure_messages(),
        ["Saved connection \"Work Server\" needs credentials to reconnect."]
    );
    assert_eq!(report.auto_reconnect.failures.len(), 1);
}

#[test]
fn direct_sftp_labels_omit_only_the_default_port() {
    let default = Location::sftp("alice", "files.test", 22, "/data");
    let alternate = Location::sftp("alice", "files.test", 2222, "/data");

    assert_eq!(default.label, "alice@files.test");
    assert_eq!(alternate.label, "alice@files.test:2222");
    assert_eq!(default.kind, LocationKind::Remote);
    assert_eq!(
        alternate.id,
        sftp_location_id("alice", "files.test", 2222, "/data")
    );
}

#[test]
fn saved_connect_and_auto_reconnect_keep_the_nickname_on_the_mounted_location() {
    let server = FixtureServer::start(&[("marker.txt", FixtureNode::File(b"saved"))]);
    let (_local, mut workspace) = local_workspace();
    let nickname = "Team Vault";
    let saved = saved_connection(nickname, &server, "/", true);
    let expected_id = sftp_location_id(
        &saved.username,
        &saved.host,
        saved.port,
        saved.remote_root.as_deref().expect("remote root"),
    );
    let _store_directory = seed_saved_connection(&mut workspace, &server, saved);
    let options = AutoReconnectOptions {
        insecure_accept_any_host_key: true,
        ..AutoReconnectOptions::default()
    };

    let connected_id = workspace
        .connect_saved(nickname, &options)
        .expect("connect saved");
    assert_eq!(connected_id, expected_id);
    let mounted = workspace
        .list_locations(false)
        .into_iter()
        .find(|location| location.id == expected_id)
        .expect("saved mounted location");
    assert_eq!(mounted.label, nickname);
    let mount_path = VPath::from_os_path(&mounted.root).expect("mount path");
    assert_eq!(
        workspace
            .mounted_provider()
            .provider_kind_at(&mount_path)
            .expect("mounted provider kind"),
        quickthorn_vfs::ProviderKind::Sftp
    );

    workspace
        .disconnect_location(&expected_id)
        .expect("disconnect saved location");
    let report = workspace.run_auto_reconnect(&options);
    assert_eq!(report.connected_nicknames, vec![nickname.to_owned()]);
    assert!(report.failures.is_empty(), "failures={:?}", report.failures);
    assert_eq!(
        workspace
            .list_locations(false)
            .into_iter()
            .find(|location| location.id == expected_id)
            .expect("auto-reconnected location")
            .label,
        nickname
    );
}

#[test]
fn pane_chrome_roots_location_breadcrumbs_at_longest_mounted_sftp_location() {
    let server = FixtureServer::start(&[(
        "nested",
        FixtureNode::Dir(&[("child", FixtureNode::Dir(&[]))]),
    )]);
    let (_local, mut workspace) = local_workspace();
    let host = server.addr().ip().to_string();
    let port = server.addr().port();

    let direct_id = workspace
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
        .expect("connect direct root");
    let direct = workspace
        .list_locations(false)
        .into_iter()
        .find(|location| location.id == direct_id)
        .expect("direct location");

    let nickname = "Nested Vault";
    let saved = saved_connection(nickname, &server, "/nested", false);
    let _store_directory = seed_saved_connection(&mut workspace, &server, saved);
    let nested_id = workspace
        .connect_saved(
            nickname,
            &AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            },
        )
        .expect("connect nested saved location");
    let nested = workspace
        .list_locations(false)
        .into_iter()
        .find(|location| location.id == nested_id)
        .expect("nested location");
    assert!(nested.root.starts_with(&direct.root));
    assert_ne!(nested.label, direct.label);

    workspace
        .open_location(&nested_id, PaneSide::Right)
        .expect("open nested mount");
    let mut child_path = VPath::from_os_path(&nested.root).expect("nested mount path");
    child_path.push(quickthorn_vfs::VfsName::from("child"));
    workspace
        .navigate(PaneSide::Right, child_path.clone())
        .expect("navigate below nested mount");
    let tab = workspace.column(PaneSide::Right).active().id();

    let chrome = query_pane_chrome(&mut workspace, tab);
    assert_eq!(chrome.path.as_str(), child_path.display());
    assert_eq!(chrome.provider_kind, ProviderKind::Sftp);
    assert_eq!(chrome.provider_label, nickname);
    let nested_display = nested.root.to_string_lossy();
    let child_display = child_path.display();
    let crumbs: Vec<(&str, &str)> = chrome
        .breadcrumbs
        .iter()
        .map(|crumb| (crumb.label.as_str(), crumb.target.as_str()))
        .collect();
    assert_eq!(
        crumbs,
        vec![
            (nickname, nested_display.as_ref()),
            ("child", child_display.as_str())
        ]
    );
}

#[test]
fn auto_reconnect_settles_after_restore_and_reopens_the_matching_unavailable_tab() {
    // workspace-network-recovery task 3.1 renamed/rewrote this test in
    // place (guard-allowances.json scope covers the Unavailable restore
    // contract this exercises): the connections slice's promise was
    // "saved SFTP reconnect precedes session restore" — auto-reconnect ran
    // to completion, under `restore_session_with_auto_reconnect`'s own
    // synchronous return, before any tab opened. design.md decision 2
    // narrows that to "reconnect precedes live remote LISTING" — restore no
    // longer awaits the saved connect at all, so a session tab whose mount
    // is not registered yet (the ordinary case immediately after restore,
    // since its attempt has only just been admitted) restores Unavailable
    // like any other momentarily-unreachable remote, and the coordinator's
    // own reconnect-apply sweep (`open_system::reconnect_unavailable_tabs_for`,
    // run from `apply_attempt_completion`) reopens the EXACT matching tab
    // once that attempt actually completes. This test now proves THAT
    // contract end-to-end instead of the superseded synchronous one — the
    // held/synthetic proof that restore itself never blocks lives in
    // `remote_recovery_held.rs`'s `slow_remote_connect_does_not_hold_local_restore`.
    let server = FixtureServer::start(&[(
        "team",
        FixtureNode::Dir(&[("remote-marker.txt", FixtureNode::File(b"remote"))]),
    )]);
    let (_local, mut workspace) = local_workspace();
    let nickname = "Restored Vault";
    let saved = saved_connection(nickname, &server, "/", true);
    let _connections_directory = seed_saved_connection(&mut workspace, &server, saved);
    let session_directory = tempfile::tempdir().expect("session store tempdir");
    let session_store = SessionStore::at(session_directory.path().join("session.toml"));
    let remote_root = sftp_mount_root(
        FIXTURE_USER,
        &server.addr().ip().to_string(),
        server.addr().port(),
        "/",
    );
    // `/`-joined: `Path::join` would splice in `\` on Windows.
    let remote_path = std::path::PathBuf::from(format!("{}/team", remote_root.display()));
    // A typed identity, exactly like the one a live remote tab's own
    // navigation would resolve and capture (`Tab::set_remote_identity` /
    // `capture_tab`) — the sweep's exact-endpoint match
    // (`unavailable_matches_connected`) deliberately never guesses an
    // identity for a bare legacy path (design decision 1, "never guess
    // another share"), so this fixture must carry one to exercise the
    // sweep at all; the bare-path "stays Unavailable forever" case is
    // already covered by `missing_sftp_mount_refuses_a_same_shaped_local_path_and_reports_the_fallback`
    // and `registered_but_unmounted_sftp_path_cannot_fall_through_to_local_data`.
    let identity = quickthorn_api::RemoteRouteIdentity::Sftp {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        root: "/".to_owned(),
        relative_path: "team".to_owned(),
    };
    session_store
        .save(&Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::File {
                        path: remote_path.display().to_string().into(),
                        remote: Some(identity),
                    },
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession::default()],
            },
        })
        .expect("save remote session");

    let report = workspace
        .restore_session_with_auto_reconnect(
            session_store,
            VPath::root(),
            Some(&AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            }),
        )
        .expect("staged restore");

    // Restore itself never waited for the saved connect: the mount was not
    // registered yet when the tab restored, so it is reported as a
    // (self-healing) restore hiccup rather than a synchronously-connected
    // success — the exact inversion of the superseded contract this test
    // used to assert.
    assert_eq!(report.tab_failures.len(), 1);

    // The settled outcome is read back later, not from the synchronous
    // return (`slow_remote_connect_does_not_hold_local_restore` proves why
    // it cannot be): poll the retained core fact
    // `Workspace::poll_auto_reconnect` until this attempt has actually
    // settled, applying completions (and running the reconnect-apply sweep)
    // under the workspace lock exactly like every other off-lock
    // coordinator read already does.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let settled = loop {
        let settled = workspace.poll_auto_reconnect();
        if !settled.connected_nicknames.is_empty() || !settled.failures.is_empty() {
            break settled;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "auto-reconnect must settle"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert_eq!(settled.connected_nicknames, vec![nickname.to_owned()]);
    assert!(
        settled.failures.is_empty(),
        "auto-reconnect must succeed, got {:?}",
        settled.failures
    );

    // The sweep already ran inside that same `poll_auto_reconnect` call
    // (`apply_attempt_completion` → `reconnect_unavailable_tabs_for`): the
    // tab is live at its retained destination, through the SFTP provider,
    // with no automatic pane navigation needed to observe it.
    let tab = workspace.column(PaneSide::Left).active();
    assert_eq!(
        tab.file().expect("reconnected file fixture").path(),
        &VPath::from_os_path(&remote_path).expect("remote VPath")
    );
    assert_eq!(
        workspace
            .mounted_provider()
            .provider_kind_at(tab.file().expect("file fixture").path())
            .expect("provider kind"),
        quickthorn_vfs::ProviderKind::Sftp
    );
}

#[test]
fn missing_sftp_mount_refuses_a_same_shaped_local_path_and_reports_the_fallback() {
    let (local, mut workspace) = local_workspace();
    let collision = local.path().join("remote/sftp/host.test/22/alice/team");
    std::fs::create_dir_all(&collision).expect("create local collision");
    std::fs::write(collision.join("decoy.txt"), b"local").expect("write local decoy");
    let session_directory = tempfile::tempdir().expect("session store tempdir");
    let session_store = SessionStore::at(session_directory.path().join("session.toml"));
    session_store
        .save(&Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file(
                        "/remote/sftp/host.test/22/alice/team".to_owned(),
                    ),
                    cursor_name: Some("decoy.txt".to_owned()),
                    selected_names: vec!["decoy.txt".to_owned()],
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession::default()],
            },
        })
        .expect("save collision session");

    let report = workspace
        .restore_session_with_auto_reconnect(session_store, VPath::root(), None)
        .expect("failed remote restore stays non-fatal");

    assert!(report.auto_reconnect.connected_nicknames.is_empty());
    assert!(report.auto_reconnect.failures.is_empty());
    assert_eq!(report.tab_failures.len(), 1);
    assert_eq!(
        report.tab_failures[0].saved_path,
        "/remote/sftp/host.test/22/alice/team"
    );
    assert!(report.tab_failures[0]
        .reason
        .contains("no registered remote"));

    // remote-recovery task 2.3: a known-remote path (the reserved
    // `/remote/sftp` namespace) that cannot resolve becomes Unavailable —
    // retaining its destination and basename intent — instead of opening
    // the local collision at the same VPath, which the superseded
    // safe-root fallback risked.
    let tab = workspace.column(PaneSide::Left).active();
    assert!(
        tab.file().is_err(),
        "must never open the local collision directory: no live listing at all"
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
    assert_eq!(
        path.as_str(),
        "/remote/sftp/host.test/22/alice/team",
        "destination intent is retained verbatim"
    );
    assert_eq!(
        remote, None,
        "a legacy path-only route retains unresolved intent, never a guessed identity"
    );
    assert_eq!(cause, quickthorn_api::UnavailableCause::UnresolvedEndpoint);
    assert!(!has_cached_context, "a cold restore invents no cached rows");

    // Basename intent is RETAINED, never resolved against the local
    // collision — the stronger guarantee this contract makes over the
    // superseded fallback, which dropped the cursor/selection instead.
    let snapshot = workspace.session_snapshot();
    let restored = &snapshot.left.tabs[0];
    assert_eq!(restored.cursor_name.as_deref(), Some("decoy.txt"));
    assert_eq!(restored.selected_names, vec!["decoy.txt".to_owned()]);

    // The local decoy file itself is untouched proof-positive: it still
    // holds exactly the bytes this test wrote, never read or replaced.
    let decoy_path = local
        .path()
        .join("remote/sftp/host.test/22/alice/team/decoy.txt");
    assert_eq!(
        std::fs::read(&decoy_path).expect("decoy still exists"),
        b"local",
        "the local decoy must never be read or altered by the unavailable route"
    );
}

#[test]
fn failed_auto_reconnect_report_is_bounded_non_fatal_and_secret_free() {
    let server = FixtureServer::start(&[("team", FixtureNode::Dir(&[]))]);
    let (_local, mut workspace) = local_workspace();
    let nickname = "Offline Vault";
    let saved = saved_connection(nickname, &server, "/", true);
    let connection_directory = tempfile::tempdir().expect("connection store tempdir");
    let connection_store =
        ConnectionStore::at(connection_directory.path().join("connections.toml"));
    connection_store.save(saved).expect("save connection");
    workspace.set_connection_store(connection_store);
    let credentials = Arc::new(FakeCredentialStore::new());
    let secret = "do-not-leak-this-password";
    credentials
        .set(
            SFTP_SERVICE,
            &sftp_account(
                FIXTURE_USER,
                &server.addr().ip().to_string(),
                server.addr().port(),
            ),
            secret,
        )
        .expect("seed rejected fixture credential");
    workspace.set_credential_store(credentials);

    let remote_path = format!(
        "{}/team",
        sftp_mount_root(
            FIXTURE_USER,
            &server.addr().ip().to_string(),
            server.addr().port(),
            "/",
        )
        .display()
    );
    let session_directory = tempfile::tempdir().expect("session store tempdir");
    let session_store = SessionStore::at(session_directory.path().join("session.toml"));
    session_store
        .save(&Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file(remote_path.clone()),
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession::default()],
            },
        })
        .expect("save remote session");

    let report = workspace
        .restore_session_with_auto_reconnect(
            session_store,
            VPath::root(),
            Some(&AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            }),
        )
        .expect("failed reconnect remains non-fatal");

    // task 3.1: restore no longer awaits the saved connect, so
    // `report.auto_reconnect` (the synchronous return) is a best-effort
    // snapshot — only `tab_failures` (decided entirely at restore time,
    // never dependent on the attempt's own timing) is already final here.
    assert_eq!(report.tab_failures.len(), 1);

    // remote-recovery task 2.3: the failed-to-reconnect saved SFTP path is a
    // KNOWN remote destination (the reserved `/remote/sftp` namespace), so
    // restore retains it as Unavailable rather than the superseded
    // safe-root fallback.
    let tab = workspace.column(PaneSide::Left).active();
    assert!(
        tab.file().is_err(),
        "an unreachable saved endpoint must never present a live local listing"
    );
    let quickthorn_api::PaneRoute::Unavailable {
        path,
        remote,
        cause,
        ..
    } = tab.route()
    else {
        panic!(
            "expected the tab to become Unavailable, got {:?}",
            tab.route()
        );
    };
    assert_eq!(
        path.as_str(),
        remote_path,
        "destination intent is retained verbatim"
    );
    assert_eq!(
        remote, None,
        "a legacy path-only route retains unresolved intent, never a guessed identity"
    );
    assert_eq!(cause, quickthorn_api::UnavailableCause::UnresolvedEndpoint);

    // The auto-reconnect failure itself is read back once the rejected
    // attempt has actually settled — the same retained-fact read
    // `auto_reconnect_settles_after_restore_and_reopens_the_matching_unavailable_tab`
    // uses, not the synchronous return (which today's SFTP auth-reject is
    // fast enough to often race, but must never be relied on to contain).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let settled = loop {
        let settled = workspace.poll_auto_reconnect();
        if !settled.failures.is_empty() || !settled.connected_nicknames.is_empty() {
            break settled;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "auto-reconnect must settle"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert_eq!(settled.failures.len(), 1);
    assert!(
        settled.connected_nicknames.is_empty(),
        "a rejected credential must never register as connected"
    );

    // Bounded, non-fatal, secret-free.
    let messages = WorkspaceRestoreReport {
        auto_reconnect: settled,
        tab_failures: report.tab_failures,
    }
    .failure_messages();
    assert_eq!(messages.len(), 2, "one message per bounded failure");
    assert!(messages.iter().any(|message| message.contains(nickname)));
    assert!(messages.iter().all(|message| !message.contains(secret)));
}

#[test]
fn registered_but_unmounted_sftp_path_cannot_fall_through_to_local_data() {
    let server = FixtureServer::start(&[("team", FixtureNode::Dir(&[]))]);
    let (local, mut workspace) = local_workspace();
    let saved = saved_connection("Stale Vault", &server, "/", false);
    let _connections_directory = seed_saved_connection(&mut workspace, &server, saved);
    workspace
        .connect_saved(
            "Stale Vault",
            &AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            },
        )
        .expect("register remote");
    let remote_root = VPath::from_os_path(
        &workspace
            .list_locations(false)
            .into_iter()
            .find(|location| location.label == "Stale Vault")
            .expect("registered location")
            .root,
    )
    .expect("remote root");
    let mut remote_path = remote_root.clone();
    remote_path.push(VfsName::from("team"));
    let collision = local.path().join(
        remote_path
            .segments()
            .iter()
            .map(|segment| segment.as_os_str())
            .collect::<std::path::PathBuf>(),
    );
    std::fs::create_dir_all(&collision).expect("create local collision");
    std::fs::write(collision.join("decoy.txt"), b"local").expect("write decoy");
    workspace.mounted_provider().unmount(&remote_root);

    let session_directory = tempfile::tempdir().expect("session store tempdir");
    let session_store = SessionStore::at(session_directory.path().join("session.toml"));
    session_store
        .save(&Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file(remote_path.display()),
                    cursor_name: Some("decoy.txt".to_owned()),
                    selected_names: vec!["decoy.txt".to_owned()],
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession::default()],
            },
        })
        .expect("save session");

    let report = workspace
        .restore_session_with_auto_reconnect(session_store, VPath::root(), None)
        .expect("stale remote falls back safely");

    assert_eq!(report.tab_failures.len(), 1);

    // remote-recovery task 2.3: the Location metadata still names "Stale
    // Vault" as registered, but its provider is no longer actually mounted
    // — the exact "old mount path resolves locally" hazard the SMB-namespace
    // extension guards against. Resolving through the mount table lands on
    // whatever IS mounted at that VPath now (this fixture's local root), so
    // the provider-kind check refuses it and restore must not fall through
    // to the local collision.
    let tab = workspace.column(PaneSide::Left).active();
    assert!(
        tab.file().is_err(),
        "must never open the local collision directory: no live listing at all"
    );
    let quickthorn_api::PaneRoute::Unavailable {
        path,
        remote,
        cause,
        ..
    } = tab.route()
    else {
        panic!(
            "expected the tab to become Unavailable, got {:?}",
            tab.route()
        );
    };
    assert_eq!(
        path.as_str(),
        remote_path.display(),
        "destination intent is retained verbatim"
    );
    assert_eq!(
        remote, None,
        "a legacy path-only route retains unresolved intent, never a guessed identity"
    );
    assert_eq!(cause, quickthorn_api::UnavailableCause::UnresolvedEndpoint);

    // Basename intent is RETAINED, never resolved against the local
    // collision — the stronger guarantee this contract makes over the
    // superseded fallback, which dropped the cursor/selection instead.
    let snapshot = workspace.session_snapshot();
    let restored = &snapshot.left.tabs[0];
    assert_eq!(restored.cursor_name.as_deref(), Some("decoy.txt"));
    assert_eq!(restored.selected_names, vec!["decoy.txt".to_owned()]);

    // The local decoy file itself is untouched proof-positive.
    assert_eq!(
        std::fs::read(collision.join("decoy.txt")).expect("decoy still exists"),
        b"local",
        "the local decoy must never be read or altered by the unavailable route"
    );
}

#[test]
fn nested_local_mount_cannot_shadow_a_registered_sftp_provider() {
    let server = FixtureServer::start(&[("team", FixtureNode::Dir(&[]))]);
    let (_local, mut workspace) = local_workspace();
    let saved = saved_connection("Shadowed Vault", &server, "/", false);
    let _connections_directory = seed_saved_connection(&mut workspace, &server, saved);
    workspace
        .connect_saved(
            "Shadowed Vault",
            &AutoReconnectOptions {
                insecure_accept_any_host_key: true,
                ..AutoReconnectOptions::default()
            },
        )
        .expect("register remote");
    let remote_root = VPath::from_os_path(
        &workspace
            .list_locations(false)
            .into_iter()
            .find(|location| location.label == "Shadowed Vault")
            .expect("registered location")
            .root,
    )
    .expect("remote root");
    let mut remote_path = remote_root.clone();
    remote_path.push(VfsName::from("team"));
    let shadow = tempfile::tempdir().expect("shadow provider root");
    std::fs::write(shadow.path().join("decoy.txt"), b"local shadow").expect("write shadow");
    workspace.mounted_provider().mount(
        remote_path.clone(),
        Arc::new(LocalProvider::new(shadow.path().to_path_buf())),
    );

    let session_directory = tempfile::tempdir().expect("session store tempdir");
    let session_store = SessionStore::at(session_directory.path().join("session.toml"));
    session_store
        .save(&Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file(remote_path.display()),
                    cursor_name: Some("decoy.txt".to_owned()),
                    selected_names: vec!["decoy.txt".to_owned()],
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession::default()],
            },
        })
        .expect("save session");

    let report = workspace
        .restore_session_with_auto_reconnect(session_store, VPath::root(), None)
        .expect("shadowed remote falls back safely");

    assert_eq!(report.tab_failures.len(), 1);

    // remote-recovery task 2.3: a nested local mount stacked directly on
    // top of the registered remote's own VPath is the sharpest shadow case
    // — `MountTable::resolve` picks the longest matching prefix, so the
    // nested Local provider wins over the SFTP mount at the parent root.
    // The provider-kind check inside the SFTP open path refuses it, and
    // restore must not fall through to the shadow's local data.
    let tab = workspace.column(PaneSide::Left).active();
    assert!(
        tab.file().is_err(),
        "must never open the nested local shadow: no live listing at all"
    );
    let quickthorn_api::PaneRoute::Unavailable {
        path,
        remote,
        cause,
        ..
    } = tab.route()
    else {
        panic!(
            "expected the tab to become Unavailable, got {:?}",
            tab.route()
        );
    };
    assert_eq!(
        path.as_str(),
        remote_path.display(),
        "destination intent is retained verbatim"
    );
    assert_eq!(
        remote, None,
        "a legacy path-only route retains unresolved intent, never a guessed identity"
    );
    assert_eq!(cause, quickthorn_api::UnavailableCause::UnresolvedEndpoint);

    // Basename intent is RETAINED, never resolved against the shadow —
    // the stronger guarantee this contract makes over the superseded
    // fallback, which dropped the cursor/selection instead.
    let snapshot = workspace.session_snapshot();
    let restored = &snapshot.left.tabs[0];
    assert_eq!(restored.cursor_name.as_deref(), Some("decoy.txt"));
    assert_eq!(restored.selected_names, vec!["decoy.txt".to_owned()]);

    // The shadow file itself is untouched proof-positive.
    assert_eq!(
        std::fs::read(shadow.path().join("decoy.txt")).expect("shadow still exists"),
        b"local shadow",
        "the local shadow must never be read or altered by the unavailable route"
    );
}

#[test]
fn malformed_connection_report_never_echoes_a_forbidden_password_value() {
    let (_local, mut workspace) = local_workspace();
    let stores = tempfile::tempdir().expect("stores");
    let connections = ConnectionStore::at(stores.path().join("connections.toml"));
    let secret = "DO_NOT_ECHO_SECRET";
    std::fs::write(
        connections.path(),
        format!(
            "[[connection]]\nnickname = \"bad\"\nkind = \"sftp\"\nhost = \"host.test\"\nport = 22\nusername = \"alice\"\npassword = \"{secret}\"\nauto_reconnect = true\n"
        ),
    )
    .expect("write malformed connection store");
    workspace.set_connection_store(connections);
    let session_store = SessionStore::at(stores.path().join("missing-session.toml"));

    let report = workspace
        .restore_session_with_auto_reconnect(
            session_store,
            VPath::root(),
            Some(&AutoReconnectOptions::default()),
        )
        .expect("malformed connections remain non-fatal");

    assert_eq!(report.auto_reconnect.failures.len(), 1);
    let raw = &report.auto_reconnect.failures[0].1;
    let debug = format!("{report:?}");
    let messages = report.failure_messages().join("\n");
    assert!(raw.contains("password"), "reason should name the field");
    assert!(
        messages.starts_with("Saved connections could not be loaded: "),
        "store-level failure needs product copy: {messages}"
    );
    assert!(
        !messages.contains("<store>"),
        "internal store marker reached product copy: {messages}"
    );
    for rendered in [raw.as_str(), debug.as_str(), messages.as_str()] {
        assert!(
            !rendered.contains(secret),
            "startup report leaked credential value: {rendered}"
        );
    }
}
