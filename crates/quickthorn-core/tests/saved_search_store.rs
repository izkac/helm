//! workspace-find-redesign 7.1: the versioned `saved-searches.json` store.
//!
//! Every expected value is derived from the fixture criteria in this file —
//! the round trip compares the loaded draft with what core's own validation
//! makes of the saved arguments, never with a hand-typed copy.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use quickthorn_api::{
    FindCriteriaDraft, SavedSearchNameProblem, SAVED_SEARCHES_MAX, SAVED_SEARCH_NAME_MAX_BYTES,
};
use quickthorn_core::{
    saved_searches_default_path, FindCriteria, FindStartArgs, SavedSearchError, SavedSearchStore,
    SAVED_SEARCHES_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};

// ------------------------------------------------------------- fixtures ---

/// Criteria touching every part of the model: two custom roots (one with a
/// remote identity), regex name, relative-path target, negative content,
/// extension groups, sizes, a calendar range, hidden exclusion, depth and
/// both exclusion lists.
fn full_args() -> Value {
    json!({
        "scope": "custom",
        "roots": [
            { "path": "/work/app" },
            {
                "path": "/net/share/docs",
                "remote": {
                    "protocol": "smb",
                    "host": "nas.local",
                    "share": "share",
                    "relative_path": "docs"
                }
            }
        ],
        "name": "^report_\\d+",
        "name_mode": "regex",
        "name_target": "relative_path",
        "name_match_case": true,
        "content": "DRAFT",
        "content_mode": "not_contains",
        "content_match_case": false,
        "content_whole_word": true,
        "target": "files",
        "extension_groups": ["documents", "code"],
        "size_min": 10,
        "size_max": 4096,
        "modified": { "kind": "range", "from": "2026-01-01", "to": "2026-03-31", "timezone": "local" },
        "hidden": "exclude",
        "max_depth": 4,
        "exclude_files": ["*.tmp", "~*"],
        "exclude_folders": [".git", "node_modules"]
    })
}

/// A different, simpler search (pane scope, relative age).
fn simple_args(name: &str) -> Value {
    json!({
        "name": name,
        "modified": { "kind": "within", "amount": 3, "unit": "days" }
    })
}

fn args(value: Value) -> FindStartArgs {
    serde_json::from_value(value).expect("fixture args deserialize")
}

fn criteria(value: Value) -> FindCriteria {
    args(value)
        .saved_criteria()
        .expect("fixture criteria are valid")
}

/// What `find.start` makes of a draft submitted verbatim.
fn resubmitted(draft: &FindCriteriaDraft) -> FindCriteria {
    let value = serde_json::to_value(draft).expect("draft serializes");
    serde_json::from_value::<FindStartArgs>(value)
        .expect("a draft is a find.start argument object")
        .criteria()
        .expect("find.start accepts a loaded draft")
}

fn store_in(dir: &TempDir) -> (PathBuf, SavedSearchStore) {
    let path = dir.path().join("saved-searches.json");
    (path.clone(), SavedSearchStore::at(&path))
}

fn names(store: &SavedSearchStore) -> Vec<String> {
    store
        .list()
        .expect("list")
        .into_iter()
        .map(|saved| saved.name)
        .collect()
}

fn bytes(path: &Path) -> Vec<u8> {
    fs::read(path).expect("read store file")
}

// ------------------------------------------------------------ round trip ---

#[test]
fn full_criteria_round_trip_through_a_fresh_store() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    let saved = criteria(full_args());

    store
        .save("Quarterly reports", &saved, false)
        .expect("save");

    // A second handle reads what the first wrote, by any case of the name.
    let loaded = SavedSearchStore::at(&path)
        .get("quarterly REPORTS")
        .expect("load by name");
    assert_eq!(loaded.name, "Quarterly reports");
    assert_eq!(loaded.criteria, saved.draft());
    assert_eq!(
        resubmitted(&loaded.criteria),
        saved,
        "the loaded draft must mean exactly the saved criteria to find.start"
    );
    assert_eq!(loaded.criteria.roots.len(), 2);
    assert!(loaded.criteria.roots[1].remote.is_some());

    // The file is the documented versioned document.
    let document: Value = serde_json::from_slice(&bytes(&path)).expect("store file is JSON");
    assert_eq!(document["version"], json!(SAVED_SEARCHES_SCHEMA_VERSION));
    assert_eq!(document["searches"][0]["name"], json!("Quarterly reports"));
    assert_eq!(
        document["searches"][0]["criteria"],
        serde_json::to_value(saved.draft()).expect("draft json")
    );
    assert_eq!(
        litter(&path),
        Vec::<String>::new(),
        "the temporary sibling is renamed into place and the lock is released"
    );
}

#[test]
fn legacy_arguments_are_saved_in_canonical_form() {
    // Legacy `root` + `match_case` + `whole_words` with no content: the draft
    // uses the new fields and drops content options that mean nothing, so a
    // resubmission is accepted and searches the same way.
    let legacy = json!({
        "name": "*.log",
        "root": "/var/log",
        "match_case": true,
        "whole_words": true,
        "modified_within_days": 2
    });
    let dir = tempdir().expect("tempdir");
    let (_, store) = store_in(&dir);
    let saved = criteria(legacy);
    store.save("Logs", &saved, false).expect("save");

    let draft = store.get("Logs").expect("load").criteria;
    let again = resubmitted(&draft);
    assert_eq!(draft.scope, quickthorn_api::FindScope::Custom);
    assert_eq!(draft.roots[0].path, "/var/log");
    assert_eq!(again.roots, saved.roots);
    assert_eq!(again.name_match_case, saved.name_match_case);
    assert_eq!(again.modified, saved.modified);
    assert_eq!(again.content, None);
    assert!(!draft.content_match_case && !draft.content_whole_word);
}

#[test]
fn a_pane_scope_is_saved_as_a_scope_not_as_folders() {
    let dir = tempdir().expect("tempdir");
    let (_, store) = store_in(&dir);
    store
        .save("Here", &criteria(simple_args("*.rs")), false)
        .expect("save");
    let draft = store.get("Here").expect("load").criteria;
    assert_eq!(draft.scope, quickthorn_api::FindScope::CurrentPane);
    assert!(draft.roots.is_empty());
}

#[test]
fn a_missing_store_lists_empty_without_creating_a_file() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("nested/saved-searches.json");
    let store = SavedSearchStore::at(&path);
    assert!(store.list().expect("missing file lists").is_empty());
    assert!(!path.exists());
    assert_eq!(store.path(), path);
    assert!(matches!(
        store.get("anything"),
        Err(SavedSearchError::NotFound { .. })
    ));
}

// ---------------------------------------------------------------- limits ---

#[test]
fn the_hundred_and_first_entry_is_refused_and_nothing_is_written() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    for index in 0..SAVED_SEARCHES_MAX {
        store
            .save(
                &format!("search {index}"),
                &criteria(simple_args("*.rs")),
                false,
            )
            .expect("within the limit");
    }
    let before = bytes(&path);

    let refused = store.save("one too many", &criteria(simple_args("*.md")), false);
    assert!(
        matches!(refused, Err(SavedSearchError::LimitReached { max }) if max == SAVED_SEARCHES_MAX),
        "got {refused:?}"
    );
    assert_eq!(
        bytes(&path),
        before,
        "a refused save leaves the file as it was"
    );

    // Replacing an existing entry at the limit is not a new entry.
    store
        .save("search 0", &criteria(simple_args("*.md")), true)
        .expect("overwrite at the limit");
    assert_eq!(store.list().expect("list").len(), SAVED_SEARCHES_MAX);
    assert_eq!(store.get("search 0").expect("load").criteria.name, "*.md");
}

#[test]
fn names_are_bounded_in_utf8_bytes_trimmed_and_never_truncated() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    let valid = criteria(simple_args("*.rs"));

    let euro = "€"; // three UTF-8 bytes
    let at_limit = euro.repeat(SAVED_SEARCH_NAME_MAX_BYTES / euro.len());
    assert_eq!(at_limit.len(), SAVED_SEARCH_NAME_MAX_BYTES);
    store
        .save(&at_limit, &valid, false)
        .expect("exactly the limit");

    let ascii_at_limit = "a".repeat(SAVED_SEARCH_NAME_MAX_BYTES);
    store
        .save(&format!("  {ascii_at_limit}\t"), &valid, false)
        .expect("surrounding whitespace does not count");
    assert!(names(&store).contains(&ascii_at_limit), "stored trimmed");

    let before = bytes(&path);
    let one_over = format!("{at_limit}a");
    // One multi-byte character straddling the limit: 119 + 2 bytes.
    let straddling = format!("{}é", "b".repeat(SAVED_SEARCH_NAME_MAX_BYTES - 1));
    assert_eq!(one_over.len(), SAVED_SEARCH_NAME_MAX_BYTES + 1);
    assert_eq!(straddling.len(), SAVED_SEARCH_NAME_MAX_BYTES + 1);
    for name in [one_over, straddling] {
        let refused = store.save(&name, &valid, false);
        assert!(
            matches!(
                &refused,
                Err(SavedSearchError::InvalidName {
                    problem: SavedSearchNameProblem::TooLong { max_bytes },
                    ..
                }) if *max_bytes as usize == SAVED_SEARCH_NAME_MAX_BYTES
            ),
            "{name:?}: got {refused:?}"
        );
    }
    for (name, problem) in [
        ("   ", SavedSearchNameProblem::Empty),
        ("", SavedSearchNameProblem::Empty),
        ("two\nlines", SavedSearchNameProblem::ControlCharacter),
    ] {
        let refused = store.save(name, &valid, false);
        assert!(
            matches!(&refused, Err(SavedSearchError::InvalidName { problem: got, .. }) if *got == problem),
            "{name:?}: got {refused:?}"
        );
    }
    assert_eq!(bytes(&path), before, "refused names write nothing");
}

// ------------------------------------------------------------ collisions ---

#[test]
fn saving_an_existing_name_is_refused_unless_overwrite_is_explicit() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    store
        .save("Rust", &criteria(simple_args("*.rs")), false)
        .expect("first");
    store
        .save("Docs", &criteria(simple_args("*.md")), false)
        .expect("second");
    let before = bytes(&path);

    let refused = store.save(" rust ", &criteria(simple_args("*.toml")), false);
    assert!(
        matches!(&refused, Err(SavedSearchError::NameTaken { name }) if name == "Rust"),
        "got {refused:?}"
    );
    assert_eq!(bytes(&path), before);

    store
        .save("RUST", &criteria(simple_args("*.toml")), true)
        .expect("explicit overwrite");
    assert_eq!(names(&store), ["RUST", "Docs"], "replaced in place");
    assert_eq!(store.get("rust").expect("load").criteria.name, "*.toml");
}

#[test]
fn rename_refuses_collisions_and_unknown_names() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    store
        .save("Rust", &criteria(simple_args("*.rs")), false)
        .expect("first");
    store
        .save("Docs", &criteria(simple_args("*.md")), false)
        .expect("second");
    let before = bytes(&path);

    let collision = store.rename("Rust", "docs");
    assert!(
        matches!(&collision, Err(SavedSearchError::NameTaken { name }) if name == "Docs"),
        "got {collision:?}"
    );
    let unknown = store.rename("Python", "Snakes");
    assert!(
        matches!(&unknown, Err(SavedSearchError::NotFound { name }) if name == "Python"),
        "got {unknown:?}"
    );
    let invalid = store.rename("Rust", " ");
    assert!(matches!(
        invalid,
        Err(SavedSearchError::InvalidName {
            problem: SavedSearchNameProblem::Empty,
            ..
        })
    ));
    assert_eq!(bytes(&path), before);

    // A new spelling of its own name is not a collision.
    store.rename("rust", "RUST sources").expect("rename");
    store
        .rename("RUST sources", "Rust Sources")
        .expect("recase");
    assert_eq!(names(&store), ["Rust Sources", "Docs"], "position kept");
    assert_eq!(
        store.get("rust sources").expect("load").criteria,
        criteria(simple_args("*.rs")).draft(),
        "criteria follow the entry"
    );
}

#[test]
fn delete_removes_one_entry_and_refuses_unknown_names() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    store
        .save("Rust", &criteria(simple_args("*.rs")), false)
        .expect("first");
    store
        .save("Docs", &criteria(simple_args("*.md")), false)
        .expect("second");
    let before = bytes(&path);
    assert!(matches!(
        store.delete("Python"),
        Err(SavedSearchError::NotFound { .. })
    ));
    assert_eq!(bytes(&path), before);

    store.delete("rust").expect("delete");
    assert_eq!(names(&store), ["Docs"]);
}

// ------------------------------------------------------ failure retention ---

#[test]
fn a_failed_write_keeps_the_previous_file_and_reports_io() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    store
        .save("Kept", &criteria(simple_args("*.rs")), false)
        .expect("seed");
    let before = bytes(&path);
    // Put a folder where the write lock goes: no writer can take it, so the
    // write cannot happen (the same injection the CLI and wire tests use).
    fs::create_dir(path.with_file_name("saved-searches.json.lock")).expect("block the lock");

    for attempt in [
        store.save("Lost", &criteria(simple_args("*.md")), false),
        store.rename("Kept", "Renamed"),
        store.delete("Kept"),
    ] {
        assert!(
            matches!(attempt, Err(SavedSearchError::Io { .. })),
            "got {attempt:?}"
        );
    }
    assert_eq!(bytes(&path), before, "prior valid data survives");
    assert_eq!(names(&store), ["Kept"]);
}

#[test]
fn a_future_version_is_reported_preserved_and_never_overwritten() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    let future = r#"{"version": 2, "searches": [{"name": "x", "criteria": {}, "pinned": true}], "sync": {}}"#;
    fs::write(&path, future).expect("write future file");

    let unsupported = |result: &Result<_, SavedSearchError>| {
        matches!(
            result,
            Err(SavedSearchError::UnsupportedVersion { found: 2, supported, .. })
                if *supported == SAVED_SEARCHES_SCHEMA_VERSION
        )
    };
    assert!(unsupported(&store.list().map(|_| ())));
    assert!(unsupported(&store.get("x").map(|_| ())));
    assert!(unsupported(
        &store
            .save("new", &criteria(simple_args("*.rs")), true)
            .map(|_| ())
    ));
    assert!(unsupported(&store.rename("x", "y").map(|_| ())));
    assert!(unsupported(&store.delete("x").map(|_| ())));
    assert_eq!(fs::read_to_string(&path).expect("read"), future);
}

#[test]
fn malformed_files_are_typed_errors_and_are_left_alone() {
    let valid_criteria = serde_json::to_value(criteria(simple_args("*.rs")).draft()).expect("json");
    let entry = |name: &str| json!({ "name": name, "criteria": valid_criteria });
    let too_many: Vec<Value> = (0..=SAVED_SEARCHES_MAX)
        .map(|index| entry(&format!("s{index}")))
        .collect();
    let cases: Vec<(&str, String)> = vec![
        ("not JSON", "{ version: 1".to_owned()),
        ("no version", json!({ "searches": [] }).to_string()),
        ("version not a number", json!({ "version": "1", "searches": [] }).to_string()),
        (
            "unknown top-level field",
            json!({ "version": 1, "searches": [], "extra": 1 }).to_string(),
        ),
        (
            "unknown entry field",
            json!({ "version": 1, "searches": [{ "name": "a", "criteria": valid_criteria, "x": 1 }] })
                .to_string(),
        ),
        (
            "duplicate names differing in case",
            json!({ "version": 1, "searches": [entry("Same"), entry("same")] }).to_string(),
        ),
        (
            "name over the byte limit",
            json!({ "version": 1, "searches": [entry(&"n".repeat(SAVED_SEARCH_NAME_MAX_BYTES + 1))] })
                .to_string(),
        ),
        (
            "more entries than the limit",
            json!({ "version": 1, "searches": too_many }).to_string(),
        ),
        (
            "criteria find.start refuses",
            json!({ "version": 1, "searches": [{ "name": "bad", "criteria": { "scope": "custom", "roots": [{ "path": "relative/dir" }] } }] })
                .to_string(),
        ),
        (
            "name regex that does not compile",
            json!({ "version": 1, "searches": [{ "name": "bad", "criteria": { "name": "(", "name_mode": "regex" } }] })
                .to_string(),
        ),
    ];

    for (label, body) in cases {
        let dir = tempdir().expect("tempdir");
        let (path, store) = store_in(&dir);
        fs::write(&path, &body).expect("write fixture");
        let listed = store.list();
        assert!(
            matches!(listed, Err(SavedSearchError::Syntax { .. })),
            "{label}: got {listed:?}"
        );
        let saved = store.save("new", &criteria(simple_args("*.md")), true);
        assert!(
            matches!(saved, Err(SavedSearchError::Syntax { .. })),
            "{label}: a mutation must be refused, got {saved:?}"
        );
        assert_eq!(fs::read_to_string(&path).expect("read"), body, "{label}");
    }
}

#[test]
fn temporaries_left_by_a_crashed_writer_are_removed_by_the_next_save() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    let leftover = path.with_file_name("saved-searches.json.4242-7.tmp");
    fs::write(&leftover, "partial").expect("leftover temp");
    store
        .save("Rust", &criteria(simple_args("*.rs")), false)
        .expect("save beside a leftover temp");
    assert_eq!(names(&store), ["Rust"]);
    assert_eq!(litter(&path), Vec::<String>::new());
}

/// F39: with an extensionless store path (`saved`) the history is
/// `saved.recent.json`, and its in-flight temporary
/// (`saved.recent.json.<pid>-<n>.tmp`) also starts with the store's own
/// `saved.` and ends in `.tmp`. A save's crash cleanup must remove only ITS
/// file's temporaries (`saved.<pid>-<n>.tmp`), never the history writer's
/// live one (which holds a different lock) or an unrelated `.tmp`.
#[test]
fn a_saves_temp_cleanup_touches_only_its_own_files_temporaries_on_an_extensionless_path() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("saved");
    let store = SavedSearchStore::at(&path);
    let history_name = store
        .recent_path()
        .file_name()
        .expect("history file name")
        .to_string_lossy()
        .into_owned();
    let own_leftover = dir.path().join("saved.4242-7.tmp");
    let history_in_flight = dir.path().join(format!("{history_name}.4242-9.tmp"));
    let unrelated = dir.path().join("saved.notes.tmp");
    for planted in [&own_leftover, &history_in_flight, &unrelated] {
        fs::write(planted, "partial").expect("planted temp");
    }

    store
        .save("Rust", &criteria(simple_args("*.rs")), false)
        .expect("save on an extensionless path");

    assert!(
        !own_leftover.exists(),
        "the store's own crashed temporary is removed"
    );
    assert!(
        history_in_flight.exists(),
        "the history writer's in-flight temporary ({history_name}.<pid>-<n>.tmp) is not the store's"
    );
    assert!(unrelated.exists(), "a non-matching .tmp is not the store's");
}

/// The same collision under real concurrency: a history writer and a save
/// loop on one extensionless path never fail each other.
#[test]
fn saves_and_history_writes_share_an_extensionless_path_without_failing_each_other() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("saved");
    let rounds = 40;
    let history = {
        let path = path.clone();
        std::thread::spawn(move || {
            let store = SavedSearchStore::at(path);
            for n in 0..rounds {
                store
                    .record_recent(&criteria(simple_args(&format!("*.h{n}"))))
                    .unwrap_or_else(|error| panic!("history write {n}: {error}"));
            }
        })
    };
    let store = SavedSearchStore::at(&path);
    for n in 0..rounds {
        store
            .save(
                &format!("Search {n}"),
                &criteria(simple_args("*.rs")),
                false,
            )
            .unwrap_or_else(|error| panic!("save {n}: {error}"));
    }
    history.join().expect("history thread");
    assert_eq!(names(&store).len(), rounds);
}

/// Names beside the store that are temporaries or locks (none may remain
/// once a write is done).
fn litter(path: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(path.parent().expect("parent"))
        .expect("read dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp") || name.ends_with(".lock"))
        .collect();
    found.sort();
    found
}

// ----------------------------------------------------- concurrent writers ---

/// Two Quickthorn processes (desktop, TUI, CLI) can share one file. Every writer
/// re-reads inside a cross-process lock, so no save can overwrite another
/// writer's and none fails: the file holds every entry afterwards.
#[test]
fn concurrent_saves_from_separate_store_instances_never_lose_an_entry() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("saved-searches.json");
    let writers = 6;
    let each = 6;
    let handles: Vec<_> = (0..writers)
        .map(|writer| {
            let path = path.clone();
            std::thread::spawn(move || {
                // Its own instance, like a second process.
                let store = SavedSearchStore::at(path);
                for n in 0..each {
                    store
                        .save(
                            &format!("writer {writer} search {n}"),
                            &criteria(simple_args("*.rs")),
                            false,
                        )
                        .unwrap_or_else(|error| panic!("writer {writer} save {n}: {error}"));
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("writer thread");
    }

    let stored = names(&SavedSearchStore::at(&path));
    let mut expected: Vec<String> = (0..writers)
        .flat_map(|writer| (0..each).map(move |n| format!("writer {writer} search {n}")))
        .collect();
    let mut got = stored.clone();
    got.sort();
    expected.sort();
    assert_eq!(got, expected, "no update was lost");
    assert_eq!(stored.len(), writers * each, "and none was duplicated");
    assert_eq!(litter(&path), Vec::<String>::new());
}

#[test]
fn a_write_waits_for_a_held_lock_and_breaks_a_stale_one() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    let lock = path.with_file_name("saved-searches.json.lock");

    // Held by someone right now: the save waits for it, then goes through.
    fs::write(&lock, "held").expect("held lock");
    let releaser = {
        let lock = lock.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            fs::remove_file(lock).expect("release");
        })
    };
    let started = std::time::Instant::now();
    store
        .save("Waited", &criteria(simple_args("*.rs")), false)
        .expect("save after the lock is released");
    releaser.join().expect("releaser");
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(250),
        "the save must have waited for the held lock"
    );

    // Left behind by a crashed writer long ago: broken, not waited for.
    fs::write(&lock, "crashed").expect("stale lock");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(&lock)
        .expect("open lock")
        .set_modified(old)
        .expect("age the lock");
    let started = std::time::Instant::now();
    store
        .save("Broke it", &criteria(simple_args("*.md")), false)
        .expect("save past a stale lock");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(names(&store), ["Waited", "Broke it"]);
    assert_eq!(litter(&path), Vec::<String>::new());
}

// ------------------------------------------------------- example + paths ---

#[test]
fn the_checked_example_loads_and_the_default_path_has_the_documented_name() {
    let dir = tempdir().expect("tempdir");
    let (path, store) = store_in(&dir);
    fs::write(
        &path,
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/saved-searches.json.example"
        )),
    )
    .expect("copy example");
    let listed = store.list().expect("the example is valid");
    assert!(listed.len() >= 2, "the example shows more than one search");
    assert!(
        listed
            .iter()
            .any(|saved| saved.criteria.scope == quickthorn_api::FindScope::Custom)
            && listed
                .iter()
                .any(|saved| saved.criteria.scope == quickthorn_api::FindScope::CurrentPane),
        "the example shows explicit roots and a current-folder scope"
    );
    assert_eq!(
        saved_searches_default_path()
            .expect("platform data directory")
            .file_name()
            .and_then(|name| name.to_str()),
        Some("saved-searches.json")
    );
}
