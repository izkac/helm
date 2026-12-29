#![allow(clippy::unwrap_used)]

use quickthorn_api::{ApiErrorKind, Command, PaneSide};
use quickthorn_core::folder_tree::TreeViewId;
use quickthorn_core::{build_registry, handle_command, FolderTreeLayout, SettingsStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;

fn workspace(store: SettingsStore) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().build()));
    Workspace::new_with_settings(mounts, VPath::root(), VPath::root(), Some(store)).unwrap()
}

fn cycle() -> Command {
    Command::Execute {
        id: "tree.panel_cycle".into(),
        args: Value::Null,
        binding_chord: None,
    }
}

#[test]
fn folder_tree_settings_cycle_persists_and_startup_restores_views() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    let mut ws = workspace(store.clone());
    let registry = build_registry().unwrap();
    assert!(ws.folder_tree_mut().is_none());
    assert_eq!(ws.folder_tree_layout(), FolderTreeLayout::Off);
    for (mode, choice) in [
        (FolderTreeLayout::Shared, "shared"),
        (FolderTreeLayout::PerPane, "per_pane"),
    ] {
        handle_command(&mut ws, &registry, cycle()).unwrap();
        assert_eq!(ws.folder_tree_layout(), mode);
        let saved = serde_json::to_value(store.load().unwrap().snapshot()).unwrap();
        assert_eq!(saved["ui"]["folder_tree"], choice);
    }
    let mut reopened = workspace(store.clone());
    let tree = reopened.folder_tree_mut().unwrap();
    for side in [PaneSide::Left, PaneSide::Right] {
        assert!(tree.view(TreeViewId::Side(side)).is_some());
    }
    let shared =
        serde_json::from_value(json!({"SetFolderTreeLayout": {"layout": "shared"}})).unwrap();
    handle_command(&mut reopened, &registry, shared).unwrap();
    let tree = reopened.folder_tree_mut().unwrap();
    assert!(tree.view(TreeViewId::Shared).is_some());
    assert!(tree.view(TreeViewId::Side(PaneSide::Left)).is_none());
    let off = serde_json::from_value(json!({"SetFolderTreeLayout": {"layout": "off"}})).unwrap();
    handle_command(&mut reopened, &registry, off).unwrap();
    assert!(reopened.folder_tree_mut().is_none());
}

#[test]
fn folder_tree_settings_reports_allowed_values() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    fs::write(store.path(), "version = 1\n[ui]\nfolder_tree = \"left\"\n").unwrap();
    let error = store.load().unwrap_err().to_string();
    for word in ["ui.folder_tree", "off", "shared", "per_pane"] {
        assert!(error.contains(word), "{error}");
    }
}

#[test]
fn folder_tree_settings_save_failure_keeps_the_live_layout() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    let mut ws = workspace(store.clone());
    fs::create_dir(dir.path().join("settings.toml.tmp")).unwrap();
    let error = handle_command(&mut ws, &build_registry().unwrap(), cycle()).unwrap_err();
    assert_eq!(error.kind, ApiErrorKind::SettingsIo);
    assert_eq!(ws.folder_tree_layout(), FolderTreeLayout::Off);
    assert!(ws.folder_tree_mut().is_none());
}
