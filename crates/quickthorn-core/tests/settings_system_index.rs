#![allow(clippy::expect_used)]

use quickthorn_core::{SettingsError, SettingsStore, UseSystemIndex, SCHEMA_VERSION};

fn read_saved_index_mode(store: &SettingsStore) -> String {
    let source = std::fs::read_to_string(store.path()).expect("saved settings");
    let document: toml::Value = toml::from_str(&source).expect("TOML settings");
    assert_eq!(
        document.get("version").and_then(toml::Value::as_integer),
        Some(i64::from(SCHEMA_VERSION))
    );
    document
        .get("find")
        .and_then(|find| find.get("use_system_index"))
        .and_then(toml::Value::as_str)
        .expect("saved [find] use_system_index")
        .to_owned()
}

#[test]
fn missing_find_method_defaults_to_auto() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    assert_eq!(
        store.load().unwrap().find.use_system_index,
        UseSystemIndex::Auto
    );
    let legacy = "version = 1\n[find]\nrecord_recent_searches = true\n";
    std::fs::write(store.path(), legacy).unwrap();

    let settings = store.load().unwrap();
    assert!(settings.find.record_recent_searches);
    assert_eq!(settings.find.use_system_index, UseSystemIndex::Auto);
    assert_eq!(std::fs::read_to_string(store.path()).unwrap(), legacy);
    store.save(&settings).unwrap();
    assert_eq!(read_saved_index_mode(&store), "auto");
}

#[test]
fn system_index_values_round_trip_and_the_example_defaults_auto() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    for (raw, mode) in [("off", UseSystemIndex::Off), ("auto", UseSystemIndex::Auto)] {
        let mut settings = store.load().unwrap();
        settings.find.use_system_index = UseSystemIndex::parse(raw).unwrap();
        store.save(&settings).unwrap();
        assert_eq!(read_saved_index_mode(&store), raw);
        assert_eq!(store.load().unwrap().find.use_system_index, mode);
    }

    std::fs::write(store.path(), include_str!("../settings.toml.example")).unwrap();
    store.load().unwrap();
    assert_eq!(read_saved_index_mode(&store), "auto");
}

fn assert_invalid_choice_is_refused(raw: &str) {
    let dir = tempfile::tempdir().expect("settings fixture directory");
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    let input = format!("version = 1\n[find]\nuse_system_index = \"{raw}\"\n");
    std::fs::write(store.path(), &input).expect("settings fixture");
    assert!(matches!(
        store.load(),
        Err(SettingsError::InvalidChoice { key, value, expected })
            if key == "find.use_system_index" && value == raw && expected == "off | auto"
    ));
    assert_eq!(
        std::fs::read_to_string(store.path()).expect("settings after refusal"),
        input
    );
}

#[test]
fn refused_require_leaves_the_settings_file_untouched() {
    assert_invalid_choice_is_refused("require");
}

#[test]
fn refused_unknown_mode_leaves_the_settings_file_untouched() {
    assert_invalid_choice_is_refused("garbage");
}

#[test]
fn non_string_mode_names_the_full_settings_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    let input = "version = 1\n[find]\nuse_system_index = true\n";
    std::fs::write(store.path(), input).unwrap();
    assert!(matches!(
        store.load(),
        Err(SettingsError::InvalidChoice { key, value, .. })
            if key == "find.use_system_index" && value == "true"
    ));
    assert_eq!(std::fs::read_to_string(store.path()).unwrap(), input);
}
