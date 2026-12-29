#![allow(clippy::expect_used)]

use quickthorn_api::{
    BreadcrumbItem, ListingKind, PaneCapacity, PaneChromeSnapshot, ProviderKind, Query,
    QueryResult, SortDirection, SortKey, TabId, VPathRepr,
};

#[test]
fn pane_chrome_dto_round_trips_as_bounded_metadata_only() {
    let snapshot = PaneChromeSnapshot {
        source_id: None,
        path: VPathRepr::from("/one"),
        breadcrumbs: vec![
            BreadcrumbItem {
                label: "/".into(),
                target: VPathRepr::from("/"),
            },
            BreadcrumbItem {
                label: "one".into(),
                target: VPathRepr::from("/one"),
            },
        ],
        provider_kind: ProviderKind::Local,
        provider_label: "Work disk".into(),
        capacity: None,
        sort_key: SortKey::Name,
        sort_direction: SortDirection::Asc,
        filter: Some("*.rs".into()),
        listing_kind: ListingKind::Directory,
        find_results: None,
        saved_folder: None,
        git_revision: None,
    };
    let json = serde_json::to_string(&snapshot).expect("serialize");
    assert!(!json.contains("\"rows\""));
    assert!(!json.contains("\"total\""));
    assert!(!json.contains("\"capacity\""));
    assert_eq!(
        serde_json::from_str::<PaneChromeSnapshot>(&json).expect("round trip"),
        snapshot
    );
}

#[test]
fn pane_chrome_query_and_result_round_trip_on_the_wire() {
    let query = Query::PaneChrome {
        tab: TabId::new(42),
    };
    let query_json = serde_json::to_value(&query).expect("query serialize");
    assert_eq!(query_json, serde_json::json!({"PaneChrome": {"tab": 42}}));
    assert_eq!(
        serde_json::from_value::<Query>(query_json).expect("query round trip"),
        query
    );

    let capacity = PaneCapacity {
        total_bytes: 8 * 1024 * 1024,
        available_bytes: 3 * 1024 * 1024,
    };
    let snapshot = PaneChromeSnapshot {
        source_id: Some(71),
        path: VPathRepr::from("/opaque/background"),
        breadcrumbs: vec![BreadcrumbItem {
            label: "/".into(),
            target: VPathRepr::from("/"),
        }],
        provider_kind: ProviderKind::Virtual,
        provider_label: "Virtual".into(),
        capacity: Some(capacity),
        sort_key: SortKey::Size,
        sort_direction: SortDirection::Desc,
        filter: Some("*.txt".into()),
        listing_kind: ListingKind::Directory,
        find_results: None,
        saved_folder: None,
        git_revision: None,
    };
    let result = QueryResult::PaneChrome(snapshot);
    let result_json = serde_json::to_value(&result).expect("result serialize");
    assert_eq!(
        result_json,
        serde_json::json!({
            "PaneChrome": {
                "source_id": 71,
                "path": "/opaque/background",
                "breadcrumbs": [{"label": "/", "target": "/"}],
                "provider_kind": "Virtual",
                "provider_label": "Virtual",
                "capacity": {
                    "total_bytes": capacity.total_bytes,
                    "available_bytes": capacity.available_bytes
                },
                "sort_key": "Size",
                "sort_direction": "Desc",
                "filter": "*.txt",
                "listing_kind": "directory"
            }
        })
    );
    assert_eq!(
        serde_json::from_value::<QueryResult>(result_json).expect("result round trip"),
        result
    );
}
