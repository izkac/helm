#![allow(clippy::expect_used)]

use quickthorn_api::{Query, QueryResult, SelectionSummary, TabId};

#[test]
fn selection_summary_query_and_result_round_trip_without_ids() {
    let query = Query::SelectionSummary {
        tab: TabId::new(42),
    };
    let query_json = serde_json::to_value(&query).expect("query serialize");
    assert_eq!(
        query_json,
        serde_json::json!({"SelectionSummary": {"tab": 42}})
    );
    assert_eq!(
        serde_json::from_value::<Query>(query_json).expect("query round trip"),
        query
    );

    let summary = SelectionSummary {
        selected_count: 10_000,
        hidden_selected_count: 3,
        known_bytes: 12_345,
        unknown_size_count: 2,
        revision: 9,
    };
    let result = QueryResult::SelectionSummary(summary.clone());
    let result_json = serde_json::to_value(&result).expect("result serialize");
    let payload = result_json
        .get("SelectionSummary")
        .and_then(|v| v.as_object())
        .expect("SelectionSummary payload");
    assert!(payload.get("ids").is_none());
    assert!(payload.get("names").is_none());
    assert!(payload.get("rows").is_none());
    assert_eq!(payload["selected_count"], 10_000);
    assert_eq!(payload["hidden_selected_count"], 3);
    assert_eq!(payload["known_bytes"], 12_345);
    assert_eq!(payload["unknown_size_count"], 2);
    assert_eq!(payload["revision"], 9);
    assert_eq!(
        serde_json::from_value::<QueryResult>(result_json).expect("result round trip"),
        result
    );
}
