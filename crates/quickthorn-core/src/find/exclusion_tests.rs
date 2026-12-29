//! Find exclusions and hidden entries (change `workspace-find-redesign`, task
//! 6.3; `find-files` "Search scope and criteria are explicit shared state",
//! scenario "Exclusions avoid traversal across overlapping roots").
//!
//! Same wire harness as [`super::roots_tests`]: the [`CountingVfs`] listing
//! counter proves an excluded folder is pruned before it is listed, and the
//! `coverage` counters report intentional exclusions apart from failures.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::VfsProvider;
use serde_json::{json, Value};

use super::roots_tests::{root_states, CountingVfs, Wire};

fn single(provider: &Arc<CountingVfs>) -> Vec<(&'static str, Arc<dyn VfsProvider + Send + Sync>)> {
    vec![(
        "/",
        Arc::clone(provider) as Arc<dyn VfsProvider + Send + Sync>,
    )]
}

fn counter(status: &Value, name: &str) -> u64 {
    status["coverage"][name]
        .as_u64()
        .unwrap_or_else(|| panic!("status has no `coverage.{name}` counter: {status}"))
}

// ------------------------------------------------------ folder pruning ---

/// `(path, is_dir)` of the project tree; `node` and `node_modules_old` are
/// near misses that a prefix or substring rule would wrongly exclude.
const PROJECT: [(&str, bool); 13] = [
    ("/p", true),
    ("/p/node_modules", true),
    ("/p/node_modules/dep", true),
    ("/p/node_modules/dep/index.js", false),
    ("/p/app", true),
    ("/p/app/node_modules", true),
    ("/p/app/node_modules/x.js", false),
    ("/p/app/main.js", false),
    ("/p/node", true),
    ("/p/node/n.js", false),
    ("/p/node_modules_old", true),
    ("/p/node_modules_old/o.js", false),
    ("/p/readme.md", false),
];

fn project() -> FakeVfs {
    let mut builder = FakeVfs::builder().dir("/");
    for (path, is_dir) in PROJECT {
        builder = if is_dir {
            builder.dir(path)
        } else {
            builder.file(path, 1)
        };
    }
    builder.build()
}

fn inside_excluded(path: &str) -> bool {
    path.split('/').any(|segment| segment == "node_modules")
}

#[test]
fn find_exclusions_excluded_folders_are_pruned_before_listing_across_overlapping_roots() {
    let vfs = CountingVfs::new(project());
    let mut wire = Wire::new(single(&vfs), "/p", "/");
    vfs.reset();

    let (hits, status) = wire.search(json!({
        "roots": [{ "path": "/p" }, { "path": "/p/app" }],
        "exclude_folders": ["node_modules"],
    }));

    // Every entry under the roots except excluded folders and their
    // contents — each once.
    let mut expected: Vec<String> = PROJECT
        .iter()
        .filter(|(path, _)| *path != "/p" && !inside_excluded(path))
        .map(|(path, _)| (*path).to_owned())
        .collect();
    expected.sort();
    let mut sorted = hits.clone();
    sorted.sort();
    assert_eq!(sorted, expected, "{status}");
    let unique: HashSet<&String> = hits.iter().collect();
    assert_eq!(unique.len(), hits.len(), "a hit appeared twice: {hits:?}");

    // Pruned before listing: no excluded folder (or anything in it) is
    // ever listed; every other folder is listed once.
    let expected_listings: BTreeMap<String, usize> = PROJECT
        .iter()
        .filter(|(path, is_dir)| *is_dir && !inside_excluded(path))
        .map(|(path, _)| ((*path).to_owned(), 1))
        .collect();
    assert_eq!(vfs.listings(), expected_listings);

    let excluded_folders = PROJECT
        .iter()
        .filter(|(path, is_dir)| *is_dir && path.ends_with("/node_modules"))
        .count() as u64;
    assert_eq!(counter(&status, "excluded_folders"), excluded_folders);
    assert_eq!(counter(&status, "excluded_files"), 0);
    assert_eq!(root_states(&status), ["complete", "complete"], "{status}");
    assert_eq!(status["outcome"], "exhausted");
    assert_eq!(status["query"]["exclude_folders"], json!(["node_modules"]));
}

#[test]
fn find_exclusions_an_excluded_name_given_as_a_root_is_still_searched() {
    let vfs = CountingVfs::new(project());
    let mut wire = Wire::new(single(&vfs), "/p", "/");
    let (hits, status) = wire.search(json!({
        "roots": [{ "path": "/p/node_modules" }],
        "exclude_folders": ["node_modules"],
    }));
    assert_eq!(
        hits,
        ["/p/node_modules/dep", "/p/node_modules/dep/index.js"],
        "a root is searched as asked; exclusions apply to what the walk finds: {status}"
    );
}

// ------------------------------------------------------- file patterns ---

/// `(name, is_dir)` directly under `/f`.
const FLAT: [(&str, bool); 6] = [
    ("a.log", false),
    ("B.LOG", false),
    ("x.tmp", false),
    ("xy.tmp", false),
    ("keep.txt", false),
    ("logs.log", true),
];

fn flat() -> FakeVfs {
    let mut builder = FakeVfs::builder().dir("/").dir("/f");
    for (name, is_dir) in FLAT {
        let path = format!("/f/{name}");
        builder = if is_dir {
            builder.dir(&path)
        } else {
            builder.file(&path, 1)
        };
    }
    builder.file("/f/logs.log/inner.txt", 1).build()
}

/// `*.log` / `?.tmp` over a whole basename, under the name case rule.
fn file_excluded(name: &str, match_case: bool) -> bool {
    let name = if match_case {
        name.to_owned()
    } else {
        name.to_lowercase()
    };
    name.ends_with(".log") || (name.ends_with(".tmp") && name.chars().count() == 5)
}

#[test]
fn find_exclusions_file_patterns_are_whole_name_wildcards_under_the_name_case_rule() {
    let vfs = CountingVfs::new(flat());
    let mut wire = Wire::new(single(&vfs), "/f", "/");
    for match_case in [false, true] {
        let (hits, status) = wire.search(json!({
            "exclude_files": ["*.log", "?.tmp"],
            "name_match_case": match_case,
        }));
        let excluded: Vec<&str> = FLAT
            .iter()
            .filter(|(name, is_dir)| !is_dir && file_excluded(name, match_case))
            .map(|(name, _)| *name)
            .collect();
        assert!(!excluded.is_empty());
        for (name, _) in FLAT {
            let path = format!("/f/{name}");
            assert_eq!(
                hits.contains(&path),
                !excluded.contains(&name),
                "{path} (match_case {match_case}): {hits:?}"
            );
        }
        assert!(
            hits.contains(&"/f/logs.log/inner.txt".to_owned()),
            "a file pattern never prunes a folder: {hits:?}"
        );
        assert_eq!(
            counter(&status, "excluded_files"),
            excluded.len() as u64,
            "match_case {match_case}"
        );
        assert_eq!(counter(&status, "excluded_folders"), 0);
    }
}

#[test]
fn find_exclusions_folder_patterns_follow_the_name_case_rule_and_spare_files() {
    let vfs = CountingVfs::new(flat());
    let mut wire = Wire::new(single(&vfs), "/f", "/");

    vfs.reset();
    let (hits, status) = wire.search(json!({ "exclude_folders": ["LOGS.*", "*.LOG"] }));
    assert!(
        !hits.iter().any(|hit| hit.starts_with("/f/logs.log")),
        "case-insensitive by default: {hits:?}"
    );
    assert!(
        hits.contains(&"/f/a.log".to_owned()),
        "a folder pattern never excludes a file: {hits:?}"
    );
    assert_eq!(counter(&status, "excluded_folders"), 1);
    assert!(!vfs.listings().contains_key("/f/logs.log"));

    let (hits, status) = wire.search(json!({
        "exclude_folders": ["LOGS.*"],
        "name_match_case": true,
    }));
    assert!(
        hits.contains(&"/f/logs.log/inner.txt".to_owned()),
        "{hits:?}"
    );
    assert_eq!(counter(&status, "excluded_folders"), 0);
}

// -------------------------------------------------------------- hidden ---

fn hidden_tree() -> FakeVfs {
    FakeVfs::builder()
        .dir("/")
        .dir("/h")
        .hidden_dir("/h/.cache")
        .file("/h/.cache/c.txt", 1)
        .hidden_file("/h/.secret", 1)
        .file("/h/visible.txt", 1)
        .dir("/h/sub")
        .hidden_file("/h/sub/.h.txt", 1)
        .file("/h/sub/s.txt", 1)
        .build()
}

#[test]
fn find_exclusions_hidden_exclude_skips_hidden_entries_and_never_lists_hidden_folders() {
    let vfs = CountingVfs::new(hidden_tree());
    let mut wire = Wire::new(single(&vfs), "/h", "/");

    vfs.reset();
    let (all, status) = wire.search(json!({}));
    assert!(all.contains(&"/h/.cache/c.txt".to_owned()), "{all:?}");
    assert_eq!(status["query"]["hidden"], "include");
    assert_eq!(counter(&status, "excluded_folders"), 0);
    assert!(vfs.listings().contains_key("/h/.cache"));

    // What `hidden: exclude` removes: every entry the provider marks hidden,
    // and everything inside a hidden folder — read from the fake itself.
    let hidden_entries = ["/h/.cache", "/h/.secret", "/h/sub/.h.txt"];
    for path in hidden_entries {
        let meta = vfs
            .fake()
            .metadata(&super::roots_tests::vp(path))
            .expect("meta");
        assert!(meta.is_hidden, "{path} must be hidden in the fixture");
    }
    let expected: Vec<String> = all
        .iter()
        .filter(|hit| {
            !hidden_entries
                .iter()
                .any(|hidden| *hit == hidden || hit.starts_with(&format!("{hidden}/")))
        })
        .cloned()
        .collect();

    vfs.reset();
    let (visible, status) = wire.search(json!({ "hidden": "exclude" }));
    assert_eq!(visible, expected, "{status}");
    assert!(
        !vfs.listings().contains_key("/h/.cache"),
        "a hidden folder is pruned before listing"
    );
    assert_eq!(status["query"]["hidden"], "exclude");
    assert_eq!(counter(&status, "excluded_folders"), 1);
    assert_eq!(counter(&status, "excluded_files"), 2);
}
