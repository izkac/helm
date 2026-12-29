#![allow(clippy::expect_used)]

use quickthorn_api::{
    ApiError, ApiErrorKind, DetectedEncoding, QueryResult, ResolvedViewerMode, VPathRepr,
    ViewGotoLineArgs, ViewMatchSpan, ViewNavigationState, ViewPayload, ViewResult, ViewSearchArgs,
    ViewSearchCriteria, ViewSearchDirection, ViewSearchMatch, ViewSearchNavigateArgs,
    ViewSearchPhase, ViewSearchState, ViewTarget, ViewTargetArgs, ViewTextLine, ViewTextWindow,
};
use serde_json::json;

#[test]
fn viewer_preview_wire_round_trips_document_and_table_answers() {
    let queries = [
        json!({"ViewerDocumentPreview": {"target": "quick-view", "kind": "pdf"}}),
        json!({"ViewerTableWindow": {
            "target": "view", "row_offset": 8, "row_len": 2, "column_offset": 4, "column_len": 3
        }}),
    ];
    for wire in queries {
        let query: quickthorn_api::Query =
            serde_json::from_value(wire.clone()).expect("preview query");
        assert_eq!(serde_json::to_value(query).expect("wire query"), wire);
    }
    let answers = [
        json!({"ViewerDocumentPreview": {"kind":"pdf", "preview":{
            "state":"ready", "snapshot":{"page":2,"page_count":3,"width":20,"height":10,"png_base64":"png"}
        }}}),
        json!({"ViewerDocumentPreview": {"kind":"pdf", "preview":{
            "state":"fallback", "page":2, "reason":"encrypted"
        }}}),
        json!({"ViewerDocumentPreview": {"kind":"markdown", "preview":{
            "status":"ready", "value":{"blocks":[{"kind":"heading","level":1,"children":[{"kind":"text","text":"A"}]}]}
        }}}),
        json!({"ViewerTableWindow":{"status":"ready","value":{
            "delimiter":";","row_offset":1,"column_offset":2,"header":["Name"],"rows":[["Ada"]],
            "total_columns":5,"indexed_rows":2,"exhausted":false
        }}}),
    ];
    for wire in answers {
        let answer: QueryResult = serde_json::from_value(wire.clone()).expect("preview answer");
        assert_eq!(serde_json::to_value(answer).expect("wire answer"), wire);
    }
}

#[test]
fn viewer_search_contract_command_args_default_and_reject_unknown_targets() {
    let search: ViewSearchArgs = serde_json::from_value(json!({
        "needle": "token",
        "anchor_line": 4
    }))
    .expect("omitted search target and match_case use their defaults");
    assert_eq!(search.target, ViewTarget::View);
    assert!(!search.match_case);
    assert!(!search.regex);
    assert_eq!(search.anchor_line, Some(4));

    let regex_search: ViewSearchArgs = serde_json::from_value(json!({
        "needle": "ERR-[0-9]{3}",
        "regex": true,
        "case_sensitive": true
    }))
    .expect("regex and case sensitivity are accepted");
    assert!(regex_search.regex && regex_search.match_case);

    let target: ViewTargetArgs =
        serde_json::from_value(json!({})).expect("omitted target defaults to F3 view");
    assert_eq!(target.target, ViewTarget::View);
    let bare: ViewTargetArgs =
        serde_json::from_value(json!(null)).expect("bare execute args default to F3 view");
    assert_eq!(bare.target, ViewTarget::View);

    let goto: ViewGotoLineArgs = serde_json::from_value(json!({
        "target": "quick-view",
        "line": 7
    }))
    .expect("quick-view goto-line args deserialize");
    assert_eq!(goto.target, ViewTarget::QuickView);
    assert_eq!(goto.line, 7);

    serde_json::from_value::<ViewSearchArgs>(json!({
        "target": "preview",
        "needle": "token"
    }))
    .expect_err("unknown viewer targets must fail deserialization");
}

#[test]
fn viewer_search_review_navigation_args_default_and_accept_wrap() {
    let bare: ViewSearchNavigateArgs =
        serde_json::from_value(json!(null)).expect("bare next/previous args use defaults");
    assert_eq!(bare.target, ViewTarget::View);
    assert!(!bare.wrap);

    let empty: ViewSearchNavigateArgs =
        serde_json::from_value(json!({})).expect("empty next/previous args use defaults");
    assert_eq!(empty, bare);

    let wrapped: ViewSearchNavigateArgs = serde_json::from_value(json!({
        "target": "quick-view",
        "wrap": true
    }))
    .expect("next/previous accepts explicit target and wrap");
    assert_eq!(wrapped.target, ViewTarget::QuickView);
    assert!(wrapped.wrap);
}

#[test]
fn viewer_search_contract_bounded_result_round_trips_with_typed_state() {
    let result = QueryResult::View(ViewResult {
        path: VPathRepr::from("/notes.txt"),
        mode: ResolvedViewerMode::Text,
        encoding: Some(DetectedEncoding::Utf8),
        file_size: 19,
        search: Some(ViewSearchState {
            generation: 3,
            criteria: ViewSearchCriteria {
                needle: "needle".into(),
                match_case: true,
                regex: false,
            },
            direction: ViewSearchDirection::Backward,
            phase: ViewSearchPhase::Failed,
            bytes_scanned: 11,
            total_bytes: 19,
            wrapped: true,
            active_match: Some(ViewSearchMatch {
                byte_start: 6,
                byte_end: 12,
                line: 1,
                byte_column: 0,
            }),
            failure: Some(ApiError {
                kind: ApiErrorKind::Vfs,
                target: Some("/notes.txt".into()),
                reason: "read failed".into(),
                action: Some("retry".into()),
            }),
        }),
        navigation: Some(ViewNavigationState {
            revision: 8,
            target_line: 1,
        }),
        payload: ViewPayload::Text(ViewTextWindow {
            lines: vec![ViewTextLine {
                line_index: 1,
                byte_offset: 6,
                text: "needle".into(),
            }],
            spans: vec![],
            match_spans: vec![ViewMatchSpan {
                line_index: 1,
                byte_start: 0,
                byte_end: 6,
                active: true,
            }],
            exhausted: true,
            indexed_lines: 2,
        }),
        document_kind: None,
        rich_preview: None,
    });

    let value = serde_json::to_value(&result).expect("viewer result serializes");
    assert_eq!(value.pointer("/View/search/phase"), Some(&json!("failed")));
    assert_eq!(
        value.pointer("/View/search/direction"),
        Some(&json!("backward"))
    );
    assert_eq!(
        value.pointer("/View/payload/Text/match_spans/0/line_index"),
        Some(&json!(1))
    );
    let round_tripped: QueryResult =
        serde_json::from_value(value).expect("viewer result deserializes");
    assert_eq!(round_tripped, result);
}

#[test]
fn viewer_dev_preview_and_expanded_syntax_kinds_round_trip() {
    let queries = [
        json!({"ViewerDocumentPreview": {"target": "quick-view", "kind": "key-value"}}),
        json!({"ViewerDocumentPreview": {"target": "view", "kind": "formatted-text"}}),
    ];
    for wire in queries {
        let query: quickthorn_api::Query =
            serde_json::from_value(wire.clone()).expect("preview query");
        assert_eq!(serde_json::to_value(query).expect("wire query"), wire);
    }

    let answers = [
        json!({"ViewerDocumentPreview": {"kind": "key-value", "preview": {
            "status": "ready",
            "value": {
                "format": "dotenv",
                "sections": [{
                    "items": [
                        {"kind": "comment", "text": "we run in development"},
                        {"kind": "entry", "line": 2, "key": "NODE_ENV", "value": "development", "value_kind": "plain"},
                        {"kind": "entry", "line": 5, "key": "PORT", "value": "4000", "value_kind": "number"}
                    ]
                }]
            }
        }}}),
        json!({"ViewerDocumentPreview": {"kind": "key-value", "preview": {
            "status": "raw-text",
            "value": "key-value-too-large"
        }}}),
        json!({"ViewerDocumentPreview": {"kind": "formatted-text", "preview": {
            "status": "ready",
            "value": {
                "language": "json",
                "lines": ["{", "  \"port\": 4000", "}"],
                "spans": [
                    {"start": 4, "end": 10, "kind": "key"},
                    {"start": 10, "end": 11, "kind": "operator"},
                    {"start": 12, "end": 16, "kind": "number"}
                ]
            }
        }}}),
        json!({"ViewerDocumentPreview": {"kind": "formatted-text", "preview": {
            "status": "raw-text",
            "value": "formatted-invalid-syntax"
        }}}),
    ];
    for wire in answers {
        let answer: QueryResult = serde_json::from_value(wire.clone()).expect("preview answer");
        assert_eq!(serde_json::to_value(answer).expect("wire answer"), wire);
    }

    for kind_wire in ["key", "type", "operator"] {
        let parsed: quickthorn_api::ViewSyntaxKind =
            serde_json::from_value(json!(kind_wire)).expect("new syntax kind deserializes");
        assert_eq!(
            serde_json::to_value(parsed).expect("syntax kind serializes"),
            json!(kind_wire)
        );
    }

    let legacy_view: QueryResult = serde_json::from_value(json!({
        "View": {
            "path": "/.env",
            "mode": "text",
            "encoding": "utf8",
            "file_size": 10,
            "payload": {
                "Text": {
                    "lines": [],
                    "spans": [],
                    "exhausted": true
                }
            }
        }
    }))
    .expect("legacy ViewResult without rich_preview still deserializes");
    let QueryResult::View(view) = legacy_view else {
        panic!("expected View");
    };
    assert_eq!(view.rich_preview, None);

    let rich_view: QueryResult = serde_json::from_value(json!({
        "View": {
            "path": "/.env",
            "mode": "text",
            "encoding": "utf8",
            "file_size": 10,
            "payload": {
                "Text": {
                    "lines": [],
                    "spans": [],
                    "exhausted": true
                }
            },
            "rich_preview": "key-value"
        }
    }))
    .expect("ViewResult with rich_preview deserializes");
    let QueryResult::View(view) = rich_view else {
        panic!("expected View");
    };
    assert_eq!(
        view.rich_preview,
        Some(quickthorn_api::ViewerDocumentKind::KeyValue)
    );
}

#[test]
fn viewer_search_contract_immediate_failure_kinds_round_trip() {
    for kind in [
        ApiErrorKind::InvalidViewerSearchNeedle,
        ApiErrorKind::ViewerSearchWorkerStart,
        ApiErrorKind::UnsupportedViewerSearchMode,
        ApiErrorKind::NoViewerSearchCriteria,
        ApiErrorKind::ViewerLineOutOfRange,
    ] {
        let encoded = serde_json::to_value(&kind).expect("error kind serializes");
        let decoded: ApiErrorKind =
            serde_json::from_value(encoded).expect("error kind deserializes");
        assert_eq!(decoded, kind);
    }
}
