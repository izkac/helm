#![allow(clippy::expect_used)]

use std::fs;

use quickthorn_core::{hotlist_default_path, HotlistError, HotlistStore, HOTLIST_SCHEMA_VERSION};
use quickthorn_vfs::VPath;
use tempfile::tempdir;

fn vp(raw: &str) -> VPath {
    VPath::parse(raw).expect("valid test path")
}

fn entry_pairs(store: &HotlistStore) -> Vec<(String, String)> {
    store
        .load()
        .expect("load hotlist")
        .entries()
        .iter()
        .map(|entry| {
            (
                entry.name.clone(),
                quickthorn_core::favorite_target_display(entry.folder_target().expect("folder")),
            )
        })
        .collect()
}

#[test]
fn missing_store_is_empty_without_creating_a_file() {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("nested/hotlist.toml");
    let store = HotlistStore::at(&path);

    assert!(store
        .load()
        .expect("missing store loads")
        .entries()
        .is_empty());
    assert!(!path.exists());
    assert_eq!(store.path(), path);
}

#[test]
fn legacy_v1_without_version_loads_in_file_order() {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("hotlist.toml");
    fs::write(
        &path,
        r#"
[[entry]]
name = "projects"
path = "/home/me/projects"

[[entry]]
name = "downloads"
path = "/home/me/downloads"
"#,
    )
    .expect("write legacy fixture");

    assert_eq!(
        entry_pairs(&HotlistStore::at(path)),
        vec![
            ("projects".to_owned(), "/home/me/projects".to_owned()),
            ("downloads".to_owned(), "/home/me/downloads".to_owned()),
        ]
    );
}

#[test]
fn add_reloads_latest_file_preserves_same_name_targets_and_ignores_stale_temp() {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("hotlist.toml");
    let first = HotlistStore::at(&path);
    let second = HotlistStore::at(&path);

    first
        .upsert("projects", vp("/old/projects"))
        .expect("first upsert");
    second
        .upsert("downloads", vp("/downloads"))
        .expect("second handle sees first write");
    fs::write(
        path.with_file_name("hotlist.toml.tmp"),
        "stale partial data",
    )
    .expect("write stale temp sibling");

    let saved = first
        .upsert("projects", vp("/new/projects"))
        .expect("reload and update");

    assert_eq!(
        saved
            .entries()
            .iter()
            .map(|entry| (
                entry.name.as_str(),
                quickthorn_core::favorite_target_display(entry.folder_target().expect("folder"))
            ))
            .collect::<Vec<_>>(),
        vec![
            ("projects", "/old/projects".to_owned()),
            ("downloads", "/downloads".to_owned()),
            ("projects", "/new/projects".to_owned()),
        ]
    );
    assert_eq!(
        entry_pairs(&HotlistStore::at(&path)),
        vec![
            ("projects".to_owned(), "/old/projects".to_owned()),
            ("downloads".to_owned(), "/downloads".to_owned()),
            ("projects".to_owned(), "/new/projects".to_owned()),
        ]
    );
    assert_eq!(
        fs::read_to_string(path.with_file_name("hotlist.toml.tmp"))
            .expect("unpublished stale file"),
        "stale partial data"
    );

    let persisted = fs::read_to_string(path).expect("read saved document");
    // Folders without presets need only version 2 (favorite-places 2.2), which
    // is below the newest version this build writes.
    assert!(persisted.starts_with("version = 2\n"));
}

#[test]
fn malformed_documents_return_typed_syntax_errors() {
    let cases = [
        ("malformed", "version = ["),
        (
            "duplicate name",
            r#"
version = 1
[[entry]]
name = "same"
path = "/one"
[[entry]]
name = "same"
path = "/two"
"#,
        ),
        (
            "unknown top-level field",
            r#"
version = 1
surprise = true
"#,
        ),
        (
            "unknown entry field",
            r#"
version = 1
[[entry]]
name = "work"
path = "/work"
surprise = true
"#,
        ),
        (
            "invalid virtual path",
            r#"
version = 1
[[entry]]
name = "work"
path = "relative/work"
"#,
        ),
    ];

    for (label, body) in cases {
        let dir = tempdir().expect("temp dir");
        let path = dir.path().join("hotlist.toml");
        fs::write(&path, body).expect("write invalid fixture");

        assert!(
            matches!(
                HotlistStore::at(path).load(),
                Err(HotlistError::Syntax { .. })
            ),
            "{label} must be a syntax error"
        );
    }
}

#[test]
fn unsupported_version_has_its_own_error() {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("hotlist.toml");
    fs::write(&path, "version = 42\n").expect("write future version");

    assert!(matches!(
        HotlistStore::at(path).load(),
        Err(HotlistError::UnsupportedVersion {
            found: 42,
            supported: HOTLIST_SCHEMA_VERSION,
        })
    ));
}

#[test]
fn failed_save_leaves_the_previous_target_intact() {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("hotlist.toml");
    let lock_path = dir.path().join("hotlist.toml.lock");
    let store = HotlistStore::at(&path);
    store
        .upsert("kept", vp("/before"))
        .expect("seed persisted hotlist");
    let before = fs::read_to_string(&path).expect("read seed file");
    fs::remove_file(&lock_path).expect("remove fixture's unheld lock inode");
    fs::create_dir(&lock_path).expect("block the transaction with a directory");

    assert!(matches!(
        store.upsert("lost", vp("/after")),
        Err(HotlistError::Io { .. })
    ));
    assert_eq!(
        fs::read_to_string(path).expect("read unchanged target"),
        before
    );
}

#[test]
fn checked_example_is_valid_and_default_path_has_the_expected_name() {
    let dir = tempdir().expect("temp dir");
    let path = dir.path().join("hotlist.toml");
    fs::write(
        &path,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/hotlist.toml.example")),
    )
    .expect("copy checked example");

    let loaded = HotlistStore::at(path).load().expect("example loads");
    assert!(!loaded.entries().is_empty());
    assert_eq!(
        hotlist_default_path()
            .expect("platform data directory")
            .file_name()
            .and_then(|name| name.to_str()),
        Some("hotlist.toml")
    );
}
