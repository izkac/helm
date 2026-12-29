//! Wire contract for the pinned parent-entry flags (pane-parent-entry, task 3.1).
//!
//! `is_parent` and `has_parent_entry` default false so an older payload still
//! decodes. Consumers identify the parent entry by the flag, never by the
//! name `".."`. This task only records the flags; nothing emits a parent row yet.

use quickthorn_api::{PublicApiSurface, Row, WindowResult};
use schemars::schema_for;
use serde_json::{json, Value};

fn row_json(is_parent: Option<bool>) -> Value {
    let mut row = json!({
        "name": "readme.md",
        "size": 1,
        "is_dir": false,
        "is_symlink": false,
        "is_hidden": false,
        "mtime": null,
        "selected": false
    });
    if let Some(flag) = is_parent {
        row["is_parent"] = json!(flag);
    }
    row
}

fn window_json(has_parent_entry: Option<bool>) -> Value {
    let mut window = json!({
        "rows": [],
        "total": 0,
        "generation": 1,
        "cursor_index": null,
        "complete": true,
        "enumeration_phase": "Complete",
        "listing_error": null
    });
    if let Some(flag) = has_parent_entry {
        window["has_parent_entry"] = json!(flag);
    }
    window
}

#[test]
fn row_without_is_parent_deserializes_false() {
    let row: Row = serde_json::from_value(row_json(None)).expect("legacy row decodes");
    assert!(!row.is_parent);
}

#[test]
fn row_is_parent_true_round_trips() {
    let row: Row = serde_json::from_value(row_json(Some(true))).expect("flagged row decodes");
    assert!(row.is_parent);
    let encoded = serde_json::to_value(&row).expect("row serializes");
    assert_eq!(encoded.get("is_parent"), Some(&json!(true)));
    let again: Row = serde_json::from_value(encoded).expect("flagged row round-trips");
    assert!(again.is_parent);
    assert_eq!(again, row);
}

#[test]
fn window_without_has_parent_entry_deserializes_false_and_true_round_trips() {
    let absent: WindowResult =
        serde_json::from_value(window_json(None)).expect("legacy window decodes");
    assert!(!absent.has_parent_entry);

    let present: WindowResult =
        serde_json::from_value(window_json(Some(true))).expect("flagged window decodes");
    assert!(present.has_parent_entry);
    let encoded = serde_json::to_value(&present).expect("window serializes");
    assert_eq!(encoded.get("has_parent_entry"), Some(&json!(true)));
    let again: WindowResult = serde_json::from_value(encoded).expect("flagged window round-trips");
    assert!(again.has_parent_entry);
    assert_eq!(again, present);
}

#[test]
fn public_schema_contains_parent_entry_flags() {
    let schema = schema_for!(PublicApiSurface);
    let value = serde_json::to_value(&schema).expect("schema serializes");
    assert!(
        value
            .pointer("/definitions/Row/properties/is_parent")
            .is_some(),
        "Row schema must carry is_parent"
    );
    assert!(
        value
            .pointer("/definitions/WindowResult/properties/has_parent_entry")
            .is_some(),
        "WindowResult schema must carry has_parent_entry"
    );
}
