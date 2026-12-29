#![allow(clippy::panic, clippy::unwrap_used)]

use quickthorn_api::{ChordResolution, Command, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, UserKeymapStore,
    Workspace,
};
use serde_json::{json, Value};

fn resolve(workspace: Option<&mut Workspace>, keymap: &Keymap, chord: &str) -> (String, Value) {
    let registry = build_registry().unwrap();
    let result = handle_query(
        workspace,
        &registry,
        keymap,
        Query::ResolveChord {
            sequence: vec![chord.into()],
        },
    )
    .unwrap();
    match result {
        QueryResult::ChordResolution(ChordResolution::Command { id, args }) => (id, args),
        other => panic!("expected a command for {chord}, got {other:?}"),
    }
}

fn workspace() -> Workspace {
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, VPath};
    use std::sync::Arc;

    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().build()));
    Workspace::new(mounts, VPath::root(), VPath::root()).unwrap()
}

fn execute(id: String, args: Value) -> Command {
    Command::Execute {
        id,
        args,
        binding_chord: None,
    }
}

#[test]
fn folder_tree_keys_use_tree_scope_then_pane_scope() {
    let keymap = default_keymap().unwrap();
    for (chord, command) in [
        ("Ctrl+F8", "tree.pane_toggle"),
        ("Ctrl+Shift+F8", "tree.panel_cycle"),
        ("Alt+F10", "tree.focus"),
    ] {
        assert_eq!(resolve(None, &keymap, chord).0, command);
    }
    let mut ws = workspace();
    let registry = build_registry().unwrap();
    let (id, args) = resolve(Some(&mut ws), &keymap, "Alt+F10");
    handle_command(&mut ws, &registry, execute(id, args)).unwrap();
    assert_eq!(
        resolve(Some(&mut ws), &keymap, "Enter"),
        ("tree.open".into(), json!({"target": "default"}))
    );
    assert_eq!(
        resolve(Some(&mut ws), &keymap, "Ctrl+Shift+F8").0,
        "tree.panel_cycle"
    );
    let (id, args) = resolve(Some(&mut ws), &keymap, "F5");
    let error = handle_command(&mut ws, &registry, execute(id, args)).unwrap_err();
    assert_eq!(error.action.as_deref(), Some("Open the folder in a pane"));
}

#[test]
fn folder_tree_keys_can_be_overridden_by_scope() {
    let keymap = default_keymap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keymap.toml");
    let store = UserKeymapStore::at(path.clone());
    std::fs::write(
        &path,
        r#"
[[binding]]
scope = "tree"
chord = "Enter"
command = "tree.reload"
"#,
    )
    .unwrap();
    let commands = quickthorn_core::phase2a_commands();
    store.save(&store.load(&commands).unwrap()).unwrap();
    let overlay = store.load(&commands).unwrap();
    let keymap = Keymap::layered(&keymap, overlay.layer());
    let mut ws = workspace();
    assert_eq!(resolve(Some(&mut ws), &keymap, "Enter").0, "file.activate");
    handle_command(
        &mut ws,
        &build_registry().unwrap(),
        execute("tree.focus".into(), Value::Null),
    )
    .unwrap();
    assert_eq!(resolve(Some(&mut ws), &keymap, "Enter").0, "tree.reload");
}

#[test]
fn folder_tree_keys_default_scope_snapshot() {
    let keymap = default_keymap().unwrap();
    let mut ws = workspace();
    handle_command(
        &mut ws,
        &build_registry().unwrap(),
        execute("tree.focus".into(), Value::Null),
    )
    .unwrap();
    let lines = [
        "Up",
        "Down",
        "Home",
        "End",
        "PgUp",
        "PgDn",
        "Right",
        "Left",
        "Enter",
        "Shift+Enter",
        "Ctrl+R",
        "Escape",
        "Tab",
    ]
    .map(|chord| {
        let (id, args) = resolve(Some(&mut ws), &keymap, chord);
        format!("{chord} -> {id} {args}")
    });
    insta::assert_snapshot!(lines.join("\n"));
}
