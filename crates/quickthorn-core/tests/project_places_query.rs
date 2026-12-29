//! Project-places task 6.1: `Query::ProjectPlaces` reads the pane cache.

#![allow(clippy::expect_used)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, Event, FolderSearchArgs, FolderSearchSource, PaneSide, ProjectPlacesSnapshot,
    ProjectPlacesStatus, Query, QueryResult, PROJECT_PLACES_MAX_DIAGNOSTICS,
    PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES, PROJECT_PLACES_MAX_ENTRIES,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_query, project_places::append_target, to_api_event,
    Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};

const ROOT: &str = "/work/quickthorn";
const NESTED: &str = "/work/quickthorn/crates/core";
const FILE: &str = "/work/quickthorn/.quickthorn/places.toml";
const OTHER: &str = "/side";

struct Place {
    label: String,
    group: Option<String>,
    target: String,
}

fn place(label: &str, group: Option<&str>, target: &str) -> Place {
    Place {
        label: label.to_owned(),
        group: group.map(str::to_owned),
        target: target.to_owned(),
    }
}

fn nested_places() -> Vec<Place> {
    vec![
        place("Blueprints", None, "docs/guide"),
        place("Guide", Some("Lattice"), "docs/readme"),
        place("Notes", None, "widget/anvil"),
    ]
}

fn numbered_places(count: usize) -> Vec<Place> {
    (0..count)
        .map(|index| {
            place(
                &format!("Item {index}"),
                (index == 0).then_some("Lattice"),
                &format!("item/{index}"),
            )
        })
        .collect()
}

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

fn document(places: &[Place]) -> Vec<u8> {
    let mut text = String::from("version = 1\n");
    for place in places {
        text.push_str(&format!(
            "\n[[place]]\nlabel = \"{}\"\ntarget = \"{}\"\n",
            place.label, place.target
        ));
        if let Some(group) = &place.group {
            text.push_str(&format!("group = \"{group}\"\n"));
        }
    }
    text.into_bytes()
}

fn local(builder: quickthorn_testkit::FakeVfsBuilder) -> Arc<FakeVfs> {
    Arc::new(builder.build().with_kind(ProviderKind::Local))
}

fn open(vfs: &Arc<FakeVfs>, left: &str, right: &str) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    Workspace::new(mounts, path(left), path(right)).expect("workspace")
}

fn project_tree(file: Vec<u8>) -> Arc<FakeVfs> {
    local(
        FakeVfs::builder()
            .dir("/work")
            .dir(ROOT)
            .dir("/work/quickthorn/.quickthorn")
            .dir("/work/quickthorn/crates")
            .dir(NESTED)
            .dir(OTHER)
            .file_with_content(FILE, file),
    )
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "condition was not reached");
}

fn wait_settled(workspace: &Workspace) {
    wait_until(|| {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .all(|side| workspace.project_places_state(side).status != ProjectPlacesStatus::Pending)
    });
}

fn query(workspace: &mut Workspace, pane: PaneSide) -> ProjectPlacesSnapshot {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    match handle_query(
        Some(workspace),
        &registry,
        &keymap,
        Query::ProjectPlaces { pane },
    )
    .expect("Query::ProjectPlaces")
    {
        QueryResult::ProjectPlaces(snapshot) => Ok(snapshot),
        other => Err(other),
    }
    .expect("expected project places")
}

fn assert_observation_shape(snapshot: &ProjectPlacesSnapshot) {
    assert!(snapshot.entries.len() <= PROJECT_PLACES_MAX_ENTRIES);
    assert!(snapshot.state.diagnostics.len() <= PROJECT_PLACES_MAX_DIAGNOSTICS);
    for diagnostic in &snapshot.state.diagnostics {
        assert!(diagnostic.message.len() <= PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES);
    }
    let encoded = serde_json::to_value(snapshot).expect("snapshot json");
    let keys: BTreeSet<_> = encoded
        .as_object()
        .expect("snapshot object")
        .keys()
        .cloned()
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "diagnostics".to_owned(),
            "entries".to_owned(),
            "file".to_owned(),
            "revision".to_owned(),
            "root".to_owned(),
            "status".to_owned(),
        ])
    );
}

fn assert_places(snapshot: &ProjectPlacesSnapshot, places: &[Place]) {
    let root = path(ROOT);
    assert_eq!(snapshot.entries.len(), places.len());
    for (entry, place) in snapshot.entries.iter().zip(places) {
        let destination = append_target(&root, &place.target).expect("destination");
        assert_eq!(entry.label, place.label);
        assert_eq!(entry.group.as_deref(), place.group.as_deref());
        assert_eq!(entry.relative_target, place.target);
        assert_eq!(entry.destination.as_str(), destination.display());
    }
}

fn assert_matches_folder_search(workspace: &Workspace, snapshot: &ProjectPlacesSnapshot) {
    let captured = workspace.capture_folder_context(Some(PaneSide::Left));
    let search = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Project,
            context: Some(captured.source),
            len: 200,
            ..Default::default()
        })
        .expect("folder search");
    assert_eq!(search.project.as_ref(), Some(&snapshot.state));
    assert_eq!(search.rows.len(), snapshot.entries.len());
    for (row, entry) in search.rows.iter().zip(&snapshot.entries) {
        assert_eq!(row.id, entry.id.0);
        let provenance = row.project.as_ref().expect("project provenance");
        assert_eq!(provenance.relative_target, entry.relative_target);
        assert_eq!(
            provenance.project_root.as_str(),
            snapshot.state.root.as_ref().expect("root").as_str()
        );
    }
}

fn left_invalidations(workspace: &Workspace) -> Vec<Event> {
    let subscription = workspace.subscribe();
    workspace.reload_project_places();
    wait_until(|| {
        workspace.project_places_state(PaneSide::Left).status == ProjectPlacesStatus::Active
    });
    let current = workspace
        .project_places_state(PaneSide::Left)
        .revision
        .clone();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    loop {
        seen.extend(subscription.drain().into_iter().filter_map(|tagged| {
            match to_api_event(tagged) {
                Some(
                    event @ Event::ProjectPlacesChanged {
                        pane: PaneSide::Left,
                        ..
                    },
                ) => Some(event),
                _ => None,
            }
        }));
        if seen.iter().any(|event| match event {
            Event::ProjectPlacesChanged { revision, .. } => revision == &current,
            _ => false,
        }) {
            return seen;
        }
        if Instant::now() >= deadline {
            return seen;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn assert_invalidation_carries_no_entries(event: &Event) {
    let value = serde_json::to_value(event).expect("event json");
    let body = value
        .get("ProjectPlacesChanged")
        .expect("project invalidation");
    assert!(body.get("entries").is_none());
    let keys: Vec<_> = body
        .as_object()
        .expect("invalidation object")
        .keys()
        .cloned()
        .collect();
    assert_eq!(keys, ["pane", "revision"]);
}

#[test]
fn project_places_query_requires_a_workspace() {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let missing = handle_query(
        None,
        &registry,
        &keymap,
        Query::ProjectPlaces {
            pane: PaneSide::Left,
        },
    )
    .expect_err("missing workspace");
    assert_eq!(missing.kind, ApiErrorKind::NoWorkspace);
}

#[test]
fn project_places_query_returns_the_cached_nested_project() {
    let places = nested_places();
    let vfs = project_tree(document(&places));
    let mut workspace = open(&vfs, NESTED, OTHER);
    wait_settled(&workspace);

    let snapshot = query(&mut workspace, PaneSide::Left);
    assert_eq!(snapshot.state.status, ProjectPlacesStatus::Active);
    assert_eq!(
        snapshot.state,
        workspace.project_places_state(PaneSide::Left)
    );
    assert_eq!(
        snapshot
            .state
            .root
            .as_ref()
            .map(quickthorn_api::VPathRepr::as_str),
        Some(ROOT)
    );
    assert_eq!(
        snapshot
            .state
            .file
            .as_ref()
            .map(quickthorn_api::VPathRepr::as_str),
        Some(FILE)
    );
    assert!(!snapshot.state.revision.is_empty());
    assert!(snapshot.state.diagnostics.is_empty());
    assert_observation_shape(&snapshot);
    assert_places(&snapshot, &places);
    assert_matches_folder_search(&workspace, &snapshot);

    let right = query(&mut workspace, PaneSide::Right);
    assert_eq!(right.state.status, ProjectPlacesStatus::None);
    assert!(right.state.root.is_none());
    assert!(right.entries.is_empty());

    let events = left_invalidations(&workspace);
    assert!(
        events.iter().any(|event| matches!(
            event,
            Event::ProjectPlacesChanged {
                pane: PaneSide::Left,
                ..
            }
        )),
        "discovery must invalidate the left pane"
    );
    for event in &events {
        assert_invalidation_carries_no_entries(event);
    }
}

#[test]
fn project_places_query_returns_every_accepted_entry_and_none_past_the_limit() {
    let accepted = numbered_places(PROJECT_PLACES_MAX_ENTRIES);
    let mut workspace = open(&project_tree(document(&accepted)), NESTED, OTHER);
    wait_settled(&workspace);
    let snapshot = query(&mut workspace, PaneSide::Left);
    assert_eq!(snapshot.state.status, ProjectPlacesStatus::Active);
    assert_places(&snapshot, &accepted);
    assert_observation_shape(&snapshot);

    let overflow = PROJECT_PLACES_MAX_ENTRIES + 1;
    let rejected = numbered_places(overflow);
    let marker = rejected.last().expect("overflow place").label.clone();
    let mut workspace = open(&project_tree(document(&rejected)), NESTED, OTHER);
    wait_settled(&workspace);
    let snapshot = query(&mut workspace, PaneSide::Left);
    assert_eq!(snapshot.state.status, ProjectPlacesStatus::Invalid);
    assert_eq!(
        snapshot
            .state
            .root
            .as_ref()
            .map(quickthorn_api::VPathRepr::as_str),
        Some(ROOT)
    );
    assert_eq!(
        snapshot
            .state
            .file
            .as_ref()
            .map(quickthorn_api::VPathRepr::as_str),
        Some(FILE)
    );
    assert!(snapshot.entries.is_empty());
    assert!(!snapshot.state.diagnostics.is_empty());
    assert_observation_shape(&snapshot);
    let encoded = serde_json::to_string(&snapshot).expect("snapshot json");
    assert!(!encoded.contains(&marker));
}

#[test]
fn project_places_query_reports_an_invalid_file_without_its_body() {
    let marker = format!(
        "RAWFILEBODY-{}",
        "x".repeat(PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES)
    );
    let text = format!(
        "version = 1\npayload = \"{marker}\"\n[[place]]\nlabel = \"Bad\"\ntarget = \"../x\"\n"
    );
    let mut workspace = open(&project_tree(text.into_bytes()), NESTED, OTHER);
    wait_settled(&workspace);
    let snapshot = query(&mut workspace, PaneSide::Left);
    assert_eq!(snapshot.state.status, ProjectPlacesStatus::Invalid);
    assert_eq!(
        snapshot
            .state
            .root
            .as_ref()
            .map(quickthorn_api::VPathRepr::as_str),
        Some(ROOT)
    );
    assert_eq!(
        snapshot
            .state
            .file
            .as_ref()
            .map(quickthorn_api::VPathRepr::as_str),
        Some(FILE)
    );
    assert!(snapshot.entries.is_empty());
    assert!(snapshot
        .state
        .diagnostics
        .iter()
        .any(|diagnostic| { diagnostic.index == Some(0) && diagnostic.message.contains("..") }));
    assert_observation_shape(&snapshot);
    let encoded = serde_json::to_string(&snapshot).expect("snapshot json");
    assert!(!encoded.contains(&marker));
    assert!(!encoded.contains("RAWFILEBODY"));

    let mut capped = format!("version = 1\npayload = \"{marker}\"\n");
    let extras = PROJECT_PLACES_MAX_DIAGNOSTICS + 4;
    for index in 0..extras {
        capped.push_str(&format!("extra{index} = true\n"));
    }
    let mut workspace = open(&project_tree(capped.into_bytes()), NESTED, OTHER);
    wait_settled(&workspace);
    let snapshot = query(&mut workspace, PaneSide::Left);
    assert_eq!(
        snapshot.state.diagnostics.len(),
        PROJECT_PLACES_MAX_DIAGNOSTICS
    );
    assert!(snapshot.entries.is_empty());
    assert_observation_shape(&snapshot);
    let encoded = serde_json::to_string(&snapshot).expect("capped snapshot json");
    assert!(!encoded.contains("RAWFILEBODY"));
}
