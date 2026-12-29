//! First regression contracts for favorite-durable-identity (Forge task 1.2).
#![allow(clippy::expect_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteRecord, FolderOpenMode, FolderResolveArgs, FolderSearchArgs, FolderSearchSource,
    FolderWorkStatus, HotlistGoArgs, PaneSide,
};
use quickthorn_core::{favorite_local_target, favorite_target_display, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, LocalProvider, Metadata, MountTable, ProviderKind,
    ReadHandle, VPath, VfsProvider, WatchStream,
};
use serde_json::{json, Value};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("fixture path")
}

fn settle_listing(workspace: &Workspace, side: PaneSide) {
    let session = workspace
        .column(side)
        .active()
        .file()
        .expect("file")
        .session();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() {
        assert!(Instant::now() < deadline, "fixture listing never completed");
        std::thread::yield_now();
    }
}

fn settle_open(workspace: &mut Workspace, intent: &str) -> quickthorn_api::FolderOpenResult {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let result = workspace.folder_open_result(intent).expect("open result");
        if result.status != FolderWorkStatus::Pending {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "activation worker never completed"
        );
        std::thread::yield_now();
    }
}

fn pane_state(workspace: &Workspace) -> Value {
    let panes: Vec<_> = [PaneSide::Left, PaneSide::Right]
        .into_iter()
        .map(|side| {
            let column = workspace.column(side);
            let tabs: Vec<_> = column
                .tabs()
                .iter()
                .map(|tab| {
                    let file = tab.file().expect("file");
                    let mut marks: Vec<_> = file
                        .selection()
                        .iter()
                        .map(|id| format!("{id:?}"))
                        .collect();
                    marks.sort();
                    json!({
                        "id": tab.id(), "route_generation": tab.route_generation(),
                        "path": file.path().display(), "cursor": format!("{:?}", file.cursor()), "marks": marks,
                        "history": format!("{:?}", tab.history()),
                    })
                })
                .collect();
            json!({"side": side, "active_tab": column.active().id(), "tabs": tabs})
        })
        .collect();
    json!({"active_side": workspace.active_side(), "panes": panes})
}

#[test]
fn renamed_local_favorite_offers_exact_candidate_without_changing_store_or_panes() {
    // Native identity has no injectable favorite resolver yet. A real rename
    // keeps this test honest about the OS identity seam instead of pretending
    // FakeVfs's logical Local kind supplies a native path.
    let directory = tempfile::tempdir().expect("native fixture");
    for name in ["left", "right", "before", "unrelated"] {
        std::fs::create_dir(directory.path().join(name)).expect("fixture folder");
    }
    std::fs::write(directory.path().join("left/marked.txt"), b"left").expect("left mark");
    std::fs::write(directory.path().join("right/marked.txt"), b"right").expect("right mark");
    let root = VPath::from_os_path(directory.path()).expect("native root");
    let local_path = |name: &str| {
        VPath::from_os_path(&directory.path().join(name)).expect("native fixture path")
    };
    let original = local_path("before");
    let candidate = local_path("after");
    let mut mounts = MountTable::new();
    mounts.mount(
        root,
        Arc::new(LocalProvider::new(directory.path().to_owned())),
    );
    let mut workspace =
        Workspace::new(mounts, local_path("left"), local_path("right")).expect("native workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        settle_listing(&workspace, side);
    }
    let store = FavoriteStore::at(directory.path().join("favorites.toml"));
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach store");
    let record =
        FavoriteRecord::folder("durable-folder", "Before", favorite_local_target(&original));
    let write = workspace
        .prepare_hotlist_add(serde_json::from_value(json!({"record": record})).expect("save args"))
        .expect("prepare durable save");
    workspace
        .finish_favorite_write(write.perform())
        .expect("durable save");

    workspace
        .begin_favorite_open(HotlistGoArgs {
            id: Some(record.id.clone()),
            intent: Some("capture-before-rename".into()),
            ..Default::default()
        })
        .expect("successful activation accepted");
    let opened = workspace
        .wait_folder_open("capture-before-rename", Duration::from_secs(5))
        .expect("activation worker completes");
    assert_eq!(opened.status, FolderWorkStatus::Opened);
    settle_listing(&workspace, PaneSide::Left);
    workspace.record_successful_folder_visits();
    workspace
        .favorite_health_flush_handle()
        .expect("capture writer")
        .flush(Duration::from_secs(5))
        .expect("drain successful capture before leaving");
    workspace.poll_favorite_health_cache();
    assert!(
        workspace
            .cached_favorite_state(&record.id)
            .and_then(|state| state.identity.as_ref())
            .is_some(),
        "successful native activation must finish its capture before the rename"
    );
    workspace
        .navigate(PaneSide::Left, local_path("left"))
        .expect("leave favorite");
    settle_listing(&workspace, PaneSide::Left);
    for side in [PaneSide::Left, PaneSide::Right] {
        workspace.set_active_side(side);
        let marked_row = workspace
            .column(side)
            .active()
            .file()
            .expect("file")
            .query_window(0, 10)
            .rows
            .iter()
            .position(|row| !row.is_parent)
            .expect("fixture file row");
        workspace
            .toggle_selection_at(marked_row as u64)
            .expect("mark file and land cursor");
        assert_eq!(
            workspace
                .column(side)
                .active()
                .file()
                .expect("file")
                .selection()
                .len(),
            1,
            "both panes must carry a real mark before the relocation offer"
        );
    }
    workspace.set_active_side(PaneSide::Left);

    // Another directory has a different identity; its existence cannot stand
    // in for resolving the saved folder to the exact renamed object.
    std::fs::rename(
        directory.path().join("before"),
        directory.path().join("after"),
    )
    .expect("same-volume rename");
    assert!(!directory.path().join("before").exists());
    assert!(directory.path().join("after").is_dir());
    let before_panes = pane_state(&workspace);
    let before_session = workspace.session_snapshot();
    let before_revision = workspace.hotlist().revision();
    let before_bytes = std::fs::read(store.path()).expect("original favorite document");
    workspace
        .begin_favorite_open(HotlistGoArgs {
            id: Some(record.id.clone()),
            intent: Some("offer-after-rename".into()),
            context: Some(workspace.capture_folder_context(Some(PaneSide::Left))),
            mode: FolderOpenMode::OtherNewTab,
            ..Default::default()
        })
        .expect("missing favorite activation accepted");
    let result = settle_open(&mut workspace, "offer-after-rename");

    assert_eq!(workspace.hotlist().revision(), before_revision);
    assert_eq!(
        std::fs::read(store.path()).expect("unchanged document"),
        before_bytes
    );
    assert_eq!(
        workspace.hotlist().entries()[0].folder_target(),
        Some(&favorite_local_target(&original))
    );
    assert_eq!(workspace.session_snapshot(), before_session);
    assert_eq!(
        pane_state(&workspace),
        before_panes,
        "an offer must not open a tab or navigate"
    );
    let result = serde_json::to_value(result).expect("typed open result");
    assert_eq!(
        result["relocation"]["status"], "offered",
        "renamed favorite must offer relocation, got {result}"
    );
    assert_eq!(
        result["relocation"]["candidate"],
        favorite_target_display(&favorite_local_target(&candidate))
    );
    assert_eq!(result["relocation"]["favorite_id"], record.id);
    assert!(
        result["relocation"]["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "offer needs an opaque confirmation token"
    );
}

struct CountingProvider {
    inner: FakeVfs,
    calls: AtomicUsize,
}

impl CountingProvider {
    fn count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn called(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

impl VfsProvider for CountingProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            metadata_no_follow: true,
            read: true,
            read_bounded_no_follow: true,
            watch: true,
            ..Default::default()
        }
    }
    fn list(&self, path: &VPath, options: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.called();
        self.inner.list(path, options)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.called();
        self.inner.metadata(path)
    }
    fn metadata_no_follow(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.called();
        self.inner.metadata_no_follow(path)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.called();
        self.inner.read(path)
    }
    fn read_bounded_no_follow(
        &self,
        path: &VPath,
        limit: usize,
    ) -> quickthorn_vfs::Result<Vec<u8>> {
        self.called();
        self.inner.read_bounded_no_follow(path, limit)
    }
    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<WatchStream> {
        self.called();
        self.inner.watch(path)
    }
    fn to_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<PathBuf> {
        self.called();
        self.inner.to_os_path(path)
    }
}

#[test]
fn picker_search_paging_and_pick_only_over_thousand_favorites_make_zero_provider_calls() {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
    }
    let records: Vec<_> = (0..1000)
        .map(|index| {
            FavoriteRecord::folder(
                format!("favorite-{index}"),
                format!("Folder {index}"),
                favorite_local_target(&path(&format!("/collection/{index}"))),
            )
        })
        .collect();
    let expected_last = records.last().expect("last record").clone();
    let count = records.len();
    let directory = tempfile::tempdir().expect("cached store");
    let store = FavoriteStore::at(directory.path().join("favorites.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: records,
        })
        .expect("favorite document"),
    )
    .expect("seed favorites");
    use quickthorn_core::favorite_state_store::{
        FavoriteHealthState, FavoriteRecordedOutcome, FavoriteStateDay, FavoriteStateDocument,
        FavoriteStateRecord, StateObservationOrder,
    };
    let state = FavoriteStateDocument {
        favorite: (0..count)
            .map(|index| FavoriteStateRecord {
                id: format!("favorite-{index}"),
                health: Some(FavoriteHealthState {
                    last_success: Some(FavoriteStateDay::parse("2026-11-14").expect("day")),
                    success_order: Some(StateObservationOrder::new(1, [1; 16])),
                    last_failure: None,
                    failure_order: None,
                    last_failure_cause: None,
                    last_outcome: FavoriteRecordedOutcome::Success,
                }),
                target: None,
                captured_order: None,
                identity: None,
                identity_unsupported: None,
            })
            .collect(),
        ..Default::default()
    };
    let sidecar = quickthorn_core::favorite_state_store::FavoriteStateStore::for_favorites(&store);
    std::fs::write(
        sidecar.path(),
        toml::to_string(&state).expect("recorded health fixture"),
    )
    .expect("seed sidecar");
    let provider = Arc::new(CountingProvider {
        inner: FakeVfs::builder().dir("/left").dir("/right").build(),
        calls: AtomicUsize::new(0),
    });
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider.clone());
    let mut workspace = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    let identity = quickthorn_platform::folder_identity::FakeFolderIdentity::new();
    workspace.set_folder_identity_port(Arc::new(identity.clone()));
    // ListingSession subscribes to watch synchronously before Workspace::new
    // returns. Completing both enumerations settles the remaining counted
    // startup calls; this FakeVfs has no watch script that could add work later.
    for side in [PaneSide::Left, PaneSide::Right] {
        settle_listing(&workspace, side);
    }
    workspace
        .attach_hotlist_store(store.clone())
        .expect("cache favorites");
    let until = Instant::now() + Duration::from_secs(5);
    while workspace
        .cached_favorite_state(&expected_last.id)
        .and_then(|state| state.health.as_ref())
        .is_none()
    {
        workspace.poll_favorite_health();
        assert!(Instant::now() < until, "recorded health cache did not load");
        std::thread::yield_now();
    }
    workspace
        .favorite_health_flush_handle()
        .expect("state worker")
        .flush(Duration::from_secs(5))
        .expect("settle controls");
    workspace.poll_favorite_health_cache();
    // These counters belong to the actual Workspace store and its shared writer.
    let io = workspace
        .favorite_state_store()
        .expect("workspace state store")
        .io_counts();
    let before_io = (
        io.reads(),
        io.bytes_read(),
        io.write_attempts(),
        io.publications(),
    );
    assert!(
        before_io.0 > 0,
        "counter must observe the actual startup state load"
    );
    let before_identity = (identity.capture_count(), identity.resolve_count());
    assert_eq!(
        before_identity,
        (0, 0),
        "startup and health cache load must never probe identity"
    );
    let before_panes = pane_state(&workspace);
    let before_calls = provider.count();
    assert!(
        before_calls > 0,
        "counting double must observe initial listing work"
    );
    let before_revision = workspace.hotlist().revision();
    let before_bytes = std::fs::read(store.path()).expect("original store");
    let first = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            ..Default::default()
        })
        .expect("picker open");
    assert_eq!(first.total as usize, count);
    let assert_observation = |row: &Value| {
        assert_eq!(
            row["health"],
            json!({"last_success":"2026-11-14","last_outcome":"success"})
        );
        assert_eq!(row["identity"], json!({"status":"not_yet_recorded"}));
    };
    for row in &first.rows {
        assert_observation(&serde_json::to_value(row).expect("picker observation"));
    }
    let hotlist = workspace
        .hotlist_window_filtered(0, 25, None, Some("Folder"))
        .expect("filtered cached window");
    for row in hotlist.entries {
        assert_observation(&serde_json::to_value(row).expect("hotlist observation"));
    }
    let quick = workspace
        .folder_quick_menu(
            workspace.capture_folder_context(Some(PaneSide::Left)),
            &quickthorn_core::default_keymap().expect("keymap"),
        )
        .expect("cached quick menu");
    let quick = serde_json::to_value(quick).expect("quick menu observation");
    let quick_rows: Vec<_> = quick["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .filter_map(|section| section["rows"].as_array())
        .flatten()
        .filter(|row| row["favorite_id"].is_string())
        .collect();
    assert!(!quick_rows.is_empty());
    for row in quick_rows {
        assert_observation(row);
    }
    assert_eq!(
        provider.count(),
        before_calls,
        "picker open called a provider"
    );
    let last_page = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            offset: (count - 1) as u64,
            ..Default::default()
        })
        .expect("last picker page");
    assert_eq!(
        last_page.rows[0].favorite_id.as_deref(),
        Some(expected_last.id.as_str())
    );
    assert_observation(&serde_json::to_value(&last_page.rows[0]).expect("page observation"));
    assert_eq!(provider.count(), before_calls, "paging called a provider");
    let found = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            text: "collection 999".into(),
            ..Default::default()
        })
        .expect("search full collection");
    assert_eq!(found.total, 1);
    assert_observation(&serde_json::to_value(&found.rows[0]).expect("search observation"));
    assert_eq!(
        found.rows[0].favorite_id.as_deref(),
        Some(expected_last.id.as_str())
    );
    assert_eq!(provider.count(), before_calls, "search called a provider");
    let filtered = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            text: "Folder 999".into(),
            ..Default::default()
        })
        .expect("filtered favorites");
    assert_eq!(
        filtered.rows[0].favorite_id.as_deref(),
        Some(expected_last.id.as_str())
    );
    assert_observation(&serde_json::to_value(&filtered.rows[0]).expect("filter observation"));
    let picked = workspace
        .resolve_folder_destination(FolderResolveArgs {
            favorite_id: Some(expected_last.id.clone()),
            source: FolderSearchSource::Favorites,
            context: Some(workspace.capture_folder_context(Some(PaneSide::Left))),
            project: None,
            dynamic_resolution: None,
            target: None,
            path: None,
            side: None,
        })
        .expect("pick only");
    assert_eq!(Some(&picked.target), expected_last.folder_target());
    assert_eq!(
        provider.count(),
        before_calls,
        "pick-only called a provider"
    );
    assert_eq!(pane_state(&workspace), before_panes);
    assert_eq!(workspace.hotlist().revision(), before_revision);
    assert_eq!(
        std::fs::read(store.path()).expect("unchanged store"),
        before_bytes
    );
    assert_eq!(
        (identity.capture_count(), identity.resolve_count()),
        before_identity,
        "cached favorite queries called platform identity"
    );
    assert_eq!(
        (
            io.reads(),
            io.bytes_read(),
            io.write_attempts(),
            io.publications()
        ),
        before_io,
        "cached favorite queries performed sidecar I/O"
    );
}
