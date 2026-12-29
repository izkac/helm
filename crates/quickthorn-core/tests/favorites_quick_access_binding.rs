//! F2 task 1.3: a favorite binding must retain its stable target across restart.
#![allow(clippy::expect_used)]

use quickthorn_api::{Command, FavoriteRecord};
use quickthorn_core::{
    build_registry, favorite_local_target, handle_command, FavoriteStore, UserKeymapStore,
    Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;
use std::sync::Arc;

#[test]
fn favorites_quick_access_rebind_persists_hotlist_go_id_after_fresh_load() {
    let dir = tempfile::tempdir().expect("directory");
    let favorites = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let target = FavoriteRecord {
        id: "favorite-archive".into(),
        name: "Archive".into(),
        place: quickthorn_api::FavoritePlace::Folder(
            favorite_local_target(&VPath::parse("/archive").expect("path")).into(),
        ),
        group_id: None,
        alias: None,
        quick_key: None,
    };
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
    }
    std::fs::write(
        favorites.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: vec![target.clone()],
        })
        .expect("document"),
    )
    .expect("seed favorite");
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(FakeVfs::builder().dir("/archive").build()),
    );
    let mut workspace = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    workspace
        .attach_hotlist_store(favorites)
        .expect("attach favorites");
    workspace.set_user_keymap_store(store.clone());
    let registry = build_registry().expect("registry");
    // Raw future JSON must compile against the baseline. A missing Rust field
    // is not the regression: actual dispatch must preserve these arguments.
    let command: Command = serde_json::from_value(json!({"RebindKey": {
        "chord": "Alt+Shift+H", "command": "hotlist.go", "args": {"id": target.id}
    }}))
    .expect("wire command");
    let result = handle_command(&mut workspace, &registry, command);
    assert!(
        result.is_ok(),
        "favorite RebindKey must accept and persist its ID: {result:?}"
    );

    let fresh = UserKeymapStore::at(store.path())
        .load(&quickthorn_core::phase2a_commands())
        .expect("fresh load");
    let (_, binding) = fresh
        .bindings()
        .find(|(chords, _)| {
            chords.iter().map(ToString::to_string).collect::<Vec<_>>() == ["Alt+Shift+H"]
        })
        .expect("persisted chord");
    assert_eq!(binding.command, "hotlist.go");
    assert_eq!(binding.args, json!({"id": target.id}));
}
