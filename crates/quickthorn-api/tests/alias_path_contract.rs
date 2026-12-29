//! Alias wire values retain typed identity and the preview fence.
#![allow(clippy::expect_used)]
use quickthorn_api::{ApiErrorKind, Command, FolderSearchArgs, PublicApiSurface, QueryResult};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

fn roundtrip<T: DeserializeOwned + Serialize>(value: Value) {
    let decoded: T = serde_json::from_value(value.clone()).expect("alias wire fixture decodes");
    assert_eq!(serde_json::to_value(decoded).expect("encode"), value);
}

fn target() -> Value {
    json!({"kind":"saved_connection","connection_id":"office","relative_path":"logs/today"})
}

fn resolution() -> Value {
    json!({"text":"@Logs/today/","alias":"Logs","favorite_id":"logs-id","label":"Logs",
        "rest":"today/","target":target(),"display":"Office/logs/today",
        "connection_label":"Office","directory_intent":true,"bare":false,"store_revision":"r7"})
}

#[test]
fn alias_preview_and_transfer_preserve_identity_and_expectation() {
    let expectation = json!({"text":"@Logs/today/","store_revision":"r7","target":target(),
        "directory_intent":true,"bare":false});
    roundtrip::<Command>(
        json!({"ConfirmTransfer":{"capture":71,"destination":"@Logs/today/",
        "interpretation":"Directory","alias_expectation":expectation}}),
    );
    roundtrip::<QueryResult>(json!({"FolderDestination":{"target":target(),
        "path":"Office/logs/today","source":"favorites","alias":resolution()}}));
    roundtrip::<QueryResult>(
        json!({"TransferValidation":{"capture":71,"destination":"@Logs/today/",
        "interpretation":"Directory","resolved_destination":"Office/logs/today","refusal":null,
        "alias":resolution()}}),
    );
}

#[test]
fn alias_errors_and_fresh_stale_outcome_roundtrip() {
    let unknown = json!({"kind":"unknown_alias","text":"@lo","entered_name":"lo",
        "suggestions":[{"favorite_id":"logs-id","alias":"logs","label":"Logs"},
        {"favorite_id":"local-id","label":"lo"}],"literal_hint":"./@lo"});
    let mut errors = vec![
        unknown.clone(),
        json!({"kind":"target_needs_repair","text":"@old","favorite_id":"old-id","cause":"connection removed"}),
        json!({"kind":"not_a_folder_destination","text":"@pair","favorite_id":"pair-id"}),
        json!({"kind":"stale_resolution","text":"@lo","expected_revision":"r6","current_revision":"r7",
            "current":{"kind":"error","error":unknown}}),
        json!({"kind":"stale_resolution","text":"@Logs/today/","expected_revision":"r6","current_revision":"r7",
            "current":{"kind":"resolved","resolution":resolution()}}),
    ];
    for kind in ["local_only", "not_connected"] {
        errors.push(json!({"kind":kind,"text":"@Logs","alias":"Logs","connection_id":"office","connection_label":"Office"}));
    }
    for cause in [
        "no_store",
        "load_failed",
        "no_valid_revision",
        "migration_required",
    ] {
        errors.push(json!({"kind":"alias_unavailable","text":"@Logs","cause":cause}));
    }
    for reason in [
        "empty",
        "too_long",
        "forbidden_character",
        "escapes_target",
        "unsupported_separator",
    ] {
        errors.push(json!({"kind":"invalid_alias_path","text":"@bad","reason":reason}));
    }
    for error in errors {
        roundtrip::<ApiErrorKind>(json!({"AliasPath":{"error":error}}));
    }
}

#[test]
fn alias_observation_completion_is_reachable_from_public_schema() {
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).expect("schema");
    for name in [
        "ResolvedAliasPath",
        "AliasPathExpectation",
        "AliasSuggestion",
        "AliasPathOutcome",
        "AliasPathError",
        "AliasCompletion",
        "AliasCompletionWindow",
        "FolderEntryObservation",
        "AliasTokenObservation",
        "AliasPathInvalidReason",
        "AliasUnavailableCause",
        "FindAliasExpectation",
    ] {
        assert!(
            schema["definitions"].get(name).is_some(),
            "unreachable {name}"
        );
    }
    let legacy: FolderSearchArgs = serde_json::from_value(json!({})).expect("legacy search");
    assert_eq!(legacy.alias_len, 20);
    let encoded = serde_json::to_value(legacy).expect("encode");
    assert_eq!(encoded["len"], 50);
    assert!(
        encoded.get("alias_len").is_none(),
        "default does not change legacy wire output"
    );
    assert_eq!(
        schema["definitions"]["FolderSearchArgs"]["properties"]["alias_len"]["minimum"],
        1.0
    );
    assert_eq!(
        schema["definitions"]["FolderSearchArgs"]["properties"]["alias_len"]["maximum"],
        50.0
    );
    let explicit: FolderSearchArgs =
        serde_json::from_value(json!({"alias_len":49})).expect("alias bound");
    assert_eq!(
        serde_json::to_value(explicit).expect("encode")["alias_len"],
        49
    );
}

#[test]
fn alias_folder_observation_keeps_bounded_completion_payload() {
    let value = json!({"FolderSearch":{"mode":"browse","generation":8,"path_input":true,
        "revision":"search-7","store_revision":"r7","offset":0,"total":0,"rows":[],
        "diagnostic":null,"more":false,"text":"@Logs/today/","source":"all","quick_keys":[],
        "entry":{"kind":"alias","outcome":{"kind":"resolved","resolution":resolution()},
            "completions":{"rows":[{"alias":"Logs","favorite_id":"logs-id","label":"Logs",
                "display":"Office/logs","insert_text":"@Logs/"}],"more":false,"store_revision":"r7"}}}});
    let decoded: QueryResult = serde_json::from_value(value.clone()).expect("observation decodes");
    let encoded = serde_json::to_value(decoded).expect("encode");
    assert_eq!(
        encoded["FolderSearch"]["entry"],
        value["FolderSearch"]["entry"]
    );
}
