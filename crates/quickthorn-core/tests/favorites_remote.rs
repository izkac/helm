//! Durable saved IDs, cached picks and real coordinator/SFTP destination proof.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{
    FavoriteTarget, FolderAvailability, FolderOpenArgs, FolderOpenMode, FolderResolveArgs,
    FolderWorkStatus, PaneSide,
};
use quickthorn_core::{
    AutoReconnectOptions, ConnectionKind, ConnectionStore, FavoriteStore, SavedConnection,
    Workspace,
};
use quickthorn_platform::credentials::{
    sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{MountTable, VPath};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn local() -> (Workspace, Arc<FakeVfs>) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/source")
            .file("/source/mark", 1)
            .dir("/other")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/source").expect("path"),
        VPath::parse("/other").expect("path"),
    )
    .expect("workspace");
    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session();
    let until = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(session.is_complete());
    ws.cursor_first().expect("cursor");
    ws.toggle_selection().expect("mark");
    (ws, vfs)
}
fn saved(server: &FixtureServer) -> SavedConnection {
    SavedConnection {
        id: String::new(),
        nickname: "Vault".into(),
        kind: ConnectionKind::Sftp,
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.into(),
        remote_root: Some("/base".into()),
        share: None,
        auto_reconnect: false,
        auth: Default::default(),
    }
}
fn remote_args(ws: &Workspace, id: &str, mode: FolderOpenMode) -> FolderOpenArgs {
    FolderOpenArgs {
        expected: None,
        generation: 0,
        alias_expectation: None,
        destination: FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            target: Some(FavoriteTarget::SavedConnection {
                connection_id: id.into(),
                relative_path: "deep".into(),
            }),
            favorite_id: None,
            path: None,
            context: None,
            source: Default::default(),
            side: None,
        },
        context: ws.capture_folder_context(Some(PaneSide::Left)),
        mode,
        existing_tab: None,
        intent: "remote-open".into(),
    }
}

fn assert_remote_copy_path_roundtrip(connection: SavedConnection, relative_path: &str) {
    let directory = tempfile::tempdir().expect("stores");
    let connections = ConnectionStore::at(directory.path().join("connections.toml"));
    let id = connections.create(connection).expect("saved connection").id;
    let target = FavoriteTarget::SavedConnection {
        connection_id: id,
        relative_path: relative_path.into(),
    };
    let (mut ws, vfs) = local();
    ws.set_connection_store(connections);
    ws.attach_hotlist_store(FavoriteStore::at(directory.path().join("hotlist.toml")))
        .expect("favorites");
    ws.hotlist_add_args(quickthorn_api::HotlistAddArgs::Fields(Box::new(
        quickthorn_api::HotlistAddFields {
            record: Some(quickthorn_api::FavoriteRecord {
                id: String::new(),
                name: "Copied remote folder".into(),
                place: quickthorn_api::FavoritePlace::Folder(target.clone().into()),
                group_id: None,
                alias: None,
                quick_key: None,
            }),
            ..Default::default()
        },
    )))
    .expect("favorite");
    let session = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file")
        .session();
    let until = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(session.is_complete());
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let before = ws.session_snapshot();
    let calls = vfs.fault_reports();
    let attempts = ws.connection_attempts().retained_count();
    let args = |target, path| FolderResolveArgs {
        project: None,
        dynamic_resolution: None,
        target,
        path,
        favorite_id: None,
        context: None,
        source: Default::default(),
        side: None,
    };
    let picked = ws
        .resolve_folder_destination(args(Some(target.clone()), None))
        .expect("pick");
    let rows = ws
        .folder_search(Default::default())
        .expect("cached search")
        .rows;
    assert_eq!(rows[0].path, picked.path);
    let reopened = ws.resolve_folder_destination(args(None, Some(picked.path.as_str().into())));
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(vfs.fault_reports(), calls);
    assert_eq!(ws.connection_attempts().retained_count(), attempts);
    assert_eq!(ws.connection_attempts().pending_count(), 0);
    assert_eq!(reopened.expect("copied address resolves").target, target);
}

fn copy_path_connection() -> SavedConnection {
    SavedConnection {
        id: String::new(),
        nickname: "Disconnected fixture".into(),
        kind: ConnectionKind::Sftp,
        host: "2001:db8::7".into(),
        port: 2222,
        username: "reader".into(),
        remote_root: Some("/base".into()),
        share: None,
        auto_reconnect: false,
        auth: Default::default(),
    }
}

#[test]
fn remote_copy_path_roundtrip_preserves_literal_percent_escape() {
    assert_remote_copy_path_roundtrip(copy_path_connection(), "percent%20name");
}

#[test]
fn remote_copy_path_roundtrip_preserves_fragment_character() {
    assert_remote_copy_path_roundtrip(copy_path_connection(), "reports#2026");
}

#[test]
fn remote_copy_path_roundtrip_preserves_query_character() {
    assert_remote_copy_path_roundtrip(copy_path_connection(), "reports?2026");
}

#[test]
fn remote_copy_path_roundtrip_preserves_sftp_username_root_and_utf8_segments() {
    let mut connection = copy_path_connection();
    connection.username = "reader%20 @/ž?#".into();
    connection.remote_root = Some("/base%20 #?ž/@:$&=+".into());
    assert_remote_copy_path_roundtrip(connection, "space ž%20?#/@:$&=+");
}

#[test]
fn remote_copy_path_roundtrip_preserves_smb_share_and_utf8_segments() {
    let mut connection = copy_path_connection();
    connection.kind = ConnectionKind::Smb;
    connection.username.clear();
    connection.remote_root = None;
    connection.share = Some("Team%20 #?ž@$&=+".into());
    assert_remote_copy_path_roundtrip(connection, "space ž%20?#/@:$&=+");
}

#[test]
fn remote_pick_search_and_rename_use_cached_ids_without_provider_or_connection_work() {
    let server =
        FixtureServer::start(&[("base", FixtureNode::Dir(&[("deep", FixtureNode::Dir(&[]))]))]);
    let directory = tempfile::tempdir().expect("stores");
    let store = ConnectionStore::at(directory.path().join("connections.toml"));
    let saved_id = store.create(saved(&server)).expect("saved").id;
    let (mut ws, vfs) = local();
    ws.set_connection_store(store.clone());
    ws.attach_hotlist_store(FavoriteStore::at(directory.path().join("hotlist.toml")))
        .expect("favorites");
    ws.hotlist_add_args(quickthorn_api::HotlistAddArgs::Fields(Box::new(
        quickthorn_api::HotlistAddFields {
            record: Some(quickthorn_api::FavoriteRecord {
                id: String::new(),
                name: "Deep".into(),
                place: quickthorn_api::FavoritePlace::Folder(
                    remote_args(&ws, &saved_id, FolderOpenMode::Other)
                        .destination
                        .target
                        .expect("target")
                        .into(),
                ),
                group_id: None,
                alias: None,
                quick_key: None,
            }),
            ..Default::default()
        },
    )))
    .expect("favorite");
    // Both panes' own listings must be over before calls are counted.
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = ws.column(side).active().file().expect("file").session();
        let until = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < until {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    for op in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let before = ws.session_snapshot();
    let calls = vfs.fault_reports();
    let attempts = ws.connection_attempts().retained_count();
    let picked = ws
        .resolve_folder_destination(remote_args(&ws, &saved_id, FolderOpenMode::Other).destination)
        .expect("pick");
    assert!(matches!(
        picked.target,
        FavoriteTarget::SavedConnection { .. }
    ));
    let page = ws.folder_search(Default::default()).expect("page");
    assert_eq!(
        page.rows[0].availability,
        FolderAvailability::ConnectionRequired
    );
    assert!(page.rows[0].path.as_str().contains("/base/deep"));
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(vfs.fault_reports(), calls);
    assert_eq!(ws.connection_attempts().retained_count(), attempts);
    assert_eq!(ws.connection_attempts().pending_count(), 0);
    ws.rename_saved_connection(&saved_id, "Renamed Vault")
        .expect("rename");
    let renamed = ws.folder_search(Default::default()).expect("renamed");
    assert_eq!(renamed.rows[0].target, picked.target);
    assert_ne!(renamed.revision, page.revision);
    let address = format!(
        "sftp://{}@{}:{}/base/deep",
        FIXTURE_USER,
        server.addr().ip(),
        server.addr().port()
    );
    let parsed = ws
        .resolve_folder_destination(FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: None,
            path: Some(address),
            context: None,
            source: Default::default(),
            side: None,
        })
        .expect("URL");
    assert_eq!(parsed.target, picked.target);
    ws.forget_saved_connection(&saved_id).expect("forget");
    assert!(matches!(
        ws.folder_search(Default::default()).expect("repair").rows[0].availability,
        FolderAvailability::Repair { .. }
    ));
    assert!(matches!(
        ws.resolve_folder_destination(
            remote_args(&ws, &saved_id, FolderOpenMode::Other).destination
        ),
        Err(quickthorn_core::CoreError::ConnectionsIdNotFound(_))
    ));
    assert_eq!(
        ws.hotlist().entries().len(),
        1,
        "forgotten reference stays repairable"
    );
}

#[test]
fn saved_remote_open_runs_the_shared_coordinator_and_lands_exact_deep_contents() {
    let server = FixtureServer::start(&[(
        "base",
        FixtureNode::Dir(&[
            (
                "deep",
                FixtureNode::Dir(&[("exact-marker", FixtureNode::File(b"deep"))]),
            ),
            ("root-marker", FixtureNode::File(b"root")),
        ]),
    )]);
    let directory = tempfile::tempdir().expect("store");
    let store = ConnectionStore::at(directory.path().join("connections.toml"));
    let saved_id = store.create(saved(&server)).expect("save").id;
    let (mut ws, _) = local();
    ws.set_connection_store(store);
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
        .expect("credential");
    ws.set_credential_store(credentials);
    ws.set_folder_connection_options(AutoReconnectOptions {
        insecure_accept_any_host_key: true,
        ..Default::default()
    });
    let before = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("source file")
        .query_window(0, 10);
    let accepted = ws
        .begin_folder_open(remote_args(&ws, &saved_id, FolderOpenMode::OtherNewTab))
        .expect("admit");
    assert_eq!(accepted.status, FolderWorkStatus::Pending);
    assert!(accepted.connection_attempt.is_some());
    let outcome = ws
        .wait_folder_open(&accepted.intent, Duration::from_secs(10))
        .expect("connected/opened");
    assert_eq!(outcome.status, FolderWorkStatus::Opened);
    let tab = ws.column(PaneSide::Right).active();
    let session = tab.file().expect("remote file").session();
    let until = Instant::now() + Duration::from_secs(10);
    while !session.is_complete() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(session.is_complete());
    assert_eq!(
        tab.file()
            .expect("file")
            .query_window(0, 10)
            .rows
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        ["..", "exact-marker"]
    );
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("source file")
            .query_window(0, 10),
        before
    );
    assert_eq!(ws.active_side(), PaneSide::Left);
    assert_eq!(ws.column(PaneSide::Right).tabs().len(), 2);
    assert!(matches!(
        ws.column(PaneSide::Right).active().route(),
        quickthorn_api::PaneRoute::File {
            remote: Some(_),
            ..
        }
    ));
}

#[test]
fn shared_save_connection_then_failed_favorite_retains_the_draft_and_retry_uses_the_same_id() {
    let server =
        FixtureServer::start(&[("base", FixtureNode::Dir(&[("deep", FixtureNode::Dir(&[]))]))]);
    let directory = tempfile::tempdir().expect("stores");
    let connections = ConnectionStore::at(directory.path().join("connections.toml"));
    let blocked = directory.path().join("blocked");
    let favorites = FavoriteStore::at(blocked.join("hotlist.toml"));
    let (mut ws, _) = local();
    ws.set_connection_store(connections.clone());
    ws.attach_hotlist_store(favorites.clone())
        .expect("missing store reads as empty without touching its parent");
    std::fs::write(&blocked, b"regular file").expect("blocked parent");
    let location = ws
        .connect_sftp(quickthorn_vfs::SftpConnectOptions {
            host: server.addr().ip().to_string(),
            port: server.addr().port(),
            username: FIXTURE_USER.into(),
            auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.into()),
            remote_root: "/base".into(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("unsaved live connection");
    ws.open_location(&location, PaneSide::Right)
        .expect("remote pane");
    let mut deep = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("remote")
        .path()
        .clone();
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    ws.navigate(PaneSide::Right, deep).expect("deep folder");
    let draft = ws
        .folder_favorite_draft(ws.capture_folder_pane(PaneSide::Right))
        .expect("captured Add draft");
    assert!(draft.target.is_none());
    let remote = draft.connection.as_ref().expect("Save connection first");
    assert_eq!(remote.relative_path, "deep");
    let registry = quickthorn_core::build_registry().expect("registry");
    registry.dispatch(&mut ws, "connections.attempt.begin", serde_json::json!({"attempt": 12, "action":"save_only", "kind":"sftp", "host":remote.host, "port":remote.port, "username":remote.username, "remote_root":remote.remote_root,
        "save":{"nickname":"Saved from favorite", "host":remote.host, "port":remote.port, "username":remote.username, "remote_root":remote.remote_root}})).expect("shared Save connection");
    let terminal = ws
        .connection_attempts()
        .terminal_attempt(12)
        .expect("save outcome");
    assert!(terminal.save.expect("separate save half").is_ok());
    let id = ws
        .saved_shortcut_id("Saved from favorite")
        .expect("durable saved ID");
    let record = quickthorn_api::FavoriteRecord {
        id: String::new(),
        name: draft.name.clone(),
        place: quickthorn_api::FavoritePlace::Folder(
            FavoriteTarget::SavedConnection {
                connection_id: id.clone(),
                relative_path: remote.relative_path.clone(),
            }
            .into(),
        ),
        group_id: None,
        alias: None,
        quick_key: None,
    };
    let add = || {
        quickthorn_api::HotlistAddArgs::Fields(Box::new(quickthorn_api::HotlistAddFields {
            record: Some(record.clone()),
            ..Default::default()
        }))
    };
    assert!(
        ws.hotlist_add_args(add()).is_err(),
        "favorite failure stays separate from the successful connection save"
    );
    assert!(ws.hotlist().entries().is_empty());
    assert_eq!(connections.list().expect("saved record").len(), 1);
    assert_eq!(
        connections.get_by_id(&id).expect("durable record").nickname,
        "Saved from favorite"
    );
    assert_eq!(
        ws.folder_favorite_draft(draft.source.clone())
            .expect("cache refreshed by shared Save")
            .target,
        Some(record.folder_target().expect("folder").clone())
    );
    std::fs::remove_file(&blocked).expect("repair parent");
    std::fs::create_dir(&blocked).expect("directory");
    ws.hotlist_refresh().expect("repair observation");
    ws.hotlist_add_args(add())
        .expect("retry only favorite save");
    assert_eq!(connections.list().expect("one connection").len(), 1);
    assert_eq!(ws.hotlist().entries().len(), 1);
    assert_eq!(
        *ws.hotlist().entries()[0].folder_target().expect("folder"),
        *record.folder_target().expect("folder")
    );
    assert_eq!(
        ws.connection_attempts().retained_count(),
        1,
        "retry does not repeat Save connection or authentication"
    );
    assert!(!std::fs::read_to_string(connections.path())
        .expect("non-secret store")
        .contains(FIXTURE_PASS));
}
