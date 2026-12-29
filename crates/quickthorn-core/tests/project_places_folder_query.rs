//! Project-places task 5.1: folder query reads the discovery cache.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteRecord, FolderQuickMenuSection, FolderSearchArgs, FolderSearchRow, FolderSearchSource,
    PaneSide, ProjectPlaceProvenance, ProjectPlacesStatus, PROJECT_PLACES_MAX_ENTRIES,
};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind, TestClock};
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsProvider, WriteOptions};

struct Place {
    label: String,
    group: Option<String>,
    target: String,
}

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

fn place(label: &str, group: Option<&str>, target: &str) -> Place {
    Place {
        label: label.to_owned(),
        group: group.map(str::to_owned),
        target: target.to_owned(),
    }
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

fn full_project_places() -> Vec<Place> {
    let mut places = vec![
        place("Blueprints", None, "docs/guide"),
        place("Guide", Some("Lattice"), "docs/readme"),
        place("Notes", None, "widget/anvil"),
    ];
    let remaining = PROJECT_PLACES_MAX_ENTRIES.saturating_sub(places.len());
    for index in 0..remaining {
        places.push(place(
            &format!("Extra {index}"),
            None,
            &format!("extra/{index}"),
        ));
    }
    places
}

fn favorite_fixture_count() -> usize {
    1_000
}

fn local_with(builder: quickthorn_testkit::FakeVfsBuilder) -> Arc<FakeVfs> {
    Arc::new(builder.build().with_kind(ProviderKind::Local))
}

fn workspace_at(vfs: &Arc<FakeVfs>, left: &str, right: &str) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    Workspace::new(mounts, path(left), path(right)).expect("workspace")
}

fn workspace_at_clock(
    vfs: &Arc<FakeVfs>,
    left: &str,
    right: &str,
    clock: Arc<TestClock>,
) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    Workspace::new_with_clock(mounts, path(left), path(right), clock).expect("workspace")
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "condition was not reached");
}

fn wait_listed(workspace: &Workspace, side: PaneSide) {
    let session = workspace
        .column(side)
        .active()
        .file()
        .expect("file tab")
        .session();
    wait_until(|| session.is_complete());
}

fn wait_terminal(workspace: &Workspace) {
    wait_listed(workspace, PaneSide::Left);
    wait_listed(workspace, PaneSide::Right);
    wait_until(|| {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .all(|side| workspace.project_places_state(side).status != ProjectPlacesStatus::Pending)
    });
}

fn wait_status(workspace: &Workspace, side: PaneSide, status: ProjectPlacesStatus) {
    wait_until(|| workspace.project_places_state(side).status == status);
}

fn seed_favorites(records: Vec<FavoriteRecord>) -> (tempfile::TempDir, FavoriteStore) {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<quickthorn_api::FavoriteGroup>,
    }
    let dir = tempfile::tempdir().expect("favorites directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: records,
            group: Vec::new(),
        })
        .expect("favorites document"),
    )
    .expect("seed favorites");
    (dir, store)
}

fn shelf_favorites() -> Vec<FavoriteRecord> {
    (0..favorite_fixture_count())
        .map(|index| {
            FavoriteRecord::folder(
                format!("fav-{index}"),
                format!("Shelf {index}"),
                favorite_local_target(&path(&format!("/shelf/{index}"))),
            )
        })
        .collect()
}

fn arm_provider_counters(vfs: &FakeVfs) {
    for op in [
        OpKind::List,
        OpKind::Metadata,
        OpKind::Read,
        OpKind::MetadataNoFollow,
        OpKind::ReadBoundedNoFollow,
    ] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
}

fn assert_no_provider_calls(vfs: &FakeVfs) {
    let reports = vfs.fault_reports();
    assert!(
        reports.iter().all(|report| report.calls_seen == 0),
        "folder query must read the discovery cache: {reports:?}"
    );
}

fn search(
    workspace: &Workspace,
    text: &str,
    source: FolderSearchSource,
) -> quickthorn_api::FolderSearchWindow {
    workspace
        .folder_search(FolderSearchArgs {
            text: text.into(),
            source,
            len: 200,
            ..Default::default()
        })
        .expect("cached folder query")
}

fn provenance(row: &FolderSearchRow) -> &ProjectPlaceProvenance {
    row.project.as_ref().expect("project provenance")
}

fn matching<'a>(places: &'a [Place], word: &str) -> Vec<&'a Place> {
    let word = word.to_lowercase();
    places
        .iter()
        .filter(|place| {
            place.label.to_lowercase().contains(&word)
                || place
                    .group
                    .as_ref()
                    .is_some_and(|group| group.to_lowercase().contains(&word))
                || place.target.to_lowercase().contains(&word)
                || "quarkbox".contains(&word)
        })
        .collect()
}

#[test]
fn cached_query_matches_label_group_target_and_root_without_provider_calls() {
    let root = "/work/quarkbox";
    let places = full_project_places();
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/work")
            .dir(root)
            .dir("/work/quarkbox/src")
            .dir("/work/quarkbox/.quickthorn")
            .file_with_content("/work/quarkbox/.quickthorn/places.toml", document(&places))
            .dir("/other"),
    );
    let mut workspace = workspace_at(&vfs, "/work/quarkbox/src", "/other");
    let (_dir, store) = seed_favorites(shelf_favorites());
    workspace
        .attach_hotlist_store(store)
        .expect("attach favorites");
    wait_terminal(&workspace);
    arm_provider_counters(&vfs);

    let by_label = search(&workspace, "blueprints", FolderSearchSource::All);
    assert_no_provider_calls(&vfs);
    let label_hits = matching(&places, "blueprints");
    assert_eq!(by_label.total, label_hits.len() as u64);
    assert_eq!(by_label.rows.len(), label_hits.len());
    assert_eq!(by_label.rows[0].name, label_hits[0].label);
    assert_eq!(by_label.rows[0].path.as_str(), format!("{root}/docs/guide"));
    assert_eq!(provenance(&by_label.rows[0]).relative_target, "docs/guide");
    assert_eq!(provenance(&by_label.rows[0]).project_root.as_str(), root);
    assert!(by_label.rows[0].favorite_id.is_none());
    assert!(!by_label.rows[0].recent);

    let by_group = search(&workspace, "lattice", FolderSearchSource::All);
    let group_hits = matching(&places, "lattice");
    assert_eq!(by_group.total, group_hits.len() as u64);
    assert_eq!(by_group.rows[0].group.as_deref(), Some("Lattice"));
    assert_eq!(provenance(&by_group.rows[0]).relative_target, "docs/readme");

    let by_segment = search(&workspace, "anvil", FolderSearchSource::All);
    let segment_hits = matching(&places, "anvil");
    assert_eq!(by_segment.total, segment_hits.len() as u64);
    assert_eq!(
        by_segment.rows[0].path.as_str(),
        format!("{root}/widget/anvil")
    );

    let by_root = search(&workspace, "quarkbox", FolderSearchSource::All);
    let open_hits = ["/work/quarkbox/src", "/other"]
        .into_iter()
        .filter(|folder| folder.contains("quarkbox"))
        .count();
    assert_eq!(by_root.total, (places.len() + open_hits) as u64);
    let project_rows: Vec<_> = by_root
        .rows
        .iter()
        .filter(|row| row.project.is_some())
        .collect();
    assert_eq!(project_rows.len(), places.len());
    assert_eq!(
        by_root.project.as_ref().map(|state| state.status),
        Some(ProjectPlacesStatus::Active)
    );
    assert_eq!(
        by_root
            .project
            .as_ref()
            .and_then(|state| state.root.as_ref())
            .map(|root| root.as_str()),
        Some(root)
    );
    let again = search(&workspace, "quarkbox", FolderSearchSource::All);
    let ids: Vec<_> = by_root.rows.iter().map(|row| row.id.clone()).collect();
    assert_eq!(
        again
            .rows
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ids.iter().map(String::as_str).collect::<Vec<_>>()
    );
    let project_ids: Vec<_> = by_root
        .rows
        .iter()
        .filter(|row| row.project.is_some())
        .map(|row| row.id.clone())
        .collect();
    assert_eq!(project_ids.len(), places.len());
    assert_eq!(
        project_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        places.len()
    );

    let shelves = search(&workspace, "shelf", FolderSearchSource::All);
    assert_eq!(shelves.total, favorite_fixture_count() as u64);
    assert!(shelves.rows.iter().all(|row| row.project.is_none()));
    assert_no_provider_calls(&vfs);
}

#[test]
fn project_identity_ignores_label_and_file_order() {
    let root = "/work/quickthorn";
    let places = vec![
        place("Release build", None, "target/release"),
        place("Guide", Some("Docs"), "docs"),
    ];
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/work")
            .dir(root)
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content(
                "/work/quickthorn/.quickthorn/places.toml",
                document(&places),
            )
            .dir("/other"),
    );
    let workspace = workspace_at(&vfs, root, "/other");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    let before = search(&workspace, "", FolderSearchSource::Project);
    let ids: std::collections::BTreeMap<_, _> = before
        .rows
        .iter()
        .map(|row| (provenance(row).relative_target.clone(), row.id.clone()))
        .collect();
    assert_eq!(ids.len(), places.len());

    let rewritten = vec![
        place("Renamed guide", Some("Other"), "docs"),
        place("Renamed release", None, "target/release"),
    ];
    let file = path("/work/quickthorn/.quickthorn/places.toml");
    let mut handle = vfs.write(&file, WriteOptions::default()).expect("rewrite");
    handle.write(&document(&rewritten)).expect("write places");
    handle.finish().expect("publish places");
    let revision = workspace.project_places_state(PaneSide::Left).revision;
    workspace.reload_project_places();
    wait_until(|| {
        let state = workspace.project_places_state(PaneSide::Left);
        state.status == ProjectPlacesStatus::Active && state.revision != revision
    });
    let after = search(&workspace, "", FolderSearchSource::Project);
    assert_eq!(
        after
            .rows
            .iter()
            .map(|row| (provenance(row).relative_target.as_str(), row.id.as_str()))
            .collect::<std::collections::BTreeMap<_, _>>(),
        ids.iter()
            .map(|(target, id)| (target.as_str(), id.as_str()))
            .collect()
    );
    assert_eq!(
        after
            .rows
            .iter()
            .find(|row| provenance(row).relative_target == "docs")
            .map(|row| row.name.as_str()),
        Some("Renamed guide")
    );
}

#[test]
fn empty_all_lists_favorites_then_file_order_then_five_recents() {
    let root = "/work/quickthorn";
    let places = vec![
        place("Alpha", None, "alpha"),
        place("Beta", None, "beta"),
        place("Gamma", None, "gamma"),
    ];
    let favorites = vec![
        FavoriteRecord::folder(
            "fav-0",
            "First",
            favorite_local_target(&path("/saved/first")),
        ),
        FavoriteRecord::folder(
            "fav-1",
            "Second",
            favorite_local_target(&path("/saved/second")),
        ),
        FavoriteRecord::folder(
            "fav-2",
            "Third",
            favorite_local_target(&path("/saved/third")),
        ),
    ];
    let mut builder = FakeVfs::builder()
        .dir("/work")
        .dir(root)
        .dir("/work/quickthorn/src")
        .dir("/work/quickthorn/.quickthorn")
        .file_with_content(
            "/work/quickthorn/.quickthorn/places.toml",
            document(&places),
        )
        .dir("/other")
        .dir("/saved");
    let visits = (0..8)
        .map(|index| format!("/recent/{index}"))
        .collect::<Vec<_>>();
    for visit in &visits {
        builder = builder.dir(visit);
    }
    let vfs = local_with(
        builder
            .dir("/saved/first")
            .dir("/saved/second")
            .dir("/saved/third"),
    );
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/other");
    let (_dir, store) = seed_favorites(favorites);
    workspace
        .attach_hotlist_store(store)
        .expect("attach favorites");
    wait_terminal(&workspace);
    for visit in &visits {
        workspace
            .navigate(PaneSide::Left, path(visit))
            .expect("visit");
        wait_listed(&workspace, PaneSide::Left);
        workspace.record_successful_folder_visits();
    }
    workspace
        .navigate(PaneSide::Left, path("/work/quickthorn/src"))
        .expect("return to the project");
    wait_listed(&workspace, PaneSide::Left);
    workspace.record_successful_folder_visits();
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);

    let page = search(&workspace, "", FolderSearchSource::All);
    let newest_recents = visits.iter().rev().take(4).map(String::as_str);
    let expected: Vec<String> = ["/saved/first", "/saved/second", "/saved/third"]
        .into_iter()
        .chain([
            "/work/quickthorn/alpha",
            "/work/quickthorn/beta",
            "/work/quickthorn/gamma",
        ])
        .chain(std::iter::once("/work/quickthorn/src"))
        .chain(newest_recents)
        .map(str::to_owned)
        .collect();
    assert_eq!(
        page.rows
            .iter()
            .map(|row| row.path.as_str().to_owned())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(page.total, expected.len() as u64);
    assert!(page.rows[..3]
        .iter()
        .all(|row| row.favorite_id.is_some() && row.project.is_none()));
    assert!(page.rows[3..6]
        .iter()
        .all(|row| row.project.is_some() && row.favorite_id.is_none()));
    assert!(page.rows[6..]
        .iter()
        .all(|row| row.recent && row.project.is_none() && row.favorite_id.is_none()));
}

#[test]
fn project_filter_reports_only_project_rows_and_the_pane_status() {
    let root = "/work/quarkbox";
    let places = full_project_places();
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/work")
            .dir(root)
            .dir("/work/quarkbox/.quickthorn")
            .file_with_content("/work/quarkbox/.quickthorn/places.toml", document(&places))
            .dir("/other"),
    );
    let mut workspace = workspace_at(&vfs, root, "/other");
    let (_dir, store) = seed_favorites(shelf_favorites());
    workspace
        .attach_hotlist_store(store)
        .expect("attach favorites");
    wait_terminal(&workspace);
    arm_provider_counters(&vfs);

    let page = search(&workspace, "", FolderSearchSource::Project);
    assert_eq!(page.total, places.len() as u64);
    assert_eq!(page.rows.len(), places.len());
    assert!(page
        .rows
        .iter()
        .all(|row| row.project.is_some() && row.favorite_id.is_none()));
    assert_eq!(
        page.rows
            .iter()
            .map(|row| provenance(row).relative_target.as_str())
            .collect::<Vec<_>>(),
        places
            .iter()
            .map(|place| place.target.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        page.project.as_ref().map(|state| state.status),
        Some(ProjectPlacesStatus::Active)
    );
    let shelves = search(&workspace, "shelf", FolderSearchSource::Project);
    assert_eq!(shelves.total, 0);
    assert_no_provider_calls(&vfs);
}

#[test]
fn each_pane_queries_its_own_cached_project() {
    let alpha = vec![place("Release build", None, "target/release")];
    let beta = vec![place("Release build", None, "out/release")];
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/alpha")
            .dir("/work/alpha/src")
            .dir("/work/alpha/.quickthorn")
            .file_with_content("/work/alpha/.quickthorn/places.toml", document(&alpha))
            .dir("/work/beta")
            .dir("/work/beta/src")
            .dir("/work/beta/.quickthorn")
            .file_with_content("/work/beta/.quickthorn/places.toml", document(&beta))
            .dir("/other"),
    );
    let mut workspace = workspace_at(&vfs, "/work/alpha/src", "/work/beta/src");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    wait_status(&workspace, PaneSide::Right, ProjectPlacesStatus::Active);
    arm_provider_counters(&vfs);
    workspace.set_active_side(PaneSide::Left);
    let left = search(&workspace, "release", FolderSearchSource::All);
    let right_capture = workspace.capture_folder_pane(PaneSide::Right);
    let right = workspace
        .folder_search(FolderSearchArgs {
            text: "release".into(),
            context: Some(right_capture),
            ..Default::default()
        })
        .expect("right pane query");
    workspace.set_active_side(PaneSide::Right);
    let left_capture = workspace.capture_folder_pane(PaneSide::Left);
    let captured_left = workspace
        .folder_search(FolderSearchArgs {
            text: "release".into(),
            context: Some(left_capture),
            ..Default::default()
        })
        .expect("captured left query");
    assert_eq!(left.rows[0].path.as_str(), "/work/alpha/target/release");
    assert_eq!(right.rows[0].path.as_str(), "/work/beta/out/release");
    assert_eq!(
        captured_left.rows[0].path.as_str(),
        "/work/alpha/target/release"
    );
    assert_eq!(
        right
            .project
            .as_ref()
            .and_then(|state| state.root.as_ref())
            .map(|root| root.as_str()),
        Some("/work/beta")
    );
    assert_eq!(left.total, 1);
    assert_eq!(right.total, 1);
    assert_no_provider_calls(&vfs);
}

#[test]
fn pending_query_adds_project_rows_later_without_changing_identities() {
    let places = vec![place("Release build", None, "target/release")];
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/quickthorn")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content(
                "/work/quickthorn/.quickthorn/places.toml",
                document(&places),
            )
            .dir("/free"),
    );
    let (rule, gate) = FaultRule::hang(OpKind::MetadataNoFollow);
    vfs.schedule(rule.on_path(&path("/work/quickthorn/.quickthorn")));
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut workspace = workspace_at_clock(&vfs, "/work/quickthorn", "/free", Arc::clone(&clock));
    let favorite = FavoriteRecord::folder(
        "kept",
        "Kept shelf",
        favorite_local_target(&path("/shelf/kept")),
    );
    let (_dir, store) = seed_favorites(vec![favorite]);
    workspace
        .attach_hotlist_store(store)
        .expect("attach favorites");
    assert!(
        gate.wait_until_entered(Duration::from_secs(5)),
        "discovery did not hang"
    );
    wait_listed(&workspace, PaneSide::Left);
    wait_listed(&workspace, PaneSide::Right);

    let pending = search(&workspace, "", FolderSearchSource::All);
    assert_eq!(
        pending.project.as_ref().map(|state| state.status),
        Some(ProjectPlacesStatus::Pending)
    );
    assert!(pending.rows.iter().all(|row| row.project.is_none()));
    let kept = pending
        .rows
        .iter()
        .find(|row| row.favorite_id.as_deref() == Some("kept"))
        .expect("favorite");
    let kept_id = kept.id.clone();

    gate.release();
    wait_until(|| gate.waiting() == 0);
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    let active = search(&workspace, "", FolderSearchSource::All);
    let second = search(&workspace, "", FolderSearchSource::All);
    assert_eq!(
        active.project.as_ref().map(|state| state.status),
        Some(ProjectPlacesStatus::Active)
    );
    let project_rows: Vec<_> = active
        .rows
        .iter()
        .filter(|row| row.project.is_some())
        .collect();
    assert_eq!(project_rows.len(), places.len());
    assert_eq!(
        project_rows[0].path.as_str(),
        "/work/quickthorn/target/release"
    );
    assert_eq!(
        active
            .rows
            .iter()
            .find(|row| row.favorite_id.as_deref() == Some("kept"))
            .map(|row| row.id.as_str()),
        Some(kept_id.as_str())
    );
    assert_eq!(
        second
            .rows
            .iter()
            .filter(|row| row.project.is_some())
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        project_rows
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn quick_menu_keeps_a_bounded_project_section_out_of_saved_favorites() {
    let root = "/work/quarkbox";
    let mut places = vec![
        place("Blueprints", None, "docs/guide"),
        place("Guide", Some("Lattice"), "docs/readme"),
    ];
    for index in 0..12 {
        places.push(place(
            &format!("Extra {index}"),
            None,
            &format!("extra/{index}"),
        ));
    }
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/work")
            .dir(root)
            .dir("/work/quarkbox/docs")
            .dir("/work/quarkbox/.quickthorn")
            .file_with_content("/work/quarkbox/.quickthorn/places.toml", document(&places))
            .dir("/other"),
    );
    let mut workspace = workspace_at(&vfs, "/work/quarkbox/docs", "/other");
    let saved = favorite_local_target(&path("/work/quarkbox/docs/guide"));
    let (_dir, store) = seed_favorites(vec![FavoriteRecord::folder(
        "saved-guide",
        "Saved guide",
        saved.clone(),
    )]);
    workspace
        .attach_hotlist_store(store)
        .expect("attach favorites");
    wait_terminal(&workspace);
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let menu = workspace
        .folder_quick_menu(context, &quickthorn_core::default_keymap().expect("keymap"))
        .expect("quick menu");
    let FolderQuickMenuSection::Project {
        name,
        rows,
        total,
        omitted,
    } = menu
        .sections
        .iter()
        .find(|section| matches!(section, FolderQuickMenuSection::Project { .. }))
        .expect("project section")
    else {
        unreachable!("project section");
    };
    assert_eq!(name, "quarkbox");
    assert_eq!(rows.len(), 12);
    assert_eq!(*total, 13);
    assert_eq!(*omitted, 1);
    assert_eq!(rows[0].name, "Guide");
    assert_eq!(rows[0].group.as_deref(), Some("Lattice"));
    assert_eq!(rows[0].source, FolderSearchSource::Project);
    assert!(rows[0].favorite_id.is_none());
    assert_eq!(provenance_menu(&rows[0]).relative_target, "docs/readme");
    assert_eq!(provenance_menu(&rows[0]).project_root.as_str(), root);
    let snapshot = workspace.project_places_snapshot(PaneSide::Left);
    let guide = snapshot
        .entries
        .iter()
        .find(|entry| entry.relative_target == "docs/readme")
        .expect("guide entry");
    assert_eq!(rows[0].id, guide.id.0);
    assert!(rows.iter().all(|row| row.target != saved));
    assert!(menu.sections.iter().any(|section| matches!(
        section,
        FolderQuickMenuSection::Ungrouped { rows } if rows.iter().any(|row| row.favorite_id.as_deref() == Some("saved-guide"))
    )));
    assert_eq!(
        menu.project.as_ref().map(|state| state.status),
        Some(ProjectPlacesStatus::Active)
    );
    let kinds: Vec<_> = menu
        .sections
        .iter()
        .map(|section| match section {
            FolderQuickMenuSection::Ungrouped { .. } | FolderQuickMenuSection::Group { .. } => {
                "favorites"
            }
            FolderQuickMenuSection::Project { .. } => "project",
            FolderQuickMenuSection::Recent { .. } => "recent",
            FolderQuickMenuSection::Suggested { .. } => "suggested",
        })
        .collect();
    assert_eq!(kinds.first().copied(), Some("favorites"));
    assert!(kinds
        .windows(2)
        .any(|pair| pair == ["favorites", "project"]));
}

fn provenance_menu(row: &quickthorn_api::FolderQuickMenuRow) -> &ProjectPlaceProvenance {
    row.project.as_ref().expect("project provenance")
}
