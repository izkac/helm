//! Extension groups (change `workspace-find-redesign`, task 6.5;
//! `find-files` "Search scope and criteria are explicit shared state").
//!
//! The table is versioned core data, published through
//! `Query::FindExtensionGroups`; every expected hit set here is computed
//! from that published table and the fixture — never from a list typed into
//! the test — by a small reference rule: a non-folder whose name, ASCII
//! case-folded, ends in `.<extension>` with at least one char before it.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::HashSet;
use std::sync::Arc;

use quickthorn_api::{Query, QueryResult};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::VfsProvider;
use serde_json::{json, Value};

use super::roots_tests::Wire;
use crate::{build_registry, default_keymap, handle_query};

const DIR: &str = "/x";

/// `(name, is_dir)`: mixed-case extensions, a two-part extension, a folder
/// named like an image, a dot name with no stem, and near misses.
const ENTRIES: [(&str, bool); 12] = [
    ("photo.JPG", false),
    ("photo.png", false),
    ("scan.jpeg", false),
    ("pics.png", true),
    (".png", false),
    ("report.pdf", false),
    ("backup.tar.gz", false),
    ("bundle.zip", false),
    ("song.mp3", false),
    ("main.rs", false),
    ("notes.txt", false),
    ("pngfile", false),
];

fn fixture() -> FakeVfs {
    let mut builder = FakeVfs::builder().dir("/").dir(DIR);
    for (name, is_dir) in ENTRIES {
        let path = format!("{DIR}/{name}");
        builder = if is_dir {
            builder.dir(&path)
        } else {
            builder.file(&path, 1)
        };
    }
    builder.build()
}

fn wire() -> Wire {
    Wire::new(
        vec![(
            "/",
            Arc::new(fixture()) as Arc<dyn VfsProvider + Send + Sync>,
        )],
        DIR,
        DIR,
    )
}

/// The published table as JSON (`Query::FindExtensionGroups`).
fn table(wire: &mut Wire) -> Value {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    match handle_query(
        Some(&mut wire.ws),
        &registry,
        &keymap,
        Query::FindExtensionGroups,
    ) {
        Ok(QueryResult::FindExtensionGroups(table)) => {
            serde_json::to_value(table).expect("table serializes")
        }
        other => panic!("Query::FindExtensionGroups answered {other:?}"),
    }
}

fn extensions_of(table: &Value, ids: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for id in ids {
        let group = table["groups"]
            .as_array()
            .expect("groups")
            .iter()
            .find(|group| group["id"] == *id)
            .unwrap_or_else(|| panic!("no group {id} in {table}"));
        for extension in group["extensions"].as_array().expect("extensions") {
            found.push(extension.as_str().expect("extension").to_owned());
        }
    }
    found
}

/// Reference rule over [`ENTRIES`] (see the module docs), ANDed with a
/// name substring.
fn expected(extensions: &[String], name: &str) -> Vec<String> {
    let mut hits: Vec<String> = ENTRIES
        .iter()
        .filter(|(entry, is_dir)| {
            let folded = entry.to_ascii_lowercase();
            !is_dir
                && folded.contains(&name.to_lowercase())
                && extensions.iter().any(|extension| {
                    folded.len() > extension.len() + 1 && folded.ends_with(&format!(".{extension}"))
                })
        })
        .map(|(entry, _)| format!("{DIR}/{entry}"))
        .collect();
    hits.sort();
    hits
}

fn search(wire: &mut Wire, args: Value) -> Vec<String> {
    let mut hits = wire.search(args).0;
    hits.sort();
    hits
}

#[test]
fn the_extension_group_table_is_versioned_and_well_formed() {
    let mut wire = wire();
    let table = table(&mut wire);
    assert_eq!(table["schema_version"], 1, "{table}");
    let groups = table["groups"].as_array().expect("groups");
    let ids: Vec<&str> = groups
        .iter()
        .map(|group| group["id"].as_str().expect("id"))
        .collect();
    for documented in ["images", "documents", "archives", "audio", "video", "code"] {
        assert!(ids.contains(&documented), "{documented} missing: {ids:?}");
    }
    assert_eq!(
        ids.iter().collect::<HashSet<_>>().len(),
        ids.len(),
        "ids are unique"
    );
    for group in groups {
        let id = group["id"].as_str().expect("id");
        assert!(
            !id.is_empty()
                && id.len() <= quickthorn_api::FIND_EXTENSION_GROUP_ID_MAX_BYTES
                && id.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || b == b'_'
                    || b == b'-'),
            "{id} is a valid find.start group id"
        );
        assert!(
            !group["label"].as_str().expect("label").is_empty(),
            "{group}"
        );
        let extensions = group["extensions"].as_array().expect("extensions");
        assert!(!extensions.is_empty(), "{group}");
        for extension in extensions {
            let extension = extension.as_str().expect("extension");
            assert!(
                !extension.is_empty()
                    && !extension.starts_with('.')
                    && extension == extension.to_ascii_lowercase(),
                "{extension} in {id}: lowercase, no leading dot"
            );
        }
    }
}

#[test]
fn extension_groups_select_files_by_extension_any_case_and_and_with_the_name() {
    let mut wire = wire();
    let table = table(&mut wire);

    let images = extensions_of(&table, &["images"]);
    let hits = search(&mut wire, json!({ "extension_groups": ["images"] }));
    assert_eq!(hits, expected(&images, ""));
    assert!(
        hits.contains(&format!("{DIR}/photo.JPG")),
        "the extension matches in any case: {hits:?}"
    );
    assert!(
        !hits.contains(&format!("{DIR}/pics.png")),
        "a folder is never a type hit"
    );
    assert!(
        !hits.contains(&format!("{DIR}/.png")),
        "a dot name has no extension"
    );

    // Several groups: any of them.
    let both = extensions_of(&table, &["images", "archives"]);
    let hits = search(
        &mut wire,
        json!({ "extension_groups": ["images", "archives"] }),
    );
    assert_eq!(hits, expected(&both, ""));
    assert!(
        hits.contains(&format!("{DIR}/backup.tar.gz")),
        "archives match archive files: {hits:?}"
    );

    // ANDed with the name criterion.
    let hits = search(
        &mut wire,
        json!({ "name": "photo", "extension_groups": ["images"] }),
    );
    assert_eq!(hits, expected(&images, "photo"));
    assert_ne!(
        hits,
        expected(&images, ""),
        "fixture sanity: the name narrows"
    );

    // The submitted query records the group ids.
    let (_, status) = wire.search(json!({ "extension_groups": ["code"] }));
    assert_eq!(status["query"]["extension_groups"], json!(["code"]));
}

#[test]
fn an_unknown_extension_group_is_a_field_error() {
    let mut wire = wire();
    assert_eq!(
        wire.refusal(json!({ "extension_groups": ["images", "nope"] })),
        json!({
            "InvalidFindCriteria": {
                "field": "extension_groups[1]",
                "problem": { "kind": "invalid_value" },
            }
        })
    );
}
