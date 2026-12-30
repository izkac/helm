//! favorites-only-picker 1.1: the folder outline is additive. Requests and
//! replies written before outlines existed keep their bytes and meaning.
#![allow(clippy::expect_used)]

use quickthorn_api::{
    FolderOutline, FolderOutlineItem, FolderOutlineSection, FolderOutlineSectionKind,
    FolderSearchArgs, FolderSearchWindow,
};
use serde_json::{json, Value};

fn old_reply() -> Value {
    json!({
        "mode": "browse",
        "generation": 0,
        "path_input": false,
        "bindings": quickthorn_api::FolderPickerBindings::default(),
        "revision": "folders:1",
        "store_revision": "1:content",
        "offset": 0,
        "total": 0,
        "rows": [],
        "diagnostic": null,
        "more": false,
        "text": "",
        "source": "all",
        "quick_keys": [],
        "pairs": [],
        "pairs_total": 0,
        "groups": []
    })
}

#[test]
fn a_request_without_the_field_asks_for_no_outline_and_keeps_its_bytes() {
    let old = json!({
        "mode": "browse", "generation": 3, "text": "docs", "source": "favorites",
        "offset": 0, "len": 50, "expected_revision": null
    });
    let args: FolderSearchArgs = serde_json::from_value(old.clone()).expect("old request");
    assert!(!args.outline);
    assert_eq!(serde_json::to_value(&args).expect("encode"), old);

    let asked = FolderSearchArgs {
        outline: true,
        ..args
    };
    let wire = serde_json::to_value(&asked).expect("encode");
    assert_eq!(wire["outline"], json!(true));
    assert_eq!(
        serde_json::from_value::<FolderSearchArgs>(wire).expect("decode"),
        asked
    );
}

#[test]
fn a_reply_without_an_outline_keeps_its_previous_bytes() {
    let window: FolderSearchWindow = serde_json::from_value(old_reply()).expect("old reply");
    assert_eq!(window.outline, None);
    assert_eq!(serde_json::to_value(&window).expect("encode"), old_reply());
}

#[test]
fn positions_and_sections_have_typed_wire_forms() {
    let outline = FolderOutline {
        total: 3,
        initial: Some(1),
        sections: vec![FolderOutlineSection {
            kind: FolderOutlineSectionKind::Group,
            id: Some("work".into()),
            name: Some("Work".into()),
            offset: 0,
            count: 2,
            eligible: 1,
            folded: false,
        }],
        items: vec![
            FolderOutlineItem::Heading { section: 0 },
            FolderOutlineItem::Folder { row: 0 },
            FolderOutlineItem::Pair { pair: 0 },
        ],
        fold_diagnostic: None,
    };
    let wire = serde_json::to_value(&outline).expect("encode");
    assert_eq!(
        wire,
        json!({
            "total": 3,
            "initial": 1,
            "sections": [{
                "kind": "group", "id": "work", "name": "Work",
                "offset": 0, "count": 2, "eligible": 1, "folded": false
            }],
            "items": [
                {"kind": "heading", "section": 0},
                {"kind": "folder", "row": 0},
                {"kind": "pair", "pair": 0}
            ]
        })
    );
    assert_eq!(
        serde_json::from_value::<FolderOutline>(wire).expect("decode"),
        outline
    );
}
