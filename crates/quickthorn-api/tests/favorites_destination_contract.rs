//! Destination requests preserve identity, attribution and caller-owned fences.
use quickthorn_api::{Command, PublicApiSurface, Query, QueryResult, TransferDraft};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

#[allow(clippy::expect_used)] // Assertion helper for the wire fixtures below.
fn roundtrip<T: DeserializeOwned + Serialize>(value: Value) {
    let decoded: T = serde_json::from_value(value.clone()).expect("wire fixture decodes");
    assert_eq!(serde_json::to_value(decoded).expect("encode"), value);
}

#[test]
fn legacy_draft_cannot_invent_a_left_pane_origin() {
    let missing = json!({"capture": 7, "operation": "Copy", "count": 3,
        "total_bytes": null, "destination": "/out/"});
    let error = serde_json::from_value::<TransferDraft>(missing)
        .expect_err("missing attribution must require the paired core");
    assert!(error.to_string().contains("origin"));
}

#[test]
fn destination_and_recorded_transfer_wire_fences_roundtrip() {
    let search = json!({"mode":"destination", "generation":42, "text":"Reports",
        "source":"favorites", "offset":2, "len":20, "expected_revision":"search-r3"});
    roundtrip::<Query>(json!({"FolderSearch":{"query":search}}));
    for input in [
        json!({"kind":"favorite","id":"reports-id"}),
        json!({"kind":"search_result","id":"result-id","query":search,"revision":"search-r3"}),
        json!({"kind":"target","target":{"kind":"saved_connection","connection_id":"saved-id","relative_path":"reports"},"source":"favorites"}),
        json!({"kind":"path","text":"/out/report-v2.docx"}),
    ] {
        roundtrip::<Query>(json!({"ResolveTransferDestination":{"query":{
            "input":input,"context":null,"generation":42}}}));
    }
    for source in [
        json!({"kind":"pane","source":{"source_id":19,"pane":"right","tab":2,
            "generation":8,"fallback_index":4}}),
        json!({"kind":"retained","capture":71}),
        json!({"kind":"external","paths":["/src/a","/src/b"]}),
    ] {
        roundtrip::<Query>(json!({"PrepareRecordedTransfer":{"source":source,
            "operation":"Move","destination":"/out/typed-name"}}));
    }
    for origin in [
        json!({"kind":"pane","pane":"right"}),
        json!({"kind":"dropped"}),
    ] {
        roundtrip::<QueryResult>(json!({"TransferDraft":{"capture":71,"operation":"Copy",
            "count":3,"total_bytes":null,"destination":"/out/typed-name","origin":origin}}));
    }
    roundtrip::<Command>(json!({"ConfirmTransfer":{"capture":71,
        "destination":"/out/typed-name","interpretation":"ExactPath"}}));
    for availability in [
        json!({"kind":"available"}),
        json!({"kind":"not_connected","connection_id":"saved-id","label":"Office"}),
        json!({"kind":"needs_repair","reason":"saved connection removed"}),
        json!({"kind":"not_representable"}),
        json!({"kind":"unsupported","reason":"catalogue route"}),
    ] {
        roundtrip::<QueryResult>(json!({"TransferDestination":{"generation":42,
            "favorite_id":"reports-id","result_id":"result-id","destination":{
                "target":{"kind":"saved_connection","connection_id":"saved-id","relative_path":"reports"},
                "display":"Office/reports","editable_text":null,"availability":availability}}}));
    }
}

#[test]
fn typed_destination_and_capture_refusals_preserve_actionable_fields() {
    for kind in [
        json!("NoWorkspace"),
        json!("FavoriteNotFound"),
        json!("FolderTargetStale"),
        json!("FavoriteConflict"),
        json!("HotlistSyntax"),
        json!("HotlistUnsupportedVersion"),
        json!("HotlistIo"),
        json!({"FavoriteLimit":{"field":"window","max":20}}),
        json!({"FavoriteLimit":{"field":"query","max":1024}}),
        json!({"TransferCaptureLimit":{"field":"entries","max":16384}}),
        json!({"TransferCaptureLimit":{"field":"bytes","max":8388608}}),
        json!({"TransferSourceInvalid":{"reason":"not a folder"}}),
        json!("TransferCaptureBusy"),
    ] {
        roundtrip::<quickthorn_api::ApiError>(json!({"kind":kind,"target":"reports-id",
            "reason":"request refused","action":"Refresh and try again"}));
    }
    // Old request payloads retain browse defaults on the new core.
    let legacy: Query =
        serde_json::from_value(json!({"FolderSearch":{"query":{}}})).expect("legacy request");
    let Query::FolderSearch { query } = legacy else {
        panic!("folder search")
    };
    assert_eq!(query.mode, quickthorn_api::FolderSearchMode::Browse);
    assert_eq!(query.generation, 0);
    assert_eq!(query.len, 50);
}

#[test]
fn dropped_add_lifecycle_and_revision_undo_are_on_the_wire() {
    roundtrip::<Query>(json!({"PrepareDroppedFavorite":{"source":{
        "kind":"external","paths":["/folder"]},"intent":"drop-9"}}));
    roundtrip::<Query>(json!({"CancelDroppedFavorite":{"intent":"drop-9"}}));
    roundtrip::<Query>(json!({"ReleaseDroppedFavorite":{"token":9}}));
    roundtrip::<QueryResult>(json!({"DroppedFavoriteDraft":{"token":9,"name":"folder",
        "saved_id":null,"target":{"kind":"local","segments":[{"kind":"text","value":"folder"}]},
        "connection":null}}));
    for result in [
        json!({"DroppedFavoriteCancelled":{"intent":"drop-9"}}),
        json!({"DroppedFavoriteReleased":{"token":9}}),
        json!({"FavoriteMutation":{"revision":"r2","record_id":"new-id","changed":true,"undo_token":"undo-r2"}}),
    ] {
        roundtrip::<QueryResult>(result);
    }
    let add: quickthorn_api::HotlistAddArgs = serde_json::from_value(json!({
        "dropped_folder":9,"expected_revision":"r1","saved_connection_id":"saved-id"
    }))
    .expect("typed hotlist.add arguments");
    let encoded = serde_json::to_value(add).expect("encode add");
    assert_eq!(encoded["dropped_folder"], 9);
    assert_eq!(encoded["expected_revision"], "r1");
    assert_eq!(encoded["saved_connection_id"], "saved-id");
    roundtrip::<quickthorn_api::FavoriteMutationArgs>(json!({"expected_revision":"r2",
        "mutation":{"kind":"undo","token":"undo-r2"}}));

    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).expect("schema");
    for definition in [
        "FolderDestinationArgs",
        "FolderDestinationResolution",
        "FolderDestinationAvailability",
        "RecordedTransferSource",
        "TransferSourceOrigin",
        "DroppedFavoriteDraft",
    ] {
        assert!(
            schema["definitions"].get(definition).is_some(),
            "unreachable {definition}"
        );
    }
    for internal in [
        "entries",
        "sources",
        "scope",
        "routing_revision",
        "probe_revision",
    ] {
        assert!(schema["definitions"]["TransferDraft"]["properties"]
            .get(internal)
            .is_none());
    }
}
