//! F7 additive observation and relocation wire contracts.
use quickthorn_api::{
    FolderOpenResult, HotlistEntry, HotlistRelocateArgs, PublicApiSurface, QueryResult,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

#[allow(clippy::expect_used)]
fn roundtrip<T: DeserializeOwned + Serialize>(value: Value) {
    let decoded: T = serde_json::from_value(value.clone()).expect("wire decodes");
    assert_eq!(serde_json::to_value(decoded).expect("wire encodes"), value);
}
fn open() -> Value {
    json!({"intent":"open-7","status":"pending","tab":null,"error":null,"connection_attempt":19})
}
fn entry() -> Value {
    json!({"id":"favorite","name":"Folder","path":"/folder","target":{"kind":"local","segments":[{"kind":"text","value":"folder"}]},"group_id":null,"alias":null,"quick_key":null,"bindings":[],"destination":null})
}

#[test]
fn recorded_favorite_observations_are_additive_closed_and_public() {
    roundtrip::<HotlistEntry>(entry());
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).expect("schema");
    assert!(
        schema["properties"]
            .get("query_result_favorite_relocation")
            .is_some(),
        "real relocation response is missing from the populated public API inventory"
    );
    for definition in [
        "FavoriteHealthObservation",
        "FavoriteIdentityStatus",
        "FavoriteIdentityUnsupportedReason",
        "HotlistRelocateArgs",
        "FavoriteRelocationObservation",
        "HotlistRelocateResult",
    ] {
        assert!(
            schema["definitions"].get(definition).is_some(),
            "missing {definition}"
        );
    }
    for status in [
        json!({"status":"recorded"}),
        json!({"status":"not_yet_recorded"}),
        json!({"status":"not_applicable"}),
    ]
    .into_iter()
    .chain(
        [
            "file_system",
            "network_volume",
            "no_volume_key",
            "no_reuse_guard",
            "not_a_folder",
            "access_denied",
            "non_local_route",
            "foreign_platform",
        ]
        .map(|reason| json!({"status":"unsupported","reason":reason})),
    ) {
        let mut row = entry();
        row["identity"] = status;
        row["health"] = json!({"last_failure":"2026-11-14","last_failure_cause":"access_denied","last_outcome":"failure"});
        roundtrip::<HotlistEntry>(row);
    }
    for identity in [
        json!({"status":"future"}),
        json!({"status":"unsupported","reason":"future"}),
        json!({"status":"recorded","volume":"secret"}),
    ] {
        let mut row = entry();
        row["identity"] = identity;
        assert!(serde_json::from_value::<HotlistEntry>(row).is_err());
    }
    let mut row = entry();
    row["health"] =
        json!({"last_failure":"2026-11-14","last_failure_cause":"future","last_outcome":"failure"});
    assert!(serde_json::from_value::<HotlistEntry>(row).is_err());
}

#[test]
fn relocation_lookup_confirmation_and_nested_outcomes_roundtrip_without_path_authority() {
    roundtrip::<FolderOpenResult>(open());
    let favorite_id = "favorite";
    let token = "0123456789abcdef0123456789abcdef";
    let expires_at = "2026-11-14T12:05:00Z";
    let mut offers = vec![
        json!({"status":"offered","favorite_id":favorite_id,"candidate":"/moved/folder","token":token,"expires_at":expires_at}),
        json!({"status":"not_found","favorite_id":favorite_id,"limited_coverage":true}),
    ];
    offers.extend(
        [
            "in_trash",
            "ambiguous",
            "volume_unavailable",
            "volume_mismatch",
            "timed_out",
            "busy",
        ]
        .map(|status| json!({"status":status,"favorite_id":favorite_id})),
    );
    for offer in offers {
        let mut result = open();
        result["relocation"] = offer;
        roundtrip::<FolderOpenResult>(result.clone());
        result["relocation"]["status"] = json!("future");
        assert!(serde_json::from_value::<FolderOpenResult>(result).is_err());
    }
    for choice in ["update_and_open", "open_once"] {
        let args = json!({"id":favorite_id,"token":token,"choice":choice,"expected_revision":"7:0123456789abcdef"});
        roundtrip::<HotlistRelocateArgs>(args.clone());
        let mut untrusted = args;
        untrusted["candidate"] = json!("/client/authority");
        assert!(serde_json::from_value::<HotlistRelocateArgs>(untrusted).is_err());
    }
    let error = json!({"kind":"FavoriteConflict","target":null,"reason":"actual revision","action":"Refresh"});
    let mut results = vec![
        json!({"status":"updated","mutation":{"revision":"8:0123456789abcdef","record_id":favorite_id,"changed":true,"undo_token":"undo-8"},"open":open()}),
        json!({"status":"open_once","open":open()}),
        json!({"status":"revision_conflict","error":error,"open_once_available":true,"expires_at":expires_at}),
        json!({"status":"verification_failed","error":error}),
    ];
    results.extend(
        [
            "unknown_token",
            "expired",
            "target_changed",
            "candidate_changed",
            "superseded",
            "context_changed",
        ]
        .map(|reason| json!({"status":"stale_offer","reason":reason})),
    );
    for status in ["opened", "failed", "stale"] {
        let mut nested = open();
        nested["status"] = json!(status);
        nested["tab"] = json!(7);
        if status == "failed" {
            nested["error"] = json!({"kind":"Vfs","target":"/moved/folder","reason":"listing failed","action":null});
        }
        results.push(json!({"status":"updated","mutation":{"revision":"8:0123456789abcdef","record_id":favorite_id,"changed":true,"undo_token":"undo-8"},"open":nested}));
    }
    for result in results {
        roundtrip::<QueryResult>(json!({"FavoriteRelocation":result}));
    }
    for result in [
        json!({"status":"future"}),
        json!({"status":"stale_offer","reason":"future"}),
    ] {
        assert!(
            serde_json::from_value::<QueryResult>(json!({"FavoriteRelocation":result})).is_err()
        );
    }
}

#[test]
fn old_search_pair_and_quick_menu_rows_default_observations_absent() {
    let target = entry()["target"].clone();
    let search: quickthorn_api::FolderSearchRow = serde_json::from_value(json!({
        "availability":{"kind":"ready"},"id":"row","name":"Folder","path":"/folder","target":target,
        "favorite_id":"favorite","group":null,"quick_key":null,"recent":false,"existing_tabs":[],"switch_tab":null
    })).expect("old search row");
    let side = |side: &str| json!({"side":side,"path":"/folder","target":target,"availability":{"kind":"ready"}});
    let pair: quickthorn_api::FolderSearchPairRow = serde_json::from_value(json!({
        "id":"pair","name":"Pair","alias":null,"group":null,"quick_key":null,"left":side("left"),"right":side("right")
    })).expect("old pair row");
    let quick: quickthorn_api::FolderQuickMenuRow = serde_json::from_value(json!({
        "id":"row","name":"Folder","path":"/folder","target":target,"favorite_id":"favorite","source":"favorites","quick_key":null,"availability":{"kind":"ready"}
    })).expect("old menu row");
    for row in [
        serde_json::to_value(search).expect("search"),
        serde_json::to_value(pair).expect("pair"),
        serde_json::to_value(quick).expect("menu"),
    ] {
        assert!(row.get("health").is_none());
        assert!(row.get("identity").is_none());
    }
}

#[test]
fn health_wire_requires_recorded_events_and_paired_failure() {
    for health in [
        json!({"last_outcome":"success"}),
        json!({"last_failure":"2026-11-14","last_outcome":"failure"}),
        json!({"last_failure_cause":"not_found","last_outcome":"failure"}),
        json!({"last_success":"2026-11-14"}),
        json!({"last_success":"2026-11-14","last_outcome":"future"}),
    ] {
        let mut row = entry();
        row["health"] = health.clone();
        assert!(
            serde_json::from_value::<HotlistEntry>(row).is_err(),
            "invalid health accepted: {health}"
        );
    }
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).expect("schema");
    let health = &schema["definitions"]["FavoriteHealthObservation"];
    assert_eq!(
        health["dependencies"]["last_failure"],
        json!(["last_failure_cause"])
    );
    assert_eq!(
        health["dependencies"]["last_failure_cause"],
        json!(["last_failure"])
    );
    assert_eq!(
        health["anyOf"],
        json!([{"required":["last_success"]},{"required":["last_failure"]}])
    );
    assert_eq!(health["properties"]["last_failure"]["type"], "string");
    assert_eq!(health["properties"]["last_failure"]["format"], "date");
    assert_eq!(
        health["properties"]["last_failure_cause"]["$ref"],
        "#/definitions/FavoriteFailureCause"
    );
}
