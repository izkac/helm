//! `ui.background`, `ui.accent` and `ui.system_dark_theme`, through the
//! commands and queries every frontend uses.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;

use quickthorn_api::*;
use quickthorn_core::{default_keymap, handle_command, handle_query, SettingsStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};

fn workspace(settings: &Path) -> Workspace {
    let root = VPath::parse("/").unwrap();
    let mut mounts = MountTable::new();
    mounts.mount(root.clone(), Arc::new(FakeVfs::builder().dir("/").build()));
    let mut ws = Workspace::new(mounts, root.clone(), root).unwrap();
    ws.set_settings_store(SettingsStore::at(settings.to_path_buf()));
    ws
}

fn update(ws: &mut Workspace, fields: Value) -> Result<Option<QueryResult>, ApiError> {
    let command = serde_json::from_value(json!({ "UpdateSettings": fields })).unwrap();
    let registry = quickthorn_core::build_registry().unwrap();
    handle_command(ws, &registry, command)
}

fn snapshot(ws: &mut Workspace) -> SettingsSnapshot {
    let registry = quickthorn_core::build_registry().unwrap();
    let keymap = default_keymap().unwrap();
    match handle_query(Some(ws), &registry, &keymap, Query::Settings).unwrap() {
        QueryResult::Settings(settings) => settings,
        other => panic!("expected settings, got {other:?}"),
    }
}

/// An older file: no appearance fields, one unrelated choice.
const OLDER: &str = "version = 1\n[ui]\ntheme = \"dark\"\nfn_bar_hidden = true\n";

fn older_file() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.toml");
    std::fs::write(&file, OLDER).unwrap();
    (dir, file)
}

#[test]
fn an_older_file_gets_the_defaults_and_is_not_rewritten() {
    let (_dir, file) = older_file();
    let ui = snapshot(&mut workspace(&file)).ui;
    assert_eq!(ui.background, BackgroundChoice::Standard);
    assert_eq!(ui.accent, "brass");
    assert_eq!(ui.system_dark_theme, SystemDarkTheme::Dark);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), OLDER);
}

#[test]
fn choices_survive_a_reopen_and_the_custom_color_is_lowercased() {
    let (_dir, file) = older_file();
    update(
        &mut workspace(&file),
        json!({"background": "modern", "accent": "#2A9D8F", "system_dark_theme": "night-quickthorn"}),
    )
    .unwrap();

    let ui = snapshot(&mut workspace(&file)).ui;
    assert_eq!(ui.background, BackgroundChoice::Modern);
    assert_eq!(ui.accent, "#2a9d8f");
    assert_eq!(ui.system_dark_theme, SystemDarkTheme::NightQuickthorn);
    assert_eq!(ui.theme, quickthorn_api::ThemeChoice::Dark);
    assert!(ui.fn_bar_hidden);

    let saved = std::fs::read_to_string(&file).unwrap();
    for line in [
        "version = 1",
        "background = \"modern\"",
        "accent = \"#2a9d8f\"",
        "system_dark_theme = \"night-quickthorn\"",
    ] {
        assert!(saved.contains(line), "missing {line} in:\n{saved}");
    }
}

#[test]
fn every_preset_name_is_saved_as_written() {
    let (_dir, file) = older_file();
    for preset in ["teal", "green", "violet", "pink", "graphite", "brass"] {
        let mut ws = workspace(&file);
        update(&mut ws, json!({ "accent": preset })).unwrap();
        assert_eq!(snapshot(&mut workspace(&file)).ui.accent, preset);
    }
}

#[test]
fn a_bad_value_names_its_key_and_writes_nothing() {
    let (_dir, file) = older_file();
    let accent_help: &[&str] = &[
        "brass", "teal", "green", "violet", "pink", "graphite", "#2a9d8f",
    ];
    for (key, value, allowed) in [
        ("background", "dim", &["standard", "modern"][..]),
        ("system_dark_theme", "light", &["dark", "night-quickthorn"]),
        ("accent", "turquoise", accent_help),
        ("accent", "#12345", accent_help),
        ("accent", "#12345g", accent_help),
        ("accent", "#+12345", accent_help),
        ("accent", "Teal", accent_help),
        ("accent", "", accent_help),
    ] {
        // A second, valid field in the same update must not be written either.
        let mut fields = json!({ "fn_bar_hidden": false });
        fields[key] = json!(value);
        let error = update(&mut workspace(&file), fields).unwrap_err();
        assert_eq!(error.kind, ApiErrorKind::SettingsInvalidChoice, "{value}");
        assert_eq!(error.target, Some(format!("ui.{key}")), "{value}");
        let help = error.action.expect("a fix hint");
        for name in allowed {
            assert!(help.contains(name), "{key}={value}: {name} not in {help}");
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), OLDER, "{value}");
    }
}

#[test]
fn a_bad_value_in_the_file_is_refused_like_other_ui_choices() {
    for (line, key) in [
        ("background = \"dim\"", "ui.background"),
        ("accent = \"#12345\"", "ui.accent"),
        ("accent = 7", "ui.accent"),
        ("system_dark_theme = \"light\"", "ui.system_dark_theme"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.toml");
        std::fs::write(&file, format!("version = 1\n[ui]\n{line}\n")).unwrap();
        let error = SettingsStore::at(file).load().unwrap_err();
        assert!(error.to_string().contains(key), "{line}: {error}");
    }
}

#[test]
fn a_snapshot_written_before_these_fields_still_decodes() {
    let (_dir, file) = older_file();
    let mut wire = serde_json::to_value(snapshot(&mut workspace(&file))).unwrap();
    let ui = wire["ui"].as_object_mut().unwrap();
    for field in ["background", "accent", "system_dark_theme", "accent_colors"] {
        assert!(ui.remove(field).is_some(), "{field} is not on the wire");
    }
    let older: SettingsSnapshot = serde_json::from_value(wire).unwrap();
    assert_eq!(older.ui.background, BackgroundChoice::Standard);
    assert_eq!(older.ui.accent, "brass");
    assert_eq!(older.ui.system_dark_theme, SystemDarkTheme::Dark);
}

#[test]
fn legacy_soft_opens_as_modern_and_only_migrates_on_write() {
    let (_dir, file) = older_file();
    let legacy = format!("{OLDER}background = \"soft\"\n");
    std::fs::write(&file, &legacy).unwrap();
    let mut ws = workspace(&file);
    assert_eq!(snapshot(&mut ws).ui.background.as_str(), "modern");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), legacy);
    update(&mut ws, json!({"accent":"teal"})).unwrap();
    assert!(std::fs::read_to_string(&file)
        .unwrap()
        .contains("background = \"modern\""));
    assert!(snapshot(&mut workspace(&file)).ui.fn_bar_hidden);
}
