#![allow(clippy::expect_used)]
use quickthorn_api::{Command, FavoriteRecord};
use quickthorn_core::{
    build_registry, favorite_local_target, handle_command, FavoriteStore, UserKeymapStore,
    Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;

fn seed_favorites(favorites: &FavoriteStore) {
    let record = FavoriteRecord {
        id: "saved-here".into(),
        name: "Here".into(),
        place: quickthorn_api::FavoritePlace::Folder(favorite_local_target(&VPath::root()).into()),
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
            favorite: vec![record],
        })
        .expect("toml"),
    )
    .expect("seed");
}

fn fixture() -> (tempfile::TempDir, Workspace, UserKeymapStore) {
    let dir = tempfile::tempdir().expect("dir");
    let favorites = FavoriteStore::at(dir.path().join("hotlist.toml"));
    seed_favorites(&favorites);
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    std::fs::write(store.path(), "# preserve on refusal\n").expect("seed keymap");
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().build()));
    let mut workspace = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    workspace
        .attach_hotlist_store(favorites)
        .expect("favorites");
    workspace.set_user_keymap_store(store.clone());
    (dir, workspace, store)
}
fn rebind(
    workspace: &mut Workspace,
    chord: &str,
    command: &str,
    args: Value,
) -> Result<Option<quickthorn_api::QueryResult>, quickthorn_api::ApiError> {
    let wire: Command =
        serde_json::from_value(json!({"RebindKey":{"chord":chord,"command":command,"args":args}}))
            .expect("wire");
    handle_command(workspace, &build_registry().expect("registry"), wire)
}

#[test]
fn favorite_binding_refuses_unknown_and_unsafe_args_without_writing() {
    let (_dir, mut ws, store) = fixture();
    let before = std::fs::read(store.path()).expect("bytes");
    let missing = rebind(
        &mut ws,
        "Alt+Shift+H",
        "hotlist.go",
        json!({"id":"missing"}),
    )
    .expect_err("unknown favorite");
    assert_eq!(missing.kind, quickthorn_api::ApiErrorKind::FavoriteNotFound);
    assert_eq!(missing.target.as_deref(), Some("missing"));
    assert_eq!(std::fs::read(store.path()).expect("bytes"), before);
    for args in [
        json!({}),
        json!({"id":null}),
        json!({"id":""}),
        json!({"id":"bad/id"}),
        json!({"id":3}),
        json!([]),
        json!({"id":"saved-here","name":"Here"}),
        json!({"id":"saved-here","context":null}),
        json!({"id":"saved-here","mode":"other"}),
        json!({"id":"saved-here","path":"/"}),
        json!({"id":"saved-here","pane":"left"}),
        json!({"id":"saved-here","tab":"one"}),
        json!({"path":"/"}),
    ] {
        let error =
            rebind(&mut ws, "Alt+Shift+H", "hotlist.go", args.clone()).expect_err("invalid shape");
        assert_eq!(
            error.kind,
            quickthorn_api::ApiErrorKind::InvalidArguments,
            "{args}: {error:?}"
        );
        assert!(error.reason.contains("field"), "{args}: {error:?}");
        assert_eq!(std::fs::read(store.path()).expect("bytes"), before);
    }
    assert!(rebind(
        &mut ws,
        "Alt+Shift+H",
        "nav.parent",
        json!({"id":"saved-here"})
    )
    .is_err());
    assert_eq!(std::fs::read(store.path()).expect("bytes"), before);
}
#[test]
fn favorite_binding_initial_stroke_guard_preserves_sequence_and_legacy_rules() {
    let (_dir, mut ws, store) = fixture();
    let before = std::fs::read(store.path()).expect("bytes");
    for chord in [
        "H",
        "Enter",
        "Delete",
        "Up",
        "Shift+H",
        "Shift+Delete",
        "Shift+Up",
    ] {
        let error = rebind(&mut ws, chord, "hotlist.go", json!({"id":"saved-here"}))
            .expect_err("unsafe first stroke");
        assert_eq!(
            error.kind,
            quickthorn_api::ApiErrorKind::InvalidChord,
            "{chord}: {error:?}"
        );
        assert_eq!(error.target.as_deref(), Some(chord));
        assert_eq!(std::fs::read(store.path()).expect("bytes"), before);
    }
    for chord in [
        "Alt+Shift+H",
        "Ctrl+Delete",
        "Meta+H",
        "Shift+F12",
        "F5",
        "Ctrl+Shift+9, H",
    ] {
        rebind(&mut ws, chord, "hotlist.go", json!({"id":"saved-here"})).expect(chord);
    }
    assert!(rebind(&mut ws, "Tab, H", "hotlist.go", json!({"id":"saved-here"})).is_err());
    let before_prefix_refusal = std::fs::read(store.path()).expect("bytes");
    let prefix_error = rebind(
        &mut ws,
        "Ctrl+Delete, H",
        "hotlist.go",
        json!({"id":"saved-here"}),
    )
    .expect_err("existing exact prefix");
    assert_eq!(
        prefix_error.kind,
        quickthorn_api::ApiErrorKind::InvalidChord
    );
    assert!(prefix_error.reason.contains("Ctrl+Delete"));
    assert_eq!(
        std::fs::read(store.path()).expect("bytes"),
        before_prefix_refusal
    );
    rebind(&mut ws, "H", "hotlist.go", Value::Null).expect("null retains old unguarded behavior");
    rebind(&mut ws, "Shift+H", "nav.parent", Value::Null).expect("legacy command");
    let registry = build_registry().expect("registry");
    handle_command(
        &mut ws,
        &registry,
        Command::ResetKeymap {
            chord: Some("F5".into()),
        },
    )
    .expect("reset");
    let composed = quickthorn_core::default_keymap_from_attached_stores_with_variant(
        quickthorn_core::KeymapSources {
            settings: None,
            user: Some(&store),
        },
        quickthorn_core::KeymapVariant::Base,
    )
    .expect("compose")
    .keymap;
    let original = quickthorn_core::default_keymap().expect("default");
    let expected = original.resolver().feed("F5".parse().expect("chord"));
    assert!(
        matches!(&expected, quickthorn_core::Resolution::Command { id, args } if id == "file.copy" && args.is_null())
    );
    assert_eq!(
        composed.resolver().feed("F5".parse().expect("chord")),
        expected
    );
    handle_command(
        &mut ws,
        &registry,
        Command::UnbindKey {
            chord: "Meta+H".into(),
        },
    )
    .expect("unbind");
    let fresh = store
        .load(&quickthorn_core::phase2a_commands())
        .expect("reload");
    assert!(fresh
        .masked()
        .any(|seq| seq.iter().map(ToString::to_string).collect::<Vec<_>>() == ["Meta+H"]));
}
#[test]
fn unavailable_favorite_cache_keeps_typed_diagnostic_and_file_bytes() {
    let (dir, mut ws, store) = fixture();
    let broken = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(broken.path(), "not valid [").expect("broken store");
    ws.attach_hotlist_store(broken).expect_err("syntax failure");
    let before = std::fs::read(store.path()).expect("bytes");
    let error = rebind(
        &mut ws,
        "Alt+Shift+H",
        "hotlist.go",
        json!({"id":"saved-here"}),
    )
    .expect_err("unavailable cache");
    assert_eq!(
        error.kind,
        quickthorn_api::ApiErrorKind::HotlistSyntax,
        "{error:?}"
    );
    assert_eq!(std::fs::read(store.path()).expect("bytes"), before);
}

#[test]
fn favorite_binding_requires_an_attached_loaded_store_but_null_does_not() {
    let dir = tempfile::tempdir().expect("dir");
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().build()));
    let mut workspace = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    workspace.set_user_keymap_store(store.clone());
    rebind(&mut workspace, "H", "hotlist.go", Value::Null)
        .expect("legacy null binding needs no favorites store");
    let before = std::fs::read(store.path()).expect("bytes");
    let error = rebind(
        &mut workspace,
        "Alt+Shift+H",
        "hotlist.go",
        json!({"id":"saved-here"}),
    )
    .expect_err("missing store");
    assert_eq!(
        error.kind,
        quickthorn_api::ApiErrorKind::HotlistIo,
        "{error:?}"
    );
    assert!(error.reason.contains("no hotlist store configured"));
    assert_eq!(std::fs::read(store.path()).expect("bytes"), before);
    workspace
        .attach_hotlist_store(FavoriteStore::at(dir.path().join("not-created.toml")))
        .expect("a configured missing file is an empty store");
    let empty_error = rebind(
        &mut workspace,
        "Alt+Shift+H",
        "hotlist.go",
        json!({"id":"saved-here"}),
    )
    .expect_err("empty loaded store");
    assert_eq!(
        empty_error.kind,
        quickthorn_api::ApiErrorKind::FavoriteNotFound
    );
    assert_eq!(std::fs::read(store.path()).expect("bytes"), before);
}

#[test]
fn standalone_binding_service_uses_one_borrowed_load_without_a_workspace() {
    let dir = tempfile::tempdir().expect("dir");
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    let favorites = FavoriteStore::at(dir.path().join("hotlist.toml"));
    seed_favorites(&favorites);
    let loaded = favorites.load().expect("load once");
    std::fs::remove_file(favorites.path()).expect("no further store access");
    quickthorn_core::rebind_key(
        quickthorn_core::KeymapSources {
            settings: None,
            user: Some(&store),
        },
        quickthorn_core::KeymapVariant::Base,
        &build_registry().expect("registry"),
        Ok(&loaded),
        "Alt+Shift+H",
        "hotlist.go",
        json!({"id":"saved-here"}),
    )
    .expect("borrowed cache authorizes binding without reread");
    let fresh = store
        .load(&quickthorn_core::phase2a_commands())
        .expect("fresh load");
    let (_, binding) = fresh
        .bindings()
        .find(|(sequence, _)| {
            sequence.iter().map(ToString::to_string).collect::<Vec<_>>() == ["Alt+Shift+H"]
        })
        .expect("saved binding");
    assert_eq!(binding.args, json!({"id":"saved-here"}));
    let before = std::fs::read(store.path()).expect("bytes");
    let diagnostic = quickthorn_core::FavoriteError::Io {
        path: "inaccessible.toml".into(),
        reason: "permission denied".into(),
    };
    let error = quickthorn_core::rebind_key(
        quickthorn_core::KeymapSources {
            settings: None,
            user: Some(&store),
        },
        quickthorn_core::KeymapVariant::Terminal,
        &build_registry().expect("registry"),
        Err(&diagnostic),
        "Alt+Shift+G",
        "hotlist.go",
        json!({"id":"missing"}),
    )
    .expect_err("unavailable wins over missing ID");
    assert!(
        matches!(error,quickthorn_core::CoreError::HotlistIo { path,reason } if path=="inaccessible.toml" && reason=="permission denied")
    );
    assert_eq!(std::fs::read(store.path()).expect("bytes"), before);
    quickthorn_core::rebind_key(
        quickthorn_core::KeymapSources {
            settings: None,
            user: Some(&store),
        },
        quickthorn_core::KeymapVariant::Base,
        &build_registry().expect("registry"),
        Err(&diagnostic),
        "H",
        "nav.parent",
        Value::Null,
    )
    .expect("legacy null bindings do not depend on favorites availability");
}
