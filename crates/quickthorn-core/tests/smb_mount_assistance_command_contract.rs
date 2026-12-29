use quickthorn_core::{phase2a_commands, Category, LocationsOpenSmbAssistArgs};
use serde_json::{json, Value};

#[test]
fn open_smb_assist_is_registered_with_host_share_and_optional_pane() {
    let command = phase2a_commands()
        .into_iter()
        .find(|meta| meta.id.as_str() == "locations.open_smb_assist")
        .expect("locations.open_smb_assist must be registered");

    assert_eq!(command.title, "Open SMB Share with OS");
    assert_eq!(command.category, Category::Navigation);
    assert_eq!(command.default_binding, None);

    let expected = schemars::gen::SchemaGenerator::default()
        .into_root_schema_for::<LocationsOpenSmbAssistArgs>();
    assert_eq!(command.args_schema, expected);

    let schema = serde_json::to_value(&command.args_schema).expect("command schema serializes");
    let properties = schema
        .pointer("/schema/properties")
        .or_else(|| schema.pointer("/properties"))
        .and_then(Value::as_object)
        .expect("command args schema has object properties");
    let mut property_names: Vec<_> = properties.keys().map(String::as_str).collect();
    property_names.sort_unstable();
    assert_eq!(property_names, ["host", "pane", "share"]);

    assert!(
        serde_json::from_value::<LocationsOpenSmbAssistArgs>(json!({
            "host": "nas.local",
            "share": "Team Files",
            "url": "smb://attacker.invalid/other"
        }))
        .is_err(),
        "an arbitrary URL must not fit the registered host/share/pane arguments"
    );

    let parsed = serde_json::from_value::<LocationsOpenSmbAssistArgs>(json!({
        "host": "nas.local",
        "share": "Team Files",
        "pane": "left"
    }))
    .expect("host+share+pane=left must deserialize");
    assert_eq!(parsed.pane, Some(quickthorn_core::PaneSide::Left));
}
