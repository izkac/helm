//! Task 1.2 regressions for folder suggestions.
//! Each later task that implements the behaviour makes its test pass.
//!
//! Visits surviving a fresh workspace, excluded folders, corruption recovery
//! and turn-off deletion need a suggestions store the public `Workspace` API
//! does not attach yet. Those regressions live in
//! `apps/quickthorn-cli/tests/folder_suggestions_regressions.rs`.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{FavoriteRecord, FolderSearchArgs, PaneSide};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};

fn record(id: &str, name: &str, path: &str) -> FavoriteRecord {
    FavoriteRecord::folder(
        id,
        name,
        favorite_local_target(&VPath::parse(path).expect("path")),
    )
}

/// One local volume at the fake root, so eligibility finds a cached volume.
struct RootVolume;

impl quickthorn_platform::drives::DriveProbe for RootVolume {
    fn probe(&self) -> quickthorn_platform::drives::DriveSnapshot {
        let root = if cfg!(windows) { "\\" } else { "/" };
        quickthorn_platform::drives::DriveSnapshot {
            entries: vec![quickthorn_platform::drives::DriveEntry {
                root: std::path::PathBuf::from(root),
                label: "root".into(),
                kind: quickthorn_platform::drives::VolumeKind::Local,
                media: quickthorn_platform::drives::MediaKind::Fixed,
                access: quickthorn_platform::drives::DriveAccess::Reachable,
                total_bytes: None,
                available_bytes: None,
                smb_identity: None,
            }],
            errors: Vec::new(),
        }
    }
}

fn wait_until_listed(workspace: &Workspace, side: PaneSide) {
    let session = workspace
        .column(side)
        .active()
        .file()
        .expect("file tab")
        .session();
    let until = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(
        session.is_complete(),
        "listing must finish before the query"
    );
}

/// Suggested is a learned source after the saved favorites, not a reordering of them.
#[test]
fn suggested_appears_after_favorites_without_reordering_them() {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<quickthorn_api::FavoriteGroup>,
    }

    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: vec![
                record("fav-a", "Alpha", "/fav-a"),
                record("fav-b", "Beta", "/fav-b"),
            ],
            group: Vec::new(),
        })
        .expect("favorites document"),
    )
    .expect("seed favorites");

    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/fav-a")
            .dir("/fav-b")
            .dir("/projects")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let mut workspace = Workspace::new_with_drives(
        mounts,
        VPath::parse("/fav-a").expect("left"),
        VPath::parse("/fav-b").expect("right"),
        quickthorn_platform::drives::DriveCache::new(Box::new(RootVolume)),
    )
    .expect("workspace");
    workspace.drives().read();
    wait_until_listed(&workspace, PaneSide::Left);
    workspace
        .attach_hotlist_store(store)
        .expect("attach favorites");
    // Since task 4.1 the store attaches through the public API (it did not
    // exist when this regression was written); suggestions are turned on
    // explicitly because the compiled default is off until the gate passes.
    let roots = quickthorn_core::suggestions::SuggestionRoots {
        temp: vec![dir.path().join("no-temp")],
        trash: Vec::new(),
        data_dir: dir.path().join("no-data"),
        home: dir.path().join("no-home"),
    };
    workspace
        .attach_suggestions_store(
            dir.path().join("folder-suggestions.toml"),
            quickthorn_core::suggestions::SuggestionsAttachOptions {
                probe: quickthorn_core::suggestions::FixedSuggestionsProbe::new(true, false, false),
                day: Arc::new(quickthorn_core::suggestions::FixedUtcDay(20_000)),
                clock: Arc::new(quickthorn_core::SystemClock),
                trace: None,
                roots,
                background_tick: None,
                timings: quickthorn_core::suggestions::SuggestionTimings::default(),
            },
        )
        .expect("attach suggestions");
    workspace
        .navigate(PaneSide::Left, VPath::parse("/projects").expect("visit"))
        .expect("visit /projects");
    wait_until_listed(&workspace, PaneSide::Left);
    // Leave /projects so it is not the invoking folder (Decision 10 omits the
    // invoking folder from Suggested); navigating promotes the visit.
    workspace
        .navigate(PaneSide::Left, VPath::parse("/fav-a").expect("back"))
        .expect("leave /projects");
    wait_until_listed(&workspace, PaneSide::Left);

    let page = workspace
        .folder_search(FolderSearchArgs {
            text: String::new(),
            ..Default::default()
        })
        .expect("folder query");
    let favorite_ids: Vec<_> = page
        .rows
        .iter()
        .filter_map(|row| row.favorite_id.clone())
        .collect::<Vec<_>>();
    let visited_at = page
        .rows
        .iter()
        .position(|row| row.path.as_str() == "/projects");
    let visited_json = serde_json::to_string(
        &page
            .rows
            .iter()
            .find(|row| row.path.as_str() == "/projects"),
    )
    .unwrap_or_default();

    assert!(
        favorite_ids == ["fav-a".to_string(), "fav-b".to_string()]
            && visited_at.is_some_and(|index| index >= favorite_ids.len())
            && visited_json.contains("suggested"),
        "Suggested must appear after favorites without reordering them: \
         fav-a then fav-b must stay in saved order, and /projects must carry \
         the Suggested source. favorites={favorite_ids:?} visited_at={visited_at:?} \
         row={visited_json}"
    );
}
