//! F9 task 3.4: real bytes, durable import round trips and protected publication.
#![allow(clippy::expect_used, clippy::unwrap_used)]
use quickthorn_api::{
    FavoriteGroup, FavoritePlace, FavoritePlaceTarget, FavoriteRecord, FavoriteTarget,
    FavoriteViewPreset, FavoritesExportArgs, FavoritesExportDropped, FavoritesExportFormat,
    FavoritesImportApplyArgs, FavoritesImportPreviewArgs, FavoritesImportSource,
    FavoritesImportState, FavoritesImportStatus, FavoritesInterchangeError as Error,
};
use quickthorn_core::{
    favorite_local_target, favorites_interchange::export_favorites, ConnectionStore,
    FavoriteSnapshot, FavoriteStore, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use std::{
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

fn local(root: &Path, leaf: &str) -> FavoriteTarget {
    favorite_local_target(&VPath::from_os_path(&root.join(leaf)).unwrap())
}
fn fixture(root: &Path) -> (FavoriteStore, ConnectionStore, FavoriteSnapshot) {
    let store = FavoriteStore::at(root.join("hotlist.toml"));
    let connections = ConnectionStore::at(root.join("connections.toml"));
    fs::write(connections.path(), "version=1\n[[connection]]\nid='machine-connection-id'\nnickname='Production'\nkind='sftp'\nhost='server.example'\nport=2222\nusername='reader'\nremote_root='/srv/root'\n").unwrap();
    let mut first =
        FavoriteRecord::folder("machine-favorite-a", "Native % α", local(root, "a % α"));
    first.group_id = Some("machine-group-b".into());
    first.alias = Some("native".into());
    first.quick_key = Some(3);
    let remote = FavoriteTarget::SavedConnection {
        connection_id: "machine-connection-id".into(),
        relative_path: "logs/α β".into(),
    };
    let mut second = FavoriteRecord::folder("machine-favorite-b", "Remote", remote.clone());
    second.group_id = Some("machine-group-a".into());
    let view = FavoriteViewPreset {
        filter: Some("*.rs".into()),
        ..Default::default()
    };
    let pair = FavoriteRecord {
        id: "machine-favorite-pair".into(),
        name: "Pair".into(),
        place: FavoritePlace::Pair {
            left: FavoritePlaceTarget {
                target: local(root, "left"),
                view: Some(view),
            },
            right: remote.into(),
        },
        group_id: None,
        alias: Some("pair".into()),
        quick_key: Some(8),
    };
    let dynamic = FavoriteRecord::folder(
        "machine-dynamic",
        "Calendar",
        FavoriteTarget::Template {
            template: format!("{}/{{yyyy}}", root.to_str().unwrap().replace('\\', "/")),
        },
    );
    let remote_dynamic = FavoriteRecord::folder(
        "machine-remote-dynamic",
        "Remote calendar",
        FavoriteTarget::RemoteTemplate {
            connection_id: "machine-connection-id".into(),
            template: "reports/{yyyy}".into(),
        },
    );
    let snapshot: FavoriteSnapshot = serde_json::from_value(serde_json::json!({
        "version": 4, "revision": 719,
        "group": [FavoriteGroup { id: "machine-group-a".into(), name: "First".into() }, FavoriteGroup { id: "machine-group-b".into(), name: "Second".into() }],
        "favorite": [first, second, pair, dynamic, remote_dynamic]
    })).unwrap();
    fs::write(store.path(), toml::to_string_pretty(&snapshot).unwrap()).unwrap();
    (store.clone(), connections, store.load().unwrap())
}
fn args(path: &Path, format: FavoritesExportFormat, overwrite: bool) -> FavoritesExportArgs {
    FavoritesExportArgs {
        format,
        path: path.to_str().unwrap().into(),
        overwrite,
    }
}
fn import_file(
    store: &FavoriteStore,
    connections: &ConnectionStore,
    path: &Path,
    source: FavoritesImportSource,
) -> FavoriteSnapshot {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().build()));
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).unwrap();
    ws.attach_hotlist_store(store.clone()).unwrap();
    ws.set_connection_store(connections.clone());
    let started = ws
        .begin_favorites_import_preview(FavoritesImportPreviewArgs {
            source,
            path: Some(path.to_str().unwrap().into()),
            options: Default::default(),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    let ready = loop {
        let ready = ws
            .favorites_import_preview_window(&started.preview, 0, Some(200), None)
            .unwrap();
        if ready.state != FavoritesImportState::Pending {
            break ready;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };
    assert_eq!(
        ready.state,
        FavoritesImportState::Ready,
        "{:?}",
        ready.error
    );
    assert!(
        ready
            .candidates
            .iter()
            .all(|c| c.status == FavoritesImportStatus::New),
        "{:?}",
        ready.candidates
    );
    let write = ws
        .prepare_favorites_import_apply(&FavoritesImportApplyArgs {
            preview: ready.preview,
            expected_revision: ready.store_revision.unwrap(),
            select: None,
            select_all: false,
            exclude: vec![],
        })
        .unwrap();
    ws.finish_favorites_import_apply(write.perform()).unwrap();
    store.load().unwrap()
}

#[test]
fn export_portable_bytes_round_trip_through_real_preview_and_apply_without_machine_ids() {
    let dir = tempfile::tempdir().unwrap();
    let (store, connections, before) = fixture(dir.path());
    let destination = dir.path().join("portable.toml");
    let result = export_favorites(
        &store,
        &connections,
        &args(&destination, FavoritesExportFormat::Quickthorn, false),
    )
    .unwrap();
    assert_eq!(result.written as usize, before.entries().len());
    assert_eq!(result.dropped, FavoritesExportDropped::default());
    let text = fs::read_to_string(&destination).unwrap();
    for forbidden in before
        .entries()
        .iter()
        .map(|r| r.id.as_str())
        .chain(before.groups().iter().map(|g| g.id.as_str()))
        .chain(["machine-connection-id", "revision"])
    {
        assert!(!text.contains(forbidden), "export leaked {forbidden}");
    }
    let fresh = FavoriteStore::at(dir.path().join("fresh.toml"));
    let after = import_file(
        &fresh,
        &connections,
        &destination,
        FavoritesImportSource::Quickthorn,
    );
    assert_eq!(
        after.groups().iter().map(|g| &g.name).collect::<Vec<_>>(),
        before.groups().iter().map(|g| &g.name).collect::<Vec<_>>()
    );
    for (old, new) in before.entries().iter().zip(after.entries()) {
        assert_ne!(old.id, new.id);
        assert_eq!(
            (&old.name, &old.alias, old.quick_key, &old.place),
            (&new.name, &new.alias, new.quick_key, &new.place)
        );
        let name = |snapshot: &FavoriteSnapshot, id: &Option<String>| {
            id.as_ref().map(|id| {
                snapshot
                    .groups()
                    .iter()
                    .find(|g| &g.id == id)
                    .unwrap()
                    .name
                    .clone()
            })
        };
        assert_eq!(name(&before, &old.group_id), name(&after, &new.group_id));
    }
    assert_eq!(before.entries().len(), after.entries().len());
}

#[test]
fn export_gtk_encodes_uri_components_restores_remote_root_and_counts_each_loss() {
    let dir = tempfile::tempdir().unwrap();
    let (store, connections, before) = fixture(dir.path());
    let destination = dir.path().join("bookmarks");
    let result = export_favorites(
        &store,
        &connections,
        &args(&destination, FavoritesExportFormat::Gtk, false),
    )
    .unwrap();
    assert_eq!(result.written, 2);
    assert_eq!(
        result.dropped,
        FavoritesExportDropped {
            groups: 2,
            aliases: 2,
            quick_keys: 2,
            pairs: 1,
            dynamic_targets: 2,
            unresolved: 0
        }
    );
    let text = fs::read_to_string(&destination).unwrap();
    assert!(text.contains("a%20%25%20%CE%B1 Native % α\n"), "{text}");
    assert!(
        text.contains("sftp://reader@server.example:2222/srv/root/logs/%CE%B1%20%CE%B2 Remote\n"),
        "{text}"
    );
    let fresh = FavoriteStore::at(dir.path().join("fresh.toml"));
    let after = import_file(
        &fresh,
        &connections,
        &destination,
        FavoritesImportSource::Gtk,
    );
    assert_eq!(after.entries().len(), 2);
    for (old, new) in before.entries().iter().take(2).zip(after.entries()) {
        assert_eq!((&old.name, &old.place), (&new.name, &new.place));
    }
}

#[test]
fn export_explicit_destination_refuses_store_controls_aliases_and_preserves_existing_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (store, connections, _) = fixture(dir.path());
    let original = fs::read(store.path()).unwrap();
    for name in [
        "hotlist.toml",
        "hotlist.toml.lock",
        "hotlist.toml.v1.bak",
        "hotlist.toml.v3.bak",
        "hotlist.toml.123-456.tmp",
        "connections.toml",
    ] {
        let destination = dir.path().join(name);
        assert_eq!(
            export_favorites(
                &store,
                &connections,
                &args(&destination, FavoritesExportFormat::Quickthorn, true)
            ),
            Err(Error::ForbiddenDestination),
            "{name}"
        );
    }
    let lexical = dir.path().join("unused/../hotlist.toml");
    assert_eq!(
        export_favorites(
            &store,
            &connections,
            &args(&lexical, FavoritesExportFormat::Quickthorn, true)
        ),
        Err(Error::ForbiddenDestination)
    );
    #[cfg(windows)]
    for alias in ["HOTLIST.TOML", "hotlist.toml.", "hotlist.toml:stream"] {
        assert_eq!(
            export_favorites(
                &store,
                &connections,
                &args(
                    &dir.path().join(alias),
                    FavoritesExportFormat::Quickthorn,
                    true
                )
            ),
            Err(Error::ForbiddenDestination)
        );
    }
    assert_eq!(fs::read(store.path()).unwrap(), original);
    let destination = dir.path().join("existing");
    fs::write(&destination, b"keep exactly").unwrap();
    assert_eq!(
        export_favorites(
            &store,
            &connections,
            &args(&destination, FavoritesExportFormat::Quickthorn, false)
        ),
        Err(Error::DestinationExists)
    );
    assert_eq!(fs::read(&destination).unwrap(), b"keep exactly");
    export_favorites(
        &store,
        &connections,
        &args(&destination, FavoritesExportFormat::Quickthorn, true),
    )
    .unwrap();
    assert!(fs::read_to_string(&destination)
        .unwrap()
        .contains("quickthorn-favorites"));
    let blocked = dir.path().join("directory");
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("kept"), b"original").unwrap();
    let siblings = fs::read_dir(dir.path()).unwrap().count();
    assert!(export_favorites(
        &store,
        &connections,
        &args(&blocked, FavoritesExportFormat::Quickthorn, true)
    )
    .is_err());
    assert_eq!(fs::read(blocked.join("kept")).unwrap(), b"original");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), siblings);
}

#[test]
fn export_portable_legacy_repair_and_descriptor_text_never_export_credentials_or_ids() {
    let dir = tempfile::tempdir().unwrap();
    let (store, connections, _) = fixture(dir.path());
    let record = FavoriteRecord::folder(
        "machine-repair-id",
        "Old link",
        FavoriteTarget::UnresolvedLegacy {
            path: "sftp://reader:supersecret@server.example/old".into(),
            reason: "sftp://reader:supersecret@server.example machine-repair-id".into(),
        },
    );
    let snapshot: FavoriteSnapshot =
        serde_json::from_value(serde_json::json!({"version":2,"revision":0,"favorite":[record]}))
            .unwrap();
    fs::write(store.path(), toml::to_string_pretty(&snapshot).unwrap()).unwrap();
    let destination = dir.path().join("repair.toml");
    export_favorites(
        &store,
        &connections,
        &args(&destination, FavoritesExportFormat::Quickthorn, false),
    )
    .unwrap();
    let text = fs::read_to_string(destination).unwrap();
    assert!(!text.contains("supersecret"));
    assert!(!text.contains("machine-repair-id"));
    assert!(text.contains("unresolved"));
    let gtk = dir.path().join("repair-gtk");
    let result = export_favorites(
        &store,
        &connections,
        &args(&gtk, FavoritesExportFormat::Gtk, false),
    )
    .unwrap();
    assert_eq!((result.written, result.dropped.unresolved), (0, 1));
    assert!(fs::read(gtk).unwrap().is_empty());
}

#[test]
fn export_portable_preserves_lossless_native_segments() {
    let dir = tempfile::tempdir().unwrap();
    let (store, connections, _) = fixture(dir.path());
    #[cfg(windows)]
    let native = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[b'n' as u16, 0xd800])
    };
    #[cfg(unix)]
    let native = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'n', 0xff])
    };
    let target = favorite_local_target(&VPath::from_os_path(&dir.path().join(native)).unwrap());
    let record = FavoriteRecord::folder("machine-native-id", "Native bytes", target.clone());
    let snapshot: FavoriteSnapshot =
        serde_json::from_value(serde_json::json!({"version":2,"revision":0,"favorite":[record]}))
            .unwrap();
    fs::write(store.path(), toml::to_string_pretty(&snapshot).unwrap()).unwrap();
    let path = dir.path().join("native.toml");
    export_favorites(
        &store,
        &connections,
        &args(&path, FavoritesExportFormat::Quickthorn, false),
    )
    .unwrap();
    let after = import_file(
        &FavoriteStore::at(dir.path().join("fresh.toml")),
        &connections,
        &path,
        FavoritesImportSource::Quickthorn,
    );
    assert_eq!(after.entries()[0].folder_target(), Some(&target));
}

#[test]
fn export_existing_parent_junction_or_symlink_cannot_alias_the_store_or_controls() {
    let dir = tempfile::tempdir().unwrap();
    let actual = dir.path().join("actual");
    fs::create_dir(&actual).unwrap();
    let (store, connections, _) = fixture(&actual);
    let original = fs::read(store.path()).unwrap();
    let alias = dir.path().join("alias");
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&alias)
        .arg(&actual)
        .output()
        .unwrap()
        .status
        .success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(&actual, &alias).unwrap();
    for name in [
        "hotlist.toml",
        "hotlist.toml.lock",
        "hotlist.toml.123-456.tmp",
        "hotlist.toml.v4.bak",
    ] {
        assert_eq!(
            export_favorites(
                &store,
                &connections,
                &args(&alias.join(name), FavoritesExportFormat::Quickthorn, true)
            ),
            Err(Error::ForbiddenDestination)
        );
    }
    assert_eq!(fs::read(store.path()).unwrap(), original);
    #[cfg(windows)]
    fs::remove_dir(alias).unwrap();
    #[cfg(unix)]
    fs::remove_file(alias).unwrap();
}

#[test]
fn export_gtk_smb_components_are_encoded_and_missing_connections_are_counted() {
    let dir = tempfile::tempdir().unwrap();
    let (store, connections, _) = fixture(dir.path());
    fs::write(connections.path(), "version=1\n[[connection]]\nid='machine-smb-id'\nnickname='NAS'\nkind='smb'\nhost='nas.example'\nshare='Team files'\n").unwrap();
    let smb = FavoriteRecord::folder(
        "machine-favorite-smb",
        "Share",
        FavoriteTarget::SavedConnection {
            connection_id: "machine-smb-id".into(),
            relative_path: "α β/report#1".into(),
        },
    );
    let missing = FavoriteRecord::folder(
        "machine-missing",
        "Missing",
        FavoriteTarget::SavedConnection {
            connection_id: "not-saved".into(),
            relative_path: "docs".into(),
        },
    );
    let snapshot: FavoriteSnapshot = serde_json::from_value(
        serde_json::json!({"version":2,"revision":0,"favorite":[smb,missing]}),
    )
    .unwrap();
    fs::write(store.path(), toml::to_string_pretty(&snapshot).unwrap()).unwrap();
    let path = dir.path().join("smb-bookmarks");
    let result = export_favorites(
        &store,
        &connections,
        &args(&path, FavoritesExportFormat::Gtk, false),
    )
    .unwrap();
    assert_eq!((result.written, result.dropped.unresolved), (1, 1));
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "smb://nas.example/Team%20files/%CE%B1%20%CE%B2/report%231 Share\n"
    );
    let after = import_file(
        &FavoriteStore::at(dir.path().join("fresh.toml")),
        &connections,
        &path,
        FavoritesImportSource::Gtk,
    );
    assert_eq!(
        after.entries()[0].place,
        store.load().unwrap().entries()[0].place
    );
}

#[test]
fn export_descriptor_user_nickname_and_legacy_query_secrets_do_not_reach_export_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (store, connections, _) = fixture(dir.path());
    for (field, value) in [
        ("username", "reader:private-user-secret"),
        (
            "nickname",
            "sftp://reader:private-nickname-secret@server.example",
        ),
    ] {
        let connection = format!("version=1\n[[connection]]\nid='machine-connection-id'\nnickname={:?}\nkind='sftp'\nhost='server.example'\nport=22\nusername={:?}\n", if field == "nickname" { value } else { "safe" }, if field == "username" { value } else { "reader" });
        fs::write(connections.path(), connection).unwrap();
        let path = dir.path().join(format!("{field}.toml"));
        export_favorites(
            &store,
            &connections,
            &args(&path, FavoritesExportFormat::Quickthorn, false),
        )
        .unwrap();
        assert!(!fs::read_to_string(path).unwrap().contains("private-"));
    }
    let record = FavoriteRecord::folder(
        "machine-repair",
        "private-query-secret",
        FavoriteTarget::UnresolvedLegacy {
            path: "sftp://reader@host/old?token=private-query-secret".into(),
            reason: "private-query-secret".into(),
        },
    );
    let snapshot: FavoriteSnapshot =
        serde_json::from_value(serde_json::json!({"version":2,"revision":0,"favorite":[record]}))
            .unwrap();
    fs::write(store.path(), toml::to_string_pretty(&snapshot).unwrap()).unwrap();
    let path = dir.path().join("query.toml");
    export_favorites(
        &store,
        &connections,
        &args(&path, FavoritesExportFormat::Quickthorn, false),
    )
    .unwrap();
    assert!(!fs::read_to_string(path)
        .unwrap()
        .contains("private-query-secret"));
}

#[test]
fn export_credential_row_group_declaration_does_not_retain_the_repeated_secret() {
    let dir = tempfile::tempdir().unwrap();
    let (store, connections, _) = fixture(dir.path());
    let mut record = FavoriteRecord::folder(
        "repair",
        "private-repeated",
        FavoriteTarget::UnresolvedLegacy {
            path: "sftp://reader@host/old?token=private-repeated".into(),
            reason: "private-repeated".into(),
        },
    );
    record.group_id = Some("group".into());
    let snapshot: FavoriteSnapshot = serde_json::from_value(serde_json::json!({"version":2,"revision":0,"group":[FavoriteGroup { id: "group".into(), name: "private-repeated".into() }],"favorite":[record]})).unwrap();
    fs::write(store.path(), toml::to_string_pretty(&snapshot).unwrap()).unwrap();
    let path = dir.path().join("safe.toml");
    export_favorites(
        &store,
        &connections,
        &args(&path, FavoritesExportFormat::Quickthorn, false),
    )
    .unwrap();
    assert!(!fs::read_to_string(path)
        .unwrap()
        .contains("private-repeated"));
}

#[test]
fn export_repair_preserves_a_safe_original_reason() {
    let dir = tempfile::tempdir().unwrap();
    let (store, connections, _) = fixture(dir.path());
    let record = FavoriteRecord::folder(
        "machine-repair",
        "Old entry",
        FavoriteTarget::UnresolvedLegacy {
            path: "unsupported://host/folder".into(),
            reason: "The old protocol is unavailable".into(),
        },
    );
    let snapshot: FavoriteSnapshot =
        serde_json::from_value(serde_json::json!({"version":2,"revision":0,"favorite":[record]}))
            .unwrap();
    fs::write(store.path(), toml::to_string_pretty(&snapshot).unwrap()).unwrap();
    let path = dir.path().join("repair.toml");
    export_favorites(
        &store,
        &connections,
        &args(&path, FavoritesExportFormat::Quickthorn, false),
    )
    .unwrap();
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains("The old protocol is unavailable"));
    assert!(text.contains("unsupported://host/folder"));
}

#[test]
fn export_repair_redacts_machine_ids_from_path_and_reason() {
    let dir = tempfile::tempdir().unwrap();
    let (store, connections, _) = fixture(dir.path());
    let record = FavoriteRecord::folder(
        "machine-repair",
        "Old entry",
        FavoriteTarget::UnresolvedLegacy {
            path: "connection:machine-connection-id/old".into(),
            reason: "Cannot open machine-repair".into(),
        },
    );
    let snapshot: FavoriteSnapshot =
        serde_json::from_value(serde_json::json!({"version":2,"revision":0,"favorite":[record]}))
            .unwrap();
    fs::write(store.path(), toml::to_string_pretty(&snapshot).unwrap()).unwrap();
    let path = dir.path().join("repair.toml");
    export_favorites(
        &store,
        &connections,
        &args(&path, FavoritesExportFormat::Quickthorn, false),
    )
    .unwrap();
    let text = fs::read_to_string(path).unwrap();
    assert!(!text.contains("machine-connection-id"));
    assert!(!text.contains("machine-repair"));
    assert!(text.contains("unresolved"));
}

fn omitted_sftp_port_round_trip(format: FavoritesExportFormat) {
    let dir = tempfile::tempdir().unwrap();
    let connections = ConnectionStore::at(dir.path().join("connections.toml"));
    fs::write(connections.path(), "version=1\n[[connection]]\nid='saved-default-port'\nnickname='Default server'\nkind='sftp'\nhost='server.example'\nusername='reader'\nremote_root='/srv/root'\n").unwrap();
    assert_eq!(connections.load_import_snapshot().unwrap().0[0].port, 0);
    let source = dir.path().join("source-bookmarks");
    fs::write(
        &source,
        "sftp://reader@server.example/srv/root/logs Server logs\n",
    )
    .unwrap();
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let before = import_file(&store, &connections, &source, FavoritesImportSource::Gtk);
    assert_eq!(
        before.entries()[0].folder_target(),
        Some(&FavoriteTarget::SavedConnection {
            connection_id: "saved-default-port".into(),
            relative_path: "logs".into(),
        })
    );
    let destination = dir.path().join("exported");
    let result =
        export_favorites(&store, &connections, &args(&destination, format, false)).unwrap();
    assert_eq!(result.written, 1);
    let after = import_file(
        &FavoriteStore::at(dir.path().join("fresh.toml")),
        &connections,
        &destination,
        match format {
            FavoritesExportFormat::Quickthorn => FavoritesImportSource::Quickthorn,
            FavoritesExportFormat::Gtk => FavoritesImportSource::Gtk,
        },
    );
    assert_eq!(after.entries().len(), before.entries().len());
    assert_eq!(
        (&after.entries()[0].name, &after.entries()[0].place),
        (&before.entries()[0].name, &before.entries()[0].place)
    );
}

#[test]
fn export_sftp_omitted_port_quickthorn_round_trip() {
    omitted_sftp_port_round_trip(FavoritesExportFormat::Quickthorn);
}

#[test]
fn export_sftp_omitted_port_gtk_round_trip() {
    omitted_sftp_port_round_trip(FavoritesExportFormat::Gtk);
}
