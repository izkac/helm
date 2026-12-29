use quickthorn_api::{
    DiscoveredKind, DiscoveredLocationCandidate, DiscoveredLocations, DiscoveryError, Query,
    QueryResult,
};
use serde_json::json;

#[test]
fn discovered_locations_round_trip_keeps_typed_candidates_and_partial_errors() {
    let snapshot = DiscoveredLocations {
        candidates: vec![
            DiscoveredLocationCandidate {
                instance_name: "dev-box".into(),
                service_type: "_sftp-ssh._tcp.local.".into(),
                host: "dev-box.local.".into(),
                port: 22,
                kind: DiscoveredKind::Sftp,
                location_id: None,
                hint: "Connect with SFTP".into(),
            },
            DiscoveredLocationCandidate {
                instance_name: "office-nas".into(),
                service_type: "_smb._tcp.local.".into(),
                host: "nas.local.".into(),
                port: 445,
                kind: DiscoveredKind::Smb,
                location_id: Some("loc:/mnt/office-nas".into()),
                hint: "Open mounted share".into(),
            },
            DiscoveredLocationCandidate {
                instance_name: "archive-volume".into(),
                service_type: "os-volume".into(),
                host: "archive.local.".into(),
                port: 2049,
                kind: DiscoveredKind::OsMount,
                location_id: None,
                hint: "Open the mounted volume".into(),
            },
            DiscoveredLocationCandidate {
                instance_name: "lab-appliance".into(),
                service_type: "_quickthorn-external._tcp.local.".into(),
                host: "lab-appliance.local.".into(),
                port: 9443,
                kind: DiscoveredKind::External,
                location_id: None,
                hint: "Review this external service".into(),
            },
        ],
        errors: vec![DiscoveryError {
            service_type: "_smb._tcp.local.".into(),
            reason: "browse refused".into(),
        }],
    };

    assert_eq!(
        serde_json::to_value(Query::DiscoveredLocations).expect("query serializes"),
        json!("DiscoveredLocations")
    );

    let result = QueryResult::DiscoveredLocations(snapshot.clone());
    let value = serde_json::to_value(&result).expect("result serializes");
    assert_eq!(
        value.pointer("/DiscoveredLocations/candidates/0/kind"),
        Some(&json!("sftp"))
    );
    assert_eq!(
        value.pointer("/DiscoveredLocations/candidates/1/location_id"),
        Some(&json!("loc:/mnt/office-nas"))
    );
    assert_eq!(
        value.pointer("/DiscoveredLocations/candidates/2"),
        Some(&json!({
            "instance_name": "archive-volume",
            "service_type": "os-volume",
            "host": "archive.local.",
            "port": 2049,
            "kind": "os_mount",
            "hint": "Open the mounted volume"
        }))
    );
    assert_eq!(
        value.pointer("/DiscoveredLocations/candidates/3"),
        Some(&json!({
            "instance_name": "lab-appliance",
            "service_type": "_quickthorn-external._tcp.local.",
            "host": "lab-appliance.local.",
            "port": 9443,
            "kind": "external",
            "hint": "Review this external service"
        }))
    );
    assert_eq!(
        value.pointer("/DiscoveredLocations/errors/0/reason"),
        Some(&json!("browse refused"))
    );
    let candidates = value
        .pointer("/DiscoveredLocations/candidates")
        .and_then(serde_json::Value::as_array)
        .expect("serialized candidates");
    for candidate in candidates {
        let fields = candidate.as_object().expect("candidate object");
        assert!(
            !fields.keys().any(|field| matches!(
                field.as_str(),
                "password" | "credential" | "credentials" | "secret" | "token" | "username"
            )),
            "discovery candidates must carry no secret fields: {fields:?}"
        );
    }

    let round_tripped: QueryResult = serde_json::from_value(value).expect("result deserializes");
    assert_eq!(round_tripped, result);
}
