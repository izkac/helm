use quickthorn_api::{JobId, NamedConflictResolution};
use schemars::schema_for;
use serde_json::json;

#[test]
fn named_conflict_resolution_round_trips_with_observed_generation() {
    let resolution = NamedConflictResolution {
        job: JobId::new(7),
        name: "report-v2.docx".to_owned(),
        expected_generation: Some(12),
    };

    let encoded = serde_json::to_value(&resolution).expect("named resolution serializes");
    assert_eq!(
        encoded,
        json!({ "job": 7, "name": "report-v2.docx", "expected_generation": 12 })
    );
    assert_eq!(
        serde_json::from_value::<NamedConflictResolution>(encoded)
            .expect("named resolution deserializes"),
        resolution
    );
}

#[test]
fn named_conflict_resolution_defaults_omitted_or_null_generation() {
    let resolution = NamedConflictResolution {
        job: JobId::new(8),
        name: "report-final.docx".to_owned(),
        expected_generation: None,
    };

    for encoded in [
        json!({ "job": 8, "name": "report-final.docx" }),
        json!({ "job": 8, "name": "report-final.docx", "expected_generation": null }),
        serde_json::to_value(&resolution).expect("unobserved named resolution serializes"),
    ] {
        assert_eq!(
            serde_json::from_value::<NamedConflictResolution>(encoded)
                .expect("omitted or null generation is accepted"),
            resolution
        );
    }
}

#[test]
fn named_conflict_resolution_rejects_apply_to_all_even_when_false() {
    for apply_to_all in [false, true] {
        let error = serde_json::from_value::<NamedConflictResolution>(json!({
            "job": 7,
            "name": "report-v2.docx",
            "apply_to_all": apply_to_all,
        }))
        .expect_err("a supplied name cannot carry apply-to-all");
        assert!(error.to_string().contains("unknown field `apply_to_all`"));
    }
}

#[test]
fn named_conflict_resolution_schema_has_no_policy_or_apply_to_all() {
    let schema = serde_json::to_value(schema_for!(NamedConflictResolution))
        .expect("named resolution schema serializes");
    let properties = schema["properties"]
        .as_object()
        .expect("named resolution is an object");
    let actual_fields: Vec<_> = properties.keys().map(String::as_str).collect();
    assert_eq!(actual_fields, ["expected_generation", "job", "name"]);
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], json!(["job", "name"]));
}
