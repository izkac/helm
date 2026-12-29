use quickthorn_api::{ConnectionInfo, ConnectionKind};
use schemars::schema_for;
use serde_json::{json, Value};

#[test]
fn connection_kind_includes_smb() {
    let schema = serde_json::to_value(schema_for!(ConnectionKind)).expect("kind schema");
    let variants: Vec<&str> = schema
        .pointer("/oneOf")
        .and_then(Value::as_array)
        .expect("ConnectionKind schema is a oneOf enum")
        .iter()
        .filter_map(|variant| variant.get("enum").and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(variants, ["ftp", "ftps", "webdav", "sftp", "smb"]);
    let kind: ConnectionKind = serde_json::from_value(json!("smb")).expect("smb deserializes");
    assert_eq!(
        serde_json::to_value(kind).expect("smb serializes"),
        json!("smb")
    );
}

#[test]
fn connection_info_schema_has_optional_share_and_no_password() {
    let schema = serde_json::to_value(schema_for!(ConnectionInfo)).expect("info schema");
    assert!(
        schema.pointer("/properties/share").is_some(),
        "ConnectionInfo must carry optional share, got {schema}"
    );
    assert!(
        schema.pointer("/properties/password").is_none(),
        "ConnectionInfo must not include a password field, got {schema}"
    );
    let required = schema
        .pointer("/required")
        .and_then(Value::as_array)
        .expect("ConnectionInfo required fields");
    assert!(
        !required.iter().any(|field| field == "share"),
        "share must be optional, required={required:?}"
    );
}

#[test]
fn smb_connection_info_round_trips_share_without_secrets() {
    let wire = json!({
        // Every saved record carries its stable id: `connections.update` /
        // `rename` / `forget` and `Query::ConnectionRecord` address it, and a
        // payload without one is not a record this build produces.
        "id": "c0a1b2c3d4e5f607",
        "nickname": "team",
        "kind": "smb",
        "host": "nas.local",
        "port": 445,
        "username": "",
        "auto_reconnect": false,
        "location_id": "loc:smb:nas.local/Team",
        "connected": false,
        "availability": "Unknown",
        "credential_present": false,
        "share": "Team"
    });
    let info: ConnectionInfo =
        serde_json::from_value(wire).expect("SMB ConnectionInfo deserializes");
    assert_eq!(
        serde_json::to_value(info.kind).expect("kind serializes"),
        json!("smb")
    );
    assert!(!info.credential_present);

    let encoded = serde_json::to_value(&info).expect("SMB ConnectionInfo serializes");
    assert_eq!(encoded.get("share"), Some(&json!("Team")));
    assert!(
        encoded.get("password").is_none(),
        "SMB ConnectionInfo must not emit a password field, got {encoded}"
    );
    let round_tripped: ConnectionInfo =
        serde_json::from_value(encoded).expect("SMB ConnectionInfo round-trips");
    assert_eq!(round_tripped, info);
}
