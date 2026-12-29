//! Multi-step undo and redo on the wire: additive `UndoInfo` fields, redo
//! error kinds, the redo route and the `[ops]` settings section.

use quickthorn_api::{
    ApiErrorKind, Command, JobId, OpsSettingsSnapshot, OpsSettingsUpdate, RouteSummary,
    SettingsSnapshot, UndoInfo, UndoStackEntry, UndoState,
};
use schemars::schema_for;
use serde_json::{json, Value};

fn ready_entry(job: u64, label: &str) -> UndoStackEntry {
    UndoStackEntry {
        source_job_id: JobId::new(job),
        operation_label: label.to_owned(),
        available: true,
        reason: None,
    }
}

#[test]
fn undo_info_written_before_redo_still_deserializes() {
    let legacy = json!({"state": "Ready", "source_job_id": 7, "operation_label": "copy"});

    let info: UndoInfo = serde_json::from_value(legacy).expect("legacy undo info deserializes");

    assert_eq!(info.state, UndoState::Ready);
    assert_eq!(info.source_job_id, Some(JobId::new(7)));
    assert_eq!(info.redo_state, UndoState::Empty);
    assert_eq!(info.redo_source_job_id, None);
    assert_eq!(info.redo_disabled_reason, None);
    assert_eq!((info.undo_depth, info.redo_depth), (0, 0));
    assert!(info.undo_stack.is_empty() && info.redo_stack.is_empty());
}

#[test]
fn undo_info_round_trips_redo_fields_and_stack_lists() {
    let barrier = UndoStackEntry {
        source_job_id: JobId::new(3),
        operation_label: "permanent delete".to_owned(),
        available: false,
        reason: Some("Permanent delete cannot be undone".to_owned()),
    };
    let info = UndoInfo {
        state: UndoState::Ready,
        source_job_id: Some(JobId::new(5)),
        operation_label: Some("rename".to_owned()),
        disabled_reason: None,
        redo_state: UndoState::Ready,
        redo_source_job_id: Some(JobId::new(9)),
        redo_operation_label: Some("mkdir".to_owned()),
        redo_disabled_reason: None,
        undo_depth: 2,
        redo_depth: 1,
        undo_stack: vec![ready_entry(5, "rename"), barrier],
        redo_stack: vec![ready_entry(9, "mkdir")],
    };

    let encoded = serde_json::to_value(&info).expect("undo info serializes");
    assert_eq!(encoded.pointer("/redo_state"), Some(&json!("Ready")));
    assert_eq!(
        encoded.pointer("/undo_stack/1/reason"),
        Some(&json!("Permanent delete cannot be undone"))
    );
    assert!(encoded.pointer("/undo_stack/0/reason").is_none());
    assert!(encoded.pointer("/undo_stack/0/receipt").is_none());
    let decoded: UndoInfo = serde_json::from_value(encoded).expect("undo info deserializes");
    assert_eq!(decoded, info);
}

#[test]
fn undo_info_schema_names_redo_and_bounded_stack_fields() {
    let schema = serde_json::to_value(schema_for!(UndoInfo)).expect("undo info schema");
    let properties = schema
        .pointer("/properties")
        .and_then(Value::as_object)
        .expect("undo info properties");
    for field in [
        "redo_state",
        "redo_source_job_id",
        "redo_operation_label",
        "redo_disabled_reason",
        "undo_depth",
        "redo_depth",
        "undo_stack",
        "redo_stack",
    ] {
        assert!(properties.contains_key(field), "UndoInfo lacks {field}");
    }
    let required: Vec<&str> = schema
        .pointer("/required")
        .and_then(Value::as_array)
        .map(|fields| fields.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert_eq!(required, ["state"], "new fields must stay optional");

    let entry = serde_json::to_value(schema_for!(UndoStackEntry)).expect("entry schema");
    let entry_properties = entry
        .pointer("/properties")
        .and_then(Value::as_object)
        .expect("entry properties");
    for field in ["source_job_id", "operation_label", "available", "reason"] {
        assert!(entry_properties.contains_key(field), "entry lacks {field}");
    }
}

#[test]
fn redo_error_kinds_use_their_own_wire_names() {
    for (kind, wire_name) in [
        (ApiErrorKind::RedoEmpty, "RedoEmpty"),
        (ApiErrorKind::RedoBusy, "RedoBusy"),
        (ApiErrorKind::RedoUnsupported, "RedoUnsupported"),
        (ApiErrorKind::RedoStaleState, "RedoStaleState"),
    ] {
        let encoded = serde_json::to_value(&kind).expect("kind serializes");
        assert_eq!(encoded, json!(wire_name));
        assert_eq!(
            serde_json::from_value::<ApiErrorKind>(encoded).expect("kind deserializes"),
            kind
        );
    }
}

#[test]
fn redo_jobs_have_their_own_route_summary() {
    let route = RouteSummary::Redo {
        source_job: JobId::new(11),
    };
    let encoded = serde_json::to_value(&route).expect("route serializes");
    assert_eq!(encoded, json!({"Redo": {"source_job": 11}}));
    assert_eq!(
        serde_json::from_value::<RouteSummary>(encoded).expect("route deserializes"),
        route
    );
}

#[test]
fn global_redo_uses_the_no_argument_execute_shape() {
    let command: Command = serde_json::from_value(
        json!({"Execute": {"binding_chord": null, "id": "file.redo", "args": null}}),
    )
    .expect("redo command deserializes");
    let Command::Execute { id, args, .. } = command else {
        panic!("expected Execute");
    };
    assert_eq!(id, "file.redo");
    assert_eq!(args, Value::Null);
}

#[test]
fn ops_settings_are_additive_on_snapshot_and_update() {
    let defaults = OpsSettingsSnapshot::default();
    let legacy: OpsSettingsSnapshot = serde_json::from_value(json!({})).expect("empty ops");
    assert_eq!(legacy, defaults);
    assert_eq!(
        (defaults.undo_max_steps, defaults.undo_backup_max_mb),
        (20, 512)
    );

    let schema = serde_json::to_value(schema_for!(SettingsSnapshot)).expect("settings schema");
    assert!(schema.pointer("/properties/ops").is_some());
    let required = schema
        .pointer("/required")
        .and_then(Value::as_array)
        .expect("settings required list");
    assert!(!required.contains(&json!("ops")), "ops must be optional");

    let command: Command = serde_json::from_value(
        json!({"UpdateSettings": {"ops": {"undo_max_steps": 5, "undo_backup_max_mb": 64}}}),
    )
    .expect("ops update deserializes");
    let Command::UpdateSettings { dock, .. } = command else {
        panic!("expected UpdateSettings");
    };
    assert_eq!(
        dock.ops,
        Some(OpsSettingsUpdate {
            undo_max_steps: Some(5),
            undo_backup_max_mb: Some(64),
        })
    );
}
