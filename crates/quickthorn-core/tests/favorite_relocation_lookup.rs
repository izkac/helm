//! Task 4.1: native missing activation returns a typed terminal lookup result.
#![allow(clippy::expect_used)]

use quickthorn_api::{FavoriteRecord, FolderOpenMode, FolderWorkStatus, HotlistGoArgs, PaneSide};
use quickthorn_core::favorite_state_store::FavoriteStateStore;
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_platform::folder_identity::{IdentityCancelToken, OsFolderIdentity};
use quickthorn_vfs::{LocalProvider, MountTable, VPath};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn deleted_local_favorite_returns_typed_not_found_without_navigation() {
    let directory = tempfile::tempdir().expect("fixture");
    for name in ["left", "right", "gone"] {
        std::fs::create_dir(directory.path().join(name)).expect("fixture folder");
    }
    let logical = |name: &str| VPath::from_os_path(&directory.path().join(name)).expect("path");
    let store = FavoriteStore::at(directory.path().join("favorites.toml"));
    let saved = store.upsert("Gone", logical("gone")).expect("favorite");
    let record: FavoriteRecord = saved.entries()[0].clone();
    let state = FavoriteStateStore::for_favorites(&store);
    let target = favorite_local_target(&logical("gone"));
    state
        .capture_identity(
            &record.id,
            &target,
            &directory.path().join("gone"),
            &OsFolderIdentity,
            &IdentityCancelToken::new(),
        )
        .expect("native capture");
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_os_path(directory.path()).expect("root"),
        Arc::new(LocalProvider::new(directory.path().to_owned())),
    );
    let mut workspace =
        Workspace::new(mounts, logical("left"), logical("right")).expect("workspace");
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach");
    let until = Instant::now() + Duration::from_secs(5);
    while workspace
        .cached_favorite_state(&record.id)
        .and_then(|r| r.identity.as_ref())
        .is_none()
    {
        workspace.poll_favorite_health();
        assert!(Instant::now() < until, "state load");
        std::thread::yield_now();
    }
    std::fs::remove_dir(directory.path().join("gone")).expect("delete native folder");
    let before = workspace.session_snapshot();
    let bytes = std::fs::read(store.path()).expect("favorites bytes");
    let revision = workspace.hotlist().revision();
    workspace
        .begin_favorite_open(HotlistGoArgs {
            id: Some(record.id.clone()),
            intent: Some("deleted-lookup".into()),
            context: Some(workspace.capture_folder_context(Some(PaneSide::Left))),
            mode: FolderOpenMode::OtherNewTab,
            ..Default::default()
        })
        .expect("activation");
    let result = loop {
        let result = workspace
            .folder_open_result("deleted-lookup")
            .expect("receipt");
        if result.status != FolderWorkStatus::Pending {
            break result;
        }
        assert!(Instant::now() < until, "lookup completion");
        std::thread::yield_now();
    };
    assert_eq!(workspace.session_snapshot(), before);
    assert_eq!(workspace.hotlist().revision(), revision);
    assert_eq!(
        std::fs::read(store.path()).expect("favorites unchanged"),
        bytes
    );
    let result = serde_json::to_value(result).expect("wire receipt");
    assert_eq!(result["relocation"]["status"], "not_found", "{result}");
    assert_eq!(
        result["relocation"]["favorite_id"], record.id,
        "every lookup outcome identifies its favorite"
    );
    assert!(result["relocation"]["limited_coverage"].is_boolean());
}

#[test]
fn native_renamed_favorite_confirms_through_command_and_undo_keeps_folder_untouched() {
    let directory = tempfile::tempdir().expect("fixture");
    for name in ["left", "right", "before"] {
        std::fs::create_dir(directory.path().join(name)).expect("folder");
    }
    std::fs::write(
        directory.path().join("before/kept.txt"),
        b"native folder data",
    )
    .expect("payload");
    let logical = |name: &str| VPath::from_os_path(&directory.path().join(name)).expect("path");
    let store = FavoriteStore::at(directory.path().join("favorites.toml"));
    let snapshot = store
        .upsert("Native moved favorite", logical("before"))
        .expect("save");
    let id = snapshot.entries()[0].id.clone();
    FavoriteStateStore::for_favorites(&store)
        .capture_identity(
            &id,
            snapshot.entries()[0].folder_target().expect("target"),
            &directory.path().join("before"),
            &OsFolderIdentity,
            &IdentityCancelToken::new(),
        )
        .expect("native identity");
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_os_path(directory.path()).expect("root"),
        Arc::new(LocalProvider::new(directory.path().to_owned())),
    );
    let mut ws = Workspace::new(mounts, logical("left"), logical("right")).expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("attach");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        ws.poll_favorite_health();
        if ws
            .cached_favorite_state(&id)
            .and_then(|record| record.identity.as_ref())
            .is_some()
            && [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
                ws.column(side)
                    .active()
                    .file()
                    .expect("file")
                    .session()
                    .is_complete()
            })
        {
            break;
        }
        assert!(Instant::now() < deadline, "startup");
        std::thread::yield_now();
    }
    std::fs::rename(
        directory.path().join("before"),
        directory.path().join("after"),
    )
    .expect("real rename");
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some(id.clone()),
        intent: Some("native-offer".into()),
        mode: FolderOpenMode::OtherNewTab,
        ..Default::default()
    })
    .expect("activation");
    let token = loop {
        let result = ws.folder_open_result("native-offer").expect("receipt");
        if result.status != FolderWorkStatus::Pending {
            let Some(quickthorn_api::FavoriteRelocationObservation::Offered { token, .. }) =
                result.relocation.map(|value| *value)
            else {
                panic!("native relocation offer expected");
            };
            break token;
        }
        assert!(Instant::now() < deadline, "native offer");
        std::thread::yield_now();
    };
    let registry = quickthorn_core::build_registry().expect("registry");
    let revision = ws.hotlist().revision();
    let answer = quickthorn_core::handle_command(&mut ws, &registry, quickthorn_api::Command::Execute {id:"hotlist.relocate".into(), args:serde_json::json!({"id":id,"token":token,"choice":"update_and_open","expected_revision":revision}), binding_chord:None}).expect("confirmation").expect("response");
    let quickthorn_api::QueryResult::FavoriteRelocation(result) = answer else {
        panic!("typed response");
    };
    let quickthorn_api::HotlistRelocateResult::Updated { mutation, open } = *result else {
        panic!("native confirmation update expected");
    };
    assert_eq!(
        store
            .load()
            .expect("current")
            .get_id(&id)
            .expect("favorite")
            .folder_target(),
        Some(&favorite_local_target(&logical("after")))
    );
    loop {
        let result = ws.folder_open_result(&open.intent).expect("open");
        if result.status != FolderWorkStatus::Pending {
            assert_eq!(result.status, FolderWorkStatus::Opened);
            break;
        }
        assert!(Instant::now() < deadline, "listing");
        std::thread::yield_now();
    }
    assert_eq!(ws.column(PaneSide::Left).tabs().len(), 1);
    assert_eq!(ws.column(PaneSide::Right).tabs().len(), 2);
    assert_eq!(
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("file")
            .path(),
        &logical("after")
    );
    let write = ws
        .prepare_favorite_mutation(quickthorn_api::FavoriteMutationArgs {
            expected_revision: mutation.revision,
            native_variables: Default::default(),
            mutation: quickthorn_api::FavoriteMutation::Undo {
                token: mutation.undo_token.expect("Undo"),
            },
        })
        .expect("prepare Undo");
    ws.finish_favorite_write(write.perform()).expect("Undo");
    assert_eq!(
        store
            .load()
            .expect("undone")
            .get_id(&id)
            .expect("favorite")
            .folder_target(),
        Some(&favorite_local_target(&logical("before")))
    );
    assert_eq!(
        std::fs::read(directory.path().join("after/kept.txt")).expect("untouched folder"),
        b"native folder data"
    );
}
