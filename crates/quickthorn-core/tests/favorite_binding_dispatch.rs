//! F2 task 3.3: the resolved shortcut is descriptive; dispatch owns the target.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, FavoriteMutation, FavoriteMutationArgs, PaneSide, Query,
    QueryResult,
};
use quickthorn_core::{
    build_registry, default_keymap_from_attached_stores_with_variant, handle_command,
    handle_command_with_keymap, handle_query, FavoriteStore, Keymap, KeymapSources, KeymapVariant,
    UserKeymapStore, Workspace,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}
fn fixture() -> (
    tempfile::TempDir,
    Workspace,
    UserKeymapStore,
    Arc<FakeVfs>,
    String,
) {
    let directory = tempfile::tempdir().expect("directory");
    let favorites = FavoriteStore::at(directory.path().join("favorites.toml"));
    // Use the real legacy migration path, which gives the record a stable ID.
    std::fs::write(
        favorites.path(),
        "[[entry]]\nname = \"Saved\"\npath = \"/saved\"\n",
    )
    .expect("favorite");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/saved")
            .file("/saved/arrived.txt", 1)
            .dir("/other")
            .file("/other/other.txt", 1)
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    ws.attach_hotlist_store(favorites).expect("favorites");
    let id = ws.hotlist().entries()[0].id.clone();
    let store = UserKeymapStore::at(directory.path().join("keymap.toml"));
    ws.set_user_keymap_store(store.clone());
    for chord in ["Alt+Shift+H", "Alt+Shift+J", "F5"] {
        handle_command(
            &mut ws,
            &build_registry().expect("registry"),
            serde_json::from_value(
                json!({"RebindKey":{"chord":chord,"command":"hotlist.go","args":{"id":id}}}),
            )
            .expect("rebind wire"),
        )
        .expect("rebind");
    }
    settle(&ws, PaneSide::Left);
    settle(&ws, PaneSide::Right);
    (directory, ws, store, vfs, id)
}
fn map(store: &UserKeymapStore) -> Keymap {
    default_keymap_from_attached_stores_with_variant(
        KeymapSources {
            settings: None,
            user: Some(store),
        },
        KeymapVariant::Base,
    )
    .expect("map")
    .keymap
}
fn resolved(ws: &mut Workspace, keymap: &Keymap, chord: &str) -> (String, Value) {
    match handle_query(
        Some(ws),
        &build_registry().expect("registry"),
        keymap,
        Query::ResolveChord {
            sequence: vec![chord.into()],
        },
    )
    .expect("resolve")
    {
        QueryResult::ChordResolution(quickthorn_api::ChordResolution::Command { id, args }) => {
            (id, args)
        }
        other => panic!("expected command: {other:?}"),
    }
}
fn execute(
    ws: &mut Workspace,
    keymap: &Keymap,
    binding: &(String, Value),
    origin: Option<&str>,
    legacy: bool,
) -> Result<Option<QueryResult>, ApiError> {
    let mut value = json!({"Execute":{"id":binding.0,"args":binding.1}});
    if let Some(origin) = origin {
        value["Execute"]["binding_chord"] = json!(origin);
    }
    let command: Command = serde_json::from_value(value).expect("execute wire");
    let registry = build_registry().expect("registry");
    if legacy {
        handle_command(ws, &registry, command)
    } else {
        handle_command_with_keymap(ws, &registry, keymap, command)
    }
}
fn settle(ws: &Workspace, pane: PaneSide) {
    let session = ws.column(pane).active().file().expect("file").session();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete());
}
fn opened(ws: &mut Workspace, result: Option<QueryResult>) {
    let Some(QueryResult::FolderOpen(result)) = result else {
        panic!("open receipt")
    };
    ws.wait_folder_open(&result.intent, Duration::from_secs(5))
        .expect("open lands");
}
fn mutate(
    ws: &mut Workspace,
    mutation: FavoriteMutation,
) -> quickthorn_api::FavoriteMutationResult {
    let write = ws
        .prepare_favorite_mutation(FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: ws.hotlist().revision(),
            mutation,
        })
        .expect("prepare");
    ws.finish_favorite_write(write.perform()).expect("mutation")
}

#[test]
fn removed_favorite_names_actual_canonical_shortcut_without_effects_and_undo_reconnects() {
    let (_directory, mut ws, store, vfs, id) = fixture();
    let keymap = map(&store);
    let binding = resolved(&mut ws, &keymap, "Alt+Shift+J");
    assert_eq!(binding, ("hotlist.go".into(), json!({"id":id})));
    let bytes = std::fs::read(store.path()).expect("overrides");
    let removed = mutate(&mut ws, FavoriteMutation::Remove { id: id.clone() });
    assert_eq!(std::fs::read(store.path()).expect("overrides"), bytes);
    assert_eq!(resolved(&mut ws, &map(&store), "Alt+Shift+J"), binding);
    for operation in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(operation, Duration::ZERO));
    }
    let before = ws.session_snapshot();
    let calls = vfs.fault_reports();
    let attempts = ws.connection_attempts().retained_count();
    let copy_override = resolved(&mut ws, &keymap, "F5");
    assert_eq!(copy_override, binding);
    let copy_error = execute(&mut ws, &keymap, &copy_override, Some("F5"), false)
        .expect_err("removed target must not fall through to shipped file.copy");
    assert_eq!(copy_error.kind, ApiErrorKind::FavoriteNotFound);
    for legacy in [false, true] {
        let error =
            execute(&mut ws, &keymap, &binding, Some("shift+alt+j"), legacy).expect_err("missing");
        assert_eq!(error.kind, ApiErrorKind::FavoriteNotFound);
        assert_eq!(error.target.as_deref(), Some(id.as_str()));
        assert!(
            error.reason.contains("Alt+Shift+J"),
            "actual shortcut missing: {error:?}"
        );
        assert!(!error.reason.contains("Alt+Shift+H"));
        assert!(error
            .action
            .as_deref()
            .expect("action")
            .contains("Open Favorites"));
    }
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(vfs.fault_reports(), calls);
    assert_eq!(ws.connection_attempts().retained_count(), attempts);
    assert!(ws.engine().is_none());
    let raw = execute(&mut ws, &keymap, &binding, None, false).expect_err("raw missing");
    assert!(!raw.reason.contains("Alt+Shift+"));
    mutate(
        &mut ws,
        FavoriteMutation::Undo {
            token: removed.undo_token.expect("real Undo token"),
        },
    );
    assert_eq!(std::fs::read(store.path()).expect("overrides"), bytes);
    ws.set_active_side(PaneSide::Right);
    let result = execute(&mut ws, &keymap, &binding, Some("Alt+Shift+J"), false).expect("restored");
    opened(&mut ws, result);
    settle(&ws, PaneSide::Right);
    assert_eq!(
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("right")
            .query_window(0, 10)
            .rows
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["..", "arrived.txt"]
    );
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("left")
            .query_window(0, 10)
            .rows
            .iter()
            .filter(|row| !row.is_parent)
            .count(),
        0
    );
}

#[test]
fn invalid_binding_origin_refuses_before_navigation_on_both_gateways() {
    let (_directory, mut ws, store, vfs, _id) = fixture();
    let keymap = map(&store);
    let binding = resolved(&mut ws, &keymap, "Alt+Shift+J");
    for operation in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(operation, Duration::ZERO));
    }
    let before = ws.session_snapshot();
    let calls = vfs.fault_reports();
    for legacy in [false, true] {
        let error = execute(&mut ws, &keymap, &binding, Some("Ctrl+NotAKey"), legacy)
            .expect_err("invalid origin");
        assert_eq!(error.kind, ApiErrorKind::InvalidChord);
        assert_eq!(error.target.as_deref(), Some("Ctrl+NotAKey"));
        assert_eq!(ws.session_snapshot(), before);
        assert_eq!(vfs.fault_reports(), calls);
    }
}

#[test]
fn origin_never_reresolves_a_changed_mapping_or_captures_the_pane_early() {
    let (_directory, mut ws, store, _vfs, id) = fixture();
    let original_map = map(&store);
    let binding = resolved(&mut ws, &original_map, "Alt+Shift+J");
    let mut current = ws.hotlist().entries()[0].clone();
    let mut other = current.clone();
    other.id = "other-favorite".into();
    other.name = "Other favorite".into();
    let other_id = mutate(&mut ws, FavoriteMutation::Add { record: other })
        .record_id
        .expect("store-assigned favorite ID");
    current.name = "Renamed".into();
    current.place = quickthorn_api::FavoritePlace::Folder(
        quickthorn_core::favorite_local_target(&path("/other")).into(),
    );
    mutate(&mut ws, FavoriteMutation::Edit { record: current });
    handle_command(&mut ws, &build_registry().expect("registry"), serde_json::from_value(json!({"RebindKey":{"chord":"Alt+Shift+J","command":"hotlist.go","args":{"id":other_id}}})).expect("rebind wire")).expect("new mapping");
    let current_map = map(&store);
    assert_eq!(
        resolved(&mut ws, &current_map, "Alt+Shift+J").1,
        json!({"id":other_id})
    );
    let original_right = ws.column(PaneSide::Right).active().id();
    ws.new_tab(PaneSide::Right)
        .expect("new active right tab after resolution");
    let new_right = ws.column(PaneSide::Right).active().id();
    assert_ne!(original_right, new_right);
    ws.set_active_side(PaneSide::Right);
    let result = execute(&mut ws, &current_map, &binding, Some("Alt+Shift+J"), false)
        .expect("original resolved favorite");
    opened(&mut ws, result);
    settle(&ws, PaneSide::Right);
    assert_eq!(ws.column(PaneSide::Right).active().id(), new_right);
    assert_eq!(
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("file")
            .query_window(0, 10)
            .rows
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["..", "other.txt"]
    );
    assert_eq!(
        ws.find_tab(original_right)
            .expect("old right")
            .file()
            .expect("file")
            .path(),
        &path("/right")
    );
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &path("/left")
    );
    assert_eq!(binding.1, json!({"id":id}));
}

#[test]
fn shortcut_uses_the_same_repair_refusal_as_ordinary_activation() {
    let (_directory, mut ws, store, vfs, _id) = fixture();
    let keymap = map(&store);
    let binding = resolved(&mut ws, &keymap, "Alt+Shift+J");
    let mut record = ws.hotlist().entries()[0].clone();
    record.place = quickthorn_api::FavoritePlace::Folder(
        quickthorn_api::FavoriteTarget::UnresolvedLegacy {
            path: "sftp://old-host/deep".into(),
            reason: "Choose a saved connection".into(),
        }
        .into(),
    );
    mutate(&mut ws, FavoriteMutation::Edit { record });
    assert!(matches!(
        ws.folder_search(Default::default())
            .expect("observation")
            .rows[0]
            .availability,
        quickthorn_api::FolderAvailability::Repair { .. }
    ));
    for operation in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(operation, Duration::ZERO));
    }
    let before = ws.session_snapshot();
    let calls = vfs.fault_reports();
    let ordinary = execute(&mut ws, &keymap, &binding, None, false).expect_err("repair");
    let bound =
        execute(&mut ws, &keymap, &binding, Some("Alt+Shift+J"), false).expect_err("same repair");
    assert_eq!(bound.kind, ordinary.kind);
    assert_eq!(bound.target, ordinary.target);
    assert_eq!(bound.action, ordinary.action);
    assert!(bound.reason.ends_with(&ordinary.reason));
    assert!(bound.reason.contains("Alt+Shift+J"));
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(vfs.fault_reports(), calls);
    assert_eq!(ws.connection_attempts().pending_count(), 0);
}

#[test]
fn unavailable_store_keeps_its_typed_error_even_when_bound_id_is_missing() {
    let (_directory, mut ws, store, vfs, id) = fixture();
    let keymap = map(&store);
    let binding = resolved(&mut ws, &keymap, "Alt+Shift+J");
    mutate(&mut ws, FavoriteMutation::Remove { id });
    std::fs::write(
        ws.hotlist_store().expect("attached store").path(),
        "broken = [",
    )
    .expect("broken store");
    ws.hotlist_refresh().expect_err("unavailable");
    for operation in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(operation, Duration::ZERO));
    }
    let before = ws.session_snapshot();
    let calls = vfs.fault_reports();
    let bytes = std::fs::read(store.path()).expect("overrides");
    let error =
        execute(&mut ws, &keymap, &binding, Some("Alt+Shift+J"), false).expect_err("unavailable");
    assert_eq!(error.kind, ApiErrorKind::HotlistSyntax, "{error:?}");
    assert!(error.reason.contains("Alt+Shift+J"));
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(vfs.fault_reports(), calls);
    assert_eq!(std::fs::read(store.path()).expect("overrides"), bytes);
}
