//! Project-places task 1.3: additive shared contracts, before runtime wiring.

use quickthorn_api::{
    ApiErrorKind, Event, FolderQuickMenuSection, FolderSearchArgs, PublicApiSurface, Query,
};
use quickthorn_core::{phase2a_commands, Category};
use serde_json::{json, Value};

#[test]
fn project_places_query_event_source_and_errors_have_frozen_wire_forms() {
    let query = json!({"ProjectPlaces": {"pane": "right"}});
    let decoded: Query = serde_json::from_value(query.clone()).expect("project query");
    assert_eq!(serde_json::to_value(decoded).unwrap(), query);

    let event = json!({"ProjectPlacesChanged": {"pane": "left", "revision": "project-7"}});
    let decoded: Event = serde_json::from_value(event.clone()).expect("project invalidation");
    assert_eq!(serde_json::to_value(decoded).unwrap(), event);

    let context = json!({"pane": "right", "tab": 2, "route_generation": 3});
    let args: FolderSearchArgs = serde_json::from_value(json!({
        "source": "project", "context": context
    }))
    .expect("pane-captured project filter");
    let encoded = serde_json::to_value(args).unwrap();
    assert_eq!(encoded["source"], "project");
    assert_eq!(encoded["context"], context);

    for kind in [
        json!({"ProjectPlaceLinkRefused": {"segment": "out"}}),
        json!("ProjectPlaceStale"),
        json!("ProjectPlacesDisabled"),
        json!("ProjectPlacesUnsupportedRoute"),
    ] {
        let decoded: ApiErrorKind = serde_json::from_value(kind.clone()).expect("typed refusal");
        assert_eq!(serde_json::to_value(decoded).unwrap(), kind);
    }
}

#[test]
fn project_places_catalog_freezes_ids_arguments_terms_and_unbound_defaults() {
    let catalog = phase2a_commands();
    for (id, schema_name) in [
        ("hotlist.project_reload", "NoArgs"),
        ("hotlist.project_show_file", "ProjectPlacesShowFileArgs"),
        (
            "hotlist.project_add_favorite",
            "ProjectPlaceAddFavoriteArgs",
        ),
    ] {
        let meta = catalog
            .iter()
            .find(|meta| meta.id.as_str() == id)
            .expect(id);
        assert_eq!(meta.category, Category::Hotlist);
        assert_eq!(meta.default_binding, None);
        assert_eq!(
            meta.args_schema
                .schema
                .metadata
                .as_ref()
                .unwrap()
                .title
                .as_deref(),
            Some(schema_name)
        );
        let searchable = format!(
            "{} {} {}",
            id,
            meta.title,
            meta.description.unwrap_or_default()
        )
        .to_lowercase();
        for term in ["project", "places", "favorites", "bookmarks", "hotlist"] {
            assert!(
                searchable.contains(term),
                "{id} must be discoverable by {term}"
            );
        }
    }
}

#[test]
fn project_places_schema_freezes_bounded_document_and_observation_shapes() {
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).unwrap();
    let definitions = &schema["definitions"];
    for name in [
        "ProjectPlacesDocument",
        "ProjectPlaceDefinition",
        "ProjectPlaceIdentity",
        "ProjectPlaceProvenance",
        "ProjectPlacesSnapshot",
        "ProjectPlacesStatus",
        "ProjectPlacesDiagnostic",
        "ProjectPlacesShowFileArgs",
        "ProjectPlaceAddFavoriteArgs",
    ] {
        assert!(
            definitions.get(name).is_some(),
            "missing public schema {name}"
        );
    }
    let document = &definitions["ProjectPlacesDocument"];
    assert_eq!(document["properties"]["version"]["enum"], json!([1]));
    assert_eq!(document["properties"]["place"]["maxItems"], 100);
    let snapshot = &definitions["ProjectPlacesSnapshot"];
    assert_eq!(snapshot["properties"]["entries"]["maxItems"], 100);
    assert_eq!(snapshot["properties"]["diagnostics"]["maxItems"], 16);
    assert_eq!(
        definitions["ProjectPlacesStatus"]["enum"],
        json!([
            "disabled",
            "not_applicable",
            "pending",
            "none",
            "active",
            "invalid",
            "unavailable"
        ])
    );
    assert_eq!(
        definitions["ProjectPlacesDiagnostic"]["properties"]["message"]["maxLength"],
        256
    );
    for name in [
        "FolderSearchRow",
        "ResolvedFolderDestination",
        "FolderResolveArgs",
    ] {
        assert!(
            definitions[name]["properties"].get("project").is_some(),
            "{name} needs optional provenance"
        );
        let required = definitions[name]["required"].as_array();
        assert!(!required.is_some_and(|fields| fields.contains(&Value::String("project".into()))));
    }
}

#[test]
fn project_places_additive_fields_preserve_legacy_wire_and_merge_metadata() {
    use quickthorn_api::{FolderResolveArgs, FolderSearchRow, ResolvedFolderDestination};
    let context = json!({
        "source":{"pane":"left","tab":1,"route_generation":2},
        "other":{"pane":"right","tab":3,"route_generation":4}
    });
    let target = json!({"kind":"local","segments":[{"kind":"text","value":"work"}]});
    let destination = json!({"path":"/work","target":target,"source":"favorites"});
    let decoded: ResolvedFolderDestination = serde_json::from_value(destination.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), destination);
    let resolve = json!({"favorite_id":"saved-work","target":null,"path":null,"source":"favorites","context":context,"side":null});
    let decoded: FolderResolveArgs = serde_json::from_value(resolve.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), resolve);

    let provenance = json!({"project_root":"/","relative_target":"work"});
    let row = json!({
        "project":provenance,"bindings":["Ctrl+W"],"destination":null,
        "availability":{"kind":"ready"},"id":"saved-row","name":"My work",
        "path":"/work","target":target,"favorite_id":"saved-work","group":"Personal",
        "quick_key":2,"recent":true,"suggested":true,"existing_tabs":[],"switch_tab":null
    });
    let decoded: FolderSearchRow = serde_json::from_value(row.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), row);
    let project_resolve = json!({"project":"stable-work","source":"project","context":context});
    let decoded: FolderResolveArgs = serde_json::from_value(project_resolve).unwrap();
    let encoded = serde_json::to_value(decoded).unwrap();
    assert_eq!(encoded["project"], "stable-work");
    assert_eq!(encoded["context"], context);
}

fn legacy_search_row() -> Value {
    json!({
        "bindings":[],"destination":null,"availability":{"kind":"ready"},
        "id":"saved-row","name":"Work","path":"/work",
        "target":{"kind":"local","segments":[{"kind":"text","value":"work"}]},
        "favorite_id":"saved-work","group":null,"quick_key":null,"recent":false,
        "existing_tabs":[],"switch_tab":null
    })
}

fn legacy_quick_menu_row() -> Value {
    json!({
        "id":"saved-work","name":"Work","path":"/work",
        "target":{"kind":"local","segments":[{"kind":"text","value":"work"}]},
        "favorite_id":"saved-work","source":"favorites","quick_key":null,
        "bindings":[],"availability":{"kind":"ready"}
    })
}

#[test]
fn project_places_legacy_search_row_omits_absent_provenance() {
    let legacy = legacy_search_row();
    let row: quickthorn_api::FolderSearchRow = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(row).unwrap(), legacy);
}

#[test]
fn project_places_legacy_quick_menu_row_omits_absent_provenance_and_group() {
    let legacy = legacy_quick_menu_row();
    let row: quickthorn_api::FolderQuickMenuRow = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(row).unwrap(), legacy);
}

#[test]
fn project_places_legacy_search_window_omits_absent_state() {
    let rows = vec![legacy_search_row()];
    let legacy = json!({
        "mode":"browse","generation":0,"path_input":false,
        "bindings":quickthorn_api::FolderPickerBindings::default(),
        "revision":"query-1","store_revision":"store-1","offset":0,"total":rows.len(),
        "rows":rows,"diagnostic":null,"more":false,"text":"","source":"all",
        "quick_keys":[],"pairs":[],"pairs_total":0,"groups":[]
    });
    let window: quickthorn_api::FolderSearchWindow =
        serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(window).unwrap(), legacy);
}

#[test]
fn project_places_legacy_quick_menu_omits_absent_state() {
    let rows = vec![legacy_quick_menu_row()];
    let count = rows.len();
    let legacy = json!({
        "store_revision":"store-1","store":{"kind":"loaded"},
        "bindings":quickthorn_api::FolderPickerBindings::default(),
        "sections":[{"kind":"ungrouped","rows":rows}],"quick_keys":[],
        "favorites_total":count,"favorites_shown":count,"favorites_omitted":count-rows.len()
    });
    let menu: quickthorn_api::FolderQuickMenu = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(menu).unwrap(), legacy);
}

#[test]
fn project_places_legacy_search_arguments_omit_absent_context() {
    let legacy = json!({
        "mode":"browse","generation":0,"text":"","source":"all",
        "offset":0,"len":50,"expected_revision":null
    });
    let args: FolderSearchArgs = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(args).unwrap(), legacy);
}

#[test]
fn project_places_quick_menu_has_one_separate_bounded_project_section() {
    let section = json!({"kind":"project", "name":"quickthorn", "rows":[], "total":0, "omitted":0});
    let decoded: FolderQuickMenuSection =
        serde_json::from_value(section.clone()).expect("project section");
    assert_eq!(serde_json::to_value(decoded).unwrap(), section);
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).unwrap();
    let definitions = &schema["definitions"];
    // At most twelve favorite sections plus Recent, Suggested and Project.
    let favorite_sections = 12;
    let other_sections = ["recent", "suggested", "project"];
    assert_eq!(
        definitions["FolderQuickMenu"]["properties"]["sections"]["maxItems"],
        favorite_sections + other_sections.len()
    );
    assert!(definitions["FolderQuickMenuRow"]["properties"]
        .get("project")
        .is_some());
    assert!(definitions["FolderQuickMenuRow"]["properties"]
        .get("group")
        .is_some());
    let project = definitions["FolderQuickMenuSection"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|variant| variant["properties"]["kind"]["enum"] == json!(["project"]))
        .expect("Project section schema");
    assert_eq!(
        project["properties"]["rows"]["maxItems"],
        quickthorn_api::PROJECT_PLACES_QUICK_MENU_LIMIT
    );
}

#[test]
fn project_places_query_answers_a_live_workspace_and_a_missing_place_is_stale() {
    use quickthorn_api::{
        FolderResolveArgs, PaneSide, ProjectPlacesStatus, QueryResult,
        PROJECT_PLACES_MAX_DIAGNOSTICS, PROJECT_PLACES_MAX_ENTRIES,
    };
    use quickthorn_core::{build_registry, default_keymap, handle_query, CoreError, Workspace};
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, VPath};
    use std::sync::Arc;

    let registry = build_registry().unwrap();
    let keymap = default_keymap().unwrap();
    let missing = handle_query(
        None,
        &registry,
        &keymap,
        Query::ProjectPlaces {
            pane: PaneSide::Left,
        },
    )
    .unwrap_err();
    assert_eq!(missing.kind, ApiErrorKind::NoWorkspace);
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(FakeVfs::builder().dir("/active").dir("/other").build()),
    );
    let mut workspace = Workspace::new(
        mounts,
        VPath::parse("/active").unwrap(),
        VPath::parse("/other").unwrap(),
    )
    .unwrap();
    let captured = workspace.capture_folder_context(Some(PaneSide::Right));
    let observation = handle_query(
        Some(&mut workspace),
        &registry,
        &keymap,
        Query::ProjectPlaces {
            pane: PaneSide::Right,
        },
    )
    .expect("a live workspace answers project places");
    let QueryResult::ProjectPlaces(snapshot) = observation else {
        panic!("expected project places, got {observation:?}");
    };
    assert_eq!(snapshot.state.status, ProjectPlacesStatus::NotApplicable);
    assert!(snapshot.entries.len() <= PROJECT_PLACES_MAX_ENTRIES);
    assert!(snapshot.state.diagnostics.len() <= PROJECT_PLACES_MAX_DIAGNOSTICS);
    assert!(snapshot.entries.is_empty());
    assert!(
        workspace
            .folder_search(FolderSearchArgs {
                source: quickthorn_api::FolderSearchSource::Project,
                context: Some(captured.source.clone()),
                ..Default::default()
            })
            .is_ok(),
        "folder search reads the project cache"
    );
    assert!(
        workspace
            .folder_search(FolderSearchArgs {
                context: Some(captured.source.clone()),
                ..Default::default()
            })
            .is_ok(),
        "a captured pane is a normal folder query"
    );
    let args: FolderResolveArgs = serde_json::from_value(
        json!({"project":"stable-work","source":"project","context":captured}),
    )
    .unwrap();
    assert!(matches!(
        workspace.resolve_folder_destination(args),
        Err(CoreError::ProjectPlaceStale)
    ));
    let reload = registry.dispatch(&mut workspace, "hotlist.project_reload", Value::Null);
    assert!(
        matches!(reload, Err(CoreError::ProjectPlacesUnsupportedRoute)),
        "a virtual route refuses reload through shared dispatch: {reload:?}"
    );
    for id in ["hotlist.project_show_file", "hotlist.project_add_favorite"] {
        assert!(
            matches!(
                registry.dispatch(&mut workspace, id, Value::Null),
                Err(CoreError::InvalidArguments { .. })
            ),
            "{id} rejects an empty payload before it runs"
        );
    }
    assert_eq!(
        workspace.capture_folder_context(Some(PaneSide::Right)),
        captured
    );

    for (error, expected) in [
        (
            CoreError::ProjectPlaceLinkRefused {
                segment: "out".into(),
            },
            json!({"ProjectPlaceLinkRefused":{"segment":"out"}}),
        ),
        (CoreError::ProjectPlaceStale, json!("ProjectPlaceStale")),
        (
            CoreError::ProjectPlacesDisabled,
            json!("ProjectPlacesDisabled"),
        ),
        (
            CoreError::ProjectPlacesUnsupportedRoute,
            json!("ProjectPlacesUnsupportedRoute"),
        ),
    ] {
        let error = quickthorn_api::ApiError::from(error);
        assert_eq!(serde_json::to_value(error.kind).unwrap(), expected);
    }
}
