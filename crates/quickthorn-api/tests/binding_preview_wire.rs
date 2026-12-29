#![allow(clippy::expect_used)]
use quickthorn_api::{BindingPreviewHost, Query, QueryResult};
use serde_json::json;

#[test]
fn preview_optional_fields_and_old_rebind_response_remain_compatible() {
    let query: Query =
        serde_json::from_value(json!({"BindingPreview":{"chord":"Ctrl+F","command":"hotlist.go"}}))
            .expect("query");
    assert_eq!(
        query,
        Query::BindingPreview {
            chord: "Ctrl+F".into(),
            command: "hotlist.go".into(),
            args: None,
            host: None
        }
    );
    let old: QueryResult =
        serde_json::from_value(json!({"KeymapRebound":{"displaced":["hotlist.go"]}}))
            .expect("old response");
    assert_eq!(
        old,
        QueryResult::KeymapRebound {
            displaced: vec!["hotlist.go".into()],
            displaced_bindings: vec![]
        }
    );
    for (host, expected) in [
        (BindingPreviewHost::Windows, "windows"),
        (BindingPreviewHost::Macos, "macos"),
        (BindingPreviewHost::Linux, "linux"),
    ] {
        assert_eq!(serde_json::to_value(host).expect("host"), expected);
    }
}

#[test]
fn populated_preview_preserves_arguments_targets_prefix_overlap_and_host_documentation() {
    let payload = json!({"BindingPreview":{
        "chord":"Alt+2", "command":"hotlist.go", "args":{"id":"proposed"},
        "target":{"kind":"needs_repair","id":"proposed","name":"Proposed","reason":"Repair"},
        "compositions":[
            {"composition":"desktop","displaced_bindings":[{"command":"hotlist.go","binding":{"chord":"Alt+2","args":{"id":"prior"},"target":{"kind":"missing","id":"prior"}}}],
             "shadowing_prefix":{"command":"nav.parent","binding":{"chord":"Alt+K","args":null,"target":null}},
             "quick_key_overlap":{"slot":2,"chord":"Alt+2","id":"slot-owner","name":"Slot owner"}},
            {"composition":"terminal","displaced_bindings":[],"shadowing_prefix":null,"quick_key_overlap":null}
        ],
        "host_warnings":[{"host":"windows","chord":"Meta+L","reason":"Advisory","documentation":"https://support.microsoft.com/en-us/accessibility/windows/keyboard-shortcuts-in-windows"}]
    }});
    let parsed: QueryResult = serde_json::from_value(payload.clone()).expect("response");
    assert_eq!(serde_json::to_value(parsed).expect("round trip"), payload);
}
