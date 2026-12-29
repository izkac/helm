use serde_json::json;
#[test]
fn transfer_preview_retains_optional_displayed_alias_identity_without_changing_legacy_wire() {
    let plain = json!({"ValidateTransfer":{"capture":7,"destination":"/out"}});
    let query: quickthorn_api::Query = serde_json::from_value(plain.clone()).unwrap();
    assert_eq!(serde_json::to_value(query).unwrap(), plain);
    let fenced = json!({"ValidateTransfer":{"capture":7,"destination":"@archive/n�/","alias_expectation":{"text":"@archive/n�/","store_revision":"8","target":{"kind":"local","segments":[{"kind":"native","encoding":"unix_bytes","hex":"6eff"}]},"bare":false,"directory_intent":true}}});
    let query: quickthorn_api::Query = serde_json::from_value(fenced.clone()).unwrap();
    assert_eq!(serde_json::to_value(query).unwrap(), fenced);
}
