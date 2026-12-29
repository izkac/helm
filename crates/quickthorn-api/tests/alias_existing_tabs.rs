use quickthorn_api::ResolvedAliasPath;
use serde_json::json;

#[test]
fn alias_existing_tabs_roundtrip_and_legacy_omission() {
    let legacy = json!({"text":"@proj","alias":"proj","favorite_id":"project","label":"Project","rest":"","target":{"kind":"local","segments":[]},"display":"/","bare":true,"directory_intent":false,"store_revision":"7"});
    let resolution: ResolvedAliasPath = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(resolution).unwrap(), legacy);
    let mut explicit_empty = legacy.clone();
    explicit_empty["existing_tabs"] = json!([]);
    let resolution: ResolvedAliasPath = serde_json::from_value(explicit_empty).unwrap();
    assert_eq!(serde_json::to_value(resolution).unwrap(), legacy);
    let mut observed = legacy;
    observed["existing_tabs"] = json!([{"pane":"right","tab":42,"route_generation":9}]);
    let resolution: ResolvedAliasPath = serde_json::from_value(observed.clone()).unwrap();
    assert_eq!(serde_json::to_value(resolution).unwrap(), observed);
}
