//! F9/4.1: documented bounds must survive schema generation.
#[test]
fn import_override_schema_exposes_name_and_value_budgets() {
    let schema = serde_json::to_value(schemars::schema_for!(
        quickthorn_api::FavoritesImportOptions
    ))
    .unwrap();
    let variables = &schema["properties"]["variables"];
    assert_eq!(variables["propertyNames"]["maxLength"], 65536);
    assert_eq!(variables["additionalProperties"]["maxLength"], 4096);
    assert_eq!(variables["maxProperties"], 32);
}
