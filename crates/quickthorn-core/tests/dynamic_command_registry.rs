//! Task 5.2: actual catalog discovery and effective picker-only Show target.
#![allow(clippy::expect_used)]
use quickthorn_api::{Command, Query};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, UserKeymapStore, Workspace,
};
use quickthorn_testkit::{
    FakeEnvLookup, FakeKnownFolders, FakeLocalCalendar, FakeVfs, FaultRule, OpKind,
};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

fn workspace() -> (Workspace, Arc<FakeVfs>) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/source")
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let ws = Workspace::new(
        mounts,
        VPath::parse("/source").expect("path"),
        VPath::parse("/other").expect("path"),
    )
    .expect("workspace");
    for pane in [
        quickthorn_api::PaneSide::Left,
        quickthorn_api::PaneSide::Right,
    ] {
        let session = ws.column(pane).active().file().expect("file").session();
        let until = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < until {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    (ws, vfs)
}
fn query(ws: Option<&mut Workspace>, q: Value) -> Value {
    json!(handle_query(
        ws,
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        serde_json::from_value(q).expect("query")
    )
    .expect("query result"))
}
fn metadata(ws: &mut Workspace) -> Value {
    query(Some(ws), json!("FolderPickerBindings"))["FolderPickerBindings"].clone()
}
fn rebind(
    ws: &mut Workspace,
    chord: &str,
    command: &str,
) -> Result<Option<quickthorn_api::QueryResult>, quickthorn_api::ApiError> {
    handle_command(
        ws,
        &build_registry().expect("registry"),
        Command::RebindKey {
            chord: chord.into(),
            command: command.into(),
            args: None,
        },
    )
}
fn global(store: Option<&UserKeymapStore>) -> BTreeMap<String, Value> {
    let map = quickthorn_core::default_keymap_from_attached_stores_with_variant(
        quickthorn_core::KeymapSources {
            settings: None,
            user: store,
        },
        quickthorn_core::KeymapVariant::Base,
    )
    .expect("map")
    .keymap;
    map.bindings()
        .map(|(seq, b)| {
            (
                seq.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
                json!({"id":b.command,"args":b.args}),
            )
        })
        .collect()
}

#[test]
fn show_target_is_effective_cached_scoped_metadata_with_no_global_chord() {
    let (mut ws, vfs) = workspace();
    let dir = tempfile::tempdir().expect("dir");
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    ws.set_user_keymap_store(store.clone());
    let env = Arc::new(FakeEnvLookup::default());
    let folders = Arc::new(FakeKnownFolders::default());
    let calendar = Arc::new(FakeLocalCalendar::new(Err(
        quickthorn_core::LocalDateError::Unavailable,
    )));
    ws.set_env_lookup(env.clone());
    ws.set_known_folders(folders.clone());
    ws.set_local_calendar(calendar.clone());
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let calls = vfs.fault_reports();
    let before = ws.session_snapshot();
    let default_global = global(None);
    let default = metadata(&mut ws);
    assert_eq!(default["show_target"], "F9");
    for (key, chord) in [
        ("pair_current_tabs", "F3"),
        ("pair_swapped", "F4"),
        ("copy_here", "F5"),
        ("move_here", "F6"),
        ("add_both_panes", "F7"),
        ("undo_open", "F8"),
    ] {
        assert_eq!(default[key], chord);
    }
    rebind(&mut ws, "Ctrl+Shift+T", "folders.show_target").expect("scoped rebind");
    assert_eq!(metadata(&mut ws)["show_target"], "Ctrl+Shift+T");
    assert_eq!(
        global(Some(&store)),
        default_global,
        "whole global binding map unchanged"
    );
    let search = query(Some(&mut ws), json!({"FolderSearch":{"query":{}}}));
    assert_eq!(
        search["FolderSearch"]["bindings"]["show_target"],
        "Ctrl+Shift+T"
    );
    let context = ws.capture_folder_context(None);
    let menu = query(
        Some(&mut ws),
        json!({"FolderQuickMenu":{"context":context}}),
    );
    assert_eq!(
        menu["FolderQuickMenu"]["bindings"]["show_target"],
        "Ctrl+Shift+T"
    );
    let (mut restarted, _) = workspace();
    restarted.set_user_keymap_store(store.clone());
    assert_eq!(metadata(&mut restarted)["show_target"], "Ctrl+Shift+T");
    std::fs::write(store.path(), "invalid [").expect("external change");
    assert_eq!(
        metadata(&mut restarted)["show_target"],
        "Ctrl+Shift+T",
        "query reads cached composition"
    );
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(ws.dynamic_resolution_work_started(), 0);
    assert!(env.calls().is_empty());
    assert!(folders.calls().is_empty());
    assert_eq!(calendar.calls(), 0);
    assert_eq!(vfs.fault_reports(), calls);
    let err = handle_query(
        None,
        &build_registry().expect("registry"),
        &default_keymap().expect("map"),
        Query::FolderPickerBindings,
    )
    .expect_err("live workspace required");
    assert_eq!(err.kind, quickthorn_api::ApiErrorKind::NoWorkspace);
    assert!(!query(None, json!({"Commands":{"query":null}}))["Commands"]
        .as_array()
        .expect("commands")
        .iter()
        .any(|c| c["id"] == "folders.show_target"));
}

#[test]
fn show_target_unbind_masks_terminal_variants_and_reserved_prefix_audits_survive_restart() {
    let (mut ws, _) = workspace();
    let dir = tempfile::tempdir().expect("dir");
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    ws.set_user_keymap_store(store.clone());
    ws.set_keymap_variant(quickthorn_core::KeymapVariant::Terminal);
    assert_eq!(metadata(&mut ws)["show_target"], "F9");
    rebind(&mut ws, "Ctrl+K, Ctrl+T", "folders.show_target").expect("sequence");
    let before = std::fs::read(store.path()).expect("bytes");
    for chord in [
        "A",
        "Shift+A",
        "Ctrl+A",
        "Ctrl+V",
        "Shift+Delete",
        "Alt+1",
        "Ctrl+1",
        "Enter",
        "Tab",
        "F2",
        "Shift+F10",
        "Ctrl+K",
        "Ctrl+K, Ctrl+T, Ctrl+M",
    ] {
        let action = if chord.starts_with("Ctrl+K") {
            "folders.copy_here"
        } else {
            "folders.show_target"
        };
        let err = rebind(&mut ws, chord, action).expect_err("input or prefix reserved");
        assert_eq!(
            err.kind,
            quickthorn_api::ApiErrorKind::InvalidChord,
            "{chord}"
        );
        assert_eq!(std::fs::read(store.path()).expect("bytes"), before);
    }
    handle_command(
        &mut ws,
        &build_registry().expect("registry"),
        Command::UnbindKey {
            chord: "Ctrl+K, Ctrl+T".into(),
        },
    )
    .expect("remove override");
    assert_eq!(metadata(&mut ws)["show_target"], "F9");
    handle_command(
        &mut ws,
        &build_registry().expect("registry"),
        Command::UnbindKey { chord: "F9".into() },
    )
    .expect("mask default");
    assert!(metadata(&mut ws)["show_target"].is_null());
    let (mut restarted, _) = workspace();
    restarted.set_user_keymap_store(store);
    restarted.set_keymap_variant(quickthorn_core::KeymapVariant::Terminal);
    let meta = metadata(&mut restarted);
    assert!(meta["show_target"].is_null());
    assert_eq!(meta["new_tab"], "Ctrl+N");
    assert_eq!(meta["other"], "Ctrl+O");
    assert_eq!(meta["quick_key_modifier"], "Ctrl");
}

#[test]
fn actual_command_query_discovers_dynamic_input_and_publishes_strict_execution_and_binding_schemas()
{
    let mut old = json!(quickthorn_api::FolderPickerBindings::default());
    old.as_object_mut().expect("object").remove("show_target");
    let old: quickthorn_api::FolderPickerBindings =
        serde_json::from_value(old).expect("old metadata compatible");
    assert!(
        json!(old)["show_target"].is_null(),
        "absent scoped action stays unbound"
    );
    for term in ["dynamic", "template", "date folder", "environment variable"] {
        let commands = query(None, json!({"Commands":{"query":term}}));
        for id in ["hotlist.add", "hotlist.edit", "hotlist.go"] {
            assert!(
                commands["Commands"]
                    .as_array()
                    .expect("commands")
                    .iter()
                    .any(|c| c["id"] == id),
                "{id} via {term}"
            );
        }
    }
    let registry = build_registry().expect("registry");
    let all = query(None, json!({"Commands":{"query":null}}));
    let command = |id: &str| {
        all["Commands"]
            .as_array()
            .expect("commands")
            .iter()
            .find(|c| c["id"] == id)
            .expect("command")
    };
    for id in ["hotlist.add", "hotlist.edit"] {
        let schema = command(id)["args_schema"].to_string();
        for word in [
            "native_variables",
            "convert",
            "literal",
            "remote_template",
            "template",
        ] {
            assert!(schema.contains(word), "{id}: {word}");
        }
    }
    assert!(command("hotlist.go")["args_schema"]
        .to_string()
        .contains("expected"));
    assert!(command("hotlist.create_missing_folder")["bindings"]
        .as_array()
        .expect("bindings")
        .is_empty());
    assert!(command("hotlist.create_missing_folder")["binding_args_schema"].is_null());
    for args in [
        Value::Null,
        json!({}),
        json!({"id":"reports","confirmed":true}),
        json!({"id":"reports","expected":{"kind":"local","segments":[]},"capture":{},"intent":"x","confirmed":true}),
    ] {
        assert!(registry
            .validate_binding_args("hotlist.create_missing_folder", &args)
            .is_err());
    }
    registry
        .validate_binding_args("hotlist.go", &json!({"id":"reports"}))
        .expect("ID binding");
    for args in [
        json!({"id":"reports","expected":{}}),
        json!({"id":"reports","confirmed":true}),
        json!({"id":"reports","mode":"new_tab"}),
    ] {
        assert!(registry.validate_binding_args("hotlist.go", &args).is_err());
    }
}
