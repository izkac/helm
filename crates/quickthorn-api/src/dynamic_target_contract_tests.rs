//! favorite-dynamic-targets 5.1: published contracts, without resolving a target.
#![allow(clippy::expect_used)]
use crate::*;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

fn roundtrip<T: DeserializeOwned + Serialize>(value: &Value) -> Value {
    serde_json::to_value(serde_json::from_value::<T>(value.clone()).expect("decode contract"))
        .expect("encode contract")
}

fn local() -> Value {
    json!({"kind":"local","segments":[{"kind":"text","value":"literal{GUID}%$@"}]})
}

fn rows() -> [Value; 4] {
    let common = json!({"id":"favorite-a","name":"A","path":"/literal{GUID}%$@",
        "target":local()});
    let mut hotlist = common.clone();
    hotlist.as_object_mut().expect("fixture").extend(
        json!({"group_id":null,"alias":null,
        "quick_key":null,"bindings":[],"destination":null})
        .as_object()
        .expect("fixture")
        .clone(),
    );
    let mut search = common.clone();
    search.as_object_mut().expect("fixture").extend(
        json!({"bindings":[],"destination":null,
        "availability":{"kind":"ready"},"favorite_id":"favorite-a","group":null,
        "quick_key":null,"recent":false,"existing_tabs":[],"switch_tab":null})
        .as_object()
        .expect("fixture")
        .clone(),
    );
    let side = json!({"side":"right","path":"/literal{GUID}%$@","target":local(),
        "view":null,"availability":{"kind":"ready"}});
    let mut quick = common;
    quick.as_object_mut().expect("fixture").extend(
        json!({"favorite_id":"favorite-a","source":"favorites",
        "quick_key":null,"bindings":[],"availability":{"kind":"ready"}})
        .as_object()
        .expect("fixture")
        .clone(),
    );
    [hotlist, search, side, quick]
}

fn row_roundtrips(values: &[Value; 4]) -> [Value; 4] {
    [
        roundtrip::<HotlistEntry>(&values[0]),
        roundtrip::<FolderSearchRow>(&values[1]),
        roundtrip::<FavoritePairSideRow>(&values[2]),
        roundtrip::<FolderQuickMenuRow>(&values[3]),
    ]
}

#[test]
fn task_5_1_dynamic_metadata_survives_all_four_observation_shapes() {
    for (template, class) in [
        ("{documents}/Reports/{yyyy}", "no_io"),
        ("{repo}/{newest:build-*}", "file_system"),
    ] {
        let mut values = rows();
        for row in &mut values {
            row["dynamic"] = json!({"template":template,"class":class});
            row["target"] = json!({"kind":"template","template":template});
            row["path"] = json!(template);
        }
        assert_eq!(
            row_roundtrips(&values),
            values,
            "metadata must remain a template, not a destination"
        );
    }
}

#[test]
fn task_5_1_literal_observations_keep_legacy_payloads_and_omission() {
    let values = rows();
    assert_eq!(row_roundtrips(&values), values);
    let entry: HotlistEntry = serde_json::from_value(values[0].clone()).expect("fixture");
    assert_eq!(
        serde_json::to_string(&entry).expect("fixture"),
        r#"{"id":"favorite-a","name":"A","path":"/literal{GUID}%$@","target":{"kind":"local","segments":[{"kind":"text","value":"literal{GUID}%$@"}]},"group_id":null,"alias":null,"quick_key":null,"bindings":[],"destination":null}"#
    );
}

#[test]
fn task_5_1_native_policy_defaults_preserve_old_add_and_mutation_bytes() {
    let add = json!({"dropped_folder":null,"saved_connection_id":null,"folder_context":null,
        "source":null,"record":null,"both_panes":null,"expected_revision":null});
    let mutation = json!({"expected_revision":"rev-a","mutation":{"kind":"remove","id":"a"}});
    assert_eq!(roundtrip::<HotlistAddFields>(&add), add);
    assert_eq!(roundtrip::<FavoriteMutationArgs>(&mutation), mutation);
    assert_eq!(
        serde_json::to_string(
            &serde_json::from_value::<HotlistAddFields>(add.clone()).expect("add")
        )
        .expect("encode"),
        r#"{"dropped_folder":null,"saved_connection_id":null,"folder_context":null,"source":null,"record":null,"both_panes":null,"expected_revision":null}"#
    );
    assert_eq!(
        serde_json::to_string(
            &serde_json::from_value::<FavoriteMutationArgs>(mutation.clone()).expect("mutation")
        )
        .expect("encode"),
        r#"{"expected_revision":"rev-a","mutation":{"kind":"remove","id":"a"}}"#
    );
    let record =
        json!({"id":"a","name":"Dynamic","target":{"kind":"template","template":"{home}/{yyyy}"}});
    let mut dynamic_add = add.clone();
    // FavoriteRecord's pre-existing optional fields serialize as null.
    dynamic_add["record"] = serde_json::to_value(
        serde_json::from_value::<FavoriteRecord>(record.clone()).expect("record"),
    )
    .expect("encode");
    let dynamic_mutation = json!({"expected_revision":"rev-a","mutation":{"kind":"edit","record":dynamic_add["record"]}});
    for policy in ["convert", "literal"] {
        let mut explicit_add = dynamic_add.clone();
        explicit_add["native_variables"] = json!(policy);
        let mut explicit_mutation = dynamic_mutation.clone();
        explicit_mutation["native_variables"] = json!(policy);
        let expected_add = if policy == "convert" {
            &dynamic_add
        } else {
            &explicit_add
        };
        let expected_mutation = if policy == "convert" {
            &dynamic_mutation
        } else {
            &explicit_mutation
        };
        assert_eq!(roundtrip::<HotlistAddFields>(&explicit_add), *expected_add);
        assert_eq!(
            roundtrip::<FavoriteMutationArgs>(&explicit_mutation),
            *expected_mutation
        );
    }
}

#[test]
fn task_5_1_legacy_activation_generation_is_omitted_but_explicit_generations_survive() {
    let context = json!({"source":{"pane":"left","tab":1,"route_generation":7},
        "other":{"pane":"right","tab":2,"route_generation":4}});
    let go = json!({"id":"literal-favorite"});
    let open = json!({"destination":{"target":local()},"context":context,
        "intent":"literal-open"});
    for generation in [None, Some(0), Some(7)] {
        let mut go = go.clone();
        let mut open = open.clone();
        if let Some(generation) = generation {
            go["generation"] = json!(generation);
            open["generation"] = json!(generation);
        }
        for encoded in [
            roundtrip::<HotlistGoArgs>(&go),
            roundtrip::<FolderOpenArgs>(&open),
        ] {
            if generation.is_some_and(|value| value != 0) {
                assert_eq!(
                    encoded["generation"],
                    generation.expect("explicit generation")
                );
            } else {
                assert!(
                    encoded.get("generation").is_none(),
                    "legacy payload: {encoded}"
                );
            }
        }
    }
}

#[test]
fn task_5_1_creation_jobs_and_exact_group_progress_survive_the_wire() {
    let destination = json!({"target":{"kind":"local","segments":[{"kind":"text","value":"literal{GUID}%$@"},{"kind":"text","value":"next"}]},"path":"/literal{GUID}%$@/next","source":"favorites"});
    let plan = json!({"resolved":destination,"existing_ancestor":{"kind":"local","segments":[]},
        "base":{"kind":"local","segments":[]},"missing":[{"kind":"text","value":"literal{GUID}%$@"},{"kind":"text","value":"next"}],"creatable":true});
    let creation = json!({"MissingFolderCreation":{"intent":"missing-a","status":"pending","plan":plan,
        "created":[],"current_job":7}});
    assert_eq!(roundtrip::<QueryResult>(&creation), creation);
    let failed = json!({"MissingFolderCreation":{"intent":"missing-a","status":"failed","plan":plan,
        "created":[{"segment":{"kind":"text","value":"literal{GUID}%$@"},"target":local(),"job":7}],
        "current_job":8,"error":{"kind":"Vfs","target":"/literal{GUID}%$@/next","reason":"Permission denied","action":null}}});
    assert_eq!(roundtrip::<QueryResult>(&failed), failed);
    let mut group =
        json!({"intent":"group-a","generation":3,"status":"pending","progress":"stalled"});
    assert_eq!(
        roundtrip::<QueryResult>(&json!({"GroupOpenStatus":group})),
        json!({"GroupOpenStatus":group})
    );
    group["status"] = json!("complete");
    group["result"] = json!({"group_id":"work","pane":"left","eligible":1,
        "entries":[{"id":"reports","outcome":{"kind":"opened","tab":9}}],
        "not_attempted":0,"skipped_pair_ids":[],"skipped_pairs":0,"undo_available":true});
    assert_eq!(
        roundtrip::<QueryResult>(&json!({"GroupOpenStatus":group})),
        json!({"GroupOpenStatus":group})
    );
    group.as_object_mut().expect("group").remove("result");
    group["status"] = json!("cancelled");
    group["error"] = json!({"kind":{"DynamicTarget":{"error":{"kind":"cancelled"}}},
        "target":null,"reason":"Cancelled","action":null});
    assert_eq!(
        roundtrip::<QueryResult>(&json!({"GroupOpenStatus":group})),
        json!({"GroupOpenStatus":group})
    );
}

#[test]
fn task_5_1_optional_dynamic_activation_intents_publish_the_frozen_bounds() {
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).expect("schema");
    for name in ["HotlistGoArgs", "HotlistOpenGroupArgs"] {
        let intent = &schema["definitions"][name]["properties"]["intent"];
        assert_eq!(intent["minLength"], 1, "{name}");
        assert_eq!(intent["maxLength"], 128, "{name}");
        assert!(intent["type"]
            .as_array()
            .expect("nullable intent")
            .contains(&json!("null")));
        assert!(!schema["definitions"][name]["required"]
            .as_array()
            .is_some_and(|required| required.contains(&json!("intent"))));
    }
}

#[test]
fn task_5_1_schema_inventory_publishes_commands_results_and_bounded_facts() {
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).expect("fixture");
    let required = schema["required"].as_array().expect("fixture");
    for name in [
        "query_result_favorite_target_resolution",
        "query_result_missing_folder_creation",
        "query_result_group_open_status",
    ] {
        assert!(
            required.contains(&json!(name)),
            "missing populated public fixture slot: {name}"
        );
    }
    let defs = &schema["definitions"];
    assert_eq!(
        defs["FavoriteCommandContracts"]["properties"]["create_missing_folder"]["$ref"],
        "#/definitions/HotlistCreateMissingFolderArgs"
    );
    for name in [
        "HotlistEntry",
        "FolderSearchRow",
        "FavoritePairSideRow",
        "FolderQuickMenuRow",
    ] {
        assert!(
            defs[name]["properties"]["dynamic"].is_object(),
            "missing dynamic in {name}"
        );
        assert!(!defs[name]["required"]
            .as_array()
            .expect("fixture")
            .contains(&json!("dynamic")));
    }
    for name in [
        "HotlistAddFields",
        "FavoriteMutationArgs",
        "DynamicResolveArgs",
    ] {
        assert_eq!(
            defs[name]["properties"]["native_variables"]["default"],
            "convert"
        );
    }
    for field in ["variables", "known_folders"] {
        assert_eq!(
            defs["DynamicResolutionFacts"]["properties"][field]["maxItems"],
            32
        );
    }
    assert_eq!(
        defs["MissingFolderPlan"]["properties"]["missing"]["maxItems"],
        8
    );
    assert_eq!(
        defs["MissingFolderCreationResult"]["properties"]["created"]["maxItems"],
        8
    );
    assert_eq!(
        defs["DynamicResolveArgs"]["properties"]["intent"]["minLength"],
        1
    );
    assert_eq!(
        defs["DynamicResolveArgs"]["properties"]["intent"]["maxLength"],
        128
    );
}

#[test]
fn task_5_1_exact_query_tags_and_resolution_terminal_payloads_roundtrip() {
    let context = json!({"source":{"pane":"left","tab":1,"route_generation":7},
        "other":{"pane":"right","tab":2,"route_generation":4}});
    let start = json!({"ResolveFavoriteTarget":{"query":{"source":{"kind":"favorite","id":"reports"},
        "context":context,"intent":"preview-a","generation":2}}});
    let query: Query = serde_json::from_value(start).expect("fixture");
    let value = serde_json::to_value(query).expect("fixture");
    assert_eq!(
        value["ResolveFavoriteTarget"]["query"]["allow_filesystem"],
        false
    );
    assert_eq!(
        value["ResolveFavoriteTarget"]["query"]["native_variables"],
        "convert"
    );
    for query in [
        json!({"FavoriteTargetResolution":{"intent":"preview-a","generation":2}}),
        json!({"GroupOpenStatus":{"intent":"group-a","generation":3}}),
        json!({"MissingFolderCreation":{"intent":"missing-a"}}),
    ] {
        assert_eq!(roundtrip::<Query>(&query), query);
    }
    let base = json!({"intent":"preview-a","generation":2,"store_revision":"rev-a",
        "source":{"kind":"favorite","id":"reports"},"canonical_target":{"kind":"template","template":"{home}/{yyyy}"},
        "canonical_template":"{home}/{yyyy}","class":"no_io","status":"pending","progress":"slow",
        "facts":{"local_date":"2026-11-05","variables":[],"known_folders":["home"]},"warnings":[]});
    let mut resolved = base.clone();
    resolved["status"] = json!("complete");
    resolved["outcome"] = json!({"kind":"resolved","destination":{"target":local(),
        "path":"/literal{GUID}%$@","source":"favorites"}});
    let mut cancelled = base.clone();
    cancelled["status"] = json!("cancelled");
    cancelled["outcome"] = json!({"kind":"error","error":{"kind":{"DynamicTarget":{"error":{"kind":"cancelled"}}},
        "target":null,"reason":"Cancelled","action":null}});
    for observation in [base, resolved, cancelled] {
        let value = json!({"FavoriteTargetResolution":observation});
        assert_eq!(roundtrip::<QueryResult>(&value), value);
    }
}
