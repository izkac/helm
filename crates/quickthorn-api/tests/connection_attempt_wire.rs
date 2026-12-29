//! workspace-network-connections task 4.1 — the wire contract for saved
//! records and observable connection attempts.
//!
//! Three things are pinned here, all of them things a frontend branches on:
//!
//! 1. `ConnectionInfo` carries the stable saved-record `id`, and the
//!    `connections.update` argument's optional-on-record fields are a genuine
//!    tri-state (omit = keep, `null` = clear, value = set) — a plain
//!    `Option<String>` cannot express "clear", which is the group-2
//!    carry-over finding this file closes.
//! 2. Attempt snapshots expose the typed stage and the separate
//!    connect/open/save/keychain/folder outcomes, never a secret.
//! 3. The new error kinds are typed variants a caller matches on, not text.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::{
    ApiErrorKind, Command, ConnectionAttemptAction, ConnectionAttemptFailureKind,
    ConnectionAttemptKind, ConnectionAttemptOpen, ConnectionAttemptStage, ConnectionAttemptsResult,
    ConnectionFieldUpdate, ConnectionInfo, ConnectionKind, ConnectionOutcome, KeychainOutcome,
    LocationAvailability, Query, QueryResult, SaveOutcome, TerminalConnectionAttemptInfo,
};
use schemars::schema_for;
use serde_json::{json, Value};

/// `connections.update`'s registered argument shape, exactly as the registry
/// deserializes it. Declared here (not imported from `quickthorn-core`) because this
/// test is about the wire payload a frontend sends, not about core's types.
#[derive(Debug, serde::Deserialize, PartialEq, Eq)]
struct UpdateArgs {
    id: String,
    #[serde(default)]
    nickname: Option<String>,
    #[serde(
        default,
        deserialize_with = "quickthorn_api::deserialize_optional_field_update"
    )]
    remote_root: ConnectionFieldUpdate<String>,
    #[serde(
        default,
        deserialize_with = "quickthorn_api::deserialize_optional_field_update"
    )]
    share: ConnectionFieldUpdate<String>,
}

impl UpdateArgs {
    fn parse(payload: Value) -> Self {
        serde_json::from_value(payload).expect("connections.update args must deserialize")
    }
}

fn sample_info() -> ConnectionInfo {
    ConnectionInfo {
        transport: Default::default(),
        id: "c0a1b2c3d4e5f607".into(),
        nickname: "nas".into(),
        kind: ConnectionKind::Sftp,
        host: "nas.local".into(),
        port: 22,
        username: "alice".into(),
        remote_root: Some("/media".into()),
        auto_reconnect: true,
        share: None,
        location_id: "loc:sftp:alice@nas.local:22/media".into(),
        connected: false,
        availability: LocationAvailability::Unknown,
        credential_present: false,
        auth: Default::default(),
        key_file: None,
    }
}

#[test]
fn connection_info_carries_the_stable_record_id_distinct_from_the_derived_location_id() {
    let info = sample_info();
    let encoded = serde_json::to_value(&info).expect("ConnectionInfo serializes");
    assert_eq!(
        encoded.get("id"),
        Some(&json!("c0a1b2c3d4e5f607")),
        "a saved record must expose its stable id: {encoded}"
    );
    assert_ne!(
        encoded.get("id"),
        encoded.get("location_id"),
        "the saved-record id is a separate namespace from the derived endpoint id \
         (design.md decision 1): {encoded}"
    );
    let back: ConnectionInfo = serde_json::from_value(encoded).expect("ConnectionInfo round-trips");
    assert_eq!(back, info);
}

#[test]
fn connection_info_schema_keeps_the_id_and_never_grows_a_password() {
    let schema = serde_json::to_value(schema_for!(ConnectionInfo)).expect("info schema");
    let properties = schema
        .pointer("/properties")
        .and_then(Value::as_object)
        .expect("ConnectionInfo properties");
    assert!(
        properties.contains_key("id"),
        "ConnectionInfo schema must include the stable record id: {schema}"
    );
    assert!(
        !properties.contains_key("password"),
        "ConnectionInfo must never carry a password field: {schema}"
    );
}

#[test]
fn update_keeps_an_omitted_optional_field() {
    let args = UpdateArgs::parse(json!({ "id": "c1", "nickname": "renamed" }));
    assert_eq!(args.nickname.as_deref(), Some("renamed"));
    assert_eq!(args.remote_root, ConnectionFieldUpdate::Keep);
    assert_eq!(args.share, ConnectionFieldUpdate::Keep);
    assert_eq!(
        args.remote_root.apply(Some("/stored".to_owned())),
        Some("/stored".to_owned()),
        "an omitted field must keep its stored value"
    );
    assert_eq!(
        args.share.apply(Some("Team".to_owned())),
        Some("Team".to_owned()),
        "an omitted field must keep its stored value"
    );
}

#[test]
fn update_clears_an_optional_field_sent_as_null() {
    let args = UpdateArgs::parse(json!({ "id": "c1", "remote_root": null, "share": null }));
    assert_eq!(
        args.remote_root,
        ConnectionFieldUpdate::Clear,
        "an explicit null must be distinguishable from an omitted field"
    );
    assert_eq!(
        args.remote_root.apply(Some("/stored".to_owned())),
        None,
        "null must clear the stored value"
    );
    assert_eq!(args.share.apply(Some("Team".to_owned())), None);
}

#[test]
fn update_sets_an_optional_field_sent_as_a_value() {
    let args = UpdateArgs::parse(json!({ "id": "c1", "remote_root": "/srv", "share": "Docs" }));
    assert_eq!(
        args.remote_root,
        ConnectionFieldUpdate::Set("/srv".to_owned())
    );
    assert_eq!(args.share, ConnectionFieldUpdate::Set("Docs".to_owned()));
    assert_eq!(
        args.remote_root.apply(Some("/stored".to_owned())),
        Some("/srv".to_owned()),
        "a value must replace the stored one"
    );
}

#[test]
fn update_arguments_round_trip_the_three_intents_through_json() {
    // Whatever a caller read must be sendable back unchanged: the field
    // serializer emits the same bare spellings the deserializer accepts.
    let mut args = UpdateArgs::parse(json!({ "id": "c1", "remote_root": "/srv" }));
    let encoded = serde_json::to_value(&UpdateArgsWire {
        id: args.id.clone(),
        remote_root: args.remote_root,
        share: args.share,
    })
    .expect("update args serialize");
    assert_eq!(
        encoded.get("remote_root"),
        Some(&json!("/srv")),
        "a set field must serialize as the bare value: {encoded}"
    );
    assert!(
        encoded.get("share").is_none(),
        "a kept field must stay off the wire entirely: {encoded}"
    );
    let reparsed = UpdateArgs::parse(encoded);
    args.remote_root = ConnectionFieldUpdate::Set("/srv".to_owned());
    args.share = ConnectionFieldUpdate::Keep;
    assert_eq!(reparsed, args);

    let cleared = UpdateArgs::parse(json!({ "id": "c1", "remote_root": null }));
    let wire = UpdateArgsWire {
        id: cleared.id.clone(),
        remote_root: cleared.remote_root,
        share: cleared.share,
    };
    let encoded = serde_json::to_value(&wire).expect("cleared args serialize");
    assert_eq!(
        encoded.get("remote_root"),
        Some(&Value::Null),
        "a cleared field must serialize as null, not disappear: {encoded}"
    );
    assert_eq!(
        UpdateArgs::parse(encoded).remote_root,
        ConnectionFieldUpdate::Clear
    );
}

/// The serializing mirror of [`UpdateArgs`] — same serde attributes the real
/// command argument carries.
#[derive(serde::Serialize)]
struct UpdateArgsWire {
    id: String,
    #[serde(
        skip_serializing_if = "ConnectionFieldUpdate::is_keep",
        serialize_with = "quickthorn_api::serialize_optional_field_update"
    )]
    remote_root: ConnectionFieldUpdate<String>,
    #[serde(
        skip_serializing_if = "ConnectionFieldUpdate::is_keep",
        serialize_with = "quickthorn_api::serialize_optional_field_update"
    )]
    share: ConnectionFieldUpdate<String>,
}

#[test]
fn new_queries_round_trip_through_json_with_their_bounds_and_generation() {
    let list = Query::ConnectionAttempts {
        query: quickthorn_api::ConnectionAttemptWindow {
            offset: 8,
            len: Some(16),
            generation: Some(3),
        },
    };
    let encoded = serde_json::to_value(&list).expect("ConnectionAttempts serializes");
    assert_eq!(
        encoded.pointer("/ConnectionAttempts/query/offset"),
        Some(&json!(8))
    );
    assert_eq!(
        encoded.pointer("/ConnectionAttempts/query/len"),
        Some(&json!(16))
    );
    assert_eq!(
        encoded.pointer("/ConnectionAttempts/query/generation"),
        Some(&json!(3))
    );
    let back: Query = serde_json::from_value(encoded).expect("ConnectionAttempts deserializes");
    assert_eq!(back, list);

    // An omitted `len` must stay omitted (the default is core's, not a
    // fabricated one baked into the wire) and an omitted `generation` must not
    // be read as "the caller is at generation 0".
    let bare: Query = serde_json::from_value(json!({ "ConnectionAttempts": {} }))
        .expect("a bare ConnectionAttempts query deserializes");
    match bare {
        Query::ConnectionAttempts { query } => {
            assert_eq!(query.len, None);
            assert_eq!(query.generation, None);
            assert_eq!(query.offset, 0);
        }
        other => panic!("expected ConnectionAttempts, got {other:?}"),
    }

    let one = Query::ConnectionAttempt {
        attempt: 7,
        generation: Some(11),
    };
    let encoded = serde_json::to_value(&one).expect("ConnectionAttempt serializes");
    assert_eq!(
        encoded.pointer("/ConnectionAttempt/attempt"),
        Some(&json!(7))
    );
    assert_eq!(
        encoded.pointer("/ConnectionAttempt/generation"),
        Some(&json!(11))
    );
    let back: Query = serde_json::from_value(encoded).expect("ConnectionAttempt deserializes");
    assert_eq!(back, one);

    let subscribe = Query::ConnectionAttemptSubscribe { attempt: 7 };
    let back: Query =
        serde_json::from_value(serde_json::to_value(&subscribe).expect("subscribe serializes"))
            .expect("subscribe deserializes");
    assert_eq!(back, subscribe);

    let record = Query::ConnectionRecord { id: "c1".into() };
    let back: Query =
        serde_json::from_value(serde_json::to_value(&record).expect("ConnectionRecord serializes"))
            .expect("ConnectionRecord deserializes");
    assert_eq!(back, record);
}

#[test]
fn attempt_snapshot_round_trips_typed_stage_and_separate_outcomes() {
    let snapshot = quickthorn_api::ConnectionAttemptSnapshot {
        attempt: 4,
        generation: 9,
        registry_generation: 12,
        stage: ConnectionAttemptStage::Opening,
        endpoint: quickthorn_api::ConnectionEndpointInfo {
            transport: Default::default(),
            kind: ConnectionAttemptKind::Sftp,
            host: "nas.local".into(),
            port: 22,
            username: "alice".into(),
            remote_root: Some("/media".into()),
            share: None,
        },
        action: ConnectionAttemptAction::ConnectAndOpen,
        pending: Some(quickthorn_api::PendingConnectionAttemptInfo { subscribers: 2 }),
        terminal: None,
    };
    let encoded = serde_json::to_value(&snapshot).expect("snapshot serializes");
    assert_eq!(encoded.get("stage"), Some(&json!("opening")));
    assert_eq!(
        encoded.get("action"),
        Some(&json!("connect_and_open")),
        "the action must serialize in the same snake_case spelling core uses"
    );
    assert!(
        encoded.get("terminal").is_none(),
        "a pending attempt must not carry a terminal half: {encoded}"
    );
    let back: quickthorn_api::ConnectionAttemptSnapshot =
        serde_json::from_value(encoded).expect("snapshot deserializes");
    assert_eq!(back, snapshot);

    // The settled half: a usable mount whose save failed must be
    // distinguishable from a failed connect — the spec's "Attempt result"
    // scenario — and every outcome is its own typed value.
    let settled = quickthorn_api::ConnectionAttemptSnapshot {
        attempt: 4,
        generation: 9,
        registry_generation: 12,
        stage: ConnectionAttemptStage::Finished,
        endpoint: quickthorn_api::ConnectionEndpointInfo {
            transport: Default::default(),
            kind: ConnectionAttemptKind::Smb,
            host: "nas.local".into(),
            port: 0,
            username: String::new(),
            remote_root: None,
            share: Some("Public".into()),
        },
        action: ConnectionAttemptAction::ConnectAndOpen,
        pending: None,
        terminal: Some(TerminalConnectionAttemptInfo {
            stage: ConnectionAttemptStage::Finished,
            connection: ConnectionOutcome::Connected {
                location: "loc:smb:nas.local/Public".into(),
            },
            open: ConnectionAttemptOpen::IntentStale,
            save: Some(SaveOutcome::Failed {
                reason: "the store is read-only".into(),
            }),
            keychain: Some(KeychainOutcome::Stored),
            folder: None,
        }),
    };
    let encoded = serde_json::to_value(&settled).expect("settled snapshot serializes");
    assert_eq!(
        encoded.pointer("/terminal/connection/outcome"),
        Some(&json!("connected")),
        "the connect half must be tagged so a frontend branches without guessing: {encoded}"
    );
    assert_eq!(
        encoded.pointer("/terminal/save/outcome"),
        Some(&json!("failed"))
    );
    assert_eq!(
        encoded.pointer("/terminal/keychain/outcome"),
        Some(&json!("stored"))
    );
    assert_eq!(
        encoded.pointer("/terminal/open"),
        Some(&json!("intent_stale"))
    );
    let back: quickthorn_api::ConnectionAttemptSnapshot =
        serde_json::from_value(encoded).expect("settled snapshot deserializes");
    assert_eq!(back, settled);
}

#[test]
fn attempt_failure_kinds_cover_every_core_failure_as_its_own_typed_state() {
    // Distinct classes must stay distinct on the wire: "no credential yet" is
    // not "the provider refused", and neither is "the attempt was cancelled".
    let kinds = [
        (
            ConnectionAttemptFailureKind::CredentialsRequired,
            "credentials_required",
        ),
        (ConnectionAttemptFailureKind::Provider, "provider"),
        (
            ConnectionAttemptFailureKind::HostKeyUntrusted,
            "host_key_untrusted",
        ),
        (
            ConnectionAttemptFailureKind::HostKeyMismatch,
            "host_key_mismatch",
        ),
        (ConnectionAttemptFailureKind::OsMount, "os_mount"),
        (
            ConnectionAttemptFailureKind::OsMountMissing,
            "os_mount_missing",
        ),
        (
            ConnectionAttemptFailureKind::AmbiguousMount,
            "ambiguous_mount",
        ),
        (ConnectionAttemptFailureKind::NotConnected, "not_connected"),
        (ConnectionAttemptFailureKind::Deadline, "deadline"),
        (ConnectionAttemptFailureKind::Cancelled, "cancelled"),
    ];
    for (kind, spelling) in kinds {
        assert_eq!(
            serde_json::to_value(kind).expect("failure kind serializes"),
            json!(spelling)
        );
    }
}

#[test]
fn re_anchor_is_data_not_an_error() {
    // Mirrors `CatalogueResult::ReAnchor`: a stale generation answers with a
    // current generation the caller pages against, not a refusal.
    let result = ConnectionAttemptsResult::ReAnchor { generation: 12 };
    let encoded = serde_json::to_value(&result).expect("ReAnchor serializes");
    assert_eq!(encoded.get("status"), Some(&json!("re_anchor")));
    assert_eq!(encoded.get("generation"), Some(&json!(12)));
    let back: ConnectionAttemptsResult =
        serde_json::from_value(encoded).expect("ReAnchor deserializes");
    assert_eq!(back, result);
}

#[test]
fn connection_record_is_a_plain_answer_carrying_the_created_id() {
    let result = QueryResult::ConnectionRecord(Some(sample_info()));
    let encoded = serde_json::to_value(&result).expect("ConnectionRecord result serializes");
    assert_eq!(
        encoded.pointer("/ConnectionRecord/id"),
        Some(&json!("c0a1b2c3d4e5f607")),
        "the created record's id must be observable: {encoded}"
    );
    assert_eq!(
        serde_json::to_value(QueryResult::ConnectionRecord(None)).expect("None serializes"),
        json!({ "ConnectionRecord": null }),
        "an unknown id is absence, not an error"
    );
}

#[test]
fn new_error_kinds_are_typed_variants_not_message_text() {
    // A caller must be able to branch on admission overflow, an oversize
    // window, an unknown attempt, a full subscriber list, and a refused
    // worker spawn — none of them by matching a string.
    let kinds = [
        ApiErrorKind::Busy { limit: 32 },
        ApiErrorKind::ConnectionAttemptEndpointBusy {
            endpoint: "sftp://alice@nas.local:22#/".into(),
        },
        ApiErrorKind::ConnectionAttemptNotFound { attempt: 9 },
        ApiErrorKind::WindowLenExceeded {
            requested: 129,
            max: 128,
        },
        ApiErrorKind::ConnectionAttemptSubscriberLimit {
            attempt: 9,
            limit: 32,
        },
        ApiErrorKind::ConnectionAttemptWorkerSpawn,
    ];
    for kind in kinds {
        let encoded = serde_json::to_value(&kind).expect("error kind serializes");
        let back: ApiErrorKind = serde_json::from_value(encoded).expect("error kind deserializes");
        assert_eq!(back, kind);
    }

    let busy = serde_json::to_value(ApiErrorKind::Busy { limit: 32 }).expect("busy serializes");
    assert_eq!(busy.get("Busy"), Some(&json!({ "limit": 32 })));
    let bounded = serde_json::to_value(ApiErrorKind::WindowLenExceeded {
        requested: 129,
        max: 128,
    })
    .expect("bound serializes");
    assert_eq!(
        bounded.get("WindowLenExceeded"),
        Some(&json!({ "requested": 129, "max": 128 })),
        "the bound refusal must name both the request and the cap: {bounded}"
    );
}

#[test]
fn connection_attempts_changed_event_is_invalidation_shaped() {
    let event = quickthorn_api::Event::ConnectionAttemptsChanged { generation: 12 };
    let encoded = serde_json::to_value(&event).expect("event serializes");
    assert_eq!(
        encoded,
        json!({ "ConnectionAttemptsChanged": { "generation": 12 } }),
        "the event must carry a generation and nothing else: {encoded}"
    );
    let back: quickthorn_api::Event = serde_json::from_value(encoded).expect("event deserializes");
    assert_eq!(back, event);
}

#[test]
fn attempt_window_constants_track_core_bounds() {
    // The wire constants exist so a frontend can page without hard-coding
    // core's numbers; the values are core's, checked here so a change on one
    // side is a test failure rather than a silent drift.
    assert_eq!(quickthorn_api::CONNECTION_ATTEMPT_DEFAULT_WINDOW, 64);
    assert_eq!(quickthorn_api::CONNECTION_ATTEMPT_MAX_WINDOW, 128);
    assert_eq!(quickthorn_api::MAX_CONNECTION_ATTEMPT_PENDING, 32);
    assert_eq!(quickthorn_api::MAX_CONNECTION_ATTEMPT_SUBSCRIBERS, 32);
}

#[test]
fn connections_update_is_still_a_registered_command_id_on_the_wire() {
    // The stable-ID mutation surface stays reachable through the same
    // `Command::Execute` entry point, with the tri-state payload intact.
    let command = Command::Execute {
        binding_chord: None,
        id: "connections.update".into(),
        args: json!({ "id": "c1", "remote_root": null }),
    };
    let encoded = serde_json::to_value(&command).expect("Execute serializes");
    assert_eq!(
        encoded.pointer("/Execute/id"),
        Some(&json!("connections.update"))
    );
    assert_eq!(
        encoded.pointer("/Execute/args/remote_root"),
        Some(&Value::Null)
    );
}
