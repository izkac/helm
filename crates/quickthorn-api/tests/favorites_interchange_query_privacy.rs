//! F9/4.1 R1: native hosts all decode the same private import-query boundary.
use quickthorn_api::Query;
use serde_json::{json, Value};

const MARKER: &str = "synthetic_query_boundary_private_4_1";

#[test]
fn interchange_query_payload_errors_identify_safe_fields_without_rejected_values() {
    let uri = format!("sftp://reader:{MARKER}@host/path");
    for variant in ["FavoritesImportPreview", "FavoritesImportConnectionMatches"] {
        let mut cases = vec![(json!(uri), "payload"), (json!([[uri]]), "preview")];
        let base = json!({"preview":"import:c0000000000000000","candidate":"line1"});
        for field in ["preview", "offset", "len"] {
            let mut fields = base.clone();
            fields[field] = if field == "preview" {
                json!([uri])
            } else {
                json!(uri)
            };
            cases.push((fields, field));
        }
        let mut fields = base;
        let field = if variant == "FavoritesImportPreview" {
            "status"
        } else {
            "candidate"
        };
        fields[field] = if field == "status" {
            json!(uri)
        } else {
            json!([uri])
        };
        cases.push((fields, field));
        for (fields, field) in cases {
            let encoded = json!({variant:fields}).to_string();
            let error = serde_json::from_str::<Query>(&encoded)
                .unwrap_err()
                .to_string();
            assert!(!error.contains(MARKER), "{variant}.{field} exposed input");
            assert!(
                error.len() <= 256,
                "{variant}.{field} diagnostic must be bounded"
            );
            assert!(
                error.contains(field),
                "{variant}.{field} needs field/type guidance: {error}"
            );
        }
    }
}

#[test]
fn interchange_query_wire_defaults_unknown_fields_and_duplicate_checks_stay_compatible() {
    for variant in ["FavoritesImportPreview", "FavoritesImportConnectionMatches"] {
        let fields = json!({"preview":"import:c0000000000000000","candidate":"line1","future_field":{"ignored":true}});
        let query: Query = serde_json::from_value(json!({variant:fields})).unwrap();
        let mut expected = json!({"preview":"import:c0000000000000000","offset":0,"len":50});
        if variant == "FavoritesImportPreview" {
            expected["status"] = Value::Null;
        } else {
            expected["candidate"] = json!("line1");
        }
        assert_eq!(
            serde_json::to_value(query).unwrap(),
            json!({variant:expected})
        );
        // Serde's original struct-variant decoder also accepts field sequences.
        let sequence = if variant == "FavoritesImportPreview" {
            json!(["import:c0000000000000000"])
        } else {
            json!(["import:c0000000000000000", "line1"])
        };
        let query: Query = serde_json::from_value(json!({variant:sequence})).unwrap();
        assert_eq!(
            serde_json::to_value(query).unwrap(),
            json!({variant:expected})
        );
        let duplicate = format!(
            "{{\"{variant}\":{{\"preview\":\"p\",\"candidate\":\"line1\",\"len\":1,\"len\":2}}}}"
        );
        assert!(serde_json::from_str::<Query>(&duplicate).is_err());
    }
    let error = serde_json::from_str::<Query>(r#"{"Favorite":{"id":42}}"#)
        .unwrap_err()
        .to_string();
    assert!(error.contains("42") && error.contains("string"), "{error}");
}
