use quickthorn_api::{Query, QueryResult, SmbMountAssistance, SmbMountAssistanceRequest};
use schemars::schema_for;
use serde_json::{json, Value};

#[test]
fn smb_mount_assistance_query_and_result_have_exact_non_secret_wire_shapes() {
    let query = Query::SmbMountAssistance(SmbMountAssistanceRequest {
        host: "nas.local".into(),
        share: "Team Files".into(),
    });
    let encoded_query = serde_json::to_value(&query).expect("assistance query serializes");
    assert_eq!(
        encoded_query,
        json!({
            "SmbMountAssistance": {
                "host": "nas.local",
                "share": "Team Files"
            }
        })
    );
    assert_eq!(
        serde_json::from_value::<Query>(encoded_query).expect("assistance query deserializes"),
        query
    );

    let assistance = SmbMountAssistance {
        os: "linux".into(),
        url: "smb://nas.local/Team%20Files".into(),
        command: "gio mount 'smb://nas.local/Team%20Files'".into(),
    };
    let result = QueryResult::SmbMountAssistance(assistance.clone());
    let encoded_result = serde_json::to_value(&result).expect("assistance result serializes");
    assert_eq!(
        encoded_result,
        json!({
            "SmbMountAssistance": {
                "os": "linux",
                "url": "smb://nas.local/Team%20Files",
                "command": "gio mount 'smb://nas.local/Team%20Files'"
            }
        })
    );
    assert_eq!(
        serde_json::from_value::<QueryResult>(encoded_result)
            .expect("assistance result deserializes"),
        result
    );

    let schema = serde_json::to_value(schema_for!(SmbMountAssistance))
        .expect("assistance schema serializes");
    let properties = schema
        .pointer("/properties")
        .and_then(Value::as_object)
        .expect("assistance schema has object properties");
    let mut property_names: Vec<_> = properties.keys().map(String::as_str).collect();
    property_names.sort_unstable();
    assert_eq!(property_names, ["command", "os", "url"]);
}

#[test]
fn smb_mount_assistance_rejects_unknown_fields_and_closes_both_schemas() {
    let query_with_password = json!({
        "SmbMountAssistance": {
            "host": "nas.local",
            "share": "Team Files",
            "password": "must-not-cross-the-wire"
        }
    });
    assert!(
        serde_json::from_value::<Query>(query_with_password).is_err(),
        "the request must reject a credential field instead of discarding it"
    );

    let result_with_credential = json!({
        "SmbMountAssistance": {
            "os": "linux",
            "url": "smb://nas.local/Team%20Files",
            "command": "gio mount 'smb://nas.local/Team%20Files'",
            "credential": "must-not-cross-the-wire"
        }
    });
    assert!(
        serde_json::from_value::<QueryResult>(result_with_credential).is_err(),
        "the result must reject a credential field instead of discarding it"
    );

    let query_schema = serde_json::to_value(schema_for!(Query)).expect("query schema serializes");
    let request_schema = find_object_schema(&query_schema, &["host", "share"])
        .expect("query schema contains the SMB assistance request object");
    assert_eq!(
        request_schema.get("additionalProperties"),
        Some(&json!(false)),
        "the request schema must reject fields other than host and share"
    );

    let result_schema = serde_json::to_value(schema_for!(SmbMountAssistance))
        .expect("assistance result schema serializes");
    assert_eq!(
        result_schema.get("additionalProperties"),
        Some(&json!(false)),
        "the result schema must reject fields other than os, url, and command"
    );
}

fn find_object_schema<'a>(value: &'a Value, expected_properties: &[&str]) -> Option<&'a Value> {
    if let Some(properties) = value.get("properties").and_then(Value::as_object) {
        let mut actual: Vec<_> = properties.keys().map(String::as_str).collect();
        actual.sort_unstable();
        let mut expected = expected_properties.to_vec();
        expected.sort_unstable();
        if actual == expected {
            return Some(value);
        }
    }

    match value {
        Value::Array(values) => values
            .iter()
            .find_map(|child| find_object_schema(child, expected_properties)),
        Value::Object(values) => values
            .values()
            .find_map(|child| find_object_schema(child, expected_properties)),
        _ => None,
    }
}
