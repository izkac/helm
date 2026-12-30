use quickthorn_api::*;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(
    value: &T,
) -> Result<(), serde_json::Error> {
    let encoded = serde_json::to_value(value)?;
    assert_eq!(&serde_json::from_value::<T>(encoded)?, value);
    Ok(())
}

#[test]
fn quick_access_schema_records_projection_bounds_without_capping_bindings() {
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).expect("schema");
    // Favorites and project places only: no recent or suggested section.
    let kinds: Vec<_> = schema["definitions"]["FolderQuickMenuSection"]["oneOf"]
        .as_array()
        .expect("sections")
        .iter()
        .map(|section| section["properties"]["kind"]["enum"][0].clone())
        .collect();
    assert_eq!(kinds, ["project", "ungrouped", "group"]);
    for (path, expected) in [
        (
            "/definitions/FolderQuickMenu/properties/sections/maxItems",
            13,
        ),
        (
            "/definitions/FolderQuickMenu/properties/quick_keys/maxItems",
            9,
        ),
        (
            "/definitions/FolderQuickMenu/properties/favorites_shown/maximum",
            12,
        ),
        (
            "/definitions/FolderQuickMenuSection/oneOf/0/properties/rows/maxItems",
            12,
        ),
        (
            "/definitions/FolderQuickMenuSection/oneOf/1/properties/rows/maxItems",
            12,
        ),
        (
            "/definitions/FolderQuickMenuSection/oneOf/2/properties/rows/maxItems",
            12,
        ),
        (
            "/definitions/SavedFolderState/oneOf/0/properties/other_names/maxItems",
            3,
        ),
        (
            "/definitions/BindingPreview/properties/compositions/minItems",
            2,
        ),
        (
            "/definitions/BindingPreview/properties/compositions/maxItems",
            2,
        ),
        (
            "/definitions/BindingQuickKeyOverlap/properties/slot/minimum",
            1,
        ),
        (
            "/definitions/BindingQuickKeyOverlap/properties/slot/maximum",
            9,
        ),
        (
            "/definitions/FolderQuickMenuRow/properties/quick_key/minimum",
            1,
        ),
        (
            "/definitions/FolderQuickMenuRow/properties/quick_key/maximum",
            9,
        ),
        ("/definitions/FavoriteQuickKey/properties/slot/minimum", 1),
        ("/definitions/FavoriteQuickKey/properties/slot/maximum", 9),
    ] {
        assert_eq!(
            schema.pointer(path).and_then(Value::as_f64),
            Some(f64::from(expected)),
            "{path}"
        );
    }
    for definition in [
        "FolderQuickMenuRow",
        "CommandInfo",
        "HotlistEntry",
        "FolderSearchRow",
    ] {
        assert!(schema
            .pointer(&format!(
                "/definitions/{definition}/properties/bindings/maxItems"
            ))
            .is_none());
    }
    assert!(schema
        .pointer("/definitions/CommandBindingDetail/properties/chord/maxLength")
        .is_none());
}

#[test]
fn quick_access_legacy_requests_default_and_omit_new_optional_fields() {
    for args in [None, Some(Value::Null)] {
        let mut old = json!({"RebindKey":{"chord":"Ctrl+D","command":"hotlist.go"}});
        if let Some(args) = args {
            old["RebindKey"]["args"] = args;
        }
        let command: Command = serde_json::from_value(old).expect("legacy rebind");
        assert!(matches!(&command, Command::RebindKey { args: None, .. }));
        assert_eq!(
            serde_json::to_value(&command).expect("encode"),
            json!({"RebindKey":{"chord":"Ctrl+D","command":"hotlist.go"}})
        );
        round_trip(&command).expect("round trip");
    }
    let old = json!({"Execute":{"id":"hotlist.go","args":null}});
    let command: Command = serde_json::from_value(old.clone()).expect("legacy execute");
    assert!(matches!(
        &command,
        Command::Execute {
            binding_chord: None,
            ..
        }
    ));
    assert_eq!(serde_json::to_value(&command).expect("encode"), old);
    round_trip(&command).expect("round trip");
    let query: Query =
        serde_json::from_value(json!({"BindingPreview":{"chord":"Ctrl+D","command":"hotlist.go"}}))
            .expect("preview defaults");
    assert!(matches!(
        &query,
        Query::BindingPreview {
            args: None,
            host: None,
            ..
        }
    ));
    round_trip(&query).expect("round trip");
}

#[test]
fn quick_access_legacy_responses_keep_existing_chords_and_default_observations() {
    let old = json!({"id":"hotlist.go","title":"Go","description":null,"category":"Hotlist","bindings":["Alt+F1","Ctrl+D"],"args_schema":{"type":"null"}});
    let info: CommandInfo = serde_json::from_value(old.clone()).expect("legacy catalog");
    assert_eq!(info.bindings, vec!["Alt+F1", "Ctrl+D"]);
    assert!(info.binding_details.is_empty());
    assert!(info.binding_args_schema.is_none());
    let encoded = serde_json::to_value(&info).expect("catalog");
    for (key, value) in old.as_object().expect("object") {
        assert_eq!(&encoded[key], value);
    }
    round_trip(&info).expect("round trip");
    let rebound: QueryResult =
        serde_json::from_value(json!({"KeymapRebound":{"displaced":["hotlist.go"]}}))
            .expect("legacy rebound");
    assert!(
        matches!(&rebound, QueryResult::KeymapRebound { displaced, displaced_bindings } if displaced == &["hotlist.go"] && displaced_bindings.is_empty())
    );
    round_trip(&rebound).expect("round trip");
    let chrome: PaneChromeSnapshot = serde_json::from_value(json!({"path":"/","breadcrumbs":[],"provider_kind":"Local","provider_label":"Local","sort_key":"Name","sort_direction":"Asc","filter":null})).expect("legacy chrome");
    assert_eq!(chrome.saved_folder, None);
    assert!(serde_json::to_value(&chrome)
        .expect("chrome")
        .get("saved_folder")
        .is_none());
    round_trip(&chrome).expect("round trip");
    let favorite =
        json!({"id":"projects","name":"Projects","target":{"kind":"local","segments":[]}});
    let record: FavoriteRecord =
        serde_json::from_value(favorite.clone()).expect("persisted favorite");
    assert_eq!(serde_json::to_value(&record).expect("favorite"), favorite);
    let mut row = favorite;
    row["path"] = json!("/");
    let hotlist: HotlistEntry = serde_json::from_value(row.clone()).expect("legacy hotlist");
    assert!(hotlist.bindings.is_empty());
    round_trip(&hotlist).expect("round trip");
    row["availability"] = json!({"kind":"ready"});
    row["recent"] = json!(false);
    row["existing_tabs"] = json!([]);
    let search: FolderSearchRow = serde_json::from_value(row).expect("legacy search");
    assert!(search.bindings.is_empty());
    round_trip(&search).expect("round trip");
}

#[test]
fn quick_access_row_bindings_default_empty() {
    let row: FolderQuickMenuRow = serde_json::from_value(json!({
        "id":"one","name":"One","path":"/","target":{"kind":"local","segments":[]},
        "source":"favorites","availability":{"kind":"ready"}
    }))
    .expect("a row without shortcuts has no inferred binding");
    assert!(row.bindings.is_empty());
    round_trip(&row).expect("round trip");
}

#[test]
fn quick_access_all_target_states_and_store_states_round_trip_distinctly() {
    for value in [
        json!({"kind":"favorite","id":"one","name":"One"}),
        json!({"kind":"missing","id":"one"}),
        json!({"kind":"needs_repair","id":"one","name":"Old","reason":"legacy"}),
        json!({"kind":"unavailable","id":"one","diagnostic":"unreadable"}),
        json!({"kind":"unsupported","reason":"user arguments"}),
    ] {
        let target: FavoriteBindingTarget = serde_json::from_value(value.clone()).expect("target");
        assert_eq!(serde_json::to_value(&target).expect("encode"), value);
        round_trip(&target).expect("round trip");
    }
    for value in [
        json!({"kind":"loaded"}),
        json!({"kind":"empty"}),
        json!({"kind":"unavailable","diagnostic":"corrupt"}),
    ] {
        let state: FavoriteStoreState = serde_json::from_value(value.clone()).expect("store");
        assert_eq!(serde_json::to_value(&state).expect("encode"), value);
        round_trip(&state).expect("round trip");
    }
    for value in [
        json!({"id":"one","name":"bad"}),
        json!({}),
        json!({"id":null}),
    ] {
        assert!(serde_json::from_value::<FavoriteBindingArgs>(value).is_err());
    }
    round_trip(&Command::RebindKey {
        chord: "Meta+H".into(),
        command: "hotlist.go".into(),
        args: Some(json!({"id":"one"})),
    })
    .expect("round trip");
    round_trip(&Command::Execute {
        id: "hotlist.go".into(),
        args: json!({"id":"one"}),
        binding_chord: Some("Meta+H".into()),
    })
    .expect("round trip");
}
