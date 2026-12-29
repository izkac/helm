//! favorite-places task 1.3: the frozen command contract for place actions.
//!
//! `hotlist.open_group` and `hotlist.undo_open` are registered with typed
//! argument schemas and no default chord in either shipped composition. Neither
//! answers a stale favorite mutation result: an unknown group is a typed
//! not-found error (task 3.2), and Undo open without a receipt is the typed
//! nothing-to-undo error (task 3.5); both change nothing.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{ApiErrorKind, Command, PaneSide};
use quickthorn_core::{
    build_registry, default_keymap, default_keymap_with_terminal, handle_command, Category, NoArgs,
    Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};

/// The frozen IDs and the argument type each one registers.
fn place_commands() -> [(&'static str, schemars::schema::RootSchema); 2] {
    [
        (
            "hotlist.open_group",
            schemars::schema_for!(quickthorn_api::HotlistOpenGroupArgs),
        ),
        ("hotlist.undo_open", schemars::schema_for!(NoArgs)),
    ]
}

#[test]
fn place_commands_are_registered_with_typed_schemas_and_no_default_chord() {
    let registry = build_registry().expect("registry");
    for (id, schema) in place_commands() {
        let meta = registry
            .enumerate()
            .into_iter()
            .find(|meta| meta.id.as_str() == id)
            .unwrap_or_else(|| panic!("{id} is not registered"));
        assert_eq!(meta.category, Category::Hotlist, "{id}");
        assert_eq!(meta.default_binding, None, "{id} reserves no chord");
        assert_eq!(
            meta.binding_args_schema, None,
            "{id} accepts no binding args"
        );
        assert_eq!(
            meta.args_schema, schema,
            "{id} registers its frozen argument type"
        );
    }
    for (name, keymap) in [
        ("desktop", default_keymap().expect("desktop keymap")),
        (
            "terminal",
            default_keymap_with_terminal().expect("terminal keymap"),
        ),
    ] {
        for (id, _) in place_commands() {
            assert!(
                keymap.bindings().all(|(_, binding)| binding.command != id),
                "{name} composition binds {id}"
            );
        }
    }
}

#[test]
fn place_commands_refuse_with_typed_errors_and_change_nothing() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .file("/left/a.txt", 1)
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/left").expect("path"),
        VPath::parse("/right").expect("path"),
    )
    .expect("workspace");
    let registry = build_registry().expect("registry");
    let tabs =
        |ws: &Workspace| [PaneSide::Left, PaneSide::Right].map(|side| ws.column(side).tabs().len());
    let before = tabs(&ws);

    for (id, args, kind, target) in [
        (
            "hotlist.open_group",
            json!({"group_id": "group-work", "accept_truncation": true}),
            ApiErrorKind::FavoriteNotFound,
            Some("group-work"),
        ),
        (
            "hotlist.undo_open",
            Value::Null,
            ApiErrorKind::NothingToUndoOpen,
            None,
        ),
    ] {
        let command: Command =
            serde_json::from_value(json!({"Execute": {"id": id, "args": args}})).expect("wire");
        let error = handle_command(&mut ws, &registry, command)
            .expect_err("a refused place command must not report success");
        assert_eq!(error.kind, kind, "{id}: {error:?}");
        assert_eq!(error.target.as_deref(), target);
    }
    assert_eq!(tabs(&ws), before, "no tab was created or closed");
}

/// The frozen argument schema is checked before the fail-closed answer, so a
/// caller learns about a misspelled argument rather than "not wired".
#[test]
fn open_group_arguments_are_validated_against_the_frozen_schema() {
    let registry = build_registry().expect("registry");
    registry
        .validate_args(
            "hotlist.open_group",
            &json!({"group_id": "g", "accept_truncation": false}),
        )
        .expect("frozen names are accepted");
    let error = registry
        .validate_args(
            "hotlist.open_group",
            &json!({"group_id": "g", "accept_truncate": true}),
        )
        .expect_err("unknown field");
    assert!(
        matches!(error, quickthorn_core::CoreError::InvalidArguments { .. }),
        "{error:?}"
    );
    registry
        .validate_args("hotlist.undo_open", &Value::Null)
        .expect("Undo open takes no arguments");
}

/// A workspace whose store holds one folder favorite at `/fav`.
fn workspace_with_folder_favorite() -> (
    Workspace,
    quickthorn_core::FavoriteStore,
    String,
    tempfile::TempDir,
) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/fav")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = quickthorn_core::FavoriteStore::at(dir.path().join("hotlist.toml"));
    let (_, result) = store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Add {
                record: quickthorn_api::FavoriteRecord::folder(
                    "",
                    "Fav",
                    quickthorn_core::favorite_local_target(&VPath::parse("/fav").expect("path")),
                ),
            },
        )
        .expect("seed");
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/left").expect("path"),
        VPath::parse("/right").expect("path"),
    )
    .expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("attach");
    (ws, store, result.record_id.expect("id"), dir)
}

fn execute(ws: &mut Workspace, id: &str, args: Value) -> Result<(), quickthorn_api::ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute": {"id": id, "args": args}})).expect("wire");
    handle_command(ws, &build_registry().expect("registry"), command).map(|_| ())
}

fn assert_field_error(result: Result<(), quickthorn_api::ApiError>, field: &str) {
    let error = result.expect_err("refused");
    assert_eq!(
        error.kind,
        ApiErrorKind::FavoriteValidation {
            field: field.into()
        },
        "{error:?}"
    );
}

/// Pair-only arguments on a single-folder favorite are a typed argument error
/// naming the argument, and nothing opens.
#[test]
fn pair_arguments_on_a_folder_favorite_are_refused_by_name() {
    let (mut ws, _store, id, _dir) = workspace_with_folder_favorite();
    let before = ws.column(PaneSide::Left).active().id();
    for (field, args) in [
        ("pair_mode", json!({"id": id, "pair_mode": "new_tabs"})),
        ("swap", json!({"id": id, "swap": true})),
        ("side", json!({"id": id, "side": "left"})),
    ] {
        assert_field_error(execute(&mut ws, "hotlist.go", args), field);
    }
    assert_field_error(
        execute(
            &mut ws,
            "folders.resolve",
            json!({"favorite_id": id, "side": "right"}),
        ),
        "side",
    );
    assert_field_error(
        execute(
            &mut ws,
            "folders.resolve",
            json!({"path": "/fav", "side": "right"}),
        ),
        "side",
    );
    assert_eq!(ws.column(PaneSide::Left).active().id(), before);
    assert_eq!(ws.column(PaneSide::Left).tabs().len(), 1);
}

/// Task 2.2 replaced the fail-closed write: pairs and presets sent under their
/// frozen names through the shared dispatch are published as a v3 document,
/// after the v2 document is backed up. `hotlist.add { both_panes }` (task 4.2)
/// without the revision the editor read is refused and changes nothing.
#[test]
fn pair_and_preset_writes_publish_v3_through_the_shared_dispatch() {
    let (mut ws, store, id, _dir) = workspace_with_folder_favorite();
    let before = std::fs::read(store.path()).expect("file");
    let declared = |store: &quickthorn_core::FavoriteStore| {
        toml::from_str::<toml::Table>(&std::fs::read_to_string(store.path()).expect("file"))
            .expect("toml")["version"]
            .as_integer()
            .expect("version")
    };
    assert_eq!(declared(&store), 2);
    let target = serde_json::to_value(quickthorn_core::favorite_local_target(
        &VPath::parse("/fav").expect("path"),
    ))
    .expect("target");

    let both_panes = ws.capture_folder_context(None);
    assert_field_error(
        execute(&mut ws, "hotlist.add", json!({"both_panes": both_panes})),
        "expected_revision",
    );
    assert_eq!(std::fs::read(store.path()).expect("file"), before);

    let read = store.load().expect("load").revision();
    execute(
        &mut ws,
        "hotlist.add",
        json!({"record": {"id": "", "name": "P", "kind": "pair", "left": target, "right": target},
            "expected_revision": read}),
    )
    .expect("a pair is published");
    assert_eq!(declared(&store), 3);
    assert_eq!(
        std::fs::read(store.path().with_file_name("hotlist.toml.v2.bak")).expect("v2 backup"),
        before
    );
    let revision = store.load().expect("load").revision();
    let mut with_view = target.clone();
    with_view["view"] = json!({"landing": "newest-file"});
    execute(
        &mut ws,
        "hotlist.edit",
        json!({"expected_revision": revision, "mutation": {"kind": "edit", "record": {"id": id, "name": "Fav", "target": with_view}}}),
    )
    .expect("a preset is published");
    let loaded = store.load().expect("load");
    assert_eq!(loaded.entries().len(), 2);
    assert!(matches!(
        &loaded.get_id(&id).expect("folder").place,
        quickthorn_api::FavoritePlace::Folder(folder) if folder.view.is_some()
    ));
    assert!(matches!(
        loaded.entries()[1].place,
        quickthorn_api::FavoritePlace::Pair { .. }
    ));
}

/// An invalid preset on an already saved folder target must not slip through
/// the duplicate-target reveal: place content is validated before the store
/// looks for an existing record. A plain duplicate, and a duplicate whose
/// preset is valid (a preset never takes part in target identity), are still
/// revealed unchanged.
#[test]
fn duplicate_target_add_with_a_preset_is_refused_before_the_reveal() {
    let (mut ws, store, id, _dir) = workspace_with_folder_favorite();
    let before = std::fs::read(store.path()).expect("file");
    let live = |ws: &Workspace| ws.hotlist_window(0, 0, None).expect("window").revision;
    let revision = live(&ws);
    let mut target = serde_json::to_value(quickthorn_core::favorite_local_target(
        &VPath::parse("/fav").expect("path"),
    ))
    .expect("target");
    let plain = target.clone();
    let too_long = "f".repeat(quickthorn_core::MAX_FAVORITE_FILTER_BYTES + 1);
    for view in [
        json!({"filter": "a
b"}),
        json!({"filter": ""}),
        json!({"filter": too_long}),
    ] {
        target["view"] = view;
        assert_field_error(
            execute(
                &mut ws,
                "hotlist.add",
                json!({"record": {"id": "", "name": "Fav again", "target": target}}),
            ),
            "view",
        );
        assert_eq!(live(&ws), revision, "live collection unchanged");
        assert_eq!(std::fs::read(store.path()).expect("file"), before);
    }

    // Valid presets (and none) reveal the saved record without changing it.
    target["view"] = json!({"hidden": "show", "landing": "newest-file"});
    for target in [target, plain] {
        let command: Command = serde_json::from_value(json!({"Execute": {
            "id": "hotlist.add",
            "args": {"record": {"id": "", "name": "Fav again", "target": target},
                "expected_revision": revision},
        }}))
        .expect("wire");
        match handle_command(&mut ws, &build_registry().expect("registry"), command) {
            Ok(Some(quickthorn_api::QueryResult::FavoriteMutation(result))) => {
                assert_eq!(result.record_id.as_deref(), Some(id.as_str()));
                assert!(!result.changed, "a duplicate reveals the saved record");
            }
            other => panic!("expected the existing record, got {other:?}"),
        }
        assert_eq!(live(&ws), revision);
        assert_eq!(std::fs::read(store.path()).expect("file"), before);
    }
}
