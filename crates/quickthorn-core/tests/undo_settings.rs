//! `[ops]` undo stack settings: defaults, persistence, validation and the
//! limits a host passes to its engine.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use quickthorn_api::{ApiErrorKind, Command, Query};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, SettingsStore, Workspace,
};
use quickthorn_ops::UndoLimits;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};

const LEGACY: &str = "version = 1\n";
const MIB: u64 = 1024 * 1024;

fn workspace(store: &SettingsStore) -> Workspace {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::parse("/").unwrap(), vfs);
    let panes = VPath::parse("/panes").unwrap();
    let mut ws = Workspace::new(mounts, panes.clone(), panes).unwrap();
    ws.set_settings_store(store.clone());
    ws
}

fn ops_snapshot(ws: &mut Workspace) -> Value {
    let snapshot = handle_query(
        Some(ws),
        &build_registry().unwrap(),
        &default_keymap().unwrap(),
        Query::Settings,
    )
    .unwrap();
    serde_json::to_value(snapshot).unwrap()["Settings"]["ops"].clone()
}

fn update(
    ws: &mut Workspace,
    ops: Value,
) -> Result<Option<quickthorn_api::QueryResult>, quickthorn_api::ApiError> {
    let command: Command = serde_json::from_value(json!({"UpdateSettings": {"ops": ops}})).unwrap();
    handle_command(ws, &build_registry().unwrap(), command)
}

#[test]
fn omitted_ops_settings_load_the_engine_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    std::fs::write(store.path(), LEGACY).unwrap();
    let engine_default = UndoLimits::default();

    let mut ws = workspace(&store);

    assert_eq!(
        ops_snapshot(&mut ws),
        json!({
            "undo_max_steps": engine_default.max_steps().get(),
            "undo_backup_max_mb": engine_default.max_backup_bytes() / MIB,
        })
    );
    assert_eq!(store.load_undo_limits().unwrap(), engine_default);
    assert_eq!(std::fs::read_to_string(store.path()).unwrap(), LEGACY);
}

#[test]
fn ops_updates_persist_across_reload_and_become_engine_limits() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    let mut ws = workspace(&store);
    let (steps, megabytes) = (7_u32, 64_u32);

    update(
        &mut ws,
        json!({"undo_max_steps": steps, "undo_backup_max_mb": megabytes}),
    )
    .unwrap();

    let reopened = SettingsStore::at(store.path());
    let saved: toml::Value =
        toml::from_str(&std::fs::read_to_string(reopened.path()).unwrap()).unwrap();
    assert_eq!(
        saved["ops"]["undo_max_steps"].as_integer(),
        Some(i64::from(steps))
    );
    assert_eq!(
        saved["ops"]["undo_backup_max_mb"].as_integer(),
        Some(i64::from(megabytes))
    );
    let limits = reopened.load_undo_limits().unwrap();
    assert_eq!(limits.max_steps().get(), steps as usize);
    assert_eq!(limits.max_backup_bytes(), u64::from(megabytes) * MIB);
    assert_eq!(
        ops_snapshot(&mut workspace(&reopened)),
        json!({"undo_max_steps": steps, "undo_backup_max_mb": megabytes})
    );
}

#[test]
fn out_of_range_ops_updates_are_refused_with_the_accepted_range() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    std::fs::write(store.path(), LEGACY).unwrap();
    let mut ws = workspace(&store);

    for (change, key, range) in [
        (
            json!({"undo_max_steps": 0}),
            "ops.undo_max_steps",
            "1..=1000",
        ),
        (
            json!({"undo_max_steps": 1001}),
            "ops.undo_max_steps",
            "1..=1000",
        ),
        (
            json!({"undo_backup_max_mb": 0}),
            "ops.undo_backup_max_mb",
            "1..=1048576",
        ),
    ] {
        let error = update(&mut ws, change).unwrap_err();
        assert_eq!(error.kind, ApiErrorKind::SettingsInvalidChoice, "{error:?}");
        assert!(error.reason.contains(key), "{error:?}");
        assert!(error.reason.contains(range), "{error:?}");
        assert!(error.action.is_some(), "{error:?}");
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), LEGACY);
    }
}

#[test]
fn out_of_range_ops_settings_files_fail_loudly() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    for (entry, expected) in [
        ("undo_max_steps = 0", "1..=1000"),
        ("undo_max_steps = 5000", "1..=1000"),
        ("undo_backup_max_mb = 0", "1..=1048576"),
        ("undo_backup_max_mb = -3", "1..=1048576"),
        ("undo_max_steps = \"many\"", "undo_max_steps"),
    ] {
        let source = format!("{LEGACY}[ops]\n{entry}\n");
        std::fs::write(store.path(), &source).unwrap();
        let error = store.load().unwrap_err().to_string();
        assert!(error.contains(expected), "{entry}: {error}");
        assert!(store.load_undo_limits().is_err());
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), source);
    }
}

#[test]
fn settings_preview_shows_ops_changes_without_saving() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    std::fs::write(store.path(), LEGACY).unwrap();
    let command: Command =
        serde_json::from_value(json!({"UpdateSettings": {"ops": {"undo_max_steps": 3}}})).unwrap();

    let (before, after) = store.preview_update(command).unwrap();

    assert_eq!(
        before.ops.undo_max_steps,
        UndoLimits::default().max_steps().get() as u32
    );
    assert_eq!(after.ops.undo_max_steps, 3);
    assert_eq!(std::fs::read_to_string(store.path()).unwrap(), LEGACY);
}
