use quickthorn_api::{
    ApiErrorKind, Command, FindCriteriaDraft, FindQueryInfo, FindStatus, Query, QueryResult,
    FIND_MAX_ROOTS,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

#[allow(clippy::expect_used)]
fn round_trip<T: DeserializeOwned + Serialize>(wire: Value) -> Value {
    let parsed: T = serde_json::from_value(wire).expect("deserialize Find index payload");
    serde_json::to_value(parsed).expect("serialize Find index payload")
}

#[test]
fn omitted_index_fields_use_the_legacy_defaults() {
    let legacy_draft = json!({
        "scope": "current_pane",
        "name": "*.rs",
        "name_mode": "text",
        "name_target": "name",
        "name_match_case": false,
        "content_mode": "contains",
        "content_match_case": false,
        "content_whole_word": false,
        "target": "files",
        "hidden": "include"
    });
    let draft = round_trip::<FindCriteriaDraft>(legacy_draft.clone());
    assert!(draft.get("index").is_none());
    for mode in ["off", "auto", "require"] {
        let mut draft = legacy_draft.clone();
        draft["index"] = json!(mode);
        let draft = round_trip::<FindCriteriaDraft>(draft);
        assert_eq!(draft["index"], mode);
    }

    let legacy = json!({
        "root": {"text": "/work", "truncated": false},
        "name": {"text": "*.rs", "truncated": false},
        "match_case": false,
        "regex": false,
        "whole_words": false,
        "target": "files",
        "roots": [{"path": {"text": "/work", "truncated": false}}]
    });
    let query = round_trip::<FindQueryInfo>(legacy);
    assert_eq!(query["index"], "off");
    assert_eq!(query["roots"][0]["source"], json!({"kind": "walk"}));
    assert!(query["roots"][0].get("fallback_reason").is_none());
}

#[test]
fn index_status_query_and_result_round_trip() {
    let roots = json!([{"path": "/work"}]);
    let query = round_trip::<Query>(json!({"FindIndexStatus": {"roots": roots}}));
    assert_eq!(
        query,
        json!({"FindIndexStatus": {"roots": roots, "refresh": false}})
    );

    let result = json!({"FindIndexStatus": {
        "probe": {
            "backend": "everything",
            "version": "1.4",
            "availability": {
                "kind": "unavailable",
                "reason": "not_running",
                "fix": "Start Everything and try again."
            }
        },
        "roots": [{"root": roots[0], "coverage": {"kind": "unknown"}}]
    }});
    assert_eq!(round_trip::<QueryResult>(result.clone()), result);
}

#[test]
fn index_status_rejects_more_roots_than_it_can_report() {
    let roots = vec![json!({"path": "/work"}); FIND_MAX_ROOTS];
    let request = json!({"FindIndexStatus": {"roots": roots}});
    assert!(serde_json::from_value::<Query>(request).is_ok());

    let roots = vec![json!({"path": "/work"}); FIND_MAX_ROOTS + 1];
    let request = json!({"FindIndexStatus": {"roots": roots}});
    assert!(serde_json::from_value::<Query>(request).is_err());
}

#[test]
fn index_completion_and_start_refusal_are_distinct_wire_values() {
    let status = round_trip::<FindStatus>(json!({
        "session": 1,
        "generation": 2,
        "scanned": 4,
        "total": 2,
        "complete": true,
        "enumeration_phase": "Complete",
        "outcome": "complete_from_index",
        "coverage": {"roots": [{
            "state": "partial",
            "source": {
                "kind": "index",
                "backend": "plocate",
                "freshness": {"kind": "as_of", "unix_ms": 1500},
                "omissions": ["Hidden paths"],
                "stale_entries": 2,
                "limited": true
            },
            "fallback_reason": "index_limit_reached"
        }]}
    }));
    assert_eq!(status["outcome"], "complete_from_index");
    assert_eq!(status["coverage"]["roots"][0]["source"]["stale_entries"], 2);
    assert_eq!(
        status["coverage"]["roots"][0]["fallback_reason"],
        "index_limit_reached"
    );

    let error = json!({"IndexUnavailable": {
        "root": {"path": "/work"},
        "reason": "root_not_covered"
    }});
    assert_eq!(round_trip::<ApiErrorKind>(error.clone()), error);
}

#[test]
fn settings_use_off_or_auto_and_preserve_invalid_updates_for_typed_refusal() {
    let legacy = json!({"record_recent_searches": true});
    let snapshot = round_trip::<quickthorn_api::FindSettingsSnapshot>(legacy);
    assert_eq!(snapshot["use_system_index"], "auto");
    assert!(
        serde_json::from_value::<quickthorn_api::FindSettingsSnapshot>(json!({
            "record_recent_searches": true,
            "use_system_index": "require"
        }))
        .is_err()
    );
    let update = round_trip::<Command>(json!({"UpdateSettings": {
        "use_system_index": "require"
    }}));
    assert_eq!(update["UpdateSettings"]["use_system_index"], "require");
}
