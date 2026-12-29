//! F9 task 3.3: one durable append and one revision-checked snapshot Undo.
#![allow(clippy::expect_used, clippy::unwrap_used)]
use quickthorn_api::{
    FavoriteGroup, FavoriteMutation, FavoriteMutationArgs, FavoriteRecord,
    FavoritesImportApplyArgs, FavoritesImportBound, FavoritesImportPreviewArgs,
    FavoritesImportPreviewWindow, FavoritesImportSource, FavoritesImportState,
    FavoritesInterchangeError as Error, NativeVariablePolicy,
};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use std::{
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

fn record(root: &Path, name: &str) -> FavoriteRecord {
    FavoriteRecord::folder(
        String::new(),
        name,
        favorite_local_target(&VPath::from_os_path(&root.join(name)).unwrap()),
    )
}
fn workspace(store: &FavoriteStore) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().build()));
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).unwrap();
    ws.attach_hotlist_store(store.clone()).unwrap();
    ws
}
fn preview(ws: &mut Workspace, path: &Path) -> FavoritesImportPreviewWindow {
    let started = ws
        .begin_favorites_import_preview(FavoritesImportPreviewArgs {
            source: FavoritesImportSource::Quickthorn,
            path: Some(path.to_str().unwrap().into()),
            options: Default::default(),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let ready = ws
            .favorites_import_preview_window(&started.preview, 0, Some(200), None)
            .unwrap();
        if ready.state != FavoritesImportState::Pending {
            assert_eq!(
                ready.state,
                FavoritesImportState::Ready,
                "{:?}",
                ready.error
            );
            return ready;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}
fn args(ready: &FavoritesImportPreviewWindow) -> FavoritesImportApplyArgs {
    FavoritesImportApplyArgs {
        preview: ready.preview.clone(),
        expected_revision: ready.store_revision.clone().unwrap(),
        select: None,
        select_all: false,
        exclude: Vec::new(),
    }
}
fn source(path: &Path, count: usize, groups: &[&str]) {
    let mut body = String::from("format='quickthorn-favorites'\nversion=1\n");
    for group in groups {
        body.push_str(&format!("[[group]]\nname={group:?}\n"));
    }
    for i in 0..count {
        body.push_str(&format!("[[favorite]]\nlabel='Imported{i}'\n"));
        if !groups.is_empty() {
            // Reverse first appearance relative to declarations to distinguish their order.
            body.push_str(&format!(
                "group={:?}\n",
                groups[groups.len() - 1 - i % groups.len()]
            ));
        }
        if i == 0 {
            body.push_str("alias='imported'\nquick_key=7\n");
        }
        body.push_str(&format!(
            "target={{kind='local',path={:?}}}\n",
            path.parent()
                .unwrap()
                .join(format!("new{i}"))
                .to_str()
                .unwrap()
                .replace('\\', "/")
        ));
    }
    fs::write(path, body).unwrap();
}
fn apply(
    ws: &mut Workspace,
    args: &FavoritesImportApplyArgs,
) -> Result<quickthorn_api::FavoritesImportApplied, Error> {
    let write = ws.prepare_favorites_import_apply(args)?;
    ws.finish_favorites_import_apply(write.perform())
}

#[test]
fn append_preserves_existing_order_reuses_groups_and_one_undo_restores_everything() {
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let (snapshot, _) = store
        .mutate(
            None,
            FavoriteMutation::SaveGroup {
                group: FavoriteGroup {
                    id: String::new(),
                    name: "rEuSe".into(),
                },
            },
        )
        .unwrap();
    let mut kept = record(dir.path(), "Kept");
    kept.group_id = Some(snapshot.groups()[0].id.clone());
    let (before, _) = store
        .mutate(None, FavoriteMutation::Add { record: kept })
        .unwrap();
    let mut ws = workspace(&store);
    let path = dir.path().join("source.toml");
    let groups = ["First", "Reuse", "Second", "Third"];
    let count = groups.len() * 10;
    source(&path, count, &groups);
    let ready = preview(&mut ws, &path);
    let live_before = ws.hotlist_window(0, 200, None).unwrap();
    let write = ws.prepare_favorites_import_apply(&args(&ready)).unwrap();
    let outcome = write.perform();
    assert_eq!(
        ws.hotlist_window(0, 200, None).unwrap(),
        live_before,
        "off-lock I/O must not publish live state"
    );
    let applied = ws.finish_favorites_import_apply(outcome).unwrap();
    let imported = store.load().unwrap();
    assert_eq!(
        &imported.entries()[..before.entries().len()],
        before.entries()
    );
    assert_eq!(&imported.groups()[..before.groups().len()], before.groups());
    let expected_new_groups: Vec<_> = groups
        .iter()
        .filter(|g| !g.eq_ignore_ascii_case("reuse"))
        .copied()
        .collect();
    assert_eq!(
        imported.groups()[before.groups().len()..]
            .iter()
            .map(|g| g.name.as_str())
            .collect::<Vec<_>>(),
        expected_new_groups
    );
    assert_eq!(
        applied.favorite_ids,
        imported.entries()[before.entries().len()..]
            .iter()
            .map(|r| r.id.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        applied.group_ids,
        imported.groups()[before.groups().len()..]
            .iter()
            .map(|g| g.id.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        imported.entries()[before.entries().len()..]
            .iter()
            .map(|r| r.name.clone())
            .collect::<Vec<_>>(),
        (0..count)
            .map(|i| format!("Imported{i}"))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        applied
            .revision
            .split(':')
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap(),
        before
            .revision()
            .split(':')
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            + 1
    );
    assert_eq!(
        ws.hotlist_window(0, 200, None).unwrap().revision,
        applied.revision
    );
    ws.hotlist_mutate(FavoriteMutationArgs {
        expected_revision: applied.revision,
        mutation: FavoriteMutation::Undo {
            token: applied.undo_token.unwrap(),
        },
        native_variables: NativeVariablePolicy::Convert,
    })
    .unwrap();
    let restored = store.load().unwrap();
    assert_eq!(restored.entries(), before.entries());
    assert_eq!(restored.groups(), before.groups());
    assert_ne!(
        restored.revision(),
        before.revision(),
        "Undo must advance the revision"
    );
}

#[test]
fn stale_apply_and_undo_after_external_edit_leave_bytes_and_live_state_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let mut ws = workspace(&store);
    let path = dir.path().join("source.toml");
    source(&path, 2, &["New"]);
    let first = preview(&mut ws, &path);
    let mut other = record(dir.path(), "Other");
    other.alias = Some("imported".into());
    other.quick_key = Some(7);
    let (external, _) = store
        .mutate(None, FavoriteMutation::Add { record: other })
        .unwrap();
    let bytes = fs::read(store.path()).unwrap();
    let live = ws.hotlist_window(0, 200, None).unwrap();
    assert_eq!(
        apply(&mut ws, &args(&first)),
        Err(Error::RevisionConflict {
            expected: first.store_revision.unwrap(),
            current: external.revision()
        })
    );
    assert_eq!(fs::read(store.path()).unwrap(), bytes);
    assert_eq!(ws.hotlist_window(0, 200, None).unwrap(), live);
    let next = preview(&mut ws, &path);
    let applied = apply(&mut ws, &args(&next)).unwrap();
    let mut renamed = store
        .load()
        .unwrap()
        .get_id(&applied.favorite_ids[0])
        .unwrap()
        .clone();
    renamed.name = "Renamed elsewhere".into();
    let (edited, _) = store
        .mutate(
            Some(&applied.revision),
            FavoriteMutation::Edit { record: renamed },
        )
        .unwrap();
    let bytes = fs::read(store.path()).unwrap();
    let live = ws.hotlist_window(0, 200, None).unwrap();
    assert!(ws
        .hotlist_mutate(FavoriteMutationArgs {
            expected_revision: applied.revision,
            mutation: FavoriteMutation::Undo {
                token: applied.undo_token.unwrap()
            },
            native_variables: NativeVariablePolicy::Convert
        })
        .is_err());
    assert_eq!(fs::read(store.path()).unwrap(), bytes);
    assert_eq!(store.load().unwrap(), edited);
    assert_eq!(ws.hotlist_window(0, 200, None).unwrap(), live);
}

#[cfg(windows)]
#[test]
fn failed_atomic_replacement_of_large_batch_keeps_exact_disk_live_and_previous_undo() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let mut ws = workspace(&store);
    ws.hotlist_mutate(FavoriteMutationArgs {
        expected_revision: store.load().unwrap().revision(),
        mutation: FavoriteMutation::Add {
            record: record(dir.path(), "Kept"),
        },
        native_variables: NativeVariablePolicy::Convert,
    })
    .unwrap();
    let previous = ws.take_favorite_mutation_result().unwrap();
    let path = dir.path().join("source.toml");
    source(&path, 300, &["Batch"]);
    let ready = preview(&mut ws, &path);
    let before = store.load().unwrap();
    let bytes = fs::read(store.path()).unwrap();
    let live = ws.hotlist_window(0, 200, None).unwrap();
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2)
        .open(store.path())
        .unwrap();
    assert_eq!(
        apply(&mut ws, &args(&ready)),
        Err(Error::Io {
            operation: quickthorn_api::FavoritesInterchangeOperation::Apply
        })
    );
    assert_eq!(fs::read(store.path()).unwrap(), bytes);
    assert_eq!(store.load().unwrap(), before);
    assert_eq!(ws.hotlist_window(0, 200, None).unwrap(), live);
    assert!(!fs::read_dir(dir.path()).unwrap().any(|e| e
        .unwrap()
        .path()
        .extension()
        .is_some_and(|e| e == "tmp")));
    drop(held);
    ws.hotlist_mutate(FavoriteMutationArgs {
        expected_revision: previous.revision,
        mutation: FavoriteMutation::Undo {
            token: previous.undo_token.unwrap(),
        },
        native_variables: NativeVariablePolicy::Convert,
    })
    .unwrap();
    assert!(store.load().unwrap().entries().is_empty());
}

#[test]
fn selected_document_limits_allow_reduction_and_refuse_default_all_without_writing() {
    #[derive(serde::Serialize)]
    struct Seed {
        version: u32,
        revision: u64,
        group: Vec<FavoriteGroup>,
        favorite: Vec<FavoriteRecord>,
    }
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let favorites: Vec<_> = (0..quickthorn_core::MAX_FAVORITES - 1)
        .map(|i| {
            let mut row = record(dir.path(), &format!("Kept{i}"));
            row.id = format!("k{i}");
            row
        })
        .collect();
    fs::write(
        store.path(),
        toml::to_string(&Seed {
            version: 2,
            revision: 8,
            group: vec![],
            favorite: favorites,
        })
        .unwrap(),
    )
    .unwrap();
    let before = store.load().unwrap();
    let mut ws = workspace(&store);
    let path = dir.path().join("source.toml");
    source(&path, 2, &[]);
    let ready = preview(&mut ws, &path);
    assert!(ready.limits_exceeded);
    let bytes = fs::read(store.path()).unwrap();
    assert_eq!(
        apply(&mut ws, &args(&ready)),
        Err(Error::LimitExceeded {
            bound: FavoritesImportBound::Favorites,
            limit: quickthorn_core::MAX_FAVORITES as u64
        })
    );
    assert_eq!(fs::read(store.path()).unwrap(), bytes);
    assert_eq!(
        ws.hotlist_window(0, 200, None).unwrap().revision,
        before.revision()
    );
    let mut reduced = args(&ready);
    reduced.select = Some(vec![ready.candidates[0].id.clone()]);
    let applied = apply(&mut ws, &reduced).unwrap();
    let after = store.load().unwrap();
    assert_eq!(
        after.entries().len(),
        before.entries().len() + reduced.select.unwrap().len()
    );
    assert_eq!(applied.favorite_ids.len(), 1);
    assert_eq!(&after.entries()[..before.entries().len()], before.entries());
}

#[test]
fn locked_legacy_store_refuses_without_migration_and_empty_selection_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let mut ws = workspace(&store);
    let path = dir.path().join("source.toml");
    source(&path, 2, &[]);
    let ready = preview(&mut ws, &path);
    let mut empty = args(&ready);
    empty.select = Some(Vec::new());
    assert_eq!(apply(&mut ws, &empty), Err(Error::NothingSelected));
    assert!(!store.path().exists());
    let legacy = b"version=1\n[[entry]]\nname='Legacy'\npath='/old'\n";
    fs::write(store.path(), legacy).unwrap();
    let live = ws.hotlist_window(0, 200, None).unwrap();
    let result = apply(&mut ws, &args(&ready));
    assert_eq!(fs::read(store.path()).unwrap(), legacy);
    assert!(!store.backup_path().exists());
    assert_eq!(ws.hotlist_window(0, 200, None).unwrap(), live);
    assert_eq!(result, Err(Error::StoreLoadFailed));
}

#[test]
fn changed_saved_connection_endpoint_refuses_selected_remote_target_before_publication() {
    let dir = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let connections = quickthorn_core::ConnectionStore::at(dir.path().join("connections.toml"));
    let connection = "version=1\n[[connection]]\nid='c1'\nnickname='Dev'\nkind='sftp'\nhost='old.example'\nport=22\nusername='me'\n";
    fs::write(connections.path(), connection).unwrap();
    let mut ws = workspace(&store);
    ws.set_connection_store(connections.clone());
    let path = dir.path().join("source.toml");
    fs::write(&path, "format='quickthorn-favorites'\nversion=1\n[[favorite]]\nlabel='Remote'\ntarget={kind='remote',path='work',connection={kind='sftp',host='old.example',port=22,user='me'}}\n").unwrap();
    let ready = preview(&mut ws, &path);
    assert!(ready.candidates[0].selectable);
    fs::write(
        connections.path(),
        connection.replace("old.example", "new.example"),
    )
    .unwrap();
    let live = ws.hotlist_window(0, 200, None).unwrap();
    assert_eq!(apply(&mut ws, &args(&ready)), Err(Error::StoreLoadFailed));
    assert!(!store.path().exists());
    assert_eq!(ws.hotlist_window(0, 200, None).unwrap(), live);
}
