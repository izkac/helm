//! Picker shortcuts compose separately from the workspace map.
#![allow(clippy::expect_used)]

use quickthorn_api::{Command, FolderSearchArgs};
use quickthorn_core::{build_registry, handle_command, UserKeymapStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;

fn workspace() -> Workspace {
    let vfs = Arc::new(FakeVfs::builder().dir("/left").dir("/right").build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    Workspace::new(
        mounts,
        VPath::parse("/left").expect("left"),
        VPath::parse("/right").expect("right"),
    )
    .expect("workspace")
}

fn bindings(workspace: &Workspace) -> Value {
    serde_json::to_value(
        workspace
            .folder_search(FolderSearchArgs::default())
            .expect("search")
            .bindings,
    )
    .expect("bindings")
}

#[test]
fn picker_defaults_and_actual_rebind_are_live_without_global_leaks_or_query_io() {
    let dir = tempfile::tempdir().expect("directory");
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    let registry = build_registry().expect("registry");
    let mut ws = workspace();
    ws.set_user_keymap_store(store.clone());
    assert_eq!(bindings(&ws)["copy_here"], json!("F5"));
    assert_eq!(bindings(&ws)["move_here"], json!("F6"));

    let result = handle_command(
        &mut ws,
        &registry,
        Command::RebindKey {
            args: None,
            chord: "Ctrl+Shift+C".into(),
            command: "folders.copy_here".into(),
        },
    )
    .expect("scoped action rebind");
    assert_eq!(
        serde_json::to_value(result).expect("result"),
        json!({"KeymapRebound":{"displaced":[],"displaced_bindings":[]}})
    );
    assert_eq!(bindings(&ws)["copy_here"], json!("Ctrl+Shift+C"));

    let composed = quickthorn_core::default_keymap_from_attached_stores_with_variant(
        quickthorn_core::KeymapSources {
            settings: None,
            user: Some(&store),
        },
        quickthorn_core::KeymapVariant::Base,
    )
    .expect("composition")
    .keymap;
    let defaults = quickthorn_core::default_keymap().expect("default");
    for chord in ["F5", "F6", "Ctrl+Shift+C"] {
        assert_eq!(
            composed.resolver().feed(chord.parse().expect("chord")),
            defaults.resolver().feed(chord.parse().expect("chord")),
            "global {chord}"
        );
    }
    let mut restarted = workspace();
    restarted.set_user_keymap_store(UserKeymapStore::at(store.path()));
    assert_eq!(bindings(&restarted)["copy_here"], json!("Ctrl+Shift+C"));
    std::fs::write(store.path(), "not valid [").expect("replace document");
    assert_eq!(
        bindings(&restarted)["copy_here"],
        json!("Ctrl+Shift+C"),
        "search reads hydrated layers only"
    );
    assert_eq!(
        bindings(&workspace())["copy_here"],
        json!("F5"),
        "unattached workspace uses no ambient files"
    );
}

#[test]
fn picker_and_global_overrides_share_a_chord_and_unbind_keeps_chord_semantics() {
    let dir = tempfile::tempdir().expect("directory");
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    let registry = build_registry().expect("registry");
    let mut ws = workspace();
    ws.set_user_keymap_store(store.clone());
    for command in ["nav.parent", "folders.copy_here"] {
        handle_command(
            &mut ws,
            &registry,
            Command::RebindKey {
                args: None,
                chord: "Ctrl+Shift+C".into(),
                command: command.into(),
            },
        )
        .expect("both scopes can bind the same chord");
    }
    let document = std::fs::read_to_string(store.path()).expect("saved");
    assert!(document.contains("nav.parent") && document.contains("folders.copy_here"));
    let map = quickthorn_core::default_keymap_from_attached_stores_with_variant(
        quickthorn_core::KeymapSources {
            settings: None,
            user: Some(&store),
        },
        quickthorn_core::KeymapVariant::Base,
    )
    .expect("global composition")
    .keymap;
    assert!(
        matches!(map.resolver().feed("Ctrl+Shift+C".parse().expect("chord")),
        quickthorn_core::Resolution::Command { id, .. } if id == "nav.parent")
    );
    handle_command(
        &mut ws,
        &registry,
        Command::UnbindKey {
            chord: "Ctrl+Shift+C".into(),
        },
    )
    .expect("unbind chord");
    assert_eq!(
        bindings(&ws)["copy_here"],
        json!("F5"),
        "removing the override restores its unmasked default"
    );
    handle_command(
        &mut ws,
        &registry,
        Command::UnbindKey { chord: "F5".into() },
    )
    .expect("mask both scopes");
    assert_eq!(bindings(&ws)["copy_here"], Value::Null);
    let mut restarted = workspace();
    restarted.set_user_keymap_store(store);
    assert_eq!(bindings(&restarted)["copy_here"], Value::Null);
}

#[test]
fn picker_conflict_audit_refuses_reserved_input_and_prefixes_before_store_write() {
    let dir = tempfile::tempdir().expect("directory");
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    let registry = build_registry().expect("registry");
    let mut ws = workspace();
    ws.set_user_keymap_store(store.clone());
    handle_command(
        &mut ws,
        &registry,
        Command::RebindKey {
            args: None,
            chord: "Ctrl+K, Ctrl+C".into(),
            command: "folders.copy_here".into(),
        },
    )
    .expect("safe sequence");
    let before = std::fs::read(store.path()).expect("saved bytes");
    for chord in [
        "A",
        "Shift+A",
        "Enter",
        "Ctrl+Enter",
        "Alt+Enter",
        "Tab",
        "Backspace",
        "Down",
        "Ctrl+D",
        "Alt+1",
        "Ctrl+K",
        "Ctrl+K, Ctrl+C, Ctrl+M",
        "Down, Ctrl+C",
    ] {
        let error = handle_command(
            &mut ws,
            &registry,
            Command::RebindKey {
                args: None,
                chord: chord.into(),
                command: "folders.move_here".into(),
            },
        )
        .expect_err("picker input/prefix collision must be refused");
        assert_eq!(
            error.kind,
            quickthorn_api::ApiErrorKind::InvalidChord,
            "{chord}: {error:?}"
        );
        assert_eq!(
            std::fs::read(store.path()).expect("unchanged bytes"),
            before,
            "{chord}"
        );
    }
    let mut restarted = workspace();
    restarted.set_user_keymap_store(store);
    assert_eq!(bindings(&restarted)["copy_here"], json!("Ctrl+K, Ctrl+C"));
}

#[test]
fn picker_binding_over_a_global_mask_survives_restart_and_next_unbind_removes_it() {
    let dir = tempfile::tempdir().expect("directory");
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    let registry = build_registry().expect("registry");
    let mut ws = workspace();
    ws.set_user_keymap_store(store.clone());
    handle_command(
        &mut ws,
        &registry,
        Command::UnbindKey { chord: "F5".into() },
    )
    .expect("mask");
    handle_command(
        &mut ws,
        &registry,
        Command::RebindKey {
            args: None,
            chord: "F5".into(),
            command: "folders.copy_here".into(),
        },
    )
    .expect("explicit picker binding");
    let mut restarted = workspace();
    restarted.set_user_keymap_store(store.clone());
    assert_eq!(bindings(&restarted)["copy_here"], json!("F5"));
    let map = quickthorn_core::default_keymap_from_attached_stores_with_variant(
        quickthorn_core::KeymapSources {
            settings: None,
            user: Some(&store),
        },
        quickthorn_core::KeymapVariant::Base,
    )
    .expect("composition")
    .keymap;
    assert_eq!(
        map.resolver().feed("F5".parse().expect("chord")),
        quickthorn_core::Resolution::Unbound
    );
    handle_command(
        &mut restarted,
        &registry,
        Command::UnbindKey { chord: "F5".into() },
    )
    .expect("unbind explicit picker row");
    assert_eq!(bindings(&restarted)["copy_here"], Value::Null);
}

#[test]
fn dedicated_picker_metadata_is_cache_only_and_terminal_navigation_is_shared() {
    let registry = build_registry().expect("registry");
    let map = quickthorn_core::default_keymap().expect("map");
    let mut ws = workspace();
    ws.set_keymap_variant(quickthorn_core::KeymapVariant::Terminal);
    let query =
        serde_json::from_value(json!("FolderPickerBindings")).expect("dedicated metadata query");
    let result = quickthorn_core::handle_query(Some(&mut ws), &registry, &map, query)
        .expect("no favorite store needed");
    let metadata = &serde_json::to_value(result).expect("metadata")["FolderPickerBindings"];
    assert_eq!(metadata["copy_here"], json!("F5"));
    assert_eq!(metadata["new_tab"], json!("Ctrl+N"));
    assert_eq!(metadata["other"], json!("Ctrl+O"));
    assert_eq!(metadata["quick_key_modifier"], json!("Ctrl"));
}

#[test]
fn every_keymap_write_audits_scoped_defaults_that_its_chord_change_would_restore() {
    let registry = build_registry().expect("registry");
    let cases = [
        ("[[unbind]]\nchord='F5'\n[[binding]]\nchord='F5, Ctrl+M'\ncommand='folders.move_here'\n",
            Command::RebindKey { args: None, chord: "F5".into(), command: "nav.parent".into() }),
        ("[[unbind]]\nchord='F5'\n[[binding]]\nchord='F5, Ctrl+M'\ncommand='folders.move_here'\n",
            Command::ResetKeymap { chord: Some("F5".into()) }),
        ("[[binding]]\nchord='Ctrl+K'\ncommand='folders.copy_here'\n[[binding]]\nchord='F5, Ctrl+M'\ncommand='folders.move_here'\n",
            Command::UnbindKey { chord: "Ctrl+K".into() }),
    ];
    for (document, command) in cases {
        let dir = tempfile::tempdir().expect("directory");
        let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
        std::fs::write(store.path(), document).expect("valid scoped prefix document");
        let mut ws = workspace();
        ws.set_user_keymap_store(store.clone());
        let error = handle_command(&mut ws, &registry, command)
            .expect_err("restored default would shadow the sequence");
        assert_eq!(error.kind, quickthorn_api::ApiErrorKind::InvalidChord);
        assert_eq!(
            std::fs::read_to_string(store.path()).expect("saved bytes"),
            document
        );
    }
}

#[test]
fn picker_displacement_stays_scoped_and_global_registry_never_exposes_picker_actions() {
    let directory = tempfile::tempdir().expect("directory");
    let store = UserKeymapStore::at(directory.path().join("keymap.toml"));
    let registry = build_registry().expect("registry");
    let mut ws = workspace();
    ws.set_user_keymap_store(store.clone());
    let displaced = handle_command(
        &mut ws,
        &registry,
        Command::RebindKey {
            args: None,
            chord: "F6".into(),
            command: "folders.copy_here".into(),
        },
    )
    .expect("scoped displacement");
    assert_eq!(
        serde_json::to_value(displaced).expect("result"),
        json!({"KeymapRebound":{"displaced":["folders.move_here"],"displaced_bindings":[{"command":"folders.move_here","binding":{"chord":"F6","args":null,"target":null}}]}})
    );
    assert_eq!(bindings(&ws)["move_here"], Value::Null);
    handle_command(
        &mut ws,
        &registry,
        Command::RebindKey {
            args: None,
            chord: "F6".into(),
            command: "nav.parent".into(),
        },
    )
    .expect("global rebind preserves an existing picker row");
    assert_eq!(bindings(&ws)["copy_here"], json!("F6"));
    let mut restarted = workspace();
    restarted.set_user_keymap_store(store);
    assert_eq!(bindings(&restarted)["copy_here"], json!("F6"));
    let map = quickthorn_core::default_keymap().expect("map");
    let result = quickthorn_core::handle_query(
        Some(&mut ws),
        &registry,
        &map,
        quickthorn_api::Query::Commands { query: None },
    )
    .expect("global commands");
    let quickthorn_api::QueryResult::Commands(commands) = result else {
        panic!("commands")
    };
    assert_eq!(commands.len(), registry.enumerate().len());
    assert!(commands
        .iter()
        .all(|command| command.id != "folders.copy_here" && command.id != "folders.move_here"));
    let error = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "folders.copy_here".into(),
            args: Value::Null,
        },
    )
    .expect_err("picker actions have no global Execute handler");
    assert_eq!(error.kind, quickthorn_api::ApiErrorKind::UnknownCommand);
}

#[test]
fn malformed_picker_overrides_skip_the_user_layer_using_the_existing_policy() {
    let directory = tempfile::tempdir().expect("directory");
    let store = UserKeymapStore::at(directory.path().join("keymap.toml"));
    std::fs::write(
        store.path(),
        "[[binding]]\nchord='Enter'\ncommand='folders.copy_here'\n",
    )
    .expect("unsafe user document");
    let composed = quickthorn_core::default_keymap_from_attached_stores_with_variant(
        quickthorn_core::KeymapSources {
            settings: None,
            user: Some(&store),
        },
        quickthorn_core::KeymapVariant::Base,
    )
    .expect("shipped defaults survive a bad user layer");
    assert_eq!(composed.errors.len(), 1);
    let mut ws = workspace();
    ws.set_user_keymap_store(store);
    assert_eq!(bindings(&ws)["copy_here"], json!("F5"));
}

fn assert_native_editing_chords_are_refused(chords: &[&str]) {
    let registry = build_registry().expect("registry");
    let mut failures = Vec::new();
    for chord in chords {
        let directory = tempfile::tempdir().expect("directory");
        let store = UserKeymapStore::at(directory.path().join("keymap.toml"));
        let mut ws = workspace();
        ws.set_user_keymap_store(store.clone());
        handle_command(
            &mut ws,
            &registry,
            Command::RebindKey {
                args: None,
                chord: "Ctrl+Shift+C".into(),
                command: "folders.copy_here".into(),
            },
        )
        .expect("safe initial override");
        let before = std::fs::read(store.path()).expect("saved bytes");
        let result = handle_command(
            &mut ws,
            &registry,
            Command::RebindKey {
                args: None,
                chord: (*chord).into(),
                command: "folders.move_here".into(),
            },
        );
        if !matches!(&result, Err(error) if error.kind == quickthorn_api::ApiErrorKind::InvalidChord)
        {
            failures.push(format!("{chord}: expected InvalidChord, got {result:?}"));
        }
        if std::fs::read(store.path()).expect("store after refusal") != before {
            failures.push(format!("{chord}: changed persisted bytes"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn picker_review_insert_clipboard_aliases_cannot_capture_editing_input_or_sequence_strokes() {
    assert_native_editing_chords_are_refused(&[
        "Insert",
        "Ctrl+Insert",
        "Shift+Insert",
        "ctrl+INSERT",
        "shift+insert",
        "Ctrl+Insert, Ctrl+M",
        "Shift+Insert, Ctrl+M",
        "Ctrl+K, Ctrl+Insert",
        "Ctrl+K, Shift+Insert",
    ]);
}

#[test]
fn picker_review_native_redo_and_plain_paste_cannot_be_first_strokes() {
    assert_native_editing_chords_are_refused(&[
        "Ctrl+Shift+Z",
        "Ctrl+Shift+V",
        "shift+ctrl+z",
        "ctrl+shift+v",
        "Ctrl+Shift+Z, Ctrl+M",
        "Ctrl+Shift+V, Ctrl+M",
    ]);
}

#[test]
fn picker_review_editing_audit_preserves_global_overrides_and_safe_modified_sequences() {
    let directory = tempfile::tempdir().expect("directory");
    let store = UserKeymapStore::at(directory.path().join("keymap.toml"));
    let registry = build_registry().expect("registry");
    let mut ws = workspace();
    ws.set_user_keymap_store(store.clone());
    let native_editing = [
        "Ctrl+Insert",
        "Shift+Insert",
        "Ctrl+Shift+Z",
        "Ctrl+Shift+V",
    ];
    for chord in native_editing {
        handle_command(
            &mut ws,
            &registry,
            Command::RebindKey {
                args: None,
                chord: chord.into(),
                command: "nav.parent".into(),
            },
        )
        .expect("global scope keeps its existing rebind policy");
    }
    for chord in [
        "Ctrl+Shift+C",
        "Ctrl+Shift+M",
        "Ctrl+K, Ctrl+C",
        "Ctrl+K, Ctrl+Shift+V",
        "Ctrl+K, Ctrl+Shift+Z",
    ] {
        handle_command(
            &mut ws,
            &registry,
            Command::RebindKey {
                args: None,
                chord: chord.into(),
                command: "folders.copy_here".into(),
            },
        )
        .expect("safe modifiers and sequence tails remain bindable");
        assert_eq!(bindings(&ws)["copy_here"], json!(chord));
    }
    let global = quickthorn_core::default_keymap_from_attached_stores_with_variant(
        quickthorn_core::KeymapSources {
            settings: None,
            user: Some(&store),
        },
        quickthorn_core::KeymapVariant::Base,
    )
    .expect("global composition")
    .keymap;
    for chord in native_editing {
        assert!(
            matches!(global.resolver().feed(chord.parse().expect("chord")),
            quickthorn_core::Resolution::Command { id, .. } if id == "nav.parent"),
            "global {chord}"
        );
    }
}
