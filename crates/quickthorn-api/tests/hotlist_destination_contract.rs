//! Bounded hotlist observations carry optional cache-only destination data.
#![allow(clippy::unwrap_used)]
use quickthorn_api::{HotlistEntry, PublicApiSurface};
use serde_json::json;

#[test]
fn hotlist_destination_is_additive_and_legacy_rows_remain_readable() {
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).unwrap();
    assert!(schema["definitions"]["HotlistEntry"]["properties"]["destination"].is_object());
    let legacy = json!({"id":"f1","name":"Archive","path":"/archive",
        "target":{"kind":"local","segments":[{"kind":"text","value":"archive"}]},
        "group_id":null,"alias":null,"quick_key":null});
    let decoded: HotlistEntry = serde_json::from_value(legacy.clone()).unwrap();
    assert!(decoded.bindings.is_empty());
    assert!(serde_json::to_value(decoded).unwrap()["destination"].is_null());
    let destination = json!({"target":legacy["target"],"display":"/archive",
        "editable_text":"/archive/","availability":{"kind":"available"}});
    let mut current = legacy;
    current["destination"] = destination;
    current["bindings"] = json!(["Ctrl+H"]);
    let decoded: HotlistEntry = serde_json::from_value(current.clone()).unwrap();
    assert_eq!(decoded.bindings, ["Ctrl+H"]);
    assert_eq!(serde_json::to_value(decoded).unwrap(), current);
}
