//! Binding argument contracts and the discoverable quick-menu command.
#![allow(clippy::expect_used)]

use quickthorn_api::{Command, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_command_with_keymap, handle_query,
    Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;

fn workspace() -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(FakeVfs::builder().dir("/left").dir("/right").build()),
    );
    Workspace::new(
        mounts,
        VPath::parse("/left").expect("path"),
        VPath::parse("/right").expect("path"),
    )
    .expect("workspace")
}

#[test]
fn commands_publish_only_the_id_binding_schemas() {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let result =
        handle_query(None, &registry, &keymap, Query::Commands { query: None }).expect("commands");
    let QueryResult::Commands(commands) = result else {
        panic!("commands result")
    };
    let values = serde_json::to_value(commands).expect("wire metadata");
    for command in values.as_array().expect("array") {
        let schema = &command["binding_args_schema"];
        if command["id"] == "hotlist.go" || command["id"] == "user_command.run" {
            assert_eq!(schema["required"], json!(["id"]));
            assert_eq!(schema["additionalProperties"], false);
            assert_eq!(
                schema["properties"].as_object().expect("properties").len(),
                1
            );
            assert_eq!(schema["properties"]["id"]["type"], "string");
        } else {
            assert!(schema.is_null(), "unexpected opt-in: {command}");
        }
    }
}

#[test]
fn ordinary_hotlist_go_accepts_null_before_target_classification() {
    let registry = build_registry().expect("registry");
    for args in [
        Value::Null,
        json!({}),
        json!({"id":null,"name":null}),
        json!({"name":"legacy","mode":"other"}),
    ] {
        registry
            .validate_args("hotlist.go", &args)
            .expect("ordinary args");
        let parsed: quickthorn_api::HotlistGoCommandArgs =
            serde_json::from_value(args.clone()).expect("shared parser");
        assert_eq!(
            parsed.has_target(),
            args.get("name").is_some_and(Value::is_string)
        );
    }
    let ws = workspace();
    let context = ws.capture_folder_context(None);
    for mode in ["current", "new_tab", "other", "other_new_tab", "switch_tab"] {
        let args = json!({"context":context,"mode":mode});
        registry
            .validate_args("hotlist.go", &args)
            .expect("valid omitted-target invocation");
        let parsed: quickthorn_api::HotlistGoCommandArgs =
            serde_json::from_value(args).expect("typed arguments");
        assert!(!parsed.has_target());
        assert_eq!(parsed.into_fields().context, Some(context.clone()));
    }
    for args in [
        json!({"id":3}),
        json!({"name":false}),
        json!([]),
        json!("bad"),
        json!({"mode":"bad"}),
        json!({"context":{}}),
        json!({"path":"/left"}),
    ] {
        assert!(
            registry.validate_args("hotlist.go", &args).is_err(),
            "must reject {args}"
        );
    }
}

#[test]
fn quick_menu_command_is_discoverable_and_returns_core_rows() {
    let registry = build_registry().expect("registry");
    assert!(registry
        .fuzzy_match("bookmarks menu")
        .iter()
        .any(|meta| meta.id.as_str() == "hotlist.quick_menu"));
    let mut ws = workspace();
    let directory = tempfile::tempdir().expect("store directory");
    let store = quickthorn_core::HotlistStore::at(directory.path().join("favorites.toml"));
    let snapshot = store
        .upsert("Right folder", VPath::parse("/right").expect("path"))
        .expect("seed favorite");
    let id = &snapshot.entries()[0].id;
    ws.attach_hotlist_store(store.clone())
        .expect("attach store");
    let keymap = quickthorn_core::load_keymap(
        &format!(
            "[[binding]]\nchord = 'Ctrl+Alt+R'\ncommand = 'hotlist.go'\nargs = {{ id = '{id}' }}\n"
        ),
        &quickthorn_core::phase2a_commands(),
    )
    .expect("custom effective map");
    // Corrupt disk after publication: observations must use the retained cache.
    std::fs::write(store.path(), "invalid = [").expect("replace store");
    let legacy = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "hotlist.quick_menu".into(),
            args: Value::Null,
        },
    );
    let legacy = legacy.expect_err("legacy gateway has no effective keymap");
    assert_eq!(legacy.kind, quickthorn_api::ApiErrorKind::CommandNotWired);
    assert_eq!(legacy.target.as_deref(), Some("hotlist.quick_menu"));
    assert!(legacy
        .action
        .as_deref()
        .is_some_and(|action| action.contains("handle_command_with_keymap")));
    let result = handle_command_with_keymap(
        &mut ws,
        &registry,
        &keymap,
        Command::Execute {
            binding_chord: None,
            id: "hotlist.quick_menu".into(),
            args: Value::Null,
        },
    )
    .expect("quick command");
    let Some(QueryResult::FolderQuickMenu(menu)) = result else {
        panic!("real menu response")
    };
    let value = serde_json::to_value(menu).expect("menu wire");
    assert_eq!(value["favorites_shown"], 1);
    assert_eq!(value["sections"][0]["rows"][0]["id"], *id);
    assert_eq!(value["sections"][0]["rows"][0]["name"], "Right folder");
    assert_eq!(
        value["sections"][0]["rows"][0]["bindings"],
        json!(["Ctrl+Alt+R"])
    );
    assert!(handle_command_with_keymap(
        &mut ws,
        &registry,
        &keymap,
        Command::Execute {
            binding_chord: None,
            id: "hotlist.quick_menu".into(),
            args: json!({})
        }
    )
    .is_err());
}

#[test]
fn binding_validator_refuses_unsafe_captures_and_preserves_null_rules() {
    let registry = build_registry().expect("registry");
    for id in ["opaque_1", "favorite-2"] {
        registry
            .validate_binding_args("hotlist.go", &json!({"id":id}))
            .expect("stable ID");
    }
    for (args, field) in [
        (json!({}), "id"),
        (json!([]), "id"),
        (json!(["stable"]), "id"),
        (json!({"id":null}), "id"),
        (json!({"id":3}), "id"),
        (json!({"id":""}), "id"),
        (json!({"id":"bad/id"}), "id"),
        (json!({"name":"legacy"}), "name"),
        (json!({"id":"stable","path":"/left"}), "path"),
        (json!({"id":"stable","mode":"other"}), "mode"),
        (json!({"id":"stable","pane":"left"}), "pane"),
        (json!({"id":"stable","tab":3}), "tab"),
        (json!({"id":"stable","context":null}), "context"),
    ] {
        let error = registry
            .validate_binding_args("hotlist.go", &args)
            .expect_err("unsafe capture");
        assert!(
            matches!(&error, quickthorn_core::CoreError::InvalidArguments { id, message } if id == "hotlist.go" && message.contains(field)),
            "{args}: {error}"
        );
    }
    for meta in registry.enumerate() {
        assert_eq!(
            registry
                .validate_binding_args(meta.id.as_str(), &Value::Null)
                .is_ok(),
            registry
                .validate_args(meta.id.as_str(), &Value::Null)
                .is_ok(),
            "{}",
            meta.id
        );
        if !["hotlist.go", "user_command.run"].contains(&meta.id.as_str()) {
            assert!(
                registry
                    .validate_binding_args(meta.id.as_str(), &json!({"id":"stable"}))
                    .is_err(),
                "{}",
                meta.id
            );
        }
    }
}
