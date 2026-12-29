use quickthorn_api::{
    ConnectionInfo, ConnectionKind, LocationAvailability, LocationInfo, LocationKind, VPathRepr,
};
use schemars::schema_for;
use serde_json::json;

#[test]
fn availability_has_exact_schema_and_serde_variants() {
    assert_eq!(
        serde_json::to_value(LocationAvailability::Available).unwrap(),
        json!("Available")
    );
    assert_eq!(
        serde_json::to_value(LocationAvailability::Unavailable).unwrap(),
        json!("Unavailable")
    );
    assert_eq!(
        serde_json::to_value(LocationAvailability::Unknown).unwrap(),
        json!("Unknown")
    );

    let schema = serde_json::to_value(schema_for!(LocationAvailability)).unwrap();
    assert_eq!(
        schema.pointer("/enum"),
        Some(&json!(["Available", "Unavailable", "Unknown"]))
    );
    assert!(serde_json::from_value::<LocationAvailability>(json!("Offline")).is_err());
}

#[test]
fn location_and_connection_keep_availability_separate_from_action_facts() {
    let location = LocationInfo {
        transport: Default::default(),
        id: "loc:sftp:alice@nas:22/".into(),
        label: "alice@nas:22".into(),
        kind: LocationKind::Remote,
        root: VPathRepr::from("/remote/sftp/nas/22/alice"),
        availability: LocationAvailability::Available,
        total_bytes: None,
        available_bytes: None,
        smb_identity: None,
        capabilities: None,
    };
    let connection = ConnectionInfo {
        transport: Default::default(),
        id: "c0a1b2c3d4e5f607".into(),
        nickname: "nas".into(),
        kind: ConnectionKind::Sftp,
        host: "nas".into(),
        port: 22,
        username: "alice".into(),
        remote_root: Some("/".into()),
        auto_reconnect: false,
        share: None,
        location_id: location.id.clone(),
        connected: true,
        availability: LocationAvailability::Available,
        credential_present: true,
        auth: Default::default(),
        key_file: None,
    };

    let value = serde_json::to_value((&location, &connection)).unwrap();
    assert_eq!(value.pointer("/0/availability"), Some(&json!("Available")));
    assert_eq!(value.pointer("/1/location_id"), Some(&json!(location.id)));
    assert_eq!(value.pointer("/1/connected"), Some(&json!(true)));
    assert!(value.pointer("/1/share").is_none());
    assert!(value.pointer("/1/action").is_none());
    assert!(value.pointer("/1/offline").is_none());
}
