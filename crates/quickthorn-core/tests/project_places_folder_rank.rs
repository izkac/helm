//! Project-places task 5.2: rank and merge project rows by typed target.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteRecord, FavoriteTarget, FolderSearchArgs, FolderSearchSource, PaneSide,
    ProjectPlacesStatus,
};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};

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

fn workspace_at(vfs: &Arc<FakeVfs>, left: &str, right: &str) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    Workspace::new(mounts, path(left), path(right)).expect("workspace")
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

fn wait_active(workspace: &Workspace, side: PaneSide) {
    wait_listed(workspace, PaneSide::Left);
    wait_listed(workspace, PaneSide::Right);
    wait_until(|| workspace.project_places_state(side).status == ProjectPlacesStatus::Active);
}

fn attach(workspace: &mut Workspace, records: Vec<FavoriteRecord>) -> tempfile::TempDir {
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
    workspace
        .attach_hotlist_store(store)
        .expect("attach favorites");
    dir
}

fn search(workspace: &Workspace, text: &str, source: FolderSearchSource) -> Vec<String> {
    workspace
        .folder_search(FolderSearchArgs {
            text: text.into(),
            source,
            len: 200,
            ..Default::default()
        })
        .expect("cached folder query")
        .rows
        .iter()
        .map(|row| row.path.as_str().to_owned())
        .collect()
}

#[test]
fn favorite_and_project_merge_keeps_the_favorite_and_adds_the_project_badge() {
    let root = "/work/quickthorn";
    let shared = format!("{root}/docs");
    let places = vec![place("Docs", Some("Writing"), "docs")];
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/work")
            .dir(root)
            .dir("/work/quickthorn/docs")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content(
                "/work/quickthorn/.quickthorn/places.toml",
                document(&places),
            )
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut workspace = workspace_at(&vfs, root, "/other");
    let mut favorite = FavoriteRecord::folder(
        "fav-docs",
        "Quickthorn docs",
        favorite_local_target(&path(&shared)),
    );
    favorite.quick_key = Some(4);
    let _favorites = attach(&mut workspace, vec![favorite]);
    wait_active(&workspace, PaneSide::Left);

    let page = workspace
        .folder_search(FolderSearchArgs {
            text: "docs".into(),
            len: 200,
            ..Default::default()
        })
        .expect("merged query");
    let rows: Vec<_> = page
        .rows
        .iter()
        .filter(|row| row.path.as_str() == shared)
        .collect();
    assert_eq!(rows.len(), 1, "one typed target is one result");
    assert_eq!(rows[0].id, "fav-docs");
    assert_eq!(rows[0].name, "Quickthorn docs");
    assert_eq!(rows[0].quick_key, Some(4));
    assert_eq!(rows[0].favorite_id.as_deref(), Some("fav-docs"));
    let project = rows[0].project.as_ref().expect("project badge");
    assert_eq!(project.project_root.as_str(), root);
    assert_eq!(project.relative_target, "docs");

    let filtered = workspace
        .folder_search(FolderSearchArgs {
            text: "docs".into(),
            source: FolderSearchSource::Project,
            len: 200,
            ..Default::default()
        })
        .expect("project filter");
    assert_eq!(filtered.rows.len(), 1);
    assert_eq!(filtered.rows[0].id, "fav-docs");
    assert!(filtered.rows[0].project.is_some());
}

#[test]
fn project_and_recent_merge_keeps_the_project_and_adds_the_recent_badge() {
    let root = "/work/quickthorn";
    let shared = format!("{root}/docs");
    let places = vec![place("Docs", None, "docs")];
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/work")
            .dir(root)
            .dir("/work/quickthorn/docs")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content(
                "/work/quickthorn/.quickthorn/places.toml",
                document(&places),
            )
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/docs", "/other");
    wait_active(&workspace, PaneSide::Left);
    workspace
        .navigate(PaneSide::Left, path("/other"))
        .expect("leave");
    wait_listed(&workspace, PaneSide::Left);
    workspace.record_successful_folder_visits();
    workspace
        .navigate(PaneSide::Left, path(&shared))
        .expect("return");
    wait_listed(&workspace, PaneSide::Left);
    workspace.record_successful_folder_visits();
    wait_active(&workspace, PaneSide::Left);

    let page = workspace
        .folder_search(FolderSearchArgs {
            text: "docs".into(),
            len: 200,
            ..Default::default()
        })
        .expect("project recent query");
    let rows: Vec<_> = page
        .rows
        .iter()
        .filter(|row| row.path.as_str() == shared)
        .collect();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].id.starts_with("project:"), "{}", rows[0].id);
    assert!(rows[0].recent);
    assert!(rows[0].project.is_some());
    assert!(rows[0].favorite_id.is_none());
}

#[test]
fn exact_project_label_ranks_above_a_fuzzy_favorite() {
    let root = "/work/quickthorn";
    let places = vec![place("logs", None, "out/build")];
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/work")
            .dir(root)
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content(
                "/work/quickthorn/.quickthorn/places.toml",
                document(&places),
            )
            .dir("/saved")
            .dir("/saved/catalogs")
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut workspace = workspace_at(&vfs, root, "/other");
    let _favorites = attach(
        &mut workspace,
        vec![FavoriteRecord::folder(
            "fav-logs",
            "catalogs",
            favorite_local_target(&path("/saved/catalogs")),
        )],
    );
    wait_active(&workspace, PaneSide::Left);
    assert_eq!(
        search(&workspace, "logs", FolderSearchSource::All),
        vec![format!("{root}/out/build"), "/saved/catalogs".to_owned(),]
    );
}

#[test]
fn case_distinct_targets_stay_separate() {
    let root = "/work/quickthorn";
    let places = vec![place("Lower", None, "docs")];
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/work")
            .dir(root)
            .dir("/work/quickthorn/docs")
            .dir("/work/quickthorn/Docs")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content(
                "/work/quickthorn/.quickthorn/places.toml",
                document(&places),
            )
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut workspace = workspace_at(&vfs, root, "/other");
    let _favorites = attach(
        &mut workspace,
        vec![FavoriteRecord::folder(
            "fav-upper",
            "Upper docs",
            favorite_local_target(&path("/work/quickthorn/Docs")),
        )],
    );
    wait_active(&workspace, PaneSide::Left);
    let page = workspace
        .folder_search(FolderSearchArgs {
            text: "docs".into(),
            len: 200,
            ..Default::default()
        })
        .expect("case query");
    let targets: Vec<&FavoriteTarget> = page.rows.iter().map(|row| &row.target).collect();
    assert!(targets.contains(&&favorite_local_target(&path("/work/quickthorn/docs"))));
    assert!(targets.contains(&&favorite_local_target(&path("/work/quickthorn/Docs"))));
    assert_ne!(
        favorite_local_target(&path("/work/quickthorn/docs")),
        favorite_local_target(&path("/work/quickthorn/Docs"))
    );
    assert_eq!(targets.len(), 2);
}

#[test]
fn same_match_class_orders_favorite_project_recent_then_open_tab() {
    let root = "/work/quickthorn";
    let mut places = (0..5)
        .map(|index| place(&format!("Keep {index}"), None, &format!("keep/{index}")))
        .collect::<Vec<_>>();
    places.push(place("Alpha", None, "place-alpha"));
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/work")
            .dir(root)
            .dir("/work/quickthorn/src")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content(
                "/work/quickthorn/.quickthorn/places.toml",
                document(&places),
            )
            .dir("/saved")
            .dir("/saved/alpha")
            .dir("/recent")
            .dir("/recent/alpha")
            .dir("/tabs")
            .dir("/tabs/alpha")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/tabs/alpha");
    let _favorites = attach(
        &mut workspace,
        vec![FavoriteRecord::folder(
            "fav-alpha",
            "Alpha",
            favorite_local_target(&path("/saved/alpha")),
        )],
    );
    wait_active(&workspace, PaneSide::Left);
    workspace
        .navigate(PaneSide::Left, path("/recent/alpha"))
        .expect("visit recent");
    wait_listed(&workspace, PaneSide::Left);
    workspace.record_successful_folder_visits();
    workspace
        .navigate(PaneSide::Left, path("/work/quickthorn/src"))
        .expect("return");
    wait_listed(&workspace, PaneSide::Left);
    workspace.record_successful_folder_visits();
    wait_active(&workspace, PaneSide::Left);

    assert_eq!(
        search(&workspace, "alpha", FolderSearchSource::All),
        vec![
            "/saved/alpha".to_owned(),
            format!("{root}/place-alpha"),
            "/recent/alpha".to_owned(),
            "/tabs/alpha".to_owned(),
        ]
    );

    let tabs = workspace
        .folder_search(FolderSearchArgs {
            text: "alpha".into(),
            source: FolderSearchSource::OpenTabs,
            len: 200,
            ..Default::default()
        })
        .expect("open tabs");
    let tab = tabs
        .rows
        .iter()
        .find(|row| row.path.as_str() == "/tabs/alpha")
        .expect("open tab");
    assert!(tab.id.starts_with("tab:"), "{}", tab.id);
    assert!(tab.project.is_none());
    let project = workspace
        .folder_search(FolderSearchArgs {
            text: "alpha".into(),
            source: FolderSearchSource::Project,
            len: 200,
            ..Default::default()
        })
        .expect("project");
    assert_ne!(tab.id, project.rows[0].id);
}
