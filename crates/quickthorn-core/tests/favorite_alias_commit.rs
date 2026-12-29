#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use quickthorn_api::{
    AliasPathError, AliasPathExpectation, AliasPathOutcome, FavoriteMutation, FavoriteRecord,
    FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderWorkStatus, PaneSide,
};
use quickthorn_core::{favorite_local_target, FavoriteSnapshot, FavoriteStore, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsProvider};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

fn path(text: &str) -> VPath {
    VPath::parse(text).unwrap()
}
fn record(id: &str, target: &str) -> FavoriteRecord {
    let mut row = FavoriteRecord::folder(id, id, favorite_local_target(&path(target)));
    row.alias = Some(id.into());
    row
}
fn fixture() -> (Workspace, Arc<FakeVfs>, tempfile::TempDir, FavoriteStore) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/active")
            .dir("/base")
            .dir("/base/src")
            .file_with_content("/base/src/hit.rs", b"yes")
            .dir("/changed")
            .dir_named("/base", native_name())
            .dir_named("/changed", native_name())
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, path("/active"), path("/base")).unwrap();
    ws.set_credential_store(Arc::new(
        quickthorn_platform::credentials::FakeCredentialStore::new(),
    ));
    for side in [PaneSide::Left, PaneSide::Right] {
        while !ws
            .column(side)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(temp.path().join("favorites.toml"));
    let mut base = record("proj", "/base");
    if let quickthorn_api::FavoritePlace::Folder(folder) = &mut base.place {
        folder.view = Some(quickthorn_api::FavoriteViewPreset {
            filter: Some("no-match".into()),
            ..Default::default()
        });
    }
    let snapshot: FavoriteSnapshot = serde_json::from_value(serde_json::json!({"version":3,"revision":7,"favorite":[base, record("other", "/changed")]})).unwrap();
    std::fs::write(store.path(), toml::to_string(&snapshot).unwrap()).unwrap();
    ws.attach_hotlist_store(store.clone()).unwrap();
    (ws, vfs, temp, store)
}
fn native_name() -> std::ffi::OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'n', 0xff])
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[110, 0xd800])
    }
}

#[test]
fn alias_existing_tabs_native_child_and_stale_current_use_their_own_typed_targets() {
    let (mut ws, vfs, _temp, store) = fixture();
    let mut native_a = path("/base");
    native_a.push(native_name().into());
    let mut native_b = path("/changed");
    native_b.push(native_name().into());
    let decoy = path(&native_b.display());
    assert_ne!(native_b, decoy, "native and text names must discriminate");
    vfs.mkdir(&decoy).unwrap();
    let mut observed = Vec::new();
    for target in [&native_a, &native_b, &decoy] {
        ws.navigate(PaneSide::Right, target.clone()).unwrap();
        let tab = ws.column(PaneSide::Right).active();
        observed.push(quickthorn_api::FolderExistingTab {
            pane: PaneSide::Right,
            tab: tab.id(),
            route_generation: tab.route_generation(),
        });
        ws.new_tab(PaneSide::Right).unwrap();
    }
    ws.navigate(PaneSide::Right, path("/base")).unwrap();
    let context = ws.capture_folder_context(Some(PaneSide::Left));
    ws.begin_folder_completion(quickthorn_api::FolderCompletionArgs {
        dynamic_resolution: None,
        intent: "existing-child".into(),
        generation: 1,
        text: "@proj/n".into(),
        context: context.clone(),
        len: 20,
    })
    .unwrap();
    let page = loop {
        let page = ws.folder_completion_window("existing-child", 1).unwrap();
        if page.status != FolderWorkStatus::Pending {
            break page;
        }
        std::thread::yield_now();
    };
    let child = page
        .rows
        .iter()
        .find(|row| row.destination.target == favorite_local_target(&native_a))
        .unwrap();
    let alias = child.destination.alias.as_ref().unwrap();
    assert_eq!(
        serde_json::to_value(alias).unwrap()["existing_tabs"],
        serde_json::json!([observed[0]])
    );
    let mut open = args(
        &ws,
        &alias.text,
        Some(AliasPathExpectation {
            dynamic_resolution: None,
            text: alias.text.clone(),
            store_revision: alias.store_revision.clone(),
            target: alias.target.clone(),
            directory_intent: alias.directory_intent,
            bare: alias.bare,
        }),
        FolderOpenMode::SwitchTab,
    );
    open.destination.path = None;
    open.destination.target = Some(alias.target.clone());
    open.existing_tab = Some(observed[0].clone());
    store
        .mutate(
            None,
            FavoriteMutation::Edit {
                record: record("proj", "/changed"),
            },
        )
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let before = ws.session_snapshot();
    let AliasPathOutcome::Resolved { resolution } =
        stale(ws.begin_folder_open(open.clone()).unwrap_err())
    else {
        panic!("fresh resolution")
    };
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(resolution.target, favorite_local_target(&native_b));
    assert_eq!(
        serde_json::to_value(&resolution).unwrap()["existing_tabs"],
        serde_json::json!([observed[1]])
    );
    open.intent = "switch-current-child".into();
    open.destination.target = Some(resolution.target.clone());
    open.alias_expectation = Some(AliasPathExpectation {
        dynamic_resolution: None,
        text: resolution.text,
        store_revision: resolution.store_revision,
        target: resolution.target,
        directory_intent: resolution.directory_intent,
        bare: resolution.bare,
    });
    open.existing_tab = Some(observed[1].clone());
    let switched = ws.begin_folder_open(open).unwrap();
    assert_eq!(switched.status, FolderWorkStatus::Switched);
    assert_eq!(switched.tab, Some(observed[1].tab));
    assert_eq!(
        ws.column(PaneSide::Right).active().file().unwrap().path(),
        &native_b
    );
    assert_eq!(ws.column(PaneSide::Left).active().id(), context.source.tab);
    assert_eq!(
        ws.column(PaneSide::Left).active().file().unwrap().path(),
        &path("/active")
    );
}
fn destination(text: &str) -> FolderResolveArgs {
    FolderResolveArgs {
        project: None,
        dynamic_resolution: None,
        path: Some(text.into()),
        favorite_id: None,
        target: None,
        source: Default::default(),
        context: None,
        side: None,
    }
}
fn expectation(ws: &Workspace, text: &str) -> AliasPathExpectation {
    let a = ws
        .resolve_folder_destination(destination(text))
        .unwrap()
        .alias
        .unwrap();
    AliasPathExpectation {
        dynamic_resolution: None,
        text: a.text,
        store_revision: a.store_revision,
        target: a.target,
        directory_intent: a.directory_intent,
        bare: a.bare,
    }
}
fn args(
    ws: &Workspace,
    text: &str,
    expected: Option<AliasPathExpectation>,
    mode: FolderOpenMode,
) -> FolderOpenArgs {
    FolderOpenArgs {
        expected: None,
        generation: 0,
        destination: destination(text),
        alias_expectation: expected,
        context: ws.capture_folder_context(Some(PaneSide::Left)),
        mode,
        existing_tab: None,
        intent: "commit".into(),
    }
}
fn stale(error: quickthorn_core::CoreError) -> AliasPathOutcome {
    match error {
        quickthorn_core::CoreError::AliasPath(error) => match *error {
            AliasPathError::StaleResolution { current, .. } => *current,
            other => panic!("not stale: {other:?}"),
        },
        other => panic!("not alias: {other:?}"),
    }
}
fn settle(ws: &mut Workspace) -> quickthorn_api::FolderOpenResult {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let result = ws.folder_open_result("commit").unwrap();
        if result.status != FolderWorkStatus::Pending {
            return result;
        }
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
}

#[test]
fn commit_repoint_removed_and_intent_mismatch_refuse_before_effects_all_modes() {
    for mode in [
        FolderOpenMode::Current,
        FolderOpenMode::NewTab,
        FolderOpenMode::Other,
        FolderOpenMode::OtherNewTab,
        FolderOpenMode::SwitchTab,
    ] {
        for change in ["repoint", "remove", "intent", "text"] {
            let (mut ws, vfs, _temp, store) = fixture();
            let mut expected = expectation(&ws, "@proj/src/");
            match change {
                "repoint" => {
                    store
                        .mutate(
                            None,
                            FavoriteMutation::Edit {
                                record: record("proj", "/changed"),
                            },
                        )
                        .unwrap();
                    ws.attach_hotlist_store(store).unwrap();
                }
                "remove" => {
                    store
                        .mutate(None, FavoriteMutation::Remove { id: "proj".into() })
                        .unwrap();
                    ws.attach_hotlist_store(store).unwrap();
                }
                "intent" => expected.directory_intent = false,
                "text" => expected.text = "@proj/other/".into(),
                _ => unreachable!(),
            }
            let before = ws.session_snapshot();
            let attempts = ws.connection_attempts().generation();
            for op in [OpKind::List, OpKind::Metadata] {
                vfs.schedule(FaultRule::delay(op, Duration::ZERO));
            }
            let result = stale(
                ws.begin_folder_open(args(&ws, "@proj/src/", Some(expected), mode))
                    .unwrap_err(),
            );
            if change == "remove" {
                assert!(matches!(
                    result,
                    AliasPathOutcome::Error {
                        error: AliasPathError::UnknownAlias { .. }
                    }
                ));
            } else {
                assert!(matches!(result, AliasPathOutcome::Resolved { .. }));
            }
            assert_eq!(ws.session_snapshot(), before);
            assert_eq!(ws.connection_attempts().generation(), attempts);
            assert!(vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
        }
    }
}

#[test]
fn commit_requires_preview_but_preserves_specific_errors() {
    let (mut ws, _, _temp, store) = fixture();
    assert!(
        matches!(ws.begin_folder_open(args(&ws, "@proj", None, FolderOpenMode::Current)), Err(quickthorn_core::CoreError::Favorite(quickthorn_core::FavoriteError::Validation { field, .. })) if field == "alias_expectation")
    );
    for text in ["@missing", "@proj/../escape"] {
        assert!(matches!(
            ws.begin_folder_open(args(&ws, text, None, FolderOpenMode::Current)),
            Err(quickthorn_core::CoreError::AliasPath(_))
        ));
    }
    let mut pair = record("pair", "/base");
    pair.place = quickthorn_api::FavoritePlace::Pair {
        left: favorite_local_target(&path("/base")).into(),
        right: favorite_local_target(&path("/changed")).into(),
    };
    store
        .mutate(None, FavoriteMutation::Add { record: pair })
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let before = ws.session_snapshot();
    assert!(
        matches!(ws.begin_folder_open(args(&ws, "@pair", None, FolderOpenMode::Current)), Err(quickthorn_core::CoreError::AliasPath(error)) if matches!(*error, AliasPathError::NotAFolderDestination { .. }))
    );
    assert_eq!(ws.session_snapshot(), before);
}

#[test]
fn commit_switch_tab_uses_alias_destination_without_applying_preset() {
    let (mut ws, _, _temp, _) = fixture();
    let mut open = args(
        &ws,
        "@proj",
        Some(expectation(&ws, "@proj")),
        FolderOpenMode::SwitchTab,
    );
    let capture = &open.context.other;
    open.existing_tab = Some(quickthorn_api::FolderExistingTab {
        pane: capture.pane,
        tab: capture.tab,
        route_generation: capture.route_generation,
    });
    ws.begin_folder_open(open).unwrap();
    assert_eq!(settle(&mut ws).status, FolderWorkStatus::Switched);
    let tab = ws.column(PaneSide::Right).active().file().unwrap();
    assert_eq!(tab.path(), &path("/base"));
    assert!(!tab.query_window(0, 20).rows.is_empty());
}

#[test]
fn commit_unrelated_revision_opens_all_modes_and_ignores_preset() {
    for mode in [
        FolderOpenMode::Current,
        FolderOpenMode::NewTab,
        FolderOpenMode::Other,
        FolderOpenMode::OtherNewTab,
    ] {
        let (mut ws, _, _temp, store) = fixture();
        let expected = expectation(&ws, "@proj/src/");
        let mut other = record("other", "/changed");
        other.name = "changed label".into();
        store
            .mutate(None, FavoriteMutation::Edit { record: other })
            .unwrap();
        ws.attach_hotlist_store(store).unwrap();
        ws.begin_folder_open(args(&ws, "@proj/src/", Some(expected), mode))
            .unwrap();
        assert_eq!(settle(&mut ws).status, FolderWorkStatus::Opened);
        let side = if matches!(mode, FolderOpenMode::Other | FolderOpenMode::OtherNewTab) {
            PaneSide::Right
        } else {
            PaneSide::Left
        };
        let tab = ws.column(side).active().file().unwrap();
        assert_eq!(tab.path(), &path("/base/src"));
        while !tab.session().is_complete() {
            std::thread::yield_now();
        }
        assert_eq!(
            tab.query_window(0, 20)
                .rows
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            ["..", "hit.rs"]
        );
    }
}

#[test]
fn commit_typed_native_completion_keeps_identity_and_rechecks_parent() {
    for change in ["unchanged", "repoint", "superseded", "expired"] {
        let (mut ws, _, _temp, store) = fixture();
        let completion = quickthorn_api::FolderCompletionArgs {
            dynamic_resolution: None,
            intent: "children".into(),
            generation: 1,
            text: if cfg!(windows) { "@proj\\n" } else { "@proj/n" }.into(),
            context: ws.capture_folder_context(None),
            len: 20,
        };
        ws.begin_folder_completion(completion.clone()).unwrap();
        let page = loop {
            let p = ws.folder_completion_window("children", 1).unwrap();
            if p.status != FolderWorkStatus::Pending {
                break p;
            }
            std::thread::yield_now();
        };
        let row = page.rows.first().unwrap();
        let a = row.destination.alias.as_ref().unwrap();
        let expected = AliasPathExpectation {
            dynamic_resolution: None,
            text: a.text.clone(),
            store_revision: a.store_revision.clone(),
            target: a.target.clone(),
            directory_intent: a.directory_intent,
            bare: a.bare,
        };
        if change == "repoint" {
            store
                .mutate(
                    None,
                    FavoriteMutation::Edit {
                        record: record("proj", "/changed"),
                    },
                )
                .unwrap();
            ws.attach_hotlist_store(store).unwrap();
        }
        if change == "superseded" {
            let mut newer = completion.clone();
            newer.generation = 2;
            newer.text = "@proj/s".into();
            ws.begin_folder_completion(newer).unwrap();
        }
        if change == "expired" {
            for number in 0..33 {
                let mut other = completion.clone();
                other.intent = format!("other-{number}");
                other.text = "@proj/s".into();
                ws.begin_folder_completion(other.clone()).unwrap();
                while ws
                    .folder_completion_window(&other.intent, 1)
                    .unwrap()
                    .status
                    == FolderWorkStatus::Pending
                {
                    std::thread::yield_now();
                }
            }
        }
        let mut open = args(&ws, &a.text, Some(expected), FolderOpenMode::Current);
        open.destination.path = None;
        open.destination.target = Some(row.destination.target.clone());
        let before = ws.session_snapshot();
        if change == "unchanged" {
            ws.begin_folder_open(open).unwrap();
            assert_eq!(settle(&mut ws).status, FolderWorkStatus::Opened);
            let mut native = path("/base");
            native.push(native_name().into());
            assert_eq!(
                ws.column(PaneSide::Left).active().file().unwrap().path(),
                &native
            );
        } else if change == "repoint" {
            let AliasPathOutcome::Resolved { resolution } =
                stale(ws.begin_folder_open(open).unwrap_err())
            else {
                panic!("new destination missing")
            };
            let mut native = path("/changed");
            native.push(native_name().into());
            assert_eq!(resolution.target, favorite_local_target(&native));
            assert_eq!(resolution.text, a.text);
            assert_eq!(ws.session_snapshot(), before);
        } else {
            assert!(
                matches!(ws.begin_folder_open(open), Err(quickthorn_core::CoreError::Favorite(quickthorn_core::FavoriteError::Validation { field, .. })) if field == "alias_expectation")
            );
            assert_eq!(ws.session_snapshot(), before);
        }
    }
}

#[test]
fn commit_typed_bare_alias_with_native_saved_base_needs_no_child_cache() {
    let (mut ws, _, _temp, store) = fixture();
    let mut native = path("/base");
    native.push(native_name().into());
    let mut row = record("proj", "/base");
    row.place = quickthorn_api::FavoritePlace::Folder(favorite_local_target(&native).into());
    store
        .mutate(None, FavoriteMutation::Edit { record: row })
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let expected = expectation(&ws, "@proj");
    let mut open = args(
        &ws,
        "@proj",
        Some(expected.clone()),
        FolderOpenMode::Current,
    );
    open.destination.path = None;
    open.destination.target = Some(expected.target);
    ws.begin_folder_open(open).unwrap();
    assert_eq!(settle(&mut ws).status, FolderWorkStatus::Opened);
    assert_eq!(
        ws.column(PaneSide::Left).active().file().unwrap().path(),
        &native
    );
}

#[test]
fn commit_alias_expectation_cannot_redirect_through_a_favorite_activation() {
    let (mut ws, _, _temp, _) = fixture();
    let mut open = args(
        &ws,
        "@proj",
        Some(expectation(&ws, "@proj")),
        FolderOpenMode::Current,
    );
    open.destination.path = None;
    open.destination.favorite_id = Some("other".into());
    let before = ws.session_snapshot();
    assert!(
        matches!(ws.begin_folder_open(open), Err(quickthorn_core::CoreError::Favorite(quickthorn_core::FavoriteError::Validation { field, .. })) if field == "alias_expectation")
    );
    assert_eq!(ws.session_snapshot(), before);
}

#[test]
fn commit_stale_remote_target_refuses_before_connection_admission() {
    let (mut ws, vfs, temp, store) = fixture();
    let expected = expectation(&ws, "@proj");
    let connections = quickthorn_core::ConnectionStore::at(temp.path().join("connections.toml"));
    let saved = connections
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Offline".into(),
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
    ws.set_connection_store(connections);
    let mut remote = record("proj", "/base");
    remote.place = quickthorn_api::FavoritePlace::Folder(
        quickthorn_api::FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: "deep".into(),
        }
        .into(),
    );
    store
        .mutate(None, FavoriteMutation::Edit { record: remote })
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let before = ws.session_snapshot();
    let attempts = (
        ws.connection_attempts().generation(),
        ws.connection_attempts().pending_count(),
        ws.connection_attempts().retained_count(),
    );
    vfs.schedule(FaultRule::delay(OpKind::List, Duration::ZERO));
    let AliasPathOutcome::Resolved { resolution } = stale(
        ws.begin_folder_open(args(
            &ws,
            "@proj",
            Some(expected),
            FolderOpenMode::OtherNewTab,
        ))
        .unwrap_err(),
    ) else {
        panic!("missing remote outcome")
    };
    assert!(
        matches!(resolution.target, quickthorn_api::FavoriteTarget::SavedConnection { connection_id, .. } if connection_id == saved.id)
    );
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(
        (
            ws.connection_attempts().generation(),
            ws.connection_attempts().pending_count(),
            ws.connection_attempts().retained_count()
        ),
        attempts
    );
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
}

#[test]
fn commit_typed_utf8_child_completion_opens_the_returned_destination() {
    let (mut ws, _, _temp, _) = fixture();
    ws.begin_folder_completion(quickthorn_api::FolderCompletionArgs {
        dynamic_resolution: None,
        intent: "utf8-child".into(),
        generation: 1,
        text: "@proj/s".into(),
        context: ws.capture_folder_context(None),
        len: 20,
    })
    .unwrap();
    let page = loop {
        let page = ws.folder_completion_window("utf8-child", 1).unwrap();
        if page.status != FolderWorkStatus::Pending {
            break page;
        }
        std::thread::yield_now();
    };
    let row = page.rows.first().unwrap();
    let alias = row.destination.alias.as_ref().unwrap();
    let expected = AliasPathExpectation {
        dynamic_resolution: None,
        text: alias.text.clone(),
        store_revision: alias.store_revision.clone(),
        target: alias.target.clone(),
        directory_intent: alias.directory_intent,
        bare: alias.bare,
    };
    let mut open = args(&ws, &alias.text, Some(expected), FolderOpenMode::Current);
    open.destination.path = None;
    open.destination.target = Some(row.destination.target.clone());
    ws.begin_folder_open(open).unwrap();
    assert_eq!(settle(&mut ws).status, FolderWorkStatus::Opened);
    assert_eq!(
        ws.column(PaneSide::Left).active().file().unwrap().path(),
        &path("/base/src")
    );
}

fn find_args(value: serde_json::Value) -> quickthorn_core::FindStartArgs {
    serde_json::from_value(value).unwrap()
}
fn find_settle(ws: &Workspace) {
    let until = Instant::now() + Duration::from_secs(5);
    while !ws.find_session().unwrap().is_complete() {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
}
fn history(ws: &mut Workspace, temp: &tempfile::TempDir) {
    ws.attach_saved_search_store(quickthorn_core::SavedSearchStore::at(
        temp.path().join("saved.json"),
    ));
    let store = quickthorn_core::SettingsStore::at(temp.path().join("settings.toml"));
    let mut settings = quickthorn_core::Settings::default();
    settings.find.record_recent_searches = true;
    store.save(&settings).unwrap();
    ws.set_settings_store(store);
}

#[test]
fn find_native_alias_reports_history_recording_failure() {
    for recording in [false, true] {
        let (mut ws, vfs, temp, store) = fixture();
        history(&mut ws, &temp);
        let settings = quickthorn_core::SettingsStore::at(temp.path().join("settings.toml"));
        let mut values = settings.load().unwrap();
        values.find.record_recent_searches = recording;
        settings.save(&values).unwrap();
        ws.start_find(find_args(
            serde_json::json!({"root":"/base/src", "name":"*.rs"}),
        ))
        .unwrap();
        find_settle(&ws);
        let before = ws.recent_searches().unwrap();
        assert_eq!(before.recording, recording);
        let recent_path =
            quickthorn_core::SavedSearchStore::at(temp.path().join("saved.json")).recent_path();
        let durable = std::fs::read(&recent_path).ok();

        let mut native = path("/base");
        native.push(native_name().into());
        let mut child = native.clone();
        child.push("native-history-child".into());
        vfs.mkdir(&child).unwrap();
        let mut row = record("proj", "/base");
        row.place = quickthorn_api::FavoritePlace::Folder(favorite_local_target(&native).into());
        store
            .mutate(None, FavoriteMutation::Edit { record: row })
            .unwrap();
        ws.attach_hotlist_store(store).unwrap();
        let expected = expectation(&ws, "@proj");
        ws.start_find(find_args(serde_json::json!({
            "root":"@proj", "name":"native-history-child", "max_depth":0,
            "alias_expectations":[{"root_index":0,"expectation":expected}]
        })))
        .unwrap();
        find_settle(&ws);
        let found = ws.find_results_page(None, None, 0, None).unwrap();
        assert_eq!(found.hits.len(), 1);
        assert_eq!(
            found.hits[0].name,
            child.segments().last().unwrap().display()
        );
        assert_eq!(found.hits[0].path, child.display());
        let after = ws.recent_searches().unwrap();
        assert_eq!(after.entries, before.entries);
        assert_eq!(std::fs::read(&recent_path).ok(), durable);
        if recording {
            let diagnostic = after
                .record_error
                .expect("unrecordable native root must be reported");
            assert!(diagnostic.contains("native"), "{diagnostic}");
        } else {
            assert!(after.record_error.is_none());
        }

        ws.start_find(find_args(
            serde_json::json!({"root":"/base/src", "name":"hit.rs"}),
        ))
        .unwrap();
        find_settle(&ws);
        let recovered = ws.recent_searches().unwrap();
        assert!(recovered.record_error.is_none());
        if recording {
            assert_eq!(recovered.entries.len(), before.entries.len() + 1);
        }
    }
}

#[test]
fn find_alias_legacy_and_current_roots_match_absolute_and_record_concrete_paths() {
    let (mut ws, _, temp, _) = fixture();
    history(&mut ws, &temp);
    ws.start_find(find_args(
        serde_json::json!({"root":"/base/src", "name":"*.rs"}),
    ))
    .unwrap();
    find_settle(&ws);
    let absolute = ws.find_results_page(None, None, 0, None).unwrap();
    assert!(!absolute.hits.is_empty());
    for legacy in [true, false] {
        let expected = expectation(&ws, "@proj/src");
        let mut value = serde_json::json!({"name":"*.rs", "alias_expectations":[{"root_index":0,"expectation":expected}]});
        if legacy {
            value["root"] = "@proj/src".into();
        } else {
            value["roots"] = serde_json::json!([{"path":"@proj/src"}]);
        }
        ws.start_find(find_args(value)).unwrap();
        find_settle(&ws);
        let found = ws.find_results_page(None, None, 0, None).unwrap();
        assert_eq!(found.hits, absolute.hits);
        let submitted = serde_json::to_value(ws.find_session().unwrap().submitted()).unwrap();
        assert!(!submitted.to_string().contains("@proj"), "{submitted}");
        assert!(submitted.to_string().contains("/base/src"));
        let recent = ws.recent_searches().unwrap();
        assert!(!recent.entries.is_empty());
        let recent = serde_json::to_string(&recent).unwrap();
        assert!(!recent.contains("@proj"));
        assert!(recent.contains("/base/src"));
        let recent_path =
            quickthorn_core::SavedSearchStore::at(temp.path().join("saved.json")).recent_path();
        assert!(!std::fs::read_to_string(recent_path)
            .unwrap()
            .contains("@proj"));
    }
}

#[test]
fn find_alias_failures_keep_prior_results_and_history_in_mixed_roots() {
    let (mut ws, _, temp, store) = fixture();
    history(&mut ws, &temp);
    ws.start_find(find_args(
        serde_json::json!({"root":"/base/src", "name":"*.rs"}),
    ))
    .unwrap();
    find_settle(&ws);
    let before = ws.find_results_page(None, None, 0, None).unwrap();
    assert!(!before.hits.is_empty());
    let history = ws.recent_searches().unwrap();
    let expected = expectation(&ws, "@proj/src");
    for value in [
        serde_json::json!({"root":"@missing"}),
        serde_json::json!({"roots":[{"path":"/base"},{"path":"@missing"}]}),
        serde_json::json!({"root":"@proj/../escape"}),
    ] {
        assert!(matches!(
            ws.start_find(find_args(value)),
            Err(quickthorn_core::CoreError::AliasPath(_))
        ));
        assert_eq!(ws.find_results_page(None, None, 0, None).unwrap(), before);
        assert_eq!(ws.recent_searches().unwrap(), history);
    }
    assert!(!history.entries.is_empty());
    assert!(matches!(ws.start_find(find_args(serde_json::json!({"roots":[{"path":"@proj/src"},{"path":"@missing"}], "alias_expectations":[{"root_index":0,"expectation":expected}]}))), Err(quickthorn_core::CoreError::AliasPath(_))));
    assert!(
        matches!(ws.start_find(find_args(serde_json::json!({"root":"@proj/src"}))), Err(quickthorn_core::CoreError::Favorite(quickthorn_core::FavoriteError::Validation { field, .. })) if field == "alias_expectations")
    );
    store
        .mutate(
            None,
            FavoriteMutation::Edit {
                record: record("proj", "/changed"),
            },
        )
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let outcome = stale(ws.start_find(find_args(serde_json::json!({"roots":[{"path":"/base"},{"path":"@proj/src"}],"alias_expectations":[{"root_index":1,"expectation":expected}]}))).unwrap_err());
    assert!(matches!(outcome, AliasPathOutcome::Resolved { .. }));
    assert_eq!(ws.find_results_page(None, None, 0, None).unwrap(), before);
    assert_eq!(ws.recent_searches().unwrap(), history);
}

#[test]
fn find_alias_remote_requires_current_mount_without_connection_admission() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let server = FixtureServer::start(&[(
        "base",
        FixtureNode::Dir(&[(
            "deep",
            FixtureNode::Dir(&[("remote.rs", FixtureNode::File(b"remote"))]),
        )]),
    )]);
    let (mut ws, _, temp, store) = fixture();
    let connections = quickthorn_core::ConnectionStore::at(temp.path().join("connections.toml"));
    let saved = connections
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Vault".into(),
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
    let mut remote = FavoriteRecord::folder(
        "remote",
        "Remote",
        quickthorn_api::FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: String::new(),
        },
    );
    remote.alias = Some("server".into());
    store
        .mutate(None, FavoriteMutation::Add { record: remote })
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    ws.start_find(find_args(
        serde_json::json!({"root":"/base/src", "name":"*.rs"}),
    ))
    .unwrap();
    find_settle(&ws);
    let before = ws.find_results_page(None, None, 0, None).unwrap();
    assert!(!before.hits.is_empty());
    let expected = expectation(&ws, "@server/deep");
    let args = find_args(
        serde_json::json!({"root":"@server/deep", "name":"*.rs", "alias_expectations":[{"root_index":0, "expectation":expected}]}),
    );
    let attempts = (
        ws.connection_attempts().generation(),
        ws.connection_attempts().pending_count(),
        ws.connection_attempts().retained_count(),
    );
    assert!(
        matches!(ws.start_find(args.clone()), Err(quickthorn_core::CoreError::AliasPath(error)) if matches!(*error, AliasPathError::NotConnected { .. }))
    );
    assert_eq!(ws.find_results_page(None, None, 0, None).unwrap(), before);
    assert_eq!(
        (
            ws.connection_attempts().generation(),
            ws.connection_attempts().pending_count(),
            ws.connection_attempts().retained_count()
        ),
        attempts
    );
    ws.connect_sftp(quickthorn_vfs::SftpConnectOptions {
        host: saved.host.clone(),
        port: saved.port,
        username: saved.username.clone(),
        auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.into()),
        remote_root: "/base".into(),
        insecure_accept_any_host_key: true,
        accept_new_host_key: false,
        known_hosts_path: None,
    })
    .unwrap();
    ws.start_find(args).unwrap();
    find_settle(&ws);
    let found = ws.find_results_page(None, None, 0, None).unwrap();
    assert_eq!(
        found
            .hits
            .iter()
            .map(|hit| hit.name.as_str())
            .collect::<Vec<_>>(),
        ["remote.rs"]
    );
    let submitted = ws.find_session().unwrap().submitted().unwrap();
    let value = serde_json::to_value(submitted).unwrap();
    assert!(!value.to_string().contains("@server"));
    assert_eq!(
        submitted.roots.first().unwrap().remote,
        Some(quickthorn_api::RemoteRouteIdentity::Sftp {
            host: saved.host.clone(),
            port: saved.port,
            username: saved.username.clone(),
            root: saved.remote_root.clone().unwrap(),
            relative_path: "deep".into(),
        })
    );
    assert_eq!(
        (
            ws.connection_attempts().generation(),
            ws.connection_attempts().pending_count(),
            ws.connection_attempts().retained_count()
        ),
        attempts
    );
}

fn assert_find_alias_availability_refusal(
    ws: &mut Workspace,
    temp: &tempfile::TempDir,
    args: quickthorn_core::FindStartArgs,
    absolute: &VPath,
    shadow: &FakeVfs,
) {
    history(ws, temp);
    ws.start_find(find_args(
        serde_json::json!({"root":"/base/src", "name":"*.rs"}),
    ))
    .unwrap();
    find_settle(ws);
    let before = ws.find_results_page(None, None, 0, None).unwrap();
    assert_eq!(
        before
            .hits
            .iter()
            .map(|hit| hit.name.as_str())
            .collect::<Vec<_>>(),
        ["hit.rs"]
    );
    let submitted = serde_json::to_value(ws.find_session().unwrap().submitted()).unwrap();
    let recent = ws.recent_searches().unwrap();
    assert!(!recent.entries.is_empty());
    let recent_path =
        quickthorn_core::SavedSearchStore::at(temp.path().join("saved.json")).recent_path();
    let durable = std::fs::read(&recent_path).unwrap();
    let attempts = (
        ws.connection_attempts().generation(),
        ws.connection_attempts().pending_count(),
        ws.connection_attempts().retained_count(),
    );
    shadow.schedule(FaultRule::delay(OpKind::List, Duration::ZERO));
    let error = match ws.start_find(args) {
        Err(error) => error,
        Ok(()) => {
            find_settle(ws);
            panic!(
                "alias searched the shadow provider: {:?}",
                ws.find_results_page(None, None, 0, None).unwrap().hits
            );
        }
    };
    assert!(
        matches!(error, quickthorn_core::CoreError::AliasPath(ref error) if matches!(**error, AliasPathError::TargetNeedsRepair { .. })),
        "{error:?}"
    );
    assert_eq!(ws.find_results_page(None, None, 0, None).unwrap(), before);
    assert_eq!(
        serde_json::to_value(ws.find_session().unwrap().submitted()).unwrap(),
        submitted
    );
    assert_eq!(ws.recent_searches().unwrap(), recent);
    assert_eq!(std::fs::read(recent_path).unwrap(), durable);
    assert_eq!(
        (
            ws.connection_attempts().generation(),
            ws.connection_attempts().pending_count(),
            ws.connection_attempts().retained_count()
        ),
        attempts
    );
    assert!(shadow
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));

    // Ordinary absolute input still uses the currently mounted route.
    ws.start_find(find_args(
        serde_json::json!({"root":absolute.display(), "name":"*.rs"}),
    ))
    .unwrap();
    find_settle(ws);
    let found = ws.find_results_page(None, None, 0, None).unwrap();
    assert_eq!(
        found
            .hits
            .iter()
            .map(|hit| hit.name.as_str())
            .collect::<Vec<_>>(),
        ["shadow.rs"]
    );
    assert!(shadow
        .fault_reports()
        .iter()
        .any(|report| report.calls_seen > 0));
}

#[test]
fn find_alias_availability_refuses_local_identity_under_nonlocal_mount() {
    for legacy in [true, false] {
        let (mut ws, _, temp, _) = fixture();
        let expected = expectation(&ws, "@other");
        assert_eq!(expected.target, favorite_local_target(&path("/changed")));
        let shadow = Arc::new(
            FakeVfs::builder()
                .file_with_content("/shadow.rs", b"wrong provider")
                .build()
                .with_kind(ProviderKind::Sftp),
        );
        ws.mounted_provider()
            .mount(path("/changed"), shadow.clone());
        let mut value = serde_json::json!({"name":"*.rs", "alias_expectations":[{"root_index":0,"expectation":expected}]});
        if legacy {
            value["root"] = "@other".into();
        } else {
            value["roots"] = serde_json::json!([{"path":"@other"}]);
        }
        assert_find_alias_availability_refusal(
            &mut ws,
            &temp,
            find_args(value),
            &path("/changed"),
            &shadow,
        );
    }
}

#[test]
fn find_alias_availability_refuses_saved_child_owned_by_another_mount() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let server = FixtureServer::start(&[(
        "base",
        FixtureNode::Dir(&[(
            "deep",
            FixtureNode::Dir(&[("remote.rs", FixtureNode::File(b"remote"))]),
        )]),
    )]);
    for kind in [ProviderKind::Local, ProviderKind::Sftp] {
        let (mut ws, _, temp, store) = fixture();
        let connections =
            quickthorn_core::ConnectionStore::at(temp.path().join("connections.toml"));
        let saved = connections
            .create(quickthorn_core::SavedConnection {
                id: String::new(),
                nickname: "Vault".into(),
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
        let mut remote = FavoriteRecord::folder(
            "remote",
            "Remote",
            quickthorn_api::FavoriteTarget::SavedConnection {
                connection_id: saved.id.clone(),
                relative_path: String::new(),
            },
        );
        remote.alias = Some("server".into());
        store
            .mutate(None, FavoriteMutation::Add { record: remote })
            .unwrap();
        ws.attach_hotlist_store(store).unwrap();
        let id = ws
            .connect_sftp(quickthorn_vfs::SftpConnectOptions {
                host: saved.host,
                port: saved.port,
                username: saved.username,
                auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.into()),
                remote_root: "/base".into(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            })
            .unwrap();
        let root = ws
            .list_locations(false)
            .into_iter()
            .find(|location| location.id == id)
            .unwrap()
            .root;
        let mut child = VPath::from_os_path(&root).unwrap();
        child.push("deep".into());
        let expected = expectation(&ws, "@server/deep");
        let shadow = Arc::new(
            FakeVfs::builder()
                .file_with_content("/shadow.rs", b"wrong provider")
                .build()
                .with_kind(kind),
        );
        ws.mounted_provider().mount(child.clone(), shadow.clone());
        let args = find_args(
            serde_json::json!({"root":"@server/deep", "name":"*.rs", "alias_expectations":[{"root_index":0,"expectation":expected}]}),
        );
        assert_find_alias_availability_refusal(&mut ws, &temp, args, &child, &shadow);
    }
}
