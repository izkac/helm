//! Tasks 4.1–4.3: eligible visits, exclusion patterns, and the opt-in trace.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::{
    ApiErrorKind, ExclusionPurgeOutcome, FavoritePathSegment, FavoriteTarget, FolderOpenArgs,
    FolderOpenMode, FolderResolveArgs, FolderSearchArgs, PaneRoute, PaneSide,
};
use quickthorn_core::suggestions::{
    compile_exclusions, compile_exclusions_with_case, exclusion_case_folds,
    fixed_default_suggestions_probe, read_store, trace_path_from_env, trace_path_from_value,
    ExclusionMatcher, FixedSuggestionsProbe, FixedUtcDay, ReadStore, SuggestionDay, SuggestionPath,
    SuggestionRoots, SuggestionSettingsProbe, SuggestionStoreError, SuggestionTimings,
    SuggestionWriter, SuggestionsAttachOptions, TraceLimits, TraceSink, VisitRecord, WriterParts,
    FILE_NAME, LOCK_FILE_NAME,
};
use quickthorn_core::{
    favorite_local_target, favorite_target_display, Clock, HotlistStore, Session, SessionStore,
    SystemClock, Workspace,
};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, MediaKind, VolumeKind,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind, TestClock};
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, Metadata, MountTable, ProviderKind, VPath,
    VfsProvider, WatchStream,
};

const TODAY: i64 = 20_000;

#[derive(Clone)]
struct Probe {
    effective: Arc<AtomicBool>,
    network: Arc<AtomicBool>,
    removable: Arc<AtomicBool>,
}

impl Probe {
    fn enabled() -> Self {
        Self {
            effective: Arc::new(AtomicBool::new(true)),
            network: Arc::new(AtomicBool::new(false)),
            removable: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl SuggestionSettingsProbe for Probe {
    fn suggestions_effective(
        &self,
    ) -> Result<bool, quickthorn_core::suggestions::SuggestionStoreError> {
        Ok(self.effective.load(Ordering::SeqCst))
    }
    fn include_network(&self) -> bool {
        self.network.load(Ordering::SeqCst)
    }
    fn include_removable(&self) -> bool {
        self.removable.load(Ordering::SeqCst)
    }
}

struct CountingProbe {
    hits: Arc<AtomicUsize>,
    entries: Vec<DriveEntry>,
}

impl DriveProbe for CountingProbe {
    fn probe(&self) -> DriveSnapshot {
        self.hits.fetch_add(1, Ordering::SeqCst);
        DriveSnapshot {
            entries: self.entries.clone(),
            errors: Vec::new(),
        }
    }
}

struct CountingVfs {
    inner: FakeVfs,
    calls: Arc<AtomicUsize>,
}

impl CountingVfs {
    fn new(inner: FakeVfs) -> Arc<Self> {
        Arc::new(Self {
            inner,
            calls: Arc::new(AtomicUsize::new(0)),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl VfsProvider for CountingVfs {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.metadata(path)
    }
    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<WatchStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.watch(path)
    }
}

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

fn volume_root(virtual_path: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(virtual_path.replace('/', "\\"))
    } else {
        PathBuf::from(virtual_path)
    }
}

fn drive(root: &str, kind: VolumeKind, media: MediaKind) -> DriveEntry {
    DriveEntry {
        root: volume_root(root),
        label: root.to_owned(),
        kind,
        media,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: None,
    }
}

fn cache(entries: Vec<DriveEntry>) -> (DriveCache, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let cache = DriveCache::new(Box::new(CountingProbe {
        hits: Arc::clone(&hits),
        entries,
    }));
    (cache, hits)
}

fn local_tree(dirs: &[&str]) -> FakeVfs {
    let mut builder = FakeVfs::builder().dir("/");
    for dir in dirs {
        builder = builder.dir(dir);
    }
    builder.build().with_kind(ProviderKind::Local)
}

fn roots_for(temp: &str, data: &str) -> SuggestionRoots {
    SuggestionRoots {
        temp: vec![volume_root(temp)],
        trash: vec![volume_root("/trash-bin")],
        data_dir: volume_root(data),
        home: volume_root("/home/me"),
    }
}

fn open_workspace(
    dirs: &[&str],
    entries: Vec<DriveEntry>,
    left: &str,
    right: &str,
) -> (Workspace, Arc<AtomicUsize>) {
    let vfs = Arc::new(local_tree(dirs));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let (drives, hits) = cache(entries);
    let ws =
        Workspace::new_with_drives(mounts, path(left), path(right), drives).expect("workspace");
    (ws, hits)
}

fn clock() -> (TestClock, Arc<dyn Clock>) {
    let clock = TestClock::new(Duration::ZERO);
    let shared: Arc<dyn Clock> = Arc::new(clock.clone());
    (clock, shared)
}

fn attach(
    ws: &mut Workspace,
    store: &Path,
    probe: Probe,
    clock: Arc<dyn Clock>,
    roots: SuggestionRoots,
) {
    ws.attach_suggestions_store(
        store.to_path_buf(),
        SuggestionsAttachOptions {
            probe,
            day: Arc::new(FixedUtcDay(TODAY)),
            clock,
            trace: None,
            roots,
            background_tick: None,
            timings: SuggestionTimings::default(),
        },
    )
    .expect("attach suggestions");
}

fn wait_listed(ws: &Workspace, side: PaneSide) {
    let session = ws.column(side).active().file().expect("file tab").session();
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && std::time::Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing must finish");
}

fn visit(ws: &mut Workspace, folder: &str) {
    ws.navigate(PaneSide::Left, path(folder)).expect("navigate");
    wait_listed(ws, PaneSide::Left);
    ws.record_successful_folder_visits();
}

fn records_on_disk(store: &Path) -> Vec<VisitRecord> {
    match read_store(store, TODAY) {
        ReadStore::Ready(snapshot) => snapshot.records,
        ReadStore::Missing => Vec::new(),
        other => panic!(
            "suggestions file {} did not load: {other:?}",
            store.display()
        ),
    }
}

fn displays(records: &[VisitRecord]) -> Vec<String> {
    records
        .iter()
        .map(|record| {
            let SuggestionPath::Local { segments } = &record.path;
            favorite_target_display(&FavoriteTarget::Local {
                segments: segments.clone(),
            })
        })
        .collect()
}

fn assert_only(store: &Path, expected: &[&str]) {
    let mut got = displays(&records_on_disk(store));
    let mut want: Vec<String> = expected.iter().map(|value| (*value).to_owned()).collect();
    got.sort();
    want.sort();
    assert_eq!(got, want, "suggestions file {}", store.display());
}

fn assert_visit_count(store: &Path, folder: &str, visits: f64) {
    let found = records_on_disk(store)
        .into_iter()
        .find(|record| {
            let SuggestionPath::Local { segments } = &record.path;
            favorite_target_display(&FavoriteTarget::Local {
                segments: segments.clone(),
            }) == folder
        })
        .unwrap_or_else(|| panic!("{folder} missing from {}", store.display()));
    assert!(
        (found.visits - visits).abs() < 1e-9,
        "{folder} visits {} wanted {visits}",
        found.visits
    );
    assert_eq!(found.last_visit, TODAY);
}

#[test]
fn visit_records_an_eligible_local_folder_once() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, _) = open_workspace(
        &["/projects", "/other"],
        vec![drive("/", VolumeKind::Local, MediaKind::Unknown)],
        "/other",
        "/",
    );
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    visit(&mut ws, "/projects");
    ws.record_successful_folder_visits();
    assert!(!store.exists(), "a visit must not write the file itself");
    ws.flush_suggestions().expect("flush");
    assert_only(&store, &["/projects"]);
    assert_visit_count(&store, "/projects", 1.0);
}

#[test]
fn visit_skips_temp_trash_data_and_keeps_an_ordinary_folder() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, _) = open_workspace(
        &[
            "/scratch",
            "/scratch/nested",
            "/trash-bin",
            "/trash-bin/junk",
            "/$Recycle.Bin",
            "/$Recycle.Bin/junk",
            "/.Trash-1000",
            "/.Trash-1000/junk",
            "/quickthorn-data",
            "/quickthorn-data/state",
            "/keep",
        ],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/keep",
    );
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    for folder in [
        "/scratch",
        "/scratch/nested",
        "/trash-bin/junk",
        "/$Recycle.Bin/junk",
        "/.Trash-1000/junk",
        "/quickthorn-data",
        "/quickthorn-data/state",
        "/keep",
    ] {
        visit(&mut ws, folder);
    }
    ws.flush_suggestions().expect("flush");
    assert_only(&store, &["/keep"]);
}

#[test]
fn visit_skips_archive_remote_catalogue_and_server_routes() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let archive = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/inside")
            .build()
            .with_kind(ProviderKind::Archive),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), archive);
    let (drives, _) = cache(vec![drive("/", VolumeKind::Local, MediaKind::Fixed)]);
    let mut ws = Workspace::new_with_drives(mounts, path("/"), path("/inside"), drives)
        .expect("archive workspace");
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    visit(&mut ws, "/inside");
    ws.navigate_route(
        PaneSide::Left,
        PaneRoute::Network {
            view: quickthorn_api::NetworkRouteView::SavedConnected,
            filter: String::new(),
            cursor: None,
        },
    )
    .expect("catalogue");
    ws.flush_suggestions().expect("flush");
    assert_only(&store, &[]);

    let remote = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/share")
            .build()
            .with_kind(ProviderKind::Sftp),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), remote);
    let (drives, _) = cache(vec![drive("/", VolumeKind::Local, MediaKind::Fixed)]);
    let mut ws = Workspace::new_with_drives(mounts, path("/"), path("/share"), drives)
        .expect("remote workspace");
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared.clone(),
        roots_for("/scratch", "/quickthorn-data"),
    );
    visit(&mut ws, "/share");
    ws.navigate_route(
        PaneSide::Right,
        PaneRoute::Server {
            host: "files".into(),
            filter: String::new(),
            cursor: None,
        },
    )
    .expect("server");
    ws.flush_suggestions().expect("flush");
    assert_only(&store, &[]);
}

#[test]
fn visit_skips_network_and_removable_unless_the_include_is_on() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let entries = vec![
        drive("/net", VolumeKind::Network, MediaKind::Unknown),
        drive("/usb", VolumeKind::Local, MediaKind::Removable),
        drive("/disk", VolumeKind::Local, MediaKind::Fixed),
        unc_drive(),
    ];
    let (mut ws, _) = open_workspace(
        &[
            "/net",
            "/net/share",
            "/usb",
            "/usb/stick",
            "/disk",
            "/disk/work",
            "/server",
            "/server/share",
            "/server/share/docs",
        ],
        entries,
        "/disk",
        "/",
    );
    ws.drives().read();
    let probe = Probe::enabled();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        probe.clone(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    for folder in [
        "/net/share",
        "/usb/stick",
        "/server/share/docs",
        "/disk/work",
    ] {
        visit(&mut ws, folder);
    }
    ws.flush_suggestions().expect("flush off");
    assert_only(&store, &["/disk/work"]);

    probe.network.store(true, Ordering::SeqCst);
    probe.removable.store(true, Ordering::SeqCst);
    for folder in ["/net/share", "/usb/stick", "/server/share/docs"] {
        visit(&mut ws, folder);
    }
    ws.flush_suggestions().expect("flush on");
    assert_only(
        &store,
        &[
            "/disk/work",
            "/net/share",
            "/usb/stick",
            "/server/share/docs",
        ],
    );
}

fn unc_drive() -> DriveEntry {
    DriveEntry {
        root: PathBuf::from(if cfg!(windows) {
            r"\\server\share"
        } else {
            "//server/share"
        }),
        label: "unc".into(),
        kind: VolumeKind::Local,
        media: MediaKind::Fixed,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: None,
    }
}

#[test]
fn visit_skips_an_unmatched_volume_and_a_visit_before_the_snapshot() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, hits) = open_workspace(
        &["/projects", "/mnt", "/mnt/only"],
        vec![drive("/mnt/only", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/projects",
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "construction must not probe"
    );
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    visit(&mut ws, "/projects");
    ws.flush_suggestions().expect("flush cold");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "a visit must not probe");
    assert_only(&store, &[]);

    ws.drives().read();
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    visit(&mut ws, "/projects");
    visit(&mut ws, "/mnt/only");
    ws.flush_suggestions().expect("flush warm");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "hydration stays the only probe"
    );
    assert_only(&store, &["/mnt/only"]);
}

#[test]
fn visit_skips_a_path_over_the_encoded_bound() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let long = format!("/{}", "p".repeat(5_000));
    let (mut ws, _) = open_workspace(
        &["/short", long.as_str()],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/short",
    );
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    visit(&mut ws, "/short");
    visit(&mut ws, &long);
    ws.flush_suggestions().expect("flush");
    assert_only(&store, &["/short"]);
}

#[test]
fn visit_ignores_failed_cancelled_pick_only_and_restore() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let vfs = Arc::new(local_tree(&["/left", "/right", "/destination", "/design"]));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let (drives, _) = cache(vec![drive("/", VolumeKind::Local, MediaKind::Fixed)]);
    let mut ws = Workspace::new_with_drives(mounts, path("/left"), path("/right"), drives)
        .expect("workspace");
    wait_listed(&ws, PaneSide::Left);
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );

    assert!(ws.navigate(PaneSide::Left, path("/missing")).is_err());

    let (rule, gate) = FaultRule::hang(OpKind::Metadata);
    vfs.schedule(rule.on_path(&path("/destination")));
    ws.begin_folder_open(FolderOpenArgs {
        expected: None,
        generation: 0,
        alias_expectation: None,
        destination: FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: Some(favorite_local_target(&path("/destination"))),
            path: None,
            source: Default::default(),
            context: None,
            side: None,
        },
        context: ws.capture_folder_context(Some(PaneSide::Left)),
        mode: FolderOpenMode::Current,
        existing_tab: None,
        intent: "cancel".into(),
    })
    .expect("begin");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    ws.cancel_folder_work("cancel").expect("cancel");
    gate.release();
    ws.poll_folder_work();

    let resolved = ws
        .resolve_folder_destination(FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: None,
            path: Some("/design".into()),
            source: Default::default(),
            context: Some(ws.capture_folder_context(Some(PaneSide::Left))),
            side: None,
        })
        .expect("pick-only");
    assert_eq!(resolved.target, favorite_local_target(&path("/design")));

    let session_file = dir.path().join("session.toml");
    let session_store = SessionStore::at(&session_file);
    let mut session = Session::default();
    session.left.tabs[0].route = PaneRoute::file("/destination");
    session.right.tabs[0].route = PaneRoute::file("/right");
    session_store.save(&session).expect("save session");
    ws.restore_session_with_auto_reconnect(session_store, path("/left"), None)
        .expect("restore");
    wait_listed(&ws, PaneSide::Left);

    ws.flush_suggestions().expect("flush");
    assert_only(&store, &[]);
}

#[test]
fn visit_does_not_touch_the_provider_or_the_drive_probe() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let vfs = CountingVfs::new(local_tree(&["/a", "/b", "/c"]));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let (drives, hits) = cache(vec![drive("/", VolumeKind::Local, MediaKind::Fixed)]);
    let mut ws =
        Workspace::new_with_drives(mounts, path("/"), path("/a"), drives).expect("workspace");
    wait_listed(&ws, PaneSide::Left);
    // F137: the other pane lists in the background too, and its call would be
    // counted as ours if it came late.
    wait_listed(&ws, PaneSide::Right);
    ws.drives().read();
    let probes_after_hydrate = hits.load(Ordering::SeqCst);
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    for folder in ["/a", "/b", "/c"] {
        ws.navigate(PaneSide::Left, path(folder)).expect("navigate");
        wait_listed(&ws, PaneSide::Left);
        let calls = vfs.calls();
        let probes = hits.load(Ordering::SeqCst);
        ws.record_successful_folder_visits();
        assert_eq!(vfs.calls(), calls, "promoting {folder} called the provider");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            probes,
            "promoting {folder} probed drives"
        );
    }
    assert_eq!(hits.load(Ordering::SeqCst), probes_after_hydrate);
    assert!(!store.exists(), "promotion must not write");
    ws.flush_suggestions().expect("flush");
    assert_only(&store, &["/a", "/b", "/c"]);
}

#[test]
fn visit_writes_nothing_when_suggestions_are_effectively_off() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, _) = open_workspace(
        &["/projects"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/projects",
    );
    ws.drives().read();
    let probe = Probe::enabled();
    probe.effective.store(false, Ordering::SeqCst);
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        probe,
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    visit(&mut ws, "/projects");
    let page = ws
        .folder_search(FolderSearchArgs {
            text: String::new(),
            ..Default::default()
        })
        .expect("recents");
    assert!(
        page.rows.iter().any(|row| row.path.as_str() == "/projects"),
        "session recents still record when only suggestions are off: {:?}",
        page.rows
            .iter()
            .map(|row| row.path.as_str())
            .collect::<Vec<_>>()
    );
    ws.flush_suggestions().expect("flush");
    assert_only(&store, &[]);

    let production = fixed_default_suggestions_probe(true);
    assert!(!production.suggestions_effective().expect("fixed setting"));
    assert!(!production.include_network());
    assert!(!production.include_removable());
    let _typed: FixedSuggestionsProbe = production;
}

#[test]
fn visit_drop_flushes_the_last_visit() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    {
        let (mut ws, _) = open_workspace(
            &["/projects"],
            vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
            "/",
            "/projects",
        );
        ws.drives().read();
        let (_clock, shared) = clock();
        attach(
            &mut ws,
            &store,
            Probe::enabled(),
            shared,
            roots_for("/scratch", "/quickthorn-data"),
        );
        ws.navigate(PaneSide::Left, path("/projects"))
            .expect("navigate");
        wait_listed(&ws, PaneSide::Left);
        assert!(!store.exists(), "drop is what writes the last visit");
    }
    assert_only(&store, &["/projects"]);
}

#[test]
fn visit_scheduled_poll_writes_after_the_debounce() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, _) = open_workspace(
        &["/projects"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/projects",
    );
    ws.drives().read();
    let (clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    visit(&mut ws, "/projects");
    ws.poll_folder_work();
    assert!(!store.exists(), "poll before the debounce must not write");
    clock.advance(Duration::from_secs(5));
    ws.poll_folder_work();
    assert_only(&store, &["/projects"]);
}

fn text_path(parts: &[&str]) -> SuggestionPath {
    SuggestionPath::Local {
        segments: parts
            .iter()
            .map(|value| FavoritePathSegment::Text {
                value: (*value).to_owned(),
            })
            .collect(),
    }
}

fn assert_excluded(matcher: &ExclusionMatcher, path: &str) {
    let (excluded, _) = matcher.excludes(path);
    assert!(excluded, "{path} should be excluded");
}

fn assert_kept(matcher: &ExclusionMatcher, path: &str) {
    let (excluded, _) = matcher.excludes(path);
    assert!(!excluded, "{path} should be kept");
}

#[test]
fn exclusion_globstar_matches_across_segments() {
    let matcher = compile_exclusions(&["**/node_modules"], "/home/me").expect("pattern");
    assert_excluded(&matcher, "/work/app/node_modules");
    assert_excluded(&matcher, "/work/app/node_modules/pkg");
    assert_kept(&matcher, "/work/app/src");
    assert_kept(&matcher, "/work/app/node_modules_extra");
}

#[test]
fn exclusion_ancestor_rule_excludes_descendants() {
    let matcher = compile_exclusions(&["/clients/acme"], "").expect("pattern");
    assert_excluded(&matcher, "/clients/acme");
    assert_excluded(&matcher, "/clients/acme/src");
    assert_kept(&matcher, "/clients/acme2");
    assert_kept(&matcher, "/clients");
}

#[test]
fn exclusion_star_and_question_stay_inside_one_segment() {
    let matcher = compile_exclusions(&["/work/*/src", "/work/a?"], "").expect("patterns");
    assert_excluded(&matcher, "/work/app/src");
    assert_excluded(&matcher, "/work/app/src/lib");
    assert_kept(&matcher, "/work/app/lib/src");
    assert_excluded(&matcher, "/work/ab");
    assert_excluded(&matcher, "/work/ab/child");
    assert_kept(&matcher, "/work/abc");
    assert_kept(&matcher, "/work/a");
    assert_kept(&matcher, "/work/a/b");
}

#[test]
fn exclusion_tilde_expands_to_the_injected_home() {
    let matcher = compile_exclusions(&["~/Clients/acme"], "/home/me").expect("pattern");
    assert_excluded(&matcher, "/home/me/Clients/acme");
    assert_excluded(&matcher, "/home/me/Clients/acme/src");
    assert_kept(&matcher, "/home/me/Clients/other");
    assert_kept(&matcher, "/Clients/acme");
}

#[test]
fn exclusion_case_fold_is_explicit_and_platform_matches_the_gate() {
    let folded =
        compile_exclusions_with_case(&["/Users/Me/Private", "C:/Users/me/Private"], "", true)
            .expect("folded");
    assert_excluded(&folded, "/users/me/private/x");
    assert_excluded(&folded, "/c/users/me/private/x");
    let exact = compile_exclusions_with_case(&["/Users/Me/Private"], "", false).expect("exact");
    assert_kept(&exact, "/users/me/private/x");
    assert_excluded(&exact, "/Users/Me/Private/x");
    assert_eq!(
        exclusion_case_folds(),
        cfg!(any(windows, target_os = "macos"))
    );
}

#[test]
fn exclusion_invalid_input_names_the_pattern_and_applies_nothing() {
    let empty = compile_exclusions(&[""], "/home/me").expect_err("empty");
    assert_eq!(
        empty,
        SuggestionStoreError::InvalidPattern {
            entry: String::new()
        }
    );
    assert_eq!(
        empty.api_kind(),
        ApiErrorKind::SuggestionsInvalidPattern {
            entry: String::new()
        }
    );
    let relative = compile_exclusions(&["foo"], "").expect_err("relative");
    assert_eq!(
        relative,
        SuggestionStoreError::InvalidPattern {
            entry: "foo".into()
        }
    );
    let gaps = compile_exclusions(&["/foo//bar"], "").expect_err("gap");
    assert_eq!(
        gaps,
        SuggestionStoreError::InvalidPattern {
            entry: "/foo//bar".into()
        }
    );
    let nul = compile_exclusions(&["/foo\0"], "").expect_err("nul");
    assert_eq!(
        nul,
        SuggestionStoreError::InvalidPattern {
            entry: "/foo\0".into()
        }
    );
    let user = compile_exclusions(&["~user/x"], "/home/me").expect_err("user");
    assert_eq!(
        user,
        SuggestionStoreError::InvalidPattern {
            entry: "~user/x".into()
        }
    );
    let huge = format!("~/{}", "a".repeat(511));
    assert_eq!(huge.len(), 513);
    let long = compile_exclusions(&[&huge], "/home/me").expect_err("long");
    assert_eq!(long, SuggestionStoreError::InvalidPattern { entry: huge });

    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, _) = open_workspace(
        &["/secret", "/keep"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/keep",
    );
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    ws.set_suggestion_exclusions(&["/secret".to_owned()])
        .expect("valid pattern");
    let rejected = ws
        .set_suggestion_exclusions(&["not-absolute".to_owned()])
        .expect_err("invalid pattern");
    assert_eq!(
        rejected,
        SuggestionStoreError::InvalidPattern {
            entry: "not-absolute".into()
        }
    );
    visit(&mut ws, "/secret");
    visit(&mut ws, "/keep");
    ws.flush_suggestions().expect("flush");
    assert_only(&store, &["/keep"]);
}

#[test]
fn exclusion_over_the_pattern_limit_names_the_bound_and_applies_nothing() {
    let mut patterns = vec!["/ok".to_owned(); 64];
    patterns.push(String::new());
    let refs: Vec<&str> = patterns.iter().map(String::as_str).collect();
    let err = compile_exclusions(&refs, "").expect_err("limit");
    assert_eq!(err, SuggestionStoreError::ExclusionLimit { max: 64 });
    assert_eq!(
        err.api_kind(),
        ApiErrorKind::SuggestionsExclusionLimit { max: 64 }
    );

    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, _) = open_workspace(
        &["/secret", "/keep"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/keep",
    );
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    ws.set_suggestion_exclusions(&["/secret".to_owned()])
        .expect("valid pattern");
    let rejected = ws
        .set_suggestion_exclusions(&patterns)
        .expect_err("too many");
    assert_eq!(rejected, SuggestionStoreError::ExclusionLimit { max: 64 });
    visit(&mut ws, "/secret");
    visit(&mut ws, "/keep");
    ws.flush_suggestions().expect("flush");
    assert_only(&store, &["/keep"]);
}

#[test]
fn exclusion_adversarial_globstar_stays_within_the_evaluation_bound() {
    let pattern = format!("**/{}", "a**".repeat(24) + "b");
    let matcher = compile_exclusions(&[&pattern], "").expect("adversarial pattern");
    let path = format!("/{}", vec!["x"; 40].join("/"));
    let (excluded, evals) = matcher.excludes(&path);
    assert!(!excluded, "the path has no trailing b segment");
    let segments = 40u64;
    let bound = (pattern.len() as u64) * (segments + 1) * 16;
    assert!(evals > 0, "the counter has to observe the match");
    assert!(
        evals <= bound,
        "evaluations {evals} exceeded linear bound {bound}"
    );
}

#[test]
fn exclusion_purge_drops_matching_records_and_keeps_spelling() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = Arc::new(quickthorn_testkit::TestClock::new(Duration::ZERO));
    let stepped = Arc::clone(&clock);
    let mut writer = SuggestionWriter::open(
        dir.path().join(FILE_NAME),
        Probe::enabled(),
        WriterParts {
            clock: Arc::clone(&clock) as Arc<dyn Clock>,
            day: Arc::new(FixedUtcDay(TODAY)),
            park: Arc::new(move |slice| stepped.advance(slice)),
        },
    )
    .expect("open");
    let secret = text_path(&["Users", "Me", "Private", "x"]);
    let keep = text_path(&["KeepMe"]);
    writer.record_visit(secret.clone()).expect("secret");
    writer.record_visit(keep.clone()).expect("keep");
    writer.flush().expect("seed");
    let matcher = compile_exclusions_with_case(&["/Users/Me/Private"], "", true).expect("pattern");
    let report = writer
        .apply_settings_transition(
            true,
            true,
            &[],
            &["/Users/Me/Private".to_owned()],
            move |path| matcher.matches_suggestion(path),
        )
        .expect("purge");
    assert_eq!(report.purge, Some(ExclusionPurgeOutcome::Completed));
    let loaded = records_on_disk(&dir.path().join(FILE_NAME));
    assert!(loaded.iter().all(|record| record.path != secret));
    let kept = loaded
        .iter()
        .find(|record| record.path == keep)
        .expect("spelling stays");
    assert_eq!(kept.path, keep);
}

#[test]
fn exclusion_visit_skips_a_matching_folder() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, _) = open_workspace(
        &[
            "/work",
            "/work/app",
            "/work/app/node_modules",
            "/work/app/node_modules/pkg",
            "/keep",
        ],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/keep",
    );
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    ws.set_suggestion_exclusions(&["**/node_modules".to_owned()])
        .expect("pattern");
    visit(&mut ws, "/work/app/node_modules/pkg");
    visit(&mut ws, "/keep");
    ws.flush_suggestions().expect("flush");
    assert_only(&store, &["/keep"]);
}

fn day_text() -> String {
    let day = SuggestionDay::from_utc_day(TODAY).expect("calendar day");
    format!("{:04}-{:02}-{:02}", day.year, day.month, day.day)
}

fn attach_traced(ws: &mut Workspace, store: &Path, trace: &Path, limits: TraceLimits) {
    let (_clock, shared) = clock();
    ws.attach_suggestions_store(
        store.to_path_buf(),
        SuggestionsAttachOptions {
            probe: Probe::enabled(),
            day: Arc::new(FixedUtcDay(TODAY)),
            clock: shared,
            trace: Some(TraceSink::with_limits(trace.to_path_buf(), limits)),
            roots: roots_for("/scratch", "/quickthorn-data"),
            background_tick: None,
            timings: SuggestionTimings::default(),
        },
    )
    .expect("attach suggestions");
}

fn trace_lines(path: &Path) -> Vec<serde_json::Value> {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|err| panic!("{line}: {err}")))
        .collect()
}

fn row_index(ws: &Workspace, name: &str) -> u64 {
    ws.column(PaneSide::Left)
        .active()
        .file()
        .expect("file tab")
        .query_window(0, 32)
        .rows
        .iter()
        .position(|row| row.name == name)
        .unwrap_or_else(|| panic!("missing {name}")) as u64
}

#[test]
fn trace_gate_bounds_and_an_unset_variable_write_nothing() {
    let gate = quickthorn_core::suggestions::recorded_gate().expect("gate");
    assert_eq!(gate.trace.env, "QUICKTHORN_SUGGESTIONS_TRACE");
    assert_eq!(gate.trace.format_version, 1);
    assert_eq!(gate.trace.max_lines, 200_000);
    assert_eq!(gate.trace.max_bytes, 67_108_864);
    assert_eq!(
        gate.trace.fields,
        ["v", "seq", "day", "session", "tab", "origin", "favorite", "path"]
    );
    assert_eq!(gate.trace.origins, ["jump", "adjacent", "history"]);
    assert_eq!(gate.trace.final_marker_line, r#"{"v":1,"end":"limit"}"#);
    assert!(trace_path_from_value(None).is_none());
    assert!(trace_path_from_value(Some("  ")).is_none());
    assert_eq!(
        trace_path_from_value(Some("/tmp/quickthorn-trace.jsonl")).as_deref(),
        Some(Path::new("/tmp/quickthorn-trace.jsonl"))
    );
    if std::env::var_os(&gate.trace.env).is_none() {
        assert!(trace_path_from_env().is_none());
    }
    let production = TraceSink::from_path(PathBuf::from("trace.jsonl"));
    assert_eq!(production.limits().max_lines, gate.trace.max_lines);
    assert_eq!(production.limits().max_bytes, gate.trace.max_bytes);

    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, _) = open_workspace(
        &["/projects"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/projects",
    );
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    visit(&mut ws, "/projects");
    ws.flush_suggestions().expect("flush");
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .expect("dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(
        names.iter().all(|name| !name.ends_with(".jsonl")),
        "unset trace must not create a file: {names:?}"
    );
}

#[test]
fn trace_records_origin_and_favorite_only_after_flush() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let trace = dir.path().join("trace.jsonl");
    let (mut ws, _) = open_workspace(
        &["/work", "/work/app", "/other", "/fav"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/work",
        "/",
    );
    ws.drives().read();
    attach_traced(
        &mut ws,
        &store,
        &trace,
        TraceLimits {
            max_lines: 200_000,
            max_bytes: 67_108_864,
        },
    );
    ws.attach_hotlist_store(HotlistStore::at(dir.path().join("hotlist.toml")))
        .expect("hotlist");
    visit(&mut ws, "/fav");
    ws.hotlist_add().expect("favorite");
    visit(&mut ws, "/other");
    visit(&mut ws, "/fav");
    ws.history_back().expect("back");
    wait_listed(&ws, PaneSide::Left);
    visit(&mut ws, "/work");
    let app = row_index(&ws, "app");
    ws.cursor_to(app).expect("cursor");
    ws.enter().expect("enter");
    wait_listed(&ws, PaneSide::Left);
    ws.parent().expect("parent");
    wait_listed(&ws, PaneSide::Left);
    assert!(!trace.exists(), "navigation must not write the trace");
    ws.flush_suggestions().expect("flush");

    let gate = quickthorn_core::suggestions::recorded_gate().expect("gate");
    let raw = std::fs::read_to_string(&trace).expect("trace");
    let lines = trace_lines(&trace);
    let tab = ws.column(PaneSide::Left).active().id().get();
    let day = day_text();
    let expected = [
        ("/fav", "jump", false),
        ("/other", "jump", false),
        ("/fav", "jump", true),
        ("/other", "history", false),
        ("/work", "jump", false),
        ("/work/app", "adjacent", false),
        ("/work", "adjacent", false),
    ];
    assert_eq!(lines.len(), expected.len());
    let session = lines[0]["session"].as_u64().expect("session");
    assert!(session > 0);
    for (index, ((line, raw_line), (path, origin, favorite))) in
        lines.iter().zip(raw.lines()).zip(expected).enumerate()
    {
        let mut cursor = 0;
        for field in &gate.trace.fields {
            let needle = format!("\"{field}\"");
            let found = raw_line[cursor..]
                .find(&needle)
                .unwrap_or_else(|| panic!("{raw_line} missing {field}"));
            cursor += found + needle.len();
        }
        assert_eq!(line["v"], serde_json::json!(1));
        assert_eq!(line["seq"], serde_json::json!(index as u64 + 1));
        assert_eq!(line["day"], serde_json::json!(day));
        assert_eq!(line["session"], serde_json::json!(session));
        assert_eq!(line["tab"], serde_json::json!(tab));
        assert_eq!(line["origin"], serde_json::json!(origin));
        assert_eq!(line["favorite"], serde_json::json!(favorite));
        assert_eq!(line["path"], serde_json::json!(path));
    }
}

#[test]
fn trace_skips_an_excluded_folder() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let trace = dir.path().join("trace.jsonl");
    let (mut ws, _) = open_workspace(
        &["/scratch", "/keep"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/keep",
    );
    ws.drives().read();
    attach_traced(
        &mut ws,
        &store,
        &trace,
        TraceLimits {
            max_lines: 20,
            max_bytes: 1_000_000,
        },
    );
    visit(&mut ws, "/scratch");
    visit(&mut ws, "/keep");
    assert!(!trace.exists(), "the trace waits for flush");
    ws.flush_suggestions().expect("flush");
    let lines = trace_lines(&trace);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["path"], "/keep");
    assert_eq!(lines[0]["origin"], "jump");
}

#[test]
fn trace_line_bound_stops_with_the_marker() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let trace = dir.path().join("trace.jsonl");
    let (mut ws, _) = open_workspace(
        &["/a", "/b", "/c", "/d"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/a",
    );
    ws.drives().read();
    attach_traced(
        &mut ws,
        &store,
        &trace,
        TraceLimits {
            max_lines: 3,
            max_bytes: 1_000_000,
        },
    );
    for folder in ["/a", "/b", "/c", "/d"] {
        visit(&mut ws, folder);
    }
    ws.flush_suggestions().expect("flush");
    let gate = quickthorn_core::suggestions::recorded_gate().expect("gate");
    let text = std::fs::read_to_string(&trace).expect("trace");
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(*lines.last().expect("marker"), gate.trace.final_marker_line);
    assert!(lines[0].contains(r#""path":"/a""#));
    assert!(lines[1].contains(r#""path":"/b""#));
    assert!(!text.contains("/c"));
    assert!(!text.contains("/d"));
}

#[test]
fn trace_byte_bound_stops_with_the_marker() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let trace = dir.path().join("trace.jsonl");
    let (mut ws, _) = open_workspace(
        &["/projects"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/projects",
    );
    ws.drives().read();
    attach_traced(
        &mut ws,
        &store,
        &trace,
        TraceLimits {
            max_lines: 200_000,
            max_bytes: 64,
        },
    );
    visit(&mut ws, "/projects");
    ws.flush_suggestions().expect("flush");
    let gate = quickthorn_core::suggestions::recorded_gate().expect("gate");
    let text = std::fs::read_to_string(&trace).expect("trace");
    assert!(text.len() <= 64, "trace is {} bytes", text.len());
    assert_eq!(
        text.lines().last(),
        Some(gate.trace.final_marker_line.as_str())
    );
    assert!(!text.contains("/projects"));
}

fn list_window(ws: &mut Workspace, side: PaneSide) {
    let tab = ws.column(side).active().id();
    let registry = quickthorn_core::build_registry().expect("registry");
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    quickthorn_core::handle_query(
        Some(ws),
        &registry,
        &keymap,
        quickthorn_api::Query::ListWindow {
            tab,
            offset: 0,
            len: 50,
        },
    )
    .expect("list window");
}

#[test]
fn review_list_window_query_does_no_suggestion_store_io() {
    // Group-4 review: Query::ListWindow ran the store poll, so a due write or
    // re-check took the lock and touched the file on the query path.
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, _) = open_workspace(
        &["/projects"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/projects",
    );
    ws.drives().read();
    let (clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    visit(&mut ws, "/projects");
    ws.flush_suggestions().expect("seed");
    let seeded = std::fs::read(&store).expect("seeded");
    visit(&mut ws, "/");
    ws.record_successful_folder_visits();
    clock.advance(Duration::from_secs(60));
    list_window(&mut ws, PaneSide::Right);
    assert_eq!(
        std::fs::read(&store).expect("store"),
        seeded,
        "a list-window query must not write the store"
    );
    ws.poll_folder_work();
    assert_ne!(
        std::fs::read(&store).expect("store"),
        seeded,
        "the periodic poll still writes"
    );
}

#[test]
fn review_trace_records_eligible_visits_while_suggestions_are_off() {
    // Group-4 review: the trace is gated only by QUICKTHORN_SUGGESTIONS_TRACE; the
    // default-off setting must not silence it, and nothing is learned.
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let trace = dir.path().join("trace.jsonl");
    let (mut ws, _) = open_workspace(
        &["/scratch", "/keep"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/keep",
    );
    ws.drives().read();
    let (_clock, shared) = clock();
    let probe = Probe::enabled();
    probe.effective.store(false, Ordering::SeqCst);
    ws.attach_suggestions_store(
        store.to_path_buf(),
        SuggestionsAttachOptions {
            probe,
            day: Arc::new(FixedUtcDay(TODAY)),
            clock: shared,
            trace: Some(TraceSink::with_limits(
                trace.to_path_buf(),
                TraceLimits {
                    max_lines: 20,
                    max_bytes: 1_000_000,
                },
            )),
            roots: roots_for("/scratch", "/quickthorn-data"),
            background_tick: None,
            timings: SuggestionTimings::default(),
        },
    )
    .expect("attach");
    visit(&mut ws, "/scratch");
    visit(&mut ws, "/keep");
    ws.flush_suggestions().expect("flush");
    let lines = trace_lines(&trace);
    assert_eq!(lines.len(), 1, "one line per eligible visit: {lines:?}");
    assert_eq!(lines[0]["path"], "/keep");
    assert!(
        !store.exists(),
        "suggestions are off, so nothing is learned"
    );
}

#[test]
fn review_recycle_bin_name_below_the_volume_root_is_an_ordinary_folder() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let (mut ws, _) = open_workspace(
        &[
            "/$Recycle.Bin",
            "/work",
            "/work/$Recycle.Bin",
            "/work/.Trash-1000",
        ],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/work",
    );
    ws.drives().read();
    let (_clock, shared) = clock();
    attach(
        &mut ws,
        &store,
        Probe::enabled(),
        shared,
        roots_for("/scratch", "/quickthorn-data"),
    );
    visit(&mut ws, "/$Recycle.Bin");
    visit(&mut ws, "/work/$Recycle.Bin");
    visit(&mut ws, "/work/.Trash-1000");
    ws.flush_suggestions().expect("flush");
    let mut kept = displays(&records_on_disk(&store));
    kept.sort();
    assert_eq!(
        kept,
        vec![
            "/work/$Recycle.Bin".to_owned(),
            "/work/.Trash-1000".to_owned()
        ],
        "only a trash folder at a volume root is excluded"
    );
}

#[test]
fn review_flush_reports_a_failed_trace_write() {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join("folder-suggestions.toml");
    let trace = dir.path().join("trace-is-a-directory");
    std::fs::create_dir(&trace).expect("dir in the way");
    let (mut ws, _) = open_workspace(
        &["/keep"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/keep",
    );
    ws.drives().read();
    attach_traced(
        &mut ws,
        &store,
        &trace,
        TraceLimits {
            max_lines: 20,
            max_bytes: 1_000_000,
        },
    );
    visit(&mut ws, "/keep");
    let result = ws.flush_suggestions();
    assert!(
        result.is_err(),
        "a trace that cannot be written is reported, not ignored"
    );
    assert_only(&store, &["/keep"]);
}

fn fast_timings(debounce: Duration, recheck: Duration) -> SuggestionTimings {
    SuggestionTimings {
        debounce,
        force_after: Duration::from_secs(2),
        recheck,
    }
}

fn attach_ticking(ws: &mut Workspace, store: &Path, tick: Duration, timings: SuggestionTimings) {
    ws.attach_suggestions_store(
        store.to_path_buf(),
        SuggestionsAttachOptions {
            probe: Probe::enabled(),
            day: Arc::new(FixedUtcDay(TODAY)),
            clock: Arc::new(SystemClock),
            trace: None,
            roots: roots_for("/scratch", "/quickthorn-data"),
            background_tick: Some(tick),
            timings,
        },
    )
    .expect("attach suggestions");
}

fn open_keep() -> (Workspace, tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join(FILE_NAME);
    let (ws, _) = open_workspace(
        &["/keep"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/keep",
    );
    ws.drives().read();
    (ws, dir, store)
}

fn hold_store_lock(dir: &Path) -> std::fs::File {
    let path = dir.join(LOCK_FILE_NAME);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .expect("lock file");
        match file.try_lock() {
            Ok(()) => return file,
            Err(err) if std::time::Instant::now() >= deadline => {
                panic!("could not hold {}: {err}", path.display());
            }
            Err(_) => {
                drop(file);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn on_disk(store: &Path, folder: &str) -> bool {
    displays(&records_on_disk(store))
        .iter()
        .any(|path| path == folder)
}

/// The limit only ends a hang. A loaded machine can need seconds, so keep it wide.
fn wait_until(limit: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + limit;
    while std::time::Instant::now() < deadline {
        if ready() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ready()
}

/// The timer is inside `poll`, blocked on the cross-process file lock.
/// A quick idle poll cannot stay busy across this gap.
fn timer_blocked_on_store_lock(ws: &Workspace) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if ws.suggestions_lock_busy_for_test() {
            std::thread::sleep(Duration::from_millis(40));
            if ws.suggestions_lock_busy_for_test() {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

#[test]
fn timer_idle_process_writes_a_learned_visit_without_any_poll_call() {
    let debounce = Duration::from_millis(400);
    let (mut ws, _dir, store) = open_keep();
    attach_ticking(
        &mut ws,
        &store,
        Duration::from_millis(20),
        fast_timings(debounce, Duration::from_secs(5)),
    );
    visit(&mut ws, "/keep");
    assert!(
        !on_disk(&store, "/keep"),
        "learning a visit must not write the file"
    );
    let learned = std::time::Instant::now();
    let mut appeared = None;
    while learned.elapsed() < Duration::from_secs(20) {
        if on_disk(&store, "/keep") {
            appeared = Some(learned.elapsed());
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let appeared = appeared.expect("the idle timer never wrote the visit");
    assert!(
        appeared + Duration::from_millis(50) >= debounce,
        "wrote {appeared:?} after learn, before the {debounce:?} debounce"
    );
}

#[test]
fn timer_idle_completed_navigation_is_learned_without_frontend_promotion() {
    let (mut ws, _dir, store) = open_keep();
    let (clock, shared) = clock();
    ws.attach_suggestions_store(
        store.clone(),
        SuggestionsAttachOptions {
            probe: Probe::enabled(),
            day: Arc::new(FixedUtcDay(TODAY)),
            clock: shared,
            trace: None,
            roots: roots_for("/tmp", "/data"),
            background_tick: Some(Duration::from_millis(5)),
            timings: fast_timings(Duration::from_secs(5), Duration::from_secs(30)),
        },
    )
    .expect("attach");
    ws.navigate(PaneSide::Left, path("/keep"))
        .expect("navigate");
    wait_listed(&ws, PaneSide::Left);
    assert!(!on_disk(&store, "/keep"));
    // Drive only the injected clock and inspect durable bytes. No frontend
    // query, explicit promotion, poll or flush helps the idle timer.
    assert!(
        wait_until(Duration::from_secs(20), || {
            clock.advance(Duration::from_secs(5));
            on_disk(&store, "/keep")
        }),
        "the idle timer never wrote the completed navigation"
    );
    ws.record_successful_folder_visits();
    ws.flush_suggestions().expect("flush");
    assert_eq!(
        records_on_disk(&store)[0].visits,
        1.0,
        "frontend must not count it twice"
    );
}

/// Pause classification after a pending visit has left FolderState, before
/// admission takes the writer. A second calendar read proves the timer has
/// passed admission (either recording the visit or doing its due recheck).
struct PromotionDay {
    thread: &'static str,
    armed: AtomicBool,
    resumed: AtomicBool,
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    advanced: std::sync::mpsc::Sender<()>,
}

impl quickthorn_core::suggestions::UtcDaySource for PromotionDay {
    fn utc_day(&self) -> i64 {
        if std::thread::current().name() == Some(self.thread) {
            if self.armed.swap(false, Ordering::SeqCst) {
                self.entered.send(()).expect("promotion entered");
                self.release
                    .lock()
                    .expect("release lock")
                    .recv()
                    .expect("release");
                self.resumed.store(true, Ordering::SeqCst);
            } else if self.resumed.load(Ordering::SeqCst) {
                let _ = self.advanced.send(());
            }
        }
        TODAY
    }
}

struct PromotionRelease(std::sync::mpsc::Sender<()>);

impl Drop for PromotionRelease {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

#[derive(Clone, Copy)]
enum PromotionMutation {
    Forget,
    Clear,
    OffAndOn,
    ExcludeAndRemove,
    ForgetOther,
    None,
}

fn enabled_navigation() -> quickthorn_core::NavigationSettings {
    quickthorn_core::NavigationSettings {
        record_recent_folders: true,
        folder_suggestions: Some(true),
        ..Default::default()
    }
}

fn off_and_on(ws: &Workspace, probe: &Probe, store: &Path) {
    let on = enabled_navigation();
    let mut off = on.clone();
    off.folder_suggestions = Some(false);
    probe.effective.store(false, Ordering::SeqCst);
    ws.apply_suggestion_settings(&on, &off).expect("off");
    assert!(!store.exists(), "off must delete the learned data");
    probe.effective.store(true, Ordering::SeqCst);
    ws.apply_suggestion_settings(&off, &on).expect("on");
    assert_only(store, &[]);
}

fn paused_promotion(mutation: PromotionMutation, foreground: bool) {
    let dir = tempfile::tempdir().expect("dir");
    let store = dir.path().join(FILE_NAME);
    let (mut ws, _) = open_workspace(
        &["/keep", "/other"],
        vec![drive("/", VolumeKind::Local, MediaKind::Fixed)],
        "/",
        "/other",
    );
    ws.drives().read();
    let (clock, shared) = clock();
    let probe = Probe::enabled();
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let (advanced_tx, advanced) = std::sync::mpsc::channel();
    let day = Arc::new(PromotionDay {
        thread: if foreground {
            "foreground-promotion"
        } else {
            "quickthorn-suggestions"
        },
        armed: AtomicBool::new(false),
        resumed: AtomicBool::new(false),
        entered: entered_tx,
        release: std::sync::Mutex::new(release_rx),
        advanced: advanced_tx,
    });
    ws.attach_suggestions_store(
        store.clone(),
        SuggestionsAttachOptions {
            probe: probe.clone(),
            day: day.clone(),
            clock: shared,
            trace: None,
            roots: roots_for("/scratch", "/quickthorn-data"),
            background_tick: if foreground {
                None
            } else {
                Some(Duration::from_millis(1))
            },
            timings: SuggestionTimings::default(),
        },
    )
    .expect("attach");
    // The timer can take a completed seed out of FolderState before it
    // reaches the writer or side queue. A flush in that gap misses it, so
    // wait for admission before flushing and arming the mutation barrier.
    for folder in ["/other", "/keep"] {
        visit(&mut ws, folder);
        assert!(
            wait_until(Duration::from_secs(20), || {
                ws.suggestions_live_displays_for_test()
                    .iter()
                    .any(|learned| learned == folder)
            }),
            "seed {folder} never reached writer admission"
        );
        ws.flush_suggestions().expect("seed visit");
    }
    assert_visit_count(&store, "/keep", 1.0);

    day.armed.store(!foreground, Ordering::SeqCst);
    ws.navigate(PaneSide::Left, path("/keep"))
        .expect("navigate again");
    wait_listed(&ws, PaneSide::Left);
    let release = PromotionRelease(release);
    if foreground {
        // Workspace is not Sync: foreground promotion cannot overlap a
        // mutable command. Its completed pending visit must still be
        // invalidated if off/on happens before foreground admission.
        off_and_on(&ws, &probe, &store);
        ws.record_successful_folder_visits();
        drop(release);
    } else {
        entered
            .recv_timeout(Duration::from_secs(5))
            .expect("timer paused before admission");
        match mutation {
            PromotionMutation::Forget | PromotionMutation::ForgetOther => {
                let folder = if matches!(mutation, PromotionMutation::Forget) {
                    "/keep"
                } else {
                    "/other"
                };
                let report = ws
                    .forget_suggestion(&favorite_local_target(&path(folder)), false, &[])
                    .expect("forget");
                assert_eq!(
                    report.outcome,
                    quickthorn_api::ForgetSuggestionOutcome::Forgotten
                );
                assert!(
                    !on_disk(&store, folder),
                    "Forget must finish before admission resumes"
                );
            }
            PromotionMutation::Clear => {
                let registry = quickthorn_core::build_registry().expect("registry");
                let command = serde_json::from_value(serde_json::json!({"Execute": {
                    "id": "folders.clear_suggestions", "args": {}
                }}))
                .expect("clear command");
                let result =
                    quickthorn_core::handle_command(&mut ws, &registry, command).expect("clear");
                assert!(
                    matches!(result, Some(quickthorn_api::QueryResult::ClearSuggestions(outcome)) if outcome.removed == 2)
                );
                assert_only(&store, &[]);
            }
            PromotionMutation::OffAndOn => off_and_on(&ws, &probe, &store),
            PromotionMutation::ExcludeAndRemove => {
                let on = enabled_navigation();
                let mut excluded = on.clone();
                excluded.suggestion_exclusions = vec!["/keep".into()];
                ws.apply_suggestion_settings(&on, &excluded)
                    .expect("exclude");
                assert!(
                    !on_disk(&store, "/keep"),
                    "purge must finish before admission resumes"
                );
                ws.apply_suggestion_settings(&excluded, &on)
                    .expect("remove exclusion");
            }
            PromotionMutation::None => {}
        }
        // Admission or the ensuing recheck must read the day. This observes
        // progress without a sleep and makes flush wait behind that writer.
        clock.advance(Duration::from_secs(60));
        drop(release);
        advanced
            .recv_timeout(Duration::from_secs(5))
            .expect("timer passed admission");
    }
    ws.flush_suggestions().expect("flush resumed handoff");
    if matches!(
        mutation,
        PromotionMutation::None | PromotionMutation::ForgetOther
    ) {
        assert_visit_count(&store, "/keep", 2.0);
        ws.record_successful_folder_visits();
        ws.flush_suggestions().expect("second flush");
        assert_visit_count(&store, "/keep", 2.0);
    } else {
        assert!(
            !on_disk(&store, "/keep"),
            "promotion resurrected a visit that completed before removal"
        );
    }
}

#[test]
fn reviewer_timer_promotion_does_not_resurrect_a_forgotten_visit() {
    paused_promotion(PromotionMutation::Forget, false);
}

#[test]
fn timer_promotion_does_not_undo_clear() {
    paused_promotion(PromotionMutation::Clear, false);
}

#[test]
fn timer_promotion_does_not_survive_off_and_on() {
    paused_promotion(PromotionMutation::OffAndOn, false);
}

#[test]
fn foreground_promotion_does_not_survive_off_and_on() {
    paused_promotion(PromotionMutation::OffAndOn, true);
}

#[test]
fn timer_promotion_does_not_survive_an_exclusion_purge() {
    paused_promotion(PromotionMutation::ExcludeAndRemove, false);
}

#[test]
fn timer_promotion_without_mutation_is_learned_once() {
    paused_promotion(PromotionMutation::None, false);
}

#[test]
fn timer_promotion_survives_forget_of_another_path() {
    paused_promotion(PromotionMutation::ForgetOther, false);
}

#[test]
fn timer_idle_process_drops_data_another_process_cleared() {
    let (mut ws, _dir, store) = open_keep();
    attach_ticking(
        &mut ws,
        &store,
        Duration::from_millis(20),
        fast_timings(Duration::from_secs(30), Duration::from_millis(80)),
    );
    visit(&mut ws, "/keep");
    ws.flush_suggestions().expect("seed");
    assert!(
        ws.suggestions_live_displays_for_test()
            .iter()
            .any(|path| path == "/keep"),
        "the visit is learned in memory"
    );
    let cleared = wait_until(Duration::from_secs(20), || {
        let mut writer = match SuggestionWriter::open(
            store.clone(),
            Probe::enabled(),
            WriterParts {
                clock: Arc::new(SystemClock),
                day: Arc::new(FixedUtcDay(TODAY)),
                park: Arc::new(std::thread::sleep),
            },
        ) {
            Ok(writer) => writer,
            Err(_) => return false,
        };
        writer.clear().is_ok()
    });
    assert!(cleared, "the other handle could not clear the store");
    assert!(
        !on_disk(&store, "/keep"),
        "clear removed the folder from the file"
    );
    let dropped = wait_until(Duration::from_secs(20), || {
        !ws.suggestions_live_displays_for_test()
            .iter()
            .any(|path| path == "/keep")
    });
    assert!(
        dropped,
        "an idle workspace kept live records another process cleared: {:?}",
        ws.suggestions_live_displays_for_test()
    );
}

#[test]
fn timer_navigation_does_not_wait_while_the_timer_holds_the_store() {
    let (mut ws, _dir, store) = open_keep();
    attach_ticking(
        &mut ws,
        &store,
        Duration::from_millis(10),
        fast_timings(Duration::from_millis(80), Duration::from_millis(30)),
    );
    ws.navigate(PaneSide::Left, path("/keep"))
        .expect("navigate");
    wait_listed(&ws, PaneSide::Left);
    let lock_file = hold_store_lock(store.parent().expect("store dir"));
    assert!(
        timer_blocked_on_store_lock(&ws),
        "the timer never blocked inside poll"
    );
    // Idle completion now promotes the first visit before entering poll.
    // Start a fresh generation while poll is actually blocked, so this still
    // proves foreground promotion takes the side queue without waiting.
    ws.navigate(PaneSide::Left, path("/keep"))
        .expect("navigate while timer is blocked");
    wait_listed(&ws, PaneSide::Left);
    let before = ws.suggestions_queued_learn_count_for_test();
    // `try_lock` returns while the timer still holds the writer mutex, so
    // this does not wait out the cross-process lock. The queue is the proof.
    ws.record_successful_folder_visits();
    let queued = ws.suggestions_queued_displays_for_test();
    let queued_learns = ws.suggestions_queued_learn_count_for_test();
    assert!(
        queued_learns > before,
        "learn took the writer mutex instead of the side queue"
    );
    assert!(
        queued.iter().any(|item| item == "/keep"),
        "the visit was not waiting in the side queue: {queued:?}"
    );
    drop(lock_file);
    let written = wait_until(Duration::from_secs(20), || on_disk(&store, "/keep"));
    assert!(written, "the queued visit never reached the file");
}

#[test]
fn timer_thread_stops_when_the_workspace_is_dropped() {
    let (mut ws, _dir, store) = open_keep();
    attach_ticking(
        &mut ws,
        &store,
        Duration::from_millis(20),
        fast_timings(Duration::from_millis(400), Duration::from_secs(5)),
    );
    let alive = ws
        .suggestions_timer_alive_for_test()
        .expect("the background thread is running");
    assert!(
        alive.load(Ordering::SeqCst),
        "the timer flag was clear before drop"
    );
    drop(ws);
    let stopped = wait_until(Duration::from_secs(20), || !alive.load(Ordering::SeqCst));
    assert!(
        stopped,
        "the suggestions thread was still running after drop"
    );
}

#[test]
fn timer_poll_folder_work_skips_the_store_while_the_timer_holds_it() {
    // Coordinator check (group 4): poll_folder_work runs on the UI thread
    // (TUI folder opens), so it must not wait out the timer's file-lock wait.
    let (mut ws, _dir, store) = open_keep();
    attach_ticking(
        &mut ws,
        &store,
        Duration::from_millis(10),
        fast_timings(Duration::from_millis(80), Duration::from_millis(30)),
    );
    ws.navigate(PaneSide::Left, path("/keep"))
        .expect("navigate");
    wait_listed(&ws, PaneSide::Left);
    let lock_file = hold_store_lock(store.parent().expect("store dir"));
    assert!(
        timer_blocked_on_store_lock(&ws),
        "the timer never blocked inside poll"
    );
    let before = ws.suggestions_skipped_poll_count_for_test();
    ws.poll_folder_work();
    assert!(
        ws.suggestions_skipped_poll_count_for_test() > before,
        "poll_folder_work waited on the store instead of skipping it"
    );
    drop(lock_file);
}
