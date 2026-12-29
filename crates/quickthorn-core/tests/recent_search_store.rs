//! workspace-find-redesign 7.2: the recent-searches history the saved-search
//! store keeps beside `saved-searches.json`.
//!
//! Every expected value is derived from the fixture criteria in this file —
//! the order and eviction checks compare with what core's own validation
//! makes of each submission, never with a hand-typed copy.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use quickthorn_api::{FindCriteriaDraft, RECENT_SEARCHES_MAX};
use quickthorn_core::{
    FindCriteria, FindStartArgs, SavedSearchError, SavedSearchStore, RECENT_SEARCHES_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};

// ------------------------------------------------------------- fixtures ---

fn named(name: &str) -> Value {
    json!({ "scope": "custom", "roots": [{ "path": "/work" }], "name": name })
}

fn criteria(value: Value) -> FindCriteria {
    serde_json::from_value::<FindStartArgs>(value)
        .expect("fixture args")
        .saved_criteria()
        .expect("fixture criteria are valid")
}

fn draft(value: Value) -> FindCriteriaDraft {
    criteria(value).draft()
}

fn store_in(dir: &TempDir) -> (PathBuf, SavedSearchStore) {
    let path = dir.path().join("saved-searches.json");
    (path.clone(), SavedSearchStore::at(path))
}

fn bytes(path: &Path) -> Vec<u8> {
    fs::read(path).expect("read file")
}

// ------------------------------------------------------------ location ---

#[test]
fn the_history_is_a_sibling_file_named_after_the_store() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    assert_eq!(
        store.recent_path(),
        path.with_file_name("saved-searches.recent.json")
    );
    let custom = SavedSearchStore::at(dir.path().join("mine.json"));
    assert_eq!(
        custom.recent_path(),
        dir.path().join("mine.recent.json"),
        "a replaced store path carries its own history"
    );
}

#[test]
fn a_missing_history_is_empty_and_clearing_it_creates_nothing() {
    let dir = tempdir().expect("tempdir");
    let (_, store) = store_in(&dir);
    assert!(store.recent().expect("recent").is_empty());
    store.clear_recent().expect("clear");
    assert!(!store.recent_path().exists());
}

// ------------------------------------------------- order, dedupe and cap ---

#[test]
fn recording_puts_the_newest_first_and_moves_a_resubmission_to_the_front() {
    let dir = tempdir().expect("tempdir");
    let (_, store) = store_in(&dir);
    for name in ["*.a", "*.b", "*.c"] {
        store.record_recent(&criteria(named(name))).expect("record");
    }
    assert_eq!(
        store.recent().expect("recent"),
        [
            draft(named("*.c")),
            draft(named("*.b")),
            draft(named("*.a"))
        ]
    );
    let returned = store
        .record_recent(&criteria(named("*.b")))
        .expect("record");
    let expected = [
        draft(named("*.b")),
        draft(named("*.c")),
        draft(named("*.a")),
    ];
    assert_eq!(returned, expected);
    assert_eq!(store.recent().expect("recent"), expected);
}

#[test]
fn the_history_holds_at_most_ten_and_drops_the_oldest() {
    let dir = tempdir().expect("tempdir");
    let (saved, store) = store_in(&dir);
    let submissions: Vec<Value> = (0..=RECENT_SEARCHES_MAX)
        .map(|n| named(&format!("*.n{n}")))
        .collect();
    for args in &submissions {
        store
            .record_recent(&criteria(args.clone()))
            .expect("record");
    }
    let expected: Vec<FindCriteriaDraft> = submissions
        .iter()
        .rev()
        .take(RECENT_SEARCHES_MAX)
        .cloned()
        .map(draft)
        .collect();
    assert_eq!(store.recent().expect("recent"), expected);
    assert!(
        !saved.exists(),
        "the history never creates or writes the saved searches"
    );
}

#[test]
fn recording_and_clearing_never_rewrite_explicit_saves() {
    let dir = tempdir().expect("tempdir");
    let (saved, store) = store_in(&dir);
    store
        .save("Kept", &criteria(named("*.kept")), false)
        .expect("save");
    let before = bytes(&saved);
    store
        .record_recent(&criteria(named("*.x")))
        .expect("record");
    store.clear_recent().expect("clear");
    assert_eq!(bytes(&saved), before);
    assert_eq!(store.list().expect("list").len(), 1);
}

#[test]
fn clearing_writes_an_empty_history_of_this_version() {
    let dir = tempdir().expect("tempdir");
    let (_, store) = store_in(&dir);
    store
        .record_recent(&criteria(named("*.x")))
        .expect("record");
    store.clear_recent().expect("clear");
    let document: Value =
        serde_json::from_slice(&bytes(&store.recent_path())).expect("history JSON");
    assert_eq!(
        document,
        json!({ "version": RECENT_SEARCHES_SCHEMA_VERSION, "recent": [] })
    );
}

// ------------------------------------------------------------- failures ---

#[test]
fn a_future_history_is_reported_preserved_and_never_overwritten() {
    let dir = tempdir().expect("tempdir");
    let (_, store) = store_in(&dir);
    let future = r#"{"version": 2, "recent": [{"whatever": true}]}"#;
    fs::write(store.recent_path(), future).expect("future file");
    let expected = SavedSearchError::UnsupportedVersion {
        path: store.recent_path().display().to_string(),
        found: 2,
        supported: RECENT_SEARCHES_SCHEMA_VERSION,
    };
    assert_eq!(store.recent(), Err(expected.clone()));
    assert_eq!(
        store.record_recent(&criteria(named("*.x"))),
        Err(expected.clone())
    );
    assert_eq!(store.clear_recent(), Err(expected));
    assert_eq!(
        fs::read_to_string(store.recent_path()).expect("file"),
        future
    );
}

#[test]
fn malformed_histories_are_typed_errors_and_are_left_alone() {
    let too_many: Vec<Value> = (0..=RECENT_SEARCHES_MAX)
        .map(|n| serde_json::to_value(draft(named(&format!("*.n{n}")))).expect("json"))
        .collect();
    let cases = [
        "{ not json".to_owned(),
        json!({ "recent": [] }).to_string(),
        json!({ "version": 1, "recent": [], "extra": 1 }).to_string(),
        json!({ "version": 1, "recent": too_many }).to_string(),
        json!({ "version": 1, "recent": [{ "name": "(", "name_mode": "regex" }] }).to_string(),
    ];
    for body in cases {
        let dir = tempdir().expect("tempdir");
        let (_, store) = store_in(&dir);
        fs::write(store.recent_path(), &body).expect("fixture");
        assert!(
            matches!(store.recent(), Err(SavedSearchError::Syntax { .. })),
            "{body} must be a syntax error, got {:?}",
            store.recent()
        );
        assert!(matches!(
            store.record_recent(&criteria(named("*.x"))),
            Err(SavedSearchError::Syntax { .. })
        ));
        assert_eq!(fs::read_to_string(store.recent_path()).expect("file"), body);
    }
}

#[test]
fn a_failed_history_write_keeps_the_previous_file_and_reports_io() {
    let dir = tempdir().expect("tempdir");
    let (_, store) = store_in(&dir);
    store
        .record_recent(&criteria(named("*.a")))
        .expect("record");
    let before = bytes(&store.recent_path());
    let mut temp = store.recent_path().into_os_string();
    temp.push(".lock");
    fs::create_dir(PathBuf::from(temp)).expect("block the history write lock");
    assert!(matches!(
        store.record_recent(&criteria(named("*.b"))),
        Err(SavedSearchError::Io { .. })
    ));
    assert_eq!(bytes(&store.recent_path()), before);
    assert_eq!(store.recent().expect("recent"), [draft(named("*.a"))]);
}

#[test]
fn the_checked_history_example_loads() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("saved-searches.recent.json.example");
    let dir = tempdir().expect("tempdir");
    let (_, store) = store_in(&dir);
    fs::copy(&example, store.recent_path()).expect("copy example");
    let entries = store.recent().expect("the example is a valid history");
    assert!(!entries.is_empty());
    assert!(entries.len() <= RECENT_SEARCHES_MAX);
}
