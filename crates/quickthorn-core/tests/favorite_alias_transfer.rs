#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use quickthorn_api::{FavoriteRecord, PaneSide, Query, TransferOperation};
use quickthorn_core::{favorite_local_target, FavoriteSnapshot, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;

fn path(text: &str) -> VPath {
    VPath::parse(text).unwrap()
}
fn fixture() -> (Workspace, tempfile::TempDir) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/report", b"real payload")
            .dir("/archive")
            .dir("/archive/2026")
            .dir_named("/archive/2026", native_name())
            .dir("/archive/2026/n�")
            .dir_named("/archive", native_name())
            .dir("/archive/n�")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let mut ws = Workspace::new(mounts, path("/src"), path("/archive")).unwrap();
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .unwrap()
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    ws.select_all().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(temp.path().join("favorites.toml"));
    let rows = [("archive", "/archive"), ("missing", "/missing")]
        .into_iter()
        .map(|(id, target)| {
            let mut r = FavoriteRecord::folder(id, id, favorite_local_target(&path(target)));
            r.alias = Some(id.into());
            r
        })
        .collect::<Vec<_>>();
    let snapshot: FavoriteSnapshot =
        serde_json::from_value(json!({"version":3,"revision":7,"favorite":rows})).unwrap();
    std::fs::write(store.path(), toml::to_string(&snapshot).unwrap()).unwrap();
    ws.attach_hotlist_store(store).unwrap();
    (ws, temp)
}
fn native_name() -> std::ffi::OsString {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[110, 0xd800])
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'n', 0xff])
    }
}
fn expected(alias: &quickthorn_api::ResolvedAliasPath) -> quickthorn_api::AliasPathExpectation {
    quickthorn_api::AliasPathExpectation {
        dynamic_resolution: None,
        text: alias.text.clone(),
        store_revision: alias.store_revision.clone(),
        target: alias.target.clone(),
        directory_intent: alias.directory_intent,
        bare: alias.bare,
    }
}

fn attach_engine(ws: &mut Workspace, temp: &tempfile::TempDir) -> Arc<quickthorn_ops::Engine> {
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            ws.vfs_provider(),
            quickthorn_ops::ProviderIdentity::new("confirm-fences"),
            quickthorn_ops::Journal::open(temp.path().join("queue.jsonl")).unwrap(),
            ws.job_event_sink(),
        )
        .unwrap(),
    );
    ws.attach_engine(engine.clone());
    engine
}

#[test]
fn alias_transfer_final_lock_rechecks_repoint_and_removal_after_preflight() {
    for phase in ["before", "after"] {
        for remove in [false, true] {
            let (mut ws, temp) = fixture();
            let engine = attach_engine(&mut ws, &temp);
            let journal = std::fs::read(temp.path().join("queue.jsonl")).unwrap();
            let draft = ws.prepare_transfer(TransferOperation::Copy).unwrap();
            let preview = ws
                .prepare_transfer_preview(draft.capture, "@archive".into(), None)
                .unwrap()
                .perform();
            let alias = ws.finish_transfer_validation(preview).alias.unwrap();
            let outcome = (phase == "after").then(|| {
                ws.prepare_transfer_confirmation(
                    draft.capture,
                    alias.text.clone(),
                    Some(expected(&alias)),
                )
                .unwrap()
                .perform()
            });
            let store = FavoriteStore::at(temp.path().join("favorites.toml"));
            let mutation = if remove {
                quickthorn_api::FavoriteMutation::Remove {
                    id: "archive".into(),
                }
            } else {
                let mut row = FavoriteRecord::folder(
                    "archive",
                    "changed",
                    favorite_local_target(&path("/archive/2026")),
                );
                row.alias = Some("archive".into());
                quickthorn_api::FavoriteMutation::Edit { record: row }
            };
            store.mutate(None, mutation).unwrap();
            ws.attach_hotlist_store(store).unwrap();
            let error = if let Some(outcome) = outcome {
                ws.finish_transfer_confirmation(
                    outcome,
                    quickthorn_api::TransferInterpretation::Directory,
                )
                .unwrap_err()
            } else {
                match ws.prepare_transfer_confirmation(
                    draft.capture,
                    alias.text.clone(),
                    Some(expected(&alias)),
                ) {
                    Err(error) => error,
                    Ok(_) => panic!("admitted changed alias before provider preflight"),
                }
            };
            assert!(
                matches!(error, quickthorn_core::CoreError::AliasPath(error) if matches!(*error, quickthorn_api::AliasPathError::StaleResolution { .. })),
                "removal={remove}"
            );
            assert!(engine.jobs().is_empty());
            assert_eq!(
                std::fs::read(temp.path().join("queue.jsonl")).unwrap(),
                journal
            );
            assert!(ws.vfs_provider().read(&path("/archive/report")).is_err());
            assert!(ws
                .vfs_provider()
                .read(&path("/archive/2026/report"))
                .is_err());
        }
    }
}

#[test]
fn alias_transfer_remote_disconnect_remount_and_provider_shadow_never_redirect() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let server =
        FixtureServer::start(&[("base", FixtureNode::Dir(&[("deep", FixtureNode::Dir(&[]))]))]);
    for phase in ["before", "after"] {
        for change in ["disconnect", "remount", "shadow", "remote-shadow"] {
            let (mut ws, temp) = fixture();
            let connections =
                quickthorn_core::ConnectionStore::at(temp.path().join("connections.toml"));
            let saved = connections
                .create(quickthorn_core::SavedConnection {
                    id: String::new(),
                    nickname: "Archive server".into(),
                    kind: quickthorn_core::ConnectionKind::Sftp,
                    host: server.addr().ip().to_string(),
                    port: server.addr().port(),
                    username: FIXTURE_USER.into(),
                    remote_root: Some("/base".into()),
                    share: None,
                    auto_reconnect: false,
                    auth: Default::default(),
                })
                .unwrap();
            ws.set_connection_store(connections);
            let connect = || quickthorn_vfs::SftpConnectOptions {
                host: saved.host.clone(),
                port: saved.port,
                username: saved.username.clone(),
                auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.into()),
                remote_root: "/base".into(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            };
            let id = ws.connect_sftp(connect()).unwrap();
            let root = ws
                .list_locations(false)
                .into_iter()
                .find(|l| l.id == id)
                .unwrap()
                .root;
            let mut destination = VPath::from_os_path(&root).unwrap();
            destination.push("deep".into());
            let store = FavoriteStore::at(temp.path().join("favorites.toml"));
            let mut row = FavoriteRecord::folder(
                "server",
                "Server",
                quickthorn_api::FavoriteTarget::SavedConnection {
                    connection_id: saved.id.clone(),
                    relative_path: "deep".into(),
                },
            );
            row.alias = Some("server".into());
            store
                .mutate(None, quickthorn_api::FavoriteMutation::Add { record: row })
                .unwrap();
            ws.attach_hotlist_store(store).unwrap();
            let engine = attach_engine(&mut ws, &temp);
            let journal = std::fs::read(temp.path().join("queue.jsonl")).unwrap();
            let draft = ws.prepare_transfer(TransferOperation::Copy).unwrap();
            let preview = ws
                .prepare_transfer_preview(draft.capture, "@server".into(), None)
                .unwrap()
                .perform();
            let alias = ws.finish_transfer_validation(preview).alias.unwrap();
            let outcome = (phase == "after").then(|| {
                ws.prepare_transfer_confirmation(
                    draft.capture,
                    "@server".into(),
                    Some(expected(&alias)),
                )
                .unwrap()
                .perform()
            });
            if change == "shadow" || change == "remote-shadow" {
                let kind = if change == "shadow" {
                    quickthorn_vfs::ProviderKind::Local
                } else {
                    quickthorn_vfs::ProviderKind::Sftp
                };
                ws.mounted_provider().mount(
                    destination.clone(),
                    Arc::new(FakeVfs::builder().build().with_kind(kind)),
                );
            } else {
                ws.disconnect_location(&id).unwrap();
                if change == "remount" {
                    ws.connect_sftp(connect()).unwrap();
                    // Old concrete path must not become authority after logical reconnect.
                    ws.mounted_provider().mount(
                        destination.clone(),
                        Arc::new(
                            FakeVfs::builder()
                                .build()
                                .with_kind(quickthorn_vfs::ProviderKind::Local),
                        ),
                    );
                }
            }
            let attempts = (
                ws.connection_attempts().generation(),
                ws.connection_attempts().pending_count(),
                ws.connection_attempts().retained_count(),
            );
            if let Some(outcome) = outcome {
                match ws.finish_transfer_confirmation(
                    outcome,
                    quickthorn_api::TransferInterpretation::Directory,
                ) {
                    Err(quickthorn_core::CoreError::AliasPath(_)) => {}
                    Ok(result) => {
                        assert!(result.job.is_none());
                        assert!(result.validation.refusal.is_some());
                    }
                    other => panic!("{phase}/{change}: {other:?}"),
                }
            } else {
                assert!(matches!(
                    ws.prepare_transfer_confirmation(
                        draft.capture,
                        "@server".into(),
                        Some(expected(&alias))
                    ),
                    Err(quickthorn_core::CoreError::AliasPath(_))
                ));
            }
            assert_eq!(
                (
                    ws.connection_attempts().generation(),
                    ws.connection_attempts().pending_count(),
                    ws.connection_attempts().retained_count()
                ),
                attempts
            );
            assert!(engine.jobs().is_empty(), "{phase}/{change}");
            assert_eq!(
                std::fs::read(temp.path().join("queue.jsonl")).unwrap(),
                journal
            );
            let mut copied = destination;
            copied.push("report".into());
            assert!(ws.vfs_provider().read(&copied).is_err());
        }
    }
}

#[test]
fn alias_transfer_native_repoint_fresh_metadata_confirms_exact_bytes_and_folder_open() {
    let (mut ws, temp) = fixture();
    let engine = attach_engine(&mut ws, &temp);
    let draft = ws.prepare_transfer(TransferOperation::Copy).unwrap();
    ws.begin_folder_completion(quickthorn_api::FolderCompletionArgs {
        dynamic_resolution: None,
        intent: "native-confirm".into(),
        generation: 1,
        text: "@archive/n".into(),
        context: ws.capture_folder_context(None),
        len: 20,
    })
    .unwrap();
    let page = loop {
        let page = ws.folder_completion_window("native-confirm", 1).unwrap();
        if page.status != quickthorn_api::FolderWorkStatus::Pending {
            break page;
        }
        std::thread::yield_now();
    };
    let mut old_path = path("/archive");
    old_path.push(native_name().into());
    let alias = page
        .rows
        .iter()
        .find(|r| r.destination.target == favorite_local_target(&old_path))
        .unwrap()
        .destination
        .alias
        .clone()
        .unwrap();
    let journal = std::fs::read(temp.path().join("queue.jsonl")).unwrap();
    let store = FavoriteStore::at(temp.path().join("favorites.toml"));
    let mut row = FavoriteRecord::folder(
        "archive",
        "new archive",
        favorite_local_target(&path("/archive/2026")),
    );
    row.alias = Some("archive".into());
    store
        .mutate(None, quickthorn_api::FavoriteMutation::Edit { record: row })
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let error = match ws.prepare_transfer_confirmation(
        draft.capture,
        alias.text.clone(),
        Some(expected(&alias)),
    ) {
        Err(error) => error,
        Ok(_) => panic!("old target accepted"),
    };
    let quickthorn_core::CoreError::AliasPath(error) = error else {
        panic!("typed stale")
    };
    let quickthorn_api::AliasPathError::StaleResolution { current, .. } = *error else {
        panic!("stale")
    };
    let quickthorn_api::AliasPathOutcome::Resolved { resolution: fresh } = *current else {
        panic!("current resolution")
    };
    let mut target = path("/archive/2026");
    target.push(native_name().into());
    assert_eq!(fresh.target, favorite_local_target(&target));
    assert!(engine.jobs().is_empty());
    assert_eq!(
        std::fs::read(temp.path().join("queue.jsonl")).unwrap(),
        journal
    );
    let prepared = ws
        .prepare_transfer_preview(draft.capture, fresh.text.clone(), Some(&expected(&fresh)))
        .unwrap();
    let validation = ws.finish_transfer_validation(prepared.perform());
    assert_eq!(validation.alias.as_ref().unwrap().target, fresh.target);
    let prepared = ws
        .prepare_transfer_confirmation(draft.capture, fresh.text.clone(), Some(expected(&fresh)))
        .unwrap();
    let outcome = prepared.perform();
    let confirmation = ws
        .finish_transfer_confirmation(outcome, quickthorn_api::TransferInterpretation::Directory)
        .unwrap();
    let id = confirmation.job.unwrap();
    for _ in quickthorn_testkit::tries() {
        if engine.job(id).unwrap().state.is_terminal() {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(
        engine.job(id).unwrap().state,
        quickthorn_api::JobState::Completed
    );
    assert_eq!(engine.jobs().len(), 1);
    let mut copied = target.clone();
    copied.push("report".into());
    assert_eq!(
        ws.vfs_provider()
            .read(&copied)
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"real payload"
    );
    assert!(ws
        .vfs_provider()
        .read(&path("/archive/2026/n�/report"))
        .is_err());
    let args: quickthorn_api::FolderOpenArgs = serde_json::from_value(json!({"destination":{"target":fresh.target},"context":ws.capture_folder_context(None),"alias_expectation":expected(&fresh),"mode":"other","intent":"native-second"})).unwrap();
    ws.begin_folder_open(args).unwrap();
    let opened = ws
        .wait_folder_open("native-second", std::time::Duration::from_secs(5))
        .unwrap();
    assert_eq!(opened.status, quickthorn_api::FolderWorkStatus::Opened);
    assert_eq!(
        ws.column(PaneSide::Right).active().file().unwrap().path(),
        &target
    );
}
#[test]
fn alias_transfer_native_preview_preserves_selected_identity_across_unrelated_revisions() {
    let (mut ws, temp) = fixture();
    let engine = attach_engine(&mut ws, &temp);
    let draft = ws.prepare_transfer(TransferOperation::Copy).unwrap();
    ws.begin_folder_completion(quickthorn_api::FolderCompletionArgs {
        dynamic_resolution: None,
        intent: "picker".into(),
        generation: 1,
        text: "@archive/n".into(),
        context: ws.capture_folder_context(None),
        len: 20,
    })
    .unwrap();
    let page = loop {
        let page = ws.folder_completion_window("picker", 1).unwrap();
        if page.status != quickthorn_api::FolderWorkStatus::Pending {
            break page;
        }
        std::thread::yield_now();
    };
    let mut native_path = path("/archive");
    native_path.push(native_name().into());
    let alias = page
        .rows
        .iter()
        .find(|row| row.destination.target == favorite_local_target(&native_path))
        .unwrap()
        .destination
        .alias
        .as_ref()
        .unwrap();
    let old = expected(alias);
    let store = FavoriteStore::at(temp.path().join("favorites.toml"));
    let mut unrelated = FavoriteRecord::folder(
        "other",
        "unrelated",
        favorite_local_target(&path("/archive/2026")),
    );
    unrelated.alias = Some("other".into());
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Add { record: unrelated },
        )
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let result = query(
        &mut ws,
        json!({"ValidateTransfer":{"capture":draft.capture,"destination":old.text,"alias_expectation":old}}),
    );
    let alias: quickthorn_api::ResolvedAliasPath =
        serde_json::from_value(result["TransferValidation"]["alias"].clone()).unwrap();
    assert_eq!(alias.target, favorite_local_target(&native_path));
    assert_ne!(alias.store_revision, old.store_revision);
    let result = query(
        &mut ws,
        json!({"ValidateTransfer":{"capture":draft.capture,"destination":alias.text,"alias_expectation":expected(&alias)}}),
    );
    assert_eq!(
        result["TransferValidation"]["alias"]["target"],
        serde_json::to_value(favorite_local_target(&native_path)).unwrap()
    );
    assert_eq!(result["TransferValidation"]["refusal"], Value::Null);
    let fresh: quickthorn_api::ResolvedAliasPath =
        serde_json::from_value(result["TransferValidation"]["alias"].clone()).unwrap();
    let prepared = ws
        .prepare_transfer_confirmation(draft.capture, fresh.text.clone(), Some(expected(&fresh)))
        .unwrap();
    let confirmed = ws
        .finish_transfer_confirmation(
            prepared.perform(),
            quickthorn_api::TransferInterpretation::Directory,
        )
        .unwrap();
    let id = confirmed.job.unwrap();
    for _ in quickthorn_testkit::tries() {
        if engine.job(id).unwrap().state.is_terminal() {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(engine.jobs().len(), 1);
    assert_eq!(
        engine.job(id).unwrap().state,
        quickthorn_api::JobState::Completed
    );
    native_path.push("report".into());
    assert_eq!(
        ws.vfs_provider()
            .read(&native_path)
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"real payload"
    );
    assert!(ws.vfs_provider().read(&path("/archive/n�/report")).is_err());
}
#[test]
fn alias_transfer_disconnected_remote_refuses_without_connection_or_queue() {
    let (mut ws, temp) = fixture();
    let journal = temp.path().join("queue.jsonl");
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            ws.vfs_provider(),
            quickthorn_ops::ProviderIdentity::new("disconnected-alias"),
            quickthorn_ops::Journal::open(&journal).unwrap(),
            ws.job_event_sink(),
        )
        .unwrap(),
    );
    ws.attach_engine(engine.clone());
    let queue_before = std::fs::read(&journal).unwrap();
    let store = quickthorn_core::ConnectionStore::at(temp.path().join("connections.toml"));
    let saved = store
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Offline archive".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "offline.invalid".into(),
            port: 22,
            username: "fixture".into(),
            remote_root: None,
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .unwrap();
    ws.set_connection_store(store);
    let mut row = FavoriteRecord::folder(
        "server",
        "Server",
        quickthorn_api::FavoriteTarget::SavedConnection {
            connection_id: saved.id,
            relative_path: "archive".into(),
        },
    );
    row.alias = Some("server".into());
    let store = FavoriteStore::at(temp.path().join("favorites.toml"));
    store
        .mutate(None, quickthorn_api::FavoriteMutation::Add { record: row })
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let draft = ws.prepare_transfer(TransferOperation::Copy).unwrap();
    let before = (
        ws.connection_attempts().generation(),
        ws.connection_attempts().pending_count(),
        ws.connection_attempts().retained_count(),
    );
    let error = quickthorn_core::handle_query(
        Some(&mut ws),
        &quickthorn_core::build_registry().unwrap(),
        &quickthorn_core::default_keymap().unwrap(),
        serde_json::from_value(
            json!({"ValidateTransfer":{"capture":draft.capture,"destination":"@server/in"}}),
        )
        .unwrap(),
    )
    .unwrap_err();
    assert!(
        matches!(error.kind, quickthorn_api::ApiErrorKind::AliasPath { error } if matches!(*error, quickthorn_api::AliasPathError::NotConnected { .. }))
    );
    assert_eq!(
        (
            ws.connection_attempts().generation(),
            ws.connection_attempts().pending_count(),
            ws.connection_attempts().retained_count()
        ),
        before
    );
    assert!(engine.jobs().is_empty());
    assert_eq!(std::fs::read(journal).unwrap(), queue_before);
}
#[test]
fn alias_transfer_refuses_local_alias_redirected_to_an_unrelated_mounted_provider() {
    let (mut ws, _temp) = fixture();
    ws.mounted_provider().mount(
        path("/archive"),
        Arc::new(
            FakeVfs::builder()
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Sftp),
        ),
    );
    let draft = ws.prepare_transfer(TransferOperation::Copy).unwrap();
    let error = quickthorn_core::handle_query(
        Some(&mut ws),
        &quickthorn_core::build_registry().unwrap(),
        &quickthorn_core::default_keymap().unwrap(),
        serde_json::from_value(
            json!({"ValidateTransfer":{"capture":draft.capture,"destination":"@archive"}}),
        )
        .unwrap(),
    )
    .unwrap_err();
    assert!(
        matches!(error.kind, quickthorn_api::ApiErrorKind::AliasPath { error } if matches!(*error, quickthorn_api::AliasPathError::TargetNeedsRepair { .. }))
    );
}
fn query(ws: &mut Workspace, value: Value) -> Value {
    serde_json::to_value(
        quickthorn_core::handle_query(
            Some(ws),
            &quickthorn_core::build_registry().unwrap(),
            &quickthorn_core::default_keymap().unwrap(),
            serde_json::from_value::<Query>(value).unwrap(),
        )
        .unwrap(),
    )
    .unwrap()
}
#[test]
fn alias_transfer_interpretation_keeps_raw_text_and_forces_missing_bare_directory() {
    let (mut ws, _temp) = fixture();
    let draft = ws.prepare_transfer(TransferOperation::Copy).unwrap();
    for (text, target, meaning, refusal) in [
        ("@archive", "/archive", "Directory", Value::Null),
        (
            "@missing",
            "/missing",
            "Directory",
            json!("MissingDirectory"),
        ),
        (
            "@archive/2026/report-v2",
            "/archive/2026/report-v2",
            "ExactPath",
            Value::Null,
        ),
        (
            "@archive/2026/new/",
            "/archive/2026/new",
            "Directory",
            json!("MissingDirectory"),
        ),
    ] {
        let result = query(
            &mut ws,
            json!({"ValidateTransfer":{"capture":draft.capture,"destination":text}}),
        );
        let v = &result["TransferValidation"];
        assert_eq!(v["destination"], text);
        assert_eq!(v["resolved_destination"], target);
        assert_eq!(v["interpretation"], meaning);
        assert_eq!(v["refusal"], refusal);
        assert_eq!(v["alias"]["text"], text);
    }
}

#[test]
fn alias_transfer_confirmation_stale_refuses_before_queue_then_one_real_copy() {
    use quickthorn_api::{Command, FavoriteMutation, JobState};
    let (mut ws, temp) = fixture();
    let journal = temp.path().join("queue.jsonl");
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            ws.vfs_provider(),
            quickthorn_ops::ProviderIdentity::new("alias-transfer"),
            quickthorn_ops::Journal::open(&journal).unwrap(),
            ws.job_event_sink(),
        )
        .unwrap(),
    );
    ws.attach_engine(engine.clone());
    let draft = ws.prepare_transfer(TransferOperation::Copy).unwrap();
    let preview = query(
        &mut ws,
        json!({"ValidateTransfer":{"capture":draft.capture,"destination":"@archive"}}),
    )["TransferValidation"]
        .clone();
    let a = &preview["alias"];
    let expected = json!({"text":a["text"],"store_revision":a["store_revision"],"target":a["target"],"bare":a["bare"],"directory_intent":a["directory_intent"]});
    let mut changed = FavoriteRecord::folder(
        "archive",
        "archive",
        favorite_local_target(&path("/archive/2026")),
    );
    changed.alias = Some("archive".into());
    let registry = quickthorn_core::build_registry().unwrap();
    let store = FavoriteStore::at(temp.path().join("favorites.toml"));
    store
        .mutate(None, FavoriteMutation::Edit { record: changed })
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let before = std::fs::read(&journal).unwrap();
    let command: Command = serde_json::from_value(json!({"ConfirmTransfer":{"capture":draft.capture,"destination":"@archive","interpretation":"Directory","alias_expectation":expected}})).unwrap();
    let error = quickthorn_core::handle_command(&mut ws, &registry, command).unwrap_err();
    assert!(
        matches!(error.kind, quickthorn_api::ApiErrorKind::AliasPath { .. }),
        "{error:?}"
    );
    assert!(engine.jobs().is_empty());
    assert_eq!(std::fs::read(&journal).unwrap(), before);
    let fresh = query(
        &mut ws,
        json!({"ValidateTransfer":{"capture":draft.capture,"destination":"@archive"}}),
    )["TransferValidation"]
        .clone();
    let a = &fresh["alias"];
    let expected = json!({"text":a["text"],"store_revision":a["store_revision"],"target":a["target"],"bare":a["bare"],"directory_intent":a["directory_intent"]});
    let command: Command = serde_json::from_value(json!({"ConfirmTransfer":{"capture":draft.capture,"destination":"@archive","interpretation":"Directory","alias_expectation":expected}})).unwrap();
    let result = quickthorn_core::handle_command(&mut ws, &registry, command)
        .unwrap()
        .unwrap();
    let quickthorn_api::QueryResult::TransferConfirmation(confirmation) = result else {
        panic!("confirmation")
    };
    let id = confirmation.job.unwrap();
    for _ in quickthorn_testkit::tries() {
        if engine.job(id).unwrap().state.is_terminal() {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(engine.job(id).unwrap().state, JobState::Completed);
    assert_eq!(engine.jobs().len(), 1);
    let bytes = ws
        .vfs_provider()
        .read(&path("/archive/2026/report"))
        .unwrap()
        .read_to_end()
        .unwrap();
    assert_eq!(bytes, b"real payload");
}
