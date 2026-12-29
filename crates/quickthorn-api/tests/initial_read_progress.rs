use quickthorn_api::{PublicApiSurface, WindowResult};
use serde_json::json;

#[test]
fn initial_folder_loading_is_additive_and_zero_is_active_progress() {
    let legacy = json!({"rows": [], "total": 0, "generation": 1, "cursor_index": null,
        "complete": false, "enumeration_phase": "Streaming", "listing_error": null});
    let old: WindowResult = serde_json::from_value(legacy.clone()).expect("legacy window");
    assert_eq!(old.initial_read_count, None);
    assert!(serde_json::to_value(old)
        .expect("window")
        .get("initial_read_count")
        .is_none());
    let mut current = legacy;
    current["initial_read_count"] = json!(0);
    let window: WindowResult = serde_json::from_value(current).expect("initial window");
    assert_eq!(window.initial_read_count, Some(0));
    assert_eq!(
        serde_json::to_value(window).expect("window")["initial_read_count"],
        0
    );
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).expect("schema");
    assert!(schema["definitions"]["WindowResult"]["properties"]["initial_read_count"].is_object());
    assert!(!schema["definitions"]["WindowResult"]["required"]
        .as_array()
        .expect("required")
        .contains(&json!("initial_read_count")));
}
