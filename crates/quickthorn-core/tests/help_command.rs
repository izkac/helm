#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{Category, Command, Query, QueryResult};
use quickthorn_core::{
    build_registry, compose_keymap, default_keymap, handle_command, handle_query, load_keymap,
    phase2a_commands, Resolution, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};

fn workspace() -> Workspace {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/left")
        .dir("/right")
        .file("/left/kept.txt", 7)
        .build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(vfs));
    Workspace::new(
        mounts,
        VPath::parse("/left").expect("left path"),
        VPath::parse("/right").expect("right path"),
    )
    .expect("workspace")
}

#[test]
fn help_is_registered_enumerated_and_executes_without_changing_workspace() {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let mut ws = workspace();

    let meta = registry
        .enumerate()
        .into_iter()
        .find(|meta| meta.id.as_str() == "ui.help_open")
        .expect("ui.help_open catalog metadata");
    assert_eq!(meta.title, "Keyboard Help");
    assert_eq!(meta.category, quickthorn_core::Category::Ui);
    assert_eq!(meta.default_binding, Some("F1"));
    let schema = serde_json::to_value(&meta.args_schema).expect("NoArgs schema");
    assert_eq!(schema["type"], "null");

    let commands = match handle_query(None, &registry, &keymap, Query::Commands { query: None })
        .expect("commands query")
    {
        QueryResult::Commands(commands) => commands,
        other => panic!("expected Commands, got {other:?}"),
    };
    let help = commands
        .iter()
        .find(|command| command.id == "ui.help_open")
        .expect("ui.help_open query result");
    assert_eq!(help.title, "Keyboard Help");
    assert_eq!(help.category, Category::Ui);

    let before = match handle_query(Some(&mut ws), &registry, &keymap, Query::Workspace)
        .expect("workspace before")
    {
        QueryResult::Workspace(snapshot) => snapshot,
        other => panic!("expected Workspace, got {other:?}"),
    };
    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "ui.help_open".into(),
            args: serde_json::Value::Null,
        },
    )
    .expect("ui.help_open execute");
    let after = match handle_query(Some(&mut ws), &registry, &keymap, Query::Workspace)
        .expect("workspace after")
    {
        QueryResult::Workspace(snapshot) => snapshot,
        other => panic!("expected Workspace, got {other:?}"),
    };
    assert_eq!(after, before);
}

fn resolve(keymap: &quickthorn_core::Keymap, chord: &str) -> Resolution {
    keymap
        .resolver()
        .feed(chord.parse().expect("test chord must parse"))
}

#[test]
fn help_binding_follows_the_composed_keymap() {
    let default = default_keymap().expect("default keymap");
    assert_eq!(
        resolve(&default, "F1"),
        Resolution::Command {
            id: "ui.help_open".into(),
            args: serde_json::Value::Null,
        }
    );

    let rebound = load_keymap(
        r#"
            [[binding]]
            chord = "F1"
            command = "palette.open"

            [[binding]]
            chord = "F2"
            command = "ui.help_open"
        "#,
        &phase2a_commands(),
    )
    .expect("rebind layer");
    let composed = compose_keymap(&default, None, None, &rebound);
    assert_eq!(
        resolve(&composed, "F1"),
        Resolution::Command {
            id: "palette.open".into(),
            args: serde_json::Value::Null,
        }
    );
    assert_eq!(
        resolve(&composed, "F2"),
        Resolution::Command {
            id: "ui.help_open".into(),
            args: serde_json::Value::Null,
        }
    );

    let registry = build_registry().expect("registry");
    let commands = match handle_query(None, &registry, &composed, Query::Commands { query: None })
        .expect("commands query")
    {
        QueryResult::Commands(commands) => commands,
        other => panic!("expected Commands, got {other:?}"),
    };
    let help = commands
        .iter()
        .find(|command| command.id == "ui.help_open")
        .expect("ui.help_open query result");
    assert_eq!(help.bindings, ["F2"]);
    let hint = registry
        .enumerate()
        .into_iter()
        .find(|meta| meta.id.as_str() == "ui.help_open")
        .expect("ui.help_open metadata")
        .default_binding;
    assert_eq!(hint, Some("F1"));

    let unbound = load_keymap(
        r#"
            [[unbind]]
            chord = "F1"
        "#,
        &phase2a_commands(),
    )
    .expect("unbind layer");
    let composed = compose_keymap(&default, None, None, &unbound);
    assert_eq!(resolve(&composed, "F1"), Resolution::Unbound);
}
