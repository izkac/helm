//! favorite-places group-3 review fixes: remote pair sides and group entries
//! through acceptance, connection, listing and recovery (tasks 3.1, 3.2, 3.3
//! and 3.5).
//!
//! An SMB share is an OS mount: these tests drive the shared coordinator with
//! a fake OS mount helper and a drive probe the test controls, over a local
//! `FakeVfs` tree, so no network is involved. The share mounts at
//! `/mnt/team`; a local directory also exists at the stand-in path a place
//! records while its share is unmounted (`/remote/smb/<host>/<share>/...`).
//! Every test drives the shared dispatch and asserts tabs, routes, listings,
//! receipts and connection attempts.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, Command, FavoriteGroup, FavoriteMutation, FavoritePlace, FavoritePlaceTarget,
    FavoriteRecord, FavoriteTarget, FavoriteViewPreset, FolderOpenResult, FolderWorkStatus,
    GroupOpenResult, PairOpenResult, PairSide, PaneRoute, PaneSide, PlaceOpenOutcome, QueryResult,
    TabId, UnavailableCause, UndoOpenTabOutcome,
};
use quickthorn_core::{
    build_registry, favorite_local_target, handle_command, ConnectionKind, ConnectionStore,
    FavoriteStore, PanelSettings, SavedConnection, Settings, SettingsStore, Workspace,
};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, SmbIdentity, VolumeKind,
};
use quickthorn_platform::opener::{OpenerError, SystemOpener};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsError, VfsProvider};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(15);
const HOST: &str = "nas.example";
const SHARE: &str = "Team";
/// Where the share is mounted once the OS mount helper succeeds.
const MOUNT: &str = "/mnt/team";
/// A second mount of the same share, for the ambiguous case.
const OTHER_MOUNT: &str = "/mnt/team-again";
/// The stand-in path of the share's `deep` folder while it is unmounted; a
/// local directory with unrelated contents exists there.
const STAND_IN: &str = "/remote/smb/nas.example/Team/deep";

/// A fixture file: name, size, hidden.
type Spec = (&'static str, u64, bool);
const DEEP: &[Spec] = &[
    ("a.log", 10, false),
    ("b.log", 300, false),
    ("d.txt", 999, false),
    (".h.log", 20, true),
];

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

fn local(value: &str) -> FavoriteTarget {
    favorite_local_target(&path(value))
}

fn place(target: FavoriteTarget, view: Option<FavoriteViewPreset>) -> FavoritePlaceTarget {
    FavoritePlaceTarget { target, view }
}

/// The drive snapshot the test controls.
struct Drives(Arc<Mutex<Vec<DriveEntry>>>);
impl DriveProbe for Drives {
    fn probe(&self) -> DriveSnapshot {
        DriveSnapshot {
            entries: self.0.lock().expect("drives").clone(),
            errors: vec![],
        }
    }
}

fn share_entry(root: &str) -> DriveEntry {
    DriveEntry {
        root: root.into(),
        label: format!("{SHARE} on {HOST}"),
        kind: VolumeKind::Network,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: SmbIdentity::new(HOST, SHARE),
    }
}

/// The OS mount helper. Each call is counted; while held it blocks until the
/// test releases it, then mounts `mount` (when set) into the drive snapshot.
struct Opener {
    drives: Arc<Mutex<Vec<DriveEntry>>>,
    mount: Option<DriveEntry>,
    held: Mutex<bool>,
    released: Condvar,
    calls: AtomicUsize,
}

impl Opener {
    fn new(drives: &Arc<Mutex<Vec<DriveEntry>>>, mount: Option<&str>, held: bool) -> Arc<Self> {
        Arc::new(Self {
            drives: Arc::clone(drives),
            mount: mount.map(share_entry),
            held: Mutex::new(held),
            released: Condvar::new(),
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn release(&self) {
        *self.held.lock().expect("held") = false;
        self.released.notify_all();
    }
}

impl SystemOpener for Opener {
    fn open(&self, _: &Path) -> Result<(), OpenerError> {
        panic!("unexpected local open")
    }
    fn open_url(&self, _: &str) -> Result<(), OpenerError> {
        panic!("unexpected URL open")
    }
    fn invoke_wait(&self, _argv: &[String], _: Duration) -> Result<(), OpenerError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let held = self.held.lock().expect("held");
        let (held, _) = self
            .released
            .wait_timeout_while(held, WAIT, |held| *held)
            .expect("release");
        assert!(!*held, "the test never released the OS mount");
        if let Some(mount) = &self.mount {
            self.drives.lock().expect("drives").push(mount.clone());
        }
        Ok(())
    }
}

/// A local-kind provider over a `FakeVfs` whose listing of one folder can be
/// denied, the shape of a reachable share refusing its deep folder.
struct Gated {
    inner: Arc<FakeVfs>,
    denied: Mutex<Option<VPath>>,
    /// Whether the provider reports its connection lost (retries exhausted).
    lost: std::sync::atomic::AtomicBool,
    /// Folders whose listing yields its first entry, then waits on the gate.
    stream_hold: Mutex<Vec<(VPath, Arc<Gate>)>>,
}

/// A gate a provider thread waits on until the test opens it.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
    /// Set once the held listing waits here.
    waiting: std::sync::atomic::AtomicBool,
    /// Set once the held listing has handed over an entry past the gate.
    handed: std::sync::atomic::AtomicBool,
}

impl Gate {
    fn open(&self) {
        *self.open.lock().expect("gate") = true;
        self.opened.notify_all();
    }
    fn wait(&self) {
        self.waiting.store(true, Ordering::SeqCst);
        let open = self.open.lock().expect("gate");
        let (open, _) = self
            .opened
            .wait_timeout_while(open, WAIT, |open| !*open)
            .expect("gate");
        assert!(*open, "the test never opened the gate");
    }
    /// Wait until the held listing has handed over an entry past the gate.
    fn wait_handed(&self) {
        let deadline = Instant::now() + WAIT;
        while !self.handed.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "no entry passed the gate");
            std::thread::yield_now();
        }
    }
}

/// Listed files carry their size as their mtime, so the newest file is the
/// largest one (directories carry none).
fn stamp_mtime(
    entry: quickthorn_vfs::Result<quickthorn_vfs::DirEntry>,
) -> quickthorn_vfs::Result<quickthorn_vfs::DirEntry> {
    entry.map(|mut entry| {
        if !entry.metadata.is_dir() {
            entry.metadata.mtime = i64::try_from(entry.metadata.size).ok();
        }
        entry
    })
}

impl Gated {
    /// Let `folder`'s listing land one entry, then hold it until the
    /// returned gate opens.
    fn hold_listing_after_first(&self, folder: &VPath) -> Arc<Gate> {
        let gate = Arc::new(Gate::default());
        let mut holds = self.stream_hold.lock().expect("hold");
        holds.retain(|(held, _)| held != folder);
        holds.push((folder.clone(), Arc::clone(&gate)));
        gate
    }

    fn lose_connection(&self, lost: bool) {
        self.lost.store(lost, Ordering::SeqCst);
    }

    fn deny(&self, folder: Option<&str>) {
        *self.denied.lock().expect("denied") = folder.map(path);
    }
}

impl VfsProvider for Gated {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            watch: false,
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.inner.metadata(path)
    }
    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        if self.denied.lock().expect("denied").as_ref() == Some(path) {
            return Err(VfsError::Io {
                message: format!("permission denied: {}", path.display()),
            });
        }
        let hold = self
            .stream_hold
            .lock()
            .expect("hold")
            .iter()
            .find(|(folder, _)| folder == path)
            .map(|(_, gate)| Arc::clone(gate));
        let Some(gate) = hold else {
            return Ok(quickthorn_vfs::ListingStream::from_iter(
                self.inner.list(path, opts)?.map(stamp_mtime),
            ));
        };
        let mut rest = self
            .inner
            .list(path, opts)?
            .map(stamp_mtime)
            .collect::<Vec<_>>()
            .into_iter();
        let mut first = rest.next();
        Ok(quickthorn_vfs::ListingStream::from_iter(
            std::iter::from_fn(move || {
                if let Some(entry) = first.take() {
                    return Some(entry);
                }
                gate.wait();
                gate.handed.store(true, Ordering::SeqCst);
                rest.next()
            }),
        ))
    }
    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
        self.inner.read(path)
    }
    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        self.inner.write(path, opts)
    }
    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.inner.mkdir(path)
    }
    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> Result<(), VfsError> {
        self.inner.delete(path, mode)
    }
    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> Result<(), VfsError> {
        self.inner.rename(from, to, opts)
    }
    fn lost_provider_signal(&self, _: &VPath) -> bool {
        self.lost.load(Ordering::SeqCst)
    }
    fn discard_incomplete(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::StagingTag,
    ) -> Result<(), VfsError> {
        self.inner.discard_incomplete(path, tag)
    }
}

struct Fixture {
    ws: Workspace,
    store: FavoriteStore,
    dir: tempfile::TempDir,
    drives: Arc<Mutex<Vec<DriveEntry>>>,
    provider: Arc<Gated>,
    /// The saved SMB connection's ID.
    smb: String,
}

/// Configured `[panel]` defaults that differ from the engine's in both sort
/// and hidden visibility.
fn configured_panel() -> PanelSettings {
    PanelSettings {
        sort_key: quickthorn_api::SortKey::Name,
        sort_direction: quickthorn_api::SortDirection::Desc,
        show_hidden: true,
    }
}

/// `configured_panel` as the session reports it. A navigation with no preset,
/// and any preset field left unset, lands here (F82).
fn configured_sort() -> (quickthorn_core::SortKey, quickthorn_core::SortDirection) {
    let panel = configured_panel();
    let key = match panel.sort_key {
        quickthorn_api::SortKey::Name => quickthorn_core::SortKey::Name,
        quickthorn_api::SortKey::Ext => quickthorn_core::SortKey::Ext,
        quickthorn_api::SortKey::Size => quickthorn_core::SortKey::Size,
        quickthorn_api::SortKey::Mtime => quickthorn_core::SortKey::Mtime,
    };
    let direction = match panel.sort_direction {
        quickthorn_api::SortDirection::Asc => quickthorn_core::SortDirection::Asc,
        quickthorn_api::SortDirection::Desc => quickthorn_core::SortDirection::Desc,
    };
    (key, direction)
}

/// The tree, a saved SMB connection to `HOST`/`SHARE`, the drives already
/// mounted at `mounted`, and an OS mount helper that mounts the share at
/// `mounts_at` (or nothing), held until released when `held`.
fn fixture(mounted: &[&str], mounts_at: Option<&str>, held: bool) -> (Fixture, Arc<Opener>) {
    let mut builder = FakeVfs::builder();
    for dir in [
        "/home",
        "/left-place",
        "/mnt",
        MOUNT,
        "/mnt/team/deep",
        "/mnt/team/other",
        "/mnt/team/third",
        OTHER_MOUNT,
        "/remote",
        "/remote/smb",
        "/remote/smb/nas.example",
        "/remote/smb/nas.example/Team",
        STAND_IN,
    ] {
        builder = builder.dir(dir);
    }
    builder = builder
        .file("/home/home-marker", 1)
        .file("/left-place/left-marker", 1)
        .file("/mnt/team/other/other-marker", 1)
        .file("/mnt/team/third/third-marker", 1)
        .file(&format!("{STAND_IN}/decoy-marker"), 1);
    for (name, size, hidden) in DEEP {
        let full = format!("/mnt/team/deep/{name}");
        builder = if *hidden {
            builder.hidden_file(&full, *size)
        } else {
            builder.file(&full, *size)
        };
    }
    let provider = Arc::new(Gated {
        inner: Arc::new(builder.build().with_kind(ProviderKind::Local)),
        denied: Mutex::new(None),
        lost: std::sync::atomic::AtomicBool::new(false),
        stream_hold: Mutex::new(Vec::new()),
    });
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        provider.clone() as Arc<dyn VfsProvider + Send + Sync>,
    );
    let drives = Arc::new(Mutex::new(
        mounted.iter().copied().map(share_entry).collect::<Vec<_>>(),
    ));
    let opener = Opener::new(&drives, mounts_at, held);
    let dir = tempfile::tempdir().expect("tempdir");
    let settings = SettingsStore::at(dir.path().join("settings.toml"));
    settings
        .save(&Settings {
            panel: configured_panel(),
            ..Default::default()
        })
        .expect("settings");
    let mut ws = Workspace::new_with_drives_and_settings(
        mounts,
        path("/home"),
        path("/home"),
        DriveCache::new(Box::new(Drives(Arc::clone(&drives)))),
        Some(settings),
    )
    .expect("workspace");
    ws.set_system_opener(opener.clone());
    ws.list_locations(true);
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone()).expect("store");
    let connections = ConnectionStore::at(dir.path().join("connections.toml"));
    let smb = connections
        .create(SavedConnection {
            id: String::new(),
            nickname: "Team share".into(),
            kind: ConnectionKind::Smb,
            host: HOST.into(),
            port: 445,
            username: String::new(),
            remote_root: None,
            share: Some(SHARE.into()),
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("saved connection")
        .id;
    ws.set_connection_store(connections);
    for side in [PaneSide::Left, PaneSide::Right] {
        complete(&ws, ws.column(side).active().id());
    }
    (
        Fixture {
            ws,
            store,
            dir,
            drives,
            provider,
            smb,
        },
        opener,
    )
}

fn smb(connection: &str, relative_path: &str) -> FavoriteTarget {
    FavoriteTarget::SavedConnection {
        connection_id: connection.into(),
        relative_path: relative_path.into(),
    }
}

fn execute(
    ws: &mut Workspace,
    id: &str,
    args: Value,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute": {"id": id, "args": args}})).expect("wire");
    handle_command(ws, &build_registry().expect("registry"), command)
}

fn mutate(fx: &mut Fixture, mutation: FavoriteMutation) -> quickthorn_api::FavoriteMutationResult {
    let current = fx.store.load().expect("load");
    let (_, result) = fx
        .store
        .mutate(Some(&current.revision()), mutation)
        .expect("mutation");
    execute(&mut fx.ws, "hotlist.refresh", Value::Null).expect("refresh");
    result
}

fn add_pair(fx: &mut Fixture, left: FavoritePlaceTarget, right: FavoritePlaceTarget) -> String {
    mutate(
        fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                place: FavoritePlace::Pair { left, right },
                ..FavoriteRecord::folder("", "Pair", local("/home"))
            },
        },
    )
    .record_id
    .expect("pair id")
}

fn add_group(fx: &mut Fixture, entries: Vec<FavoritePlaceTarget>) -> String {
    mutate(
        fx,
        FavoriteMutation::SaveGroup {
            group: FavoriteGroup {
                id: String::new(),
                name: "Remote group".into(),
            },
        },
    );
    let group = fx.store.load().expect("load").groups()[0].id.clone();
    for (n, entry) in entries.into_iter().enumerate() {
        mutate(
            fx,
            FavoriteMutation::Add {
                record: FavoriteRecord {
                    group_id: Some(group.clone()),
                    place: FavoritePlace::Folder(entry),
                    ..FavoriteRecord::folder("", format!("Entry {n}"), local("/home"))
                },
            },
        );
    }
    group
}

fn go(ws: &mut Workspace, args: Value) -> Result<PairOpenResult, quickthorn_api::ApiError> {
    match execute(ws, "hotlist.go", args)? {
        Some(QueryResult::PairOpen(result)) => Ok(result),
        other => panic!("expected a pair result, got {other:?}"),
    }
}

fn open_group(ws: &mut Workspace, group: &str) -> GroupOpenResult {
    match execute(ws, "hotlist.open_group", json!({"group_id": group})).expect("group opens") {
        Some(QueryResult::GroupOpen(result)) => result,
        other => panic!("expected a group result, got {other:?}"),
    }
}

/// Poll an intent's receipt until it is no longer pending.
fn settle(ws: &mut Workspace, intent: &str) -> FolderOpenResult {
    let deadline = Instant::now() + WAIT;
    loop {
        let receipt = ws.folder_open_result(intent).expect("receipt");
        if receipt.status != FolderWorkStatus::Pending {
            return receipt;
        }
        assert!(Instant::now() < deadline, "never settled: {receipt:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn pending(outcome: &PlaceOpenOutcome) -> (String, TabId, Option<u64>) {
    match outcome {
        PlaceOpenOutcome::PendingConnection {
            intent,
            tab: Some(tab),
            connection_attempt,
        } => (intent.clone(), *tab, *connection_attempt),
        other => panic!("expected a pending side with its tab, got {other:?}"),
    }
}

fn find_tab(ws: &Workspace, tab: TabId) -> Option<(PaneSide, &quickthorn_core::Tab)> {
    [PaneSide::Left, PaneSide::Right]
        .into_iter()
        .find_map(|side| {
            ws.column(side)
                .tabs()
                .iter()
                .find(|candidate| candidate.id() == tab)
                .map(|found| (side, found))
        })
}

fn tab(ws: &Workspace, tab: TabId) -> &quickthorn_core::Tab {
    find_tab(ws, tab).expect("tab is open").1
}

/// Wait for the tab's listing to settle.
fn complete(ws: &Workspace, id: TabId) {
    let session = tab(ws, id).file().expect("file tab").session();
    let deadline = Instant::now() + WAIT;
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

/// The tab's folder and its rows once the listing completed.
fn listing(ws: &Workspace, id: TabId) -> (VPath, Vec<String>) {
    complete(ws, id);
    let file = tab(ws, id).file().expect("file tab");
    let mut rows: Vec<String> = file
        .query_window(0, 50)
        .rows
        .into_iter()
        .map(|row| row.name)
        .collect();
    rows.sort();
    (file.path().clone(), rows)
}

/// Every tab as the user sees it (ID, route, marks, history depth, route
/// generation) and the active tab, per pane, plus focus.
type PaneState = (Vec<(TabId, PaneRoute, usize, usize, u64)>, usize);

fn pane_state(ws: &Workspace, side: PaneSide) -> PaneState {
    (
        ws.column(side)
            .tabs()
            .iter()
            .map(|tab| {
                (
                    tab.id(),
                    tab.route(),
                    tab.file().map_or(0, |file| file.selection().len()),
                    tab.history().back().len(),
                    tab.route_generation(),
                )
            })
            .collect(),
        ws.column(side).active_index(),
    )
}

fn state(ws: &Workspace) -> (PaneState, PaneState, PaneSide) {
    (
        pane_state(ws, PaneSide::Left),
        pane_state(ws, PaneSide::Right),
        ws.active_side(),
    )
}

/// The rows of `DEEP` a view shows: `filter` matches and hidden ones only
/// when shown, sorted by name (order is asserted through the session's sort).
fn deep_rows(filter: Option<&str>, hidden: bool) -> Vec<String> {
    let mut rows: Vec<String> = DEEP
        .iter()
        .filter(|(name, _, is_hidden)| {
            (hidden || !is_hidden) && filter.is_none_or(|filter| name.contains(filter))
        })
        .map(|(name, _, _)| (*name).to_owned())
        .collect();
    rows.sort();
    rows.insert(0, "..".to_owned());
    rows
}

fn location_id(ws: &Workspace, root: &str) -> String {
    let root = Path::new(root);
    ws.list_locations(true)
        .into_iter()
        .find(|location| location.root == root)
        .unwrap_or_else(|| panic!("no location for {}", root.display()))
        .id
}

// ---------------------------------------------------------------- finding 1

/// Review finding 1 (task 3.1): an SMB place accepted while its share is
/// unmounted records a stand-in path; once the share mounts somewhere else,
/// the shared retry reopens the retained relative folder under the connected
/// mount, never the stand-in path (where unrelated local contents exist).
#[test]
fn smb_recovery_reopens_the_deep_folder_under_the_connected_mount() {
    let (mut fx, opener) = fixture(&[], None, false);
    let share = fx.smb.clone();
    let id = add_pair(
        &mut fx,
        place(local("/left-place"), None),
        place(smb(&share, "deep"), None),
    );
    let result = go(&mut fx.ws, json!({"id": id})).expect("accepted");
    let (intent, right_tab, _) = pending(&result.right.outcome);
    let failed = settle(&mut fx.ws, &intent);
    assert_eq!(failed.status, FolderWorkStatus::Failed, "{failed:?}");
    assert_eq!(failed.tab, Some(right_tab));
    assert_eq!(opener.calls(), 1, "one OS mount attempt");
    assert!(matches!(
        tab(&fx.ws, right_tab).route(),
        PaneRoute::Unavailable { .. }
    ));

    // The share mounts at a root unrelated to the stand-in path; retry.
    fx.drives.lock().expect("drives").push(share_entry(MOUNT));
    let mount = location_id(&fx.ws, MOUNT);
    fx.ws.set_active_side(PaneSide::Right);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
    let captured = fx.ws.capture_open_intent(PaneSide::Right);
    assert!(fx
        .ws
        .navigate_captured_open(captured, &mount)
        .expect("retry"));
    let mut expected = path(MOUNT);
    expected.push(quickthorn_vfs::VfsName::from("deep"));
    assert_eq!(
        listing(&fx.ws, right_tab),
        (expected, deep_rows(None, configured_panel().show_hidden)),
        "the deep folder under the connected mount, never the stand-in's decoy"
    );
}

// ---------------------------------------------------------------- finding 2

/// Review finding 2 (task 3.1): a remote side whose cached mount resolution
/// fails (two mounts of the same share) is a phase-1 failure: side-named
/// `PairSideInvalid`, and the valid local side changes nothing, in both pair
/// modes, with the prior receipt and attempt count intact.
#[test]
fn pair_with_an_ambiguous_remote_side_changes_nothing_in_either_mode() {
    let (mut fx, opener) = fixture(&[MOUNT, OTHER_MOUNT], None, false);
    let share = fx.smb.clone();
    let earlier = add_pair(
        &mut fx,
        place(local("/left-place"), None),
        place(local("/home"), None),
    );
    go(&mut fx.ws, json!({"id": earlier})).expect("an earlier activation");
    let prior = fx.ws.place_open_receipt().cloned().expect("prior receipt");
    let id = add_pair(
        &mut fx,
        place(local("/left-place"), None),
        place(smb(&share, "deep"), None),
    );
    fx.ws
        .set_active_tab(PaneSide::Left, 0)
        .expect("leave the reusable tab");
    for mode in ["new_tabs", "current_tabs"] {
        let before = state(&fx.ws);
        let attempts = fx.ws.connection_attempts().generation();
        let error = go(&mut fx.ws, json!({"id": id, "pair_mode": mode})).expect_err("ambiguous");
        assert_eq!(
            error.kind,
            ApiErrorKind::PairSideInvalid {
                dynamic_errors: Vec::new().into(),
                sides: vec![PairSide::Right]
            },
            "{mode}: {error:?}"
        );
        assert_eq!(error.target.as_deref(), Some(id.as_str()));
        assert!(error.reason.contains("right"), "{}", error.reason);
        assert_eq!(state(&fx.ws), before, "{mode}: nothing changed");
        assert_eq!(fx.ws.place_open_receipt(), Some(&prior), "{mode}");
        assert_eq!(fx.ws.connection_attempts().generation(), attempts);
        assert_eq!(fx.ws.connection_attempts().pending_count(), 0);
    }
    assert_eq!(opener.calls(), 0);
}

/// Review finding 2 (task 3.1): with two remote sides, the first valid and
/// unmounted, the second ambiguous, the activation fails before any
/// connection attempt starts.
#[test]
fn pair_whose_second_remote_side_is_ambiguous_starts_no_attempt() {
    let (mut fx, opener) = fixture(&[MOUNT, OTHER_MOUNT], None, false);
    let share = fx.smb.clone();
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let unmounted = connections
        .create(SavedConnection {
            id: String::new(),
            nickname: "Other share".into(),
            kind: ConnectionKind::Smb,
            host: "other.example".into(),
            port: 445,
            username: String::new(),
            remote_root: None,
            share: Some("Docs".into()),
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("saved")
        .id;
    fx.ws.set_connection_store(connections);
    let id = add_pair(
        &mut fx,
        place(
            FavoriteTarget::SavedConnection {
                connection_id: unmounted,
                relative_path: "docs".into(),
            },
            None,
        ),
        place(smb(&share, "deep"), None),
    );
    let before = state(&fx.ws);
    let attempts = fx.ws.connection_attempts().generation();
    let error = go(&mut fx.ws, json!({"id": id})).expect_err("ambiguous right side");
    assert_eq!(
        error.kind,
        ApiErrorKind::PairSideInvalid {
            dynamic_errors: Vec::new().into(),
            sides: vec![PairSide::Right]
        },
        "{error:?}"
    );
    assert_eq!(state(&fx.ws), before);
    assert_eq!(fx.ws.connection_attempts().generation(), attempts);
    assert_eq!(fx.ws.connection_attempts().pending_count(), 0);
    assert!(fx.ws.connection_attempts().terminal().is_empty());
    assert!(fx.ws.place_open_receipt().is_none());
    assert_eq!(opener.calls(), 0, "zero connection attempts");
}

// ---------------------------------------------------------------- finding 3

/// The tab's route generation, and that the tab exists.
fn generation(ws: &Workspace, id: TabId) -> u64 {
    tab(ws, id).route_generation()
}

/// Review finding 3 (task 3.1): repeating a pair while its remote side is
/// still connecting reuses that side's tab and intent: no second tab, intent
/// or attempt, and once the connection lands the session installs once.
#[test]
fn repeating_a_pair_while_its_remote_side_connects_reuses_its_tab_and_intent() {
    let (mut fx, opener) = fixture(&[], Some(MOUNT), true);
    let share = fx.smb.clone();
    let id = add_pair(
        &mut fx,
        place(local("/left-place"), None),
        place(smb(&share, "deep"), None),
    );
    let first = go(&mut fx.ws, json!({"id": id})).expect("accepted");
    let (intent, right_tab, attempt) = pending(&first.right.outcome);
    let accepted = generation(&fx.ws, right_tab);
    let right_tabs = fx.ws.column(PaneSide::Right).tabs().len();
    let left_tabs = fx.ws.column(PaneSide::Left).tabs().len();

    for mode in ["new_tabs", "current_tabs"] {
        fx.ws
            .set_active_tab(PaneSide::Right, 0)
            .expect("away from the pending tab");
        if mode == "current_tabs" {
            fx.ws
                .set_active_tab(PaneSide::Right, right_tabs - 1)
                .expect("the pending tab is current");
        }
        let again = go(&mut fx.ws, json!({"id": id, "pair_mode": mode})).expect("repeat");
        assert_eq!(
            again.right.outcome,
            PlaceOpenOutcome::PendingConnection {
                intent: intent.clone(),
                tab: Some(right_tab),
                connection_attempt: attempt,
            },
            "{mode}: the same tab and intent"
        );
        assert_eq!(fx.ws.column(PaneSide::Right).tabs().len(), right_tabs);
        assert_eq!(fx.ws.column(PaneSide::Left).tabs().len(), left_tabs);
        assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
        assert_eq!(generation(&fx.ws, right_tab), accepted, "{mode}");
        assert_eq!(fx.ws.connection_attempts().pending_count(), 1, "{mode}");
    }

    opener.release();
    let arrived = settle(&mut fx.ws, &intent);
    assert_eq!(arrived.status, FolderWorkStatus::Opened, "{arrived:?}");
    assert_eq!(arrived.tab, Some(right_tab));
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    assert_eq!(listing(&fx.ws, right_tab), (deep, deep_rows(None, true)));
    // A late duplicate would arrive on a later poll; give it every chance.
    for _ in 0..20 {
        let _ = fx.ws.folder_open_result(&intent);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fx.ws.column(PaneSide::Right).tabs().len(), right_tabs);
    assert_eq!(fx.ws.column(PaneSide::Left).tabs().len(), left_tabs);
    assert_eq!(
        generation(&fx.ws, right_tab),
        accepted + 1,
        "one install into the accepted tab"
    );
    assert_eq!(opener.calls(), 1, "one OS mount attempt");
    assert_eq!(fx.ws.connection_attempts().terminal().len(), 1);
}

/// Review finding 3 (task 3.2): repeating a group while its remote entries are
/// still connecting reuses their tabs and intents.
#[test]
fn repeating_a_group_while_its_entries_connect_reuses_their_tabs_and_intents() {
    let (mut fx, opener) = fixture(&[], Some(MOUNT), true);
    let share = fx.smb.clone();
    let group = add_group(
        &mut fx,
        vec![
            place(smb(&share, "deep"), None),
            place(smb(&share, "other"), None),
        ],
    );
    let first = open_group(&mut fx.ws, &group);
    let entries: Vec<_> = first
        .entries
        .iter()
        .map(|entry| pending(&entry.outcome))
        .collect();
    let tabs_after_first = fx.ws.column(PaneSide::Left).tabs().len();
    let accepted: Vec<u64> = entries
        .iter()
        .map(|(_, tab, _)| generation(&fx.ws, *tab))
        .collect();

    fx.ws
        .set_active_tab(PaneSide::Left, 0)
        .expect("away from the group's tabs");
    let again = open_group(&mut fx.ws, &group);
    assert_eq!(
        again
            .entries
            .iter()
            .map(|entry| entry.outcome.clone())
            .collect::<Vec<_>>(),
        first
            .entries
            .iter()
            .map(|entry| entry.outcome.clone())
            .collect::<Vec<_>>(),
        "the same tabs and intents"
    );
    assert_eq!(fx.ws.column(PaneSide::Left).tabs().len(), tabs_after_first);
    assert_eq!(fx.ws.column(PaneSide::Left).active().id(), entries[0].1);
    assert_eq!(fx.ws.connection_attempts().pending_count(), 1);

    opener.release();
    for ((intent, tab_id, _), (folder, accepted)) in entries
        .iter()
        .zip(["deep", "other"].into_iter().zip(&accepted))
    {
        let arrived = settle(&mut fx.ws, intent);
        assert_eq!(arrived.status, FolderWorkStatus::Opened, "{arrived:?}");
        assert_eq!(arrived.tab, Some(*tab_id));
        let mut expected = path(MOUNT);
        expected.push(quickthorn_vfs::VfsName::from(folder));
        assert_eq!(listing(&fx.ws, *tab_id).0, expected);
        assert_eq!(generation(&fx.ws, *tab_id), accepted + 1, "one install");
    }
    for _ in 0..20 {
        let _ = fx.ws.folder_open_result(&entries[0].0);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fx.ws.column(PaneSide::Left).tabs().len(), tabs_after_first);
    assert_eq!(opener.calls(), 1, "one OS mount attempt");
    assert_eq!(fx.ws.connection_attempts().terminal().len(), 1);
}

// ---------------------------------------------------------------- finding 4

/// Review finding 4 (task 3.3), F82: a remote side arriving in current-tabs
/// mode gets the ordinary navigation view — the configured `[panel]`
/// defaults — plus the preset's set fields. Unset sort and hidden stay those
/// defaults. This fixture's configured defaults differ from the listing
/// engine's (Name/Asc, hidden off), and the preset sets only the filter, so
/// each source is visible in the arrival.
#[test]
fn remote_current_tab_arrival_gets_the_ordinary_navigation_view_plus_its_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let share = fx.smb.clone();
    let filter_only = FavoriteViewPreset {
        sort: None,
        filter: Some("log".into()),
        hidden: None,
        landing: None,
    };
    let id = add_pair(
        &mut fx,
        place(local("/left-place"), None),
        place(smb(&share, "deep"), Some(filter_only)),
    );
    let result = go(&mut fx.ws, json!({"id": id, "pair_mode": "current_tabs"})).expect("pair");
    let (intent, right_tab, _) = pending(&result.right.outcome);
    let arrived = settle(&mut fx.ws, &intent);
    assert_eq!(arrived.status, FolderWorkStatus::Opened, "{arrived:?}");
    complete(&fx.ws, right_tab);

    // The ordinary current-tab navigation to the same folder, in the left
    // pane's current tab.
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    fx.ws
        .navigate(PaneSide::Left, deep.clone())
        .expect("ordinary navigation");
    let ordinary = fx.ws.column(PaneSide::Left).active().id();
    complete(&fx.ws, ordinary);
    let view = |id: TabId| {
        let file = tab(&fx.ws, id).file().expect("file");
        let session = file.session();
        (
            file.path().clone(),
            session.sort(),
            session.show_hidden(),
            session.filter(),
        )
    };
    let (ordinary_path, ordinary_sort, ordinary_hidden, ordinary_filter) = view(ordinary);
    assert_eq!(ordinary_filter, None);
    assert_eq!(
        (ordinary_sort, ordinary_hidden),
        (configured_sort(), configured_panel().show_hidden),
        "ordinary navigation is the configured panel defaults"
    );
    assert_ne!(
        (ordinary_sort, ordinary_hidden),
        (
            (
                quickthorn_core::SortKey::Name,
                quickthorn_core::SortDirection::Asc
            ),
            false,
        ),
        "the fixture's configured defaults differ from the listing engine's defaults"
    );
    assert_eq!(
        view(right_tab),
        (
            ordinary_path,
            ordinary_sort,
            ordinary_hidden,
            Some("log".to_owned()),
        ),
        "the preset's filter overrides; unset sort and hidden stay the configured defaults"
    );
    assert_eq!(
        listing(&fx.ws, right_tab).1,
        deep_rows(Some("log"), ordinary_hidden)
    );
}

// ---------------------------------------------------------------- finding 5

/// Accept a pair whose right side is the mounted share's `deep` folder,
/// carrying `preset`, while that folder's listing is denied; answers the
/// side's tab and intent.
fn denied_after_install(fx: &mut Fixture, preset: Option<FavoriteViewPreset>) -> (TabId, String) {
    let share = fx.smb.clone();
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    fx.provider.deny(Some(deep.display().as_str()));
    let id = add_pair(
        fx,
        place(local("/left-place"), None),
        place(smb(&share, "deep"), preset),
    );
    let result = go(&mut fx.ws, json!({"id": id})).expect("accepted");
    let (intent, right_tab, _) = pending(&result.right.outcome);
    (right_tab, intent)
}

/// Review finding 5 (task 3.3): the share is reachable but its deep folder is
/// denied, so the listing fails only after the session installed. The side
/// reports Failed with its surviving tab (never Opened), the tab shows the
/// shared recovery state with the classified cause, and the retry applies the
/// side's preset.
#[test]
fn remote_listing_denied_after_install_fails_with_its_tab_and_retry_applies_the_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let preset = FavoriteViewPreset {
        sort: Some(quickthorn_api::FavoriteViewSort {
            key: quickthorn_api::FavoriteSortKey::Size,
            direction: quickthorn_api::FavoriteSortDirection::Desc,
        }),
        filter: Some("log".into()),
        hidden: Some(quickthorn_api::FavoriteHiddenEntries::Hide),
        landing: None,
    };
    let (right_tab, intent) = denied_after_install(&mut fx, Some(preset));
    let failed = settle(&mut fx.ws, &intent);
    assert_eq!(failed.status, FolderWorkStatus::Failed, "{failed:?}");
    assert_eq!(failed.tab, Some(right_tab), "the failure names its tab");
    assert!(failed.error.is_some());
    let PaneRoute::Unavailable {
        path: at, cause, ..
    } = tab(&fx.ws, right_tab).route()
    else {
        panic!(
            "the tab is in recovery: {:?}",
            tab(&fx.ws, right_tab).route()
        );
    };
    assert_eq!(cause, UnavailableCause::AccessDenied);
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    assert_eq!(at.as_str(), deep.display());

    // The folder becomes readable; the shared retry applies the preset.
    fx.provider.deny(None);
    fx.ws.set_active_side(PaneSide::Right);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
    let captured = fx.ws.capture_open_intent(PaneSide::Right);
    let mount = location_id(&fx.ws, MOUNT);
    assert!(fx
        .ws
        .navigate_captured_open(captured, &mount)
        .expect("retry"));
    complete(&fx.ws, right_tab);
    let file = tab(&fx.ws, right_tab).file().expect("file");
    assert_eq!(
        (
            file.session().sort(),
            file.session().filter(),
            file.session().show_hidden()
        ),
        (
            (
                quickthorn_core::SortKey::Size,
                quickthorn_core::SortDirection::Desc
            ),
            Some("log".to_owned()),
            false
        )
    );
    assert_eq!(listing(&fx.ws, right_tab).1, deep_rows(Some("log"), false));
}

/// Review finding 5 (task 3.5): the frontend's window poll is what turns the
/// installed tab whose listing failed into the recovery state; Undo open right
/// after that automatic effect closes the untouched remote tab instead of
/// reporting it changed, and the side's receipt is the failure with its tab.
#[test]
fn undo_closes_a_remote_tab_whose_listing_failed_after_install() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (right_tab, intent) = denied_after_install(&mut fx, None);
    // The session installs in the accepted tab (the activation's own poll
    // may already settle its failed listing) ...
    let deadline = Instant::now() + WAIT;
    while tab(&fx.ws, right_tab).file().is_err()
        && fx.ws.folder_open_result(&intent).expect("receipt").status == FolderWorkStatus::Pending
    {
        assert!(Instant::now() < deadline, "the session never installed");
        std::thread::sleep(Duration::from_millis(1));
    }
    // ... its listing fails in the background ...
    if let Ok(file) = tab(&fx.ws, right_tab).file() {
        let session = file.session();
        while session.enumeration_phase() != quickthorn_core::EnumerationPhase::Failed {
            assert!(Instant::now() < deadline, "the listing never failed");
            std::thread::yield_now();
        }
    }
    // ... and the pane's window poll settles the tab into recovery.
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    let _ = quickthorn_core::handle_query(
        Some(&mut fx.ws),
        &build_registry().expect("registry"),
        &keymap,
        quickthorn_api::Query::ListWindow {
            tab: right_tab,
            offset: 0,
            len: 16,
        },
    );
    assert!(
        matches!(
            tab(&fx.ws, right_tab).route(),
            PaneRoute::Unavailable { .. }
        ),
        "{:?}",
        tab(&fx.ws, right_tab).route()
    );

    let undone = match execute(&mut fx.ws, "hotlist.undo_open", Value::Null).expect("undo") {
        Some(QueryResult::UndoOpen(result)) => result,
        other => panic!("expected an Undo-open result, got {other:?}"),
    };
    let outcome = undone
        .tabs
        .iter()
        .find(|entry| entry.tab == right_tab)
        .map(|entry| entry.outcome);
    assert_eq!(outcome, Some(UndoOpenTabOutcome::Closed), "{undone:?}");
    assert!(find_tab(&fx.ws, right_tab).is_none());
    let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
    assert_eq!(
        (receipt.status, receipt.tab),
        (FolderWorkStatus::Failed, Some(right_tab)),
        "{receipt:?}"
    );
}

// ------------------------------------------------- coordinator follow-up A

/// Accept a pair whose right side is the mounted share's `deep` folder,
/// carrying `preset`, whose listing hangs; wait until the session installed
/// (the side is still settling), then lose the connection and let the pane's
/// window poll convert the tab. Answers the side's tab, intent and the gate
/// holding the listing.
fn lost_after_install(
    fx: &mut Fixture,
    preset: Option<FavoriteViewPreset>,
) -> (TabId, String, quickthorn_testkit::HangGate) {
    let share = fx.smb.clone();
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    let (rule, gate) = FaultRule::hang(OpKind::List);
    fx.provider.inner.schedule(rule.on_path(&deep));
    let id = add_pair(
        fx,
        place(local("/left-place"), None),
        place(smb(&share, "deep"), preset),
    );
    let result = go(&mut fx.ws, json!({"id": id})).expect("accepted");
    let (intent, right_tab, _) = pending(&result.right.outcome);
    let deadline = Instant::now() + WAIT;
    while tab(&fx.ws, right_tab).file().is_err() {
        let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
        assert_eq!(receipt.status, FolderWorkStatus::Pending, "{receipt:?}");
        assert!(Instant::now() < deadline, "the session never installed");
        std::thread::sleep(Duration::from_millis(1));
    }
    let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
    assert_eq!(
        receipt.status,
        FolderWorkStatus::Pending,
        "the listing has not settled: {receipt:?}"
    );
    fx.provider.lose_connection(true);
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    let _ = quickthorn_core::handle_query(
        Some(&mut fx.ws),
        &build_registry().expect("registry"),
        &keymap,
        quickthorn_api::Query::ListWindow {
            tab: right_tab,
            offset: 0,
            len: 16,
        },
    );
    let route = tab(&fx.ws, right_tab).route();
    assert!(
        matches!(
            route,
            PaneRoute::Unavailable {
                cause: UnavailableCause::UnreachableHost,
                ..
            }
        ),
        "{route:?}"
    );
    (right_tab, intent, gate)
}

/// Coordinator follow-up A (task 3.3): the connection drops while the side's
/// first listing is still settling. The side reports Failed with its tab, and
/// the retry applies its preset.
#[test]
fn connection_lost_after_install_fails_with_its_tab_and_retry_applies_the_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let filter_only = FavoriteViewPreset {
        sort: None,
        filter: Some("log".into()),
        hidden: None,
        landing: None,
    };
    let (right_tab, intent, gate) = lost_after_install(&mut fx, Some(filter_only));
    let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
    assert_eq!(
        (receipt.status, receipt.tab, receipt.error.is_some()),
        (FolderWorkStatus::Failed, Some(right_tab), true),
        "{receipt:?}"
    );

    fx.provider.lose_connection(false);
    gate.release();
    fx.ws.set_active_side(PaneSide::Right);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
    let captured = fx.ws.capture_open_intent(PaneSide::Right);
    let mount = location_id(&fx.ws, MOUNT);
    assert!(fx
        .ws
        .navigate_captured_open(captured, &mount)
        .expect("retry"));
    complete(&fx.ws, right_tab);
    let session = tab(&fx.ws, right_tab).file().expect("file").session();
    assert_eq!(
        (session.sort(), session.filter(), session.show_hidden()),
        (
            configured_sort(),
            Some("log".to_owned()),
            configured_panel().show_hidden
        ),
        "unset sort and hidden come from the configured defaults; the filter is the preset"
    );
    assert_eq!(
        listing(&fx.ws, right_tab).1,
        deep_rows(Some("log"), configured_panel().show_hidden)
    );
}

/// Coordinator follow-up A (task 3.3): Undo open right after that automatic
/// conversion closes the untouched tab.
#[test]
fn undo_closes_a_remote_tab_whose_connection_was_lost_after_install() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (right_tab, _intent, gate) = lost_after_install(&mut fx, None);
    let undone = match execute(&mut fx.ws, "hotlist.undo_open", Value::Null).expect("undo") {
        Some(QueryResult::UndoOpen(result)) => result,
        other => panic!("expected an Undo-open result, got {other:?}"),
    };
    gate.release();
    let outcome = undone
        .tabs
        .iter()
        .find(|entry| entry.tab == right_tab)
        .map(|entry| entry.outcome);
    assert_eq!(outcome, Some(UndoOpenTabOutcome::Closed), "{undone:?}");
    assert!(find_tab(&fx.ws, right_tab).is_none());
}

// ------------------------------------------------- coordinator follow-up B

/// Coordinator follow-up B (task 3.2): a repeated group reuses its pending
/// tabs, and an entry added since starts behind the existing pending intent
/// of the same saved connection: one OS mount call in total.
#[test]
fn repeating_a_grown_group_queues_its_new_entry_behind_the_pending_connection() {
    let (mut fx, opener) = fixture(&[], Some(MOUNT), true);
    let share = fx.smb.clone();
    let group = add_group(
        &mut fx,
        vec![
            place(smb(&share, "deep"), None),
            place(smb(&share, "other"), None),
        ],
    );
    let first = open_group(&mut fx.ws, &group);
    let reused: Vec<PlaceOpenOutcome> = first
        .entries
        .iter()
        .map(|entry| entry.outcome.clone())
        .collect();
    mutate(
        &mut fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                group_id: Some(group.clone()),
                place: FavoritePlace::Folder(place(smb(&share, "third"), None)),
                ..FavoriteRecord::folder("", "Entry 2", local("/home"))
            },
        },
    );
    let tabs_after_first = fx.ws.column(PaneSide::Left).tabs().len();

    let again = open_group(&mut fx.ws, &group);
    assert_eq!(again.entries.len(), 3);
    assert_eq!(
        again.entries[..2]
            .iter()
            .map(|entry| entry.outcome.clone())
            .collect::<Vec<_>>(),
        reused,
        "the pending entries are reused"
    );
    let (third_intent, third_tab, third_attempt) = pending(&again.entries[2].outcome);
    assert_eq!(third_attempt, None, "the new entry starts no attempt");
    assert_eq!(
        fx.ws.column(PaneSide::Left).tabs().len(),
        tabs_after_first + 1
    );
    // Polling while the connection is held does not start it either.
    for _ in 0..10 {
        let receipt = fx.ws.folder_open_result(&third_intent).expect("receipt");
        assert_eq!(
            (receipt.status, receipt.connection_attempt),
            (FolderWorkStatus::Pending, None),
            "{receipt:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(fx.ws.connection_attempts().pending_count(), 1);

    opener.release();
    let mut intents: Vec<(String, TabId)> = reused
        .iter()
        .map(|outcome| {
            let (intent, tab, _) = pending(outcome);
            (intent, tab)
        })
        .collect();
    intents.push((third_intent, third_tab));
    for ((intent, tab_id), folder) in intents.iter().zip(["deep", "other", "third"]) {
        let arrived = settle(&mut fx.ws, intent);
        assert_eq!(arrived.status, FolderWorkStatus::Opened, "{arrived:?}");
        assert_eq!(arrived.tab, Some(*tab_id));
        let mut expected = path(MOUNT);
        expected.push(quickthorn_vfs::VfsName::from(folder));
        assert_eq!(listing(&fx.ws, *tab_id).0, expected);
    }
    assert_eq!(
        fx.ws.column(PaneSide::Left).tabs().len(),
        tabs_after_first + 1,
        "no duplicates"
    );
    assert_eq!(opener.calls(), 1, "one OS mount call in total");
    assert_eq!(fx.ws.connection_attempts().terminal().len(), 1);
}

// ------------------------------------------------------- round 2, finding 6

/// Review finding 6 (task 3.2): entries of one saved connection share its
/// connection attempt, never one folder's listing outcome. The first folder is
/// denied; the later folders on the same reachable share list their own exact
/// contents.
#[test]
fn a_denied_group_entry_does_not_fail_its_siblings_on_the_shared_connection() {
    let (mut fx, opener) = fixture(&[], Some(MOUNT), true);
    let share = fx.smb.clone();
    fx.provider.deny(Some(&format!("{MOUNT}/deep")));
    let group = add_group(
        &mut fx,
        vec![
            place(smb(&share, "deep"), None),
            place(smb(&share, "other"), None),
            place(smb(&share, "third"), None),
        ],
    );
    let result = open_group(&mut fx.ws, &group);
    let entries: Vec<_> = result
        .entries
        .iter()
        .map(|entry| pending(&entry.outcome))
        .collect();
    opener.release();
    let denied = settle(&mut fx.ws, &entries[0].0);
    assert_eq!(
        (denied.status, denied.tab),
        (FolderWorkStatus::Failed, Some(entries[0].1)),
        "{denied:?}"
    );
    for ((intent, tab_id, _), folder) in entries[1..].iter().zip(["other", "third"]) {
        let arrived = settle(&mut fx.ws, intent);
        assert_eq!(
            (arrived.status, arrived.tab),
            (FolderWorkStatus::Opened, Some(*tab_id)),
            "{folder}: {arrived:?}"
        );
        let mut expected = path(MOUNT);
        expected.push(quickthorn_vfs::VfsName::from(folder));
        assert_eq!(
            listing(&fx.ws, *tab_id),
            (expected, vec!["..".to_owned(), format!("{folder}-marker")])
        );
    }
    assert_eq!(opener.calls(), 1, "one OS mount call");
    assert_eq!(fx.ws.connection_attempts().terminal().len(), 1);
}

/// Review finding 6 (task 3.2): closing the leading entry's tab while the
/// connection is still being made does not cancel its siblings' destinations.
#[test]
fn closing_the_leading_entry_tab_keeps_its_sibling_destinations() {
    let (mut fx, opener) = fixture(&[], Some(MOUNT), true);
    let share = fx.smb.clone();
    let group = add_group(
        &mut fx,
        vec![
            place(smb(&share, "deep"), None),
            place(smb(&share, "other"), None),
        ],
    );
    let result = open_group(&mut fx.ws, &group);
    let (leader, leader_tab, _) = pending(&result.entries[0].outcome);
    let (sibling, sibling_tab, _) = pending(&result.entries[1].outcome);
    fx.ws.close_tab_by_id(leader_tab).expect("close the leader");
    opener.release();
    let arrived = settle(&mut fx.ws, &sibling);
    assert_eq!(
        (arrived.status, arrived.tab),
        (FolderWorkStatus::Opened, Some(sibling_tab)),
        "{arrived:?}"
    );
    let mut expected = path(MOUNT);
    expected.push(quickthorn_vfs::VfsName::from("other"));
    assert_eq!(
        listing(&fx.ws, sibling_tab),
        (expected, vec!["..".to_owned(), "other-marker".to_owned()])
    );
    assert_ne!(settle(&mut fx.ws, &leader).status, FolderWorkStatus::Opened);
    assert_eq!(opener.calls(), 1, "one OS mount call");
}

// ------------------------------------------------------- round 2, finding 7

/// The first activation's preset: name ascending, "log" only, hidden shown.
fn first_preset() -> FavoriteViewPreset {
    FavoriteViewPreset {
        sort: Some(quickthorn_api::FavoriteViewSort {
            key: quickthorn_api::FavoriteSortKey::Name,
            direction: quickthorn_api::FavoriteSortDirection::Asc,
        }),
        filter: Some("log".into()),
        hidden: Some(quickthorn_api::FavoriteHiddenEntries::Show),
        landing: None,
    }
}

/// The second activation's preset: size descending, everything with a dot,
/// hidden shown.
fn second_preset() -> FavoriteViewPreset {
    FavoriteViewPreset {
        sort: Some(quickthorn_api::FavoriteViewSort {
            key: quickthorn_api::FavoriteSortKey::Size,
            direction: quickthorn_api::FavoriteSortDirection::Desc,
        }),
        filter: Some(".".into()),
        hidden: Some(quickthorn_api::FavoriteHiddenEntries::Show),
        landing: None,
    }
}

/// The view `second_preset` gives over `DEEP`.
fn second_view() -> (
    (quickthorn_core::SortKey, quickthorn_core::SortDirection),
    Option<String>,
    bool,
    Vec<String>,
) {
    (
        (
            quickthorn_core::SortKey::Size,
            quickthorn_core::SortDirection::Desc,
        ),
        Some(".".to_owned()),
        true,
        deep_rows(Some("."), true),
    )
}

fn view_of(
    ws: &Workspace,
    id: TabId,
) -> (
    (quickthorn_core::SortKey, quickthorn_core::SortDirection),
    Option<String>,
    bool,
    Vec<String>,
) {
    let (_, rows) = listing(ws, id);
    let session = tab(ws, id).file().expect("file").session();
    (
        session.sort(),
        session.filter(),
        session.show_hidden(),
        rows,
    )
}

/// Two pairs sharing the remote right side `deep`, carrying the first and the
/// second preset; their left sides differ.
fn two_pairs(fx: &mut Fixture) -> (String, String) {
    let share = fx.smb.clone();
    let first = add_pair(
        fx,
        place(local("/left-place"), None),
        place(smb(&share, "deep"), Some(first_preset())),
    );
    let second = add_pair(
        fx,
        place(local("/home"), None),
        place(smb(&share, "deep"), Some(second_preset())),
    );
    (first, second)
}

/// Review finding 7 (task 3.3): an activation reusing a side still connecting
/// carries its own preset into that side's arrival.
#[test]
fn reactivating_a_connecting_side_with_another_preset_applies_the_new_preset() {
    let (mut fx, opener) = fixture(&[], Some(MOUNT), true);
    let (first, second) = two_pairs(&mut fx);
    let result = go(&mut fx.ws, json!({"id": first})).expect("first");
    let (intent, right_tab, attempt) = pending(&result.right.outcome);
    let right_tabs = fx.ws.column(PaneSide::Right).tabs().len();
    let again = go(&mut fx.ws, json!({"id": second})).expect("second");
    assert_eq!(
        again.right.outcome,
        PlaceOpenOutcome::PendingConnection {
            intent: intent.clone(),
            tab: Some(right_tab),
            connection_attempt: attempt,
        }
    );
    opener.release();
    let arrived = settle(&mut fx.ws, &intent);
    assert_eq!(arrived.status, FolderWorkStatus::Opened, "{arrived:?}");
    let file = tab(&fx.ws, right_tab).file().expect("file");
    assert_eq!(
        file.session().filter().as_deref(),
        Some("."),
        "the first observation"
    );
    assert_eq!(view_of(&fx.ws, right_tab), second_view());
    assert_eq!(fx.ws.column(PaneSide::Right).tabs().len(), right_tabs);
    assert_eq!(opener.calls(), 1);
}

/// Review finding 7 (task 3.3): an activation reaching a side whose session
/// has installed but whose listing is still streaming reapplies its preset to
/// that session, keeping the selection.
#[test]
fn reactivating_a_streaming_side_with_another_preset_reapplies_it_and_keeps_the_selection() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    let gate = fx.provider.hold_listing_after_first(&deep);
    let (first, second) = two_pairs(&mut fx);
    let result = go(&mut fx.ws, json!({"id": first})).expect("first");
    let (intent, right_tab, _) = pending(&result.right.outcome);
    let deadline = Instant::now() + WAIT;
    while !tab(&fx.ws, right_tab).file().is_ok_and(|file| {
        file.query_window(0, 10)
            .rows
            .iter()
            .any(|row| !row.is_parent)
    }) {
        let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
        assert_eq!(receipt.status, FolderWorkStatus::Pending, "{receipt:?}");
        assert!(Instant::now() < deadline, "no row landed");
        std::thread::sleep(Duration::from_millis(2));
    }
    fx.ws.set_active_side(PaneSide::Right);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
    fx.ws.cursor_first().expect("cursor");
    fx.ws.cursor_down().expect("first content row");
    fx.ws.toggle_selection().expect("mark");
    let marked = |ws: &Workspace| tab(ws, right_tab).file().expect("file").selection().len();
    assert_eq!(marked(&fx.ws), 1);
    let right_tabs = fx.ws.column(PaneSide::Right).tabs().len();

    let again = go(&mut fx.ws, json!({"id": second})).expect("second");
    assert!(
        matches!(&again.right.outcome,
            PlaceOpenOutcome::PendingConnection { intent: same, tab: Some(tab), .. }
                if *same == intent && *tab == right_tab),
        "{:?}",
        again.right.outcome
    );
    let session = tab(&fx.ws, right_tab).file().expect("file").session();
    assert_eq!(
        (session.sort(), session.filter(), session.show_hidden()),
        (
            (
                quickthorn_core::SortKey::Size,
                quickthorn_core::SortDirection::Desc
            ),
            Some(".".to_owned()),
            true
        ),
        "the streaming session shows the new preset"
    );
    assert_eq!(marked(&fx.ws), 1, "the selection is kept");

    gate.open();
    let arrived = settle(&mut fx.ws, &intent);
    assert_eq!(arrived.status, FolderWorkStatus::Opened, "{arrived:?}");
    assert_eq!(view_of(&fx.ws, right_tab), second_view());
    assert_eq!(marked(&fx.ws), 1);
    assert_eq!(fx.ws.column(PaneSide::Right).tabs().len(), right_tabs);
}

/// Review finding 7 (task 3.3): an activation reaching a side's recovery tab
/// replaces the preset the retry applies.
#[test]
fn reactivating_a_failed_side_with_another_preset_retries_into_the_new_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    fx.provider.deny(Some(&format!("{MOUNT}/deep")));
    let (first, second) = two_pairs(&mut fx);
    let result = go(&mut fx.ws, json!({"id": first})).expect("first");
    let (intent, right_tab, _) = pending(&result.right.outcome);
    assert_eq!(settle(&mut fx.ws, &intent).status, FolderWorkStatus::Failed);
    let right_tabs = fx.ws.column(PaneSide::Right).tabs().len();
    let again = go(&mut fx.ws, json!({"id": second})).expect("second");
    assert_eq!(
        again.right.outcome,
        PlaceOpenOutcome::Reused { tab: right_tab }
    );
    assert_eq!(fx.ws.column(PaneSide::Right).tabs().len(), right_tabs);

    fx.provider.deny(None);
    fx.ws.set_active_side(PaneSide::Right);
    let captured = fx.ws.capture_open_intent(PaneSide::Right);
    let mount = location_id(&fx.ws, MOUNT);
    assert!(fx
        .ws
        .navigate_captured_open(captured, &mount)
        .expect("retry"));
    assert_eq!(view_of(&fx.ws, right_tab), second_view());
}

// ------------------------------------------------------- round 2, finding 8

/// A pair whose right side's session has installed while its listing hangs:
/// the side's tab, intent and the gate holding the listing.
fn settling_side(fx: &mut Fixture) -> (TabId, String, quickthorn_testkit::HangGate) {
    let share = fx.smb.clone();
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    let (rule, gate) = FaultRule::hang(OpKind::List);
    fx.provider.inner.schedule(rule.on_path(&deep));
    let id = add_pair(
        fx,
        place(local("/left-place"), None),
        place(smb(&share, "deep"), None),
    );
    let result = go(&mut fx.ws, json!({"id": id})).expect("accepted");
    let (intent, right_tab, _) = pending(&result.right.outcome);
    let deadline = Instant::now() + WAIT;
    while tab(&fx.ws, right_tab).file().is_err() {
        assert!(Instant::now() < deadline, "the session never installed");
        let _ = fx.ws.folder_open_result(&intent);
        std::thread::sleep(Duration::from_millis(1));
    }
    let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
    assert_eq!(receipt.status, FolderWorkStatus::Pending, "{receipt:?}");
    fx.ws.set_active_side(PaneSide::Right);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
    (right_tab, intent, gate)
}

/// The side settles with `expected`, which no later poll overwrites once the
/// held listing finishes, and a headless wait does not report success.
fn assert_settled_for_good(
    fx: &mut Fixture,
    intent: &str,
    gate: &quickthorn_testkit::HangGate,
    expected: (FolderWorkStatus, Option<TabId>),
) {
    let receipt = fx.ws.folder_open_result(intent).expect("receipt");
    assert_eq!((receipt.status, receipt.tab), expected, "{receipt:?}");
    gate.release();
    for _ in 0..20 {
        let receipt = fx.ws.folder_open_result(intent).expect("receipt");
        assert_eq!((receipt.status, receipt.tab), expected, "late overwrite");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(fx.ws.wait_folder_open(intent, WAIT).is_err());
}

/// Review finding 8 (task 3.3): the initial listing cancelled after install.
#[test]
fn a_place_listing_cancelled_while_settling_is_cancelled() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (right_tab, intent, gate) = settling_side(&mut fx);
    fx.ws.cancel_active_enumeration().expect("cancel");
    assert_settled_for_good(
        &mut fx,
        &intent,
        &gate,
        (FolderWorkStatus::Cancelled, Some(right_tab)),
    );
}

/// Review finding 8 (task 3.3): the user navigates the tab away after install.
#[test]
fn a_place_tab_navigated_away_while_settling_is_stale() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (right_tab, intent, gate) = settling_side(&mut fx);
    fx.ws
        .navigate(PaneSide::Right, path("/home"))
        .expect("navigate away");
    assert_settled_for_good(
        &mut fx,
        &intent,
        &gate,
        (FolderWorkStatus::Stale, Some(right_tab)),
    );
    assert_eq!(
        tab(&fx.ws, right_tab).file().expect("file").path(),
        &path("/home"),
        "the user's route stays"
    );
}

/// Review finding 8 (task 3.3): the user closes the tab after install.
#[test]
fn a_place_tab_closed_while_settling_is_stale() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (right_tab, intent, gate) = settling_side(&mut fx);
    fx.ws.close_tab_by_id(right_tab).expect("close");
    assert_settled_for_good(&mut fx, &intent, &gate, (FolderWorkStatus::Stale, None));
    assert!(find_tab(&fx.ws, right_tab).is_none());
}

// ------------------------------------------------------- round 3, finding 9

/// Accept a pair whose right side is the mounted share's `deep` folder,
/// carrying `preset`, whose listing lands one row and then holds; wait (polling
/// the side, which stays pending) until that row is visible. Answers the
/// side's tab, intent and the gate holding the rest of the listing.
fn streaming_side(
    fx: &mut Fixture,
    preset: Option<FavoriteViewPreset>,
) -> (TabId, String, Arc<Gate>) {
    let share = fx.smb.clone();
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    let gate = fx.provider.hold_listing_after_first(&deep);
    let id = add_pair(
        fx,
        place(local("/left-place"), None),
        place(smb(&share, "deep"), preset),
    );
    let result = go(&mut fx.ws, json!({"id": id})).expect("accepted");
    let (intent, right_tab, _) = pending(&result.right.outcome);
    let deadline = Instant::now() + WAIT;
    while !tab(&fx.ws, right_tab)
        .file()
        // The tab may already show its synthetic parent before the provider runs.
        .is_ok_and(|file| !file.session().query_window(0, 1).rows.is_empty())
    {
        let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
        assert_eq!(receipt.status, FolderWorkStatus::Pending, "{receipt:?}");
        assert!(Instant::now() < deadline, "no row landed");
        std::thread::sleep(Duration::from_millis(2));
    }
    // The row shows before the listing asks for the next one. Cancelled in
    // between, it would never get to the gate.
    while !gate.waiting.load(Ordering::SeqCst) {
        assert!(
            Instant::now() < deadline,
            "the listing never got to the gate"
        );
        std::thread::yield_now();
    }
    (right_tab, intent, gate)
}

/// The side's first listing lands a row, loses its provider and then runs
/// out (Complete), all before any window query; the side is then polled
/// first. Answers the side's tab and intent once it reports Failed.
fn lost_after_rows(fx: &mut Fixture, preset: Option<FavoriteViewPreset>) -> (TabId, String) {
    let (right_tab, intent, gate) = streaming_side(fx, preset);
    fx.provider.lose_connection(true);
    gate.open();
    {
        let session = tab(&fx.ws, right_tab).file().expect("file").session();
        let deadline = Instant::now() + WAIT;
        while session.enumeration_phase() != quickthorn_core::EnumerationPhase::Complete {
            assert!(Instant::now() < deadline, "the listing never ran out");
            std::thread::yield_now();
        }
    }
    let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
    assert_eq!(
        (receipt.status, receipt.tab, receipt.error.is_some()),
        (FolderWorkStatus::Failed, Some(right_tab), true),
        "{receipt:?}"
    );
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    let _ = quickthorn_core::handle_query(
        Some(&mut fx.ws),
        &build_registry().expect("registry"),
        &keymap,
        quickthorn_api::Query::ListWindow {
            tab: right_tab,
            offset: 0,
            len: 16,
        },
    );
    assert!(matches!(
        tab(&fx.ws, right_tab).route(),
        PaneRoute::Unavailable {
            cause: UnavailableCause::UnreachableHost,
            ..
        }
    ));
    (right_tab, intent)
}

/// Review finding 9 (task 3.3): a provider lost after the first rows landed is
/// a failed arrival even when the side is polled before the window, and the
/// retry applies the side's preset.
#[test]
fn provider_lost_after_rows_polled_first_fails_and_retry_applies_the_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let filter_only = FavoriteViewPreset {
        sort: None,
        filter: Some("log".into()),
        hidden: None,
        landing: None,
    };
    let (right_tab, intent) = lost_after_rows(&mut fx, Some(filter_only));
    assert_eq!(
        fx.ws.folder_open_result(&intent).expect("receipt").status,
        FolderWorkStatus::Failed,
        "the window query does not overwrite it"
    );
    fx.provider.lose_connection(false);
    fx.ws.set_active_side(PaneSide::Right);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
    let captured = fx.ws.capture_open_intent(PaneSide::Right);
    let mount = location_id(&fx.ws, MOUNT);
    assert!(fx
        .ws
        .navigate_captured_open(captured, &mount)
        .expect("retry"));
    complete(&fx.ws, right_tab);
    let session = tab(&fx.ws, right_tab).file().expect("file").session();
    assert_eq!(
        (session.sort(), session.filter(), session.show_hidden()),
        (
            configured_sort(),
            Some("log".to_owned()),
            configured_panel().show_hidden
        ),
        "unset sort and hidden come from the configured defaults; the filter is the preset"
    );
    assert_eq!(
        listing(&fx.ws, right_tab).1,
        deep_rows(Some("log"), configured_panel().show_hidden)
    );
}

/// Review finding 9 (task 3.3): Undo open after that closes the untouched tab.
#[test]
fn provider_lost_after_rows_polled_first_undo_closes_the_tab() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (right_tab, _intent) = lost_after_rows(&mut fx, None);
    let undone = match execute(&mut fx.ws, "hotlist.undo_open", Value::Null).expect("undo") {
        Some(QueryResult::UndoOpen(result)) => result,
        other => panic!("expected an Undo-open result, got {other:?}"),
    };
    let outcome = undone
        .tabs
        .iter()
        .find(|entry| entry.tab == right_tab)
        .map(|entry| entry.outcome);
    assert_eq!(outcome, Some(UndoOpenTabOutcome::Closed), "{undone:?}");
}

/// Review finding 9 (task 3.3): polling an installed arrival that is still
/// streaming when its provider has already reported the loss settles it.
#[test]
fn provider_lost_while_streaming_settles_failed_on_the_next_poll() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (right_tab, intent, gate) = streaming_side(&mut fx, None);
    fx.provider.lose_connection(true);
    let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
    assert_eq!(
        (receipt.status, receipt.tab),
        (FolderWorkStatus::Failed, Some(right_tab)),
        "{receipt:?}"
    );
    assert!(matches!(
        tab(&fx.ws, right_tab).route(),
        PaneRoute::Unavailable { .. }
    ));
    gate.open();
}

// ------------------------------------------------------ round 3, finding 10

/// Review finding 10 (task 3.3): `folders.cancel` on an installed arrival
/// whose listing is still streaming cancels that listing and its landing.
#[test]
fn folders_cancel_of_a_settling_arrival_cancels_its_listing_and_landing() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let landing = FavoriteViewPreset {
        sort: None,
        filter: None,
        hidden: None,
        landing: Some(quickthorn_api::FavoriteLanding::NewestFile),
    };
    let (right_tab, intent, gate) = streaming_side(&mut fx, Some(landing));
    execute(&mut fx.ws, "folders.cancel", json!({"intent": intent})).expect("cancel");
    let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
    assert_eq!(
        (receipt.status, receipt.tab),
        (FolderWorkStatus::Cancelled, Some(right_tab)),
        "{receipt:?}"
    );
    let file = tab(&fx.ws, right_tab).file().expect("file");
    assert_eq!(
        file.session().enumeration_phase(),
        quickthorn_core::EnumerationPhase::Cancelled
    );
    let landed = file.query_window(0, 50).rows.len();

    gate.open();
    // A later entry has been handed to the cancelled listing (the session's
    // own post-cancel guard is unit-tested in `session.rs`).
    gate.wait_handed();
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    let _ = quickthorn_core::handle_query(
        Some(&mut fx.ws),
        &build_registry().expect("registry"),
        &keymap,
        quickthorn_api::Query::ListWindow {
            tab: right_tab,
            offset: 0,
            len: 16,
        },
    );
    let file = tab(&fx.ws, right_tab).file().expect("file");
    assert_eq!(
        file.session().enumeration_phase(),
        quickthorn_core::EnumerationPhase::Cancelled
    );
    assert_eq!(file.query_window(0, 50).rows.len(), landed, "no late rows");
    assert_eq!(file.cursor(), None, "no newest-file landing");
    assert_eq!(
        fx.ws.folder_open_result(&intent).expect("receipt").status,
        FolderWorkStatus::Cancelled
    );
}

/// Review finding 10 (task 3.3): `folders.cancel` after the user navigated the
/// arrival's tab elsewhere leaves that replacement listing alone.
#[test]
fn folders_cancel_after_the_user_navigated_leaves_the_new_listing_alone() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (right_tab, intent, gate) = streaming_side(&mut fx, None);
    let home_gate = fx.provider.hold_listing_after_first(&path("/home"));
    fx.ws.set_active_side(PaneSide::Right);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
    fx.ws
        .navigate(PaneSide::Right, path("/home"))
        .expect("navigate away");
    execute(&mut fx.ws, "folders.cancel", json!({"intent": intent})).expect("cancel");
    let phase = tab(&fx.ws, right_tab)
        .file()
        .expect("file")
        .session()
        .enumeration_phase();
    assert_ne!(phase, quickthorn_core::EnumerationPhase::Cancelled);
    gate.open();
    home_gate.open();
    assert_eq!(
        listing(&fx.ws, right_tab),
        (
            path("/home"),
            vec!["..".to_owned(), "home-marker".to_owned()]
        )
    );
    assert_eq!(
        tab(&fx.ws, right_tab)
            .file()
            .expect("file")
            .session()
            .enumeration_phase(),
        quickthorn_core::EnumerationPhase::Complete
    );
}

// ------------------------------------------------------ round 4, finding 11

fn list_window(
    ws: &mut Workspace,
    id: TabId,
) -> Result<quickthorn_api::WindowResult, quickthorn_api::ApiError> {
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    match quickthorn_core::handle_query(
        Some(ws),
        &build_registry().expect("registry"),
        &keymap,
        quickthorn_api::Query::ListWindow {
            tab: id,
            offset: 0,
            len: 50,
        },
    )? {
        QueryResult::Window(window) => Ok(window),
        other => panic!("expected a window, got {other:?}"),
    }
}

/// Retry the right pane's recovery tab `id` through the shared reconnect.
fn retry(fx: &mut Fixture, id: TabId) {
    fx.ws.set_active_side(PaneSide::Right);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), id);
    let captured = fx.ws.capture_open_intent(PaneSide::Right);
    let mount = location_id(&fx.ws, MOUNT);
    assert!(fx
        .ws
        .navigate_captured_open(captured, &mount)
        .expect("retry"));
}

/// Review finding 11 (task 3.3): a retry whose listing fails again settles the
/// tab back into recovery with the arrival's preset still kept, so the next
/// retry that succeeds shows the original sort, filter, hidden visibility and
/// landing in the same tab.
#[test]
fn a_recovery_retry_that_fails_again_keeps_the_preset_for_the_next_retry() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let preset = FavoriteViewPreset {
        sort: Some(quickthorn_api::FavoriteViewSort {
            key: quickthorn_api::FavoriteSortKey::Size,
            direction: quickthorn_api::FavoriteSortDirection::Desc,
        }),
        filter: Some("log".into()),
        hidden: Some(quickthorn_api::FavoriteHiddenEntries::Hide),
        landing: Some(quickthorn_api::FavoriteLanding::NewestFile),
    };
    let (right_tab, intent) = denied_after_install(&mut fx, Some(preset));
    assert_eq!(settle(&mut fx.ws, &intent).status, FolderWorkStatus::Failed);

    // The first retry still meets the denial: its listing fails, and the
    // pane's window poll settles the tab back into recovery.
    retry(&mut fx, right_tab);
    {
        let session = tab(&fx.ws, right_tab).file().expect("file").session();
        let deadline = Instant::now() + WAIT;
        while session.enumeration_phase() != quickthorn_core::EnumerationPhase::Failed {
            assert!(
                Instant::now() < deadline,
                "the retry's listing never failed"
            );
            std::thread::yield_now();
        }
    }
    let _ = list_window(&mut fx.ws, right_tab);
    assert!(
        matches!(
            tab(&fx.ws, right_tab).route(),
            PaneRoute::Unavailable {
                cause: UnavailableCause::AccessDenied,
                ..
            }
        ),
        "{:?}",
        tab(&fx.ws, right_tab).route()
    );

    // The folder becomes readable; the next retry arrives with the preset.
    fx.provider.deny(None);
    retry(&mut fx, right_tab);
    complete(&fx.ws, right_tab);
    let session = tab(&fx.ws, right_tab).file().expect("file").session();
    assert_eq!(
        (session.sort(), session.filter(), session.show_hidden()),
        (
            (
                quickthorn_core::SortKey::Size,
                quickthorn_core::SortDirection::Desc
            ),
            Some("log".to_owned()),
            false
        )
    );
    let mut visible: Vec<&Spec> = DEEP
        .iter()
        .filter(|(name, _, hidden)| !hidden && name.contains("log"))
        .collect();
    visible.sort_by_key(|(_, size, _)| std::cmp::Reverse(*size));
    let window = list_window(&mut fx.ws, right_tab).expect("window");
    let rows: Vec<&str> = window.rows.iter().map(|row| row.name.as_str()).collect();
    let mut expected: Vec<&str> = visible.iter().map(|(name, _, _)| *name).collect();
    expected.insert(0, "..");
    assert_eq!(rows, expected, "size descending, log only, hidden off");
    let newest = visible
        .iter()
        .max_by_key(|(_, size, _)| *size)
        .map(|(name, _, _)| *name)
        .expect("a newest file");
    let cursor = window
        .cursor_index
        .and_then(|index| window.rows.get(usize::try_from(index).ok()?))
        .map(|row| row.name.as_str());
    assert_eq!(cursor, Some(newest), "the newest-file landing");
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    assert_eq!(tab(&fx.ws, right_tab).file().expect("file").path(), &deep);
}

/// Review finding 11 (task 3.3): once a retry's listing completed, the arrival
/// is over: a later lost connection returns to recovery without the preset.
#[test]
fn a_completed_recovery_retry_drops_the_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let filter_only = FavoriteViewPreset {
        sort: None,
        filter: Some("log".into()),
        hidden: None,
        landing: None,
    };
    let (right_tab, intent) = denied_after_install(&mut fx, Some(filter_only));
    assert_eq!(settle(&mut fx.ws, &intent).status, FolderWorkStatus::Failed);
    fx.provider.deny(None);
    retry(&mut fx, right_tab);
    complete(&fx.ws, right_tab);
    // The pane observes the completed listing with no provider loss.
    list_window(&mut fx.ws, right_tab).expect("window");
    fx.provider.lose_connection(true);
    let _ = list_window(&mut fx.ws, right_tab);
    assert!(matches!(
        tab(&fx.ws, right_tab).route(),
        PaneRoute::Unavailable { .. }
    ));
    fx.provider.lose_connection(false);
    retry(&mut fx, right_tab);
    complete(&fx.ws, right_tab);
    assert_eq!(
        tab(&fx.ws, right_tab)
            .file()
            .expect("file")
            .session()
            .filter(),
        None
    );
}

// ---------------------------------------------- round 5, findings 11 and 12

/// The right side of the first of `two_pairs` (first preset) fails into
/// recovery on a denied deep folder; the denial is then lifted. Answers the
/// pair IDs and the recovery tab.
fn first_side_in_recovery(fx: &mut Fixture) -> (String, String, TabId) {
    fx.provider.deny(Some(&format!("{MOUNT}/deep")));
    let (first, second) = two_pairs(fx);
    let result = go(&mut fx.ws, json!({"id": first})).expect("first");
    let (intent, right_tab, _) = pending(&result.right.outcome);
    assert_eq!(settle(&mut fx.ws, &intent).status, FolderWorkStatus::Failed);
    fx.provider.deny(None);
    (first, second, right_tab)
}

/// Retry the recovery tab `id` with a deep listing that lands one row and
/// then holds; answers once that row is visible (no window query is made).
fn retry_streaming(fx: &mut Fixture, id: TabId) -> Arc<Gate> {
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    let gate = fx.provider.hold_listing_after_first(&deep);
    retry(fx, id);
    let deadline = Instant::now() + WAIT;
    while !tab(&fx.ws, id).file().is_ok_and(|file| {
        file.query_window(0, 10)
            .rows
            .iter()
            .any(|row| !row.is_parent)
    }) {
        assert!(Instant::now() < deadline, "no row landed");
        std::thread::sleep(Duration::from_millis(1));
    }
    gate
}

/// The provider reports its connection lost; the pane's window poll returns
/// the tab to recovery; then the provider recovers.
fn lose_into_recovery(fx: &mut Fixture, id: TabId) {
    fx.provider.lose_connection(true);
    let _ = list_window(&mut fx.ws, id);
    assert!(
        matches!(tab(&fx.ws, id).route(), PaneRoute::Unavailable { .. }),
        "{:?}",
        tab(&fx.ws, id).route()
    );
    fx.provider.lose_connection(false);
}

/// Retry once more, the listing unheld, and answer the arrival's folder and
/// view (sort, filter, hidden).
fn final_retry_view(
    fx: &mut Fixture,
    id: TabId,
) -> (
    VPath,
    (quickthorn_core::SortKey, quickthorn_core::SortDirection),
    Option<String>,
    bool,
) {
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    fx.provider.hold_listing_after_first(&deep).open();
    retry(fx, id);
    complete(&fx.ws, id);
    let file = tab(&fx.ws, id).file().expect("file");
    let session = file.session();
    (
        file.path().clone(),
        session.sort(),
        session.filter(),
        session.show_hidden(),
    )
}

fn deep() -> VPath {
    let mut deep = path(MOUNT);
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    deep
}

/// `first_preset`'s view.
fn first_view() -> (
    VPath,
    (quickthorn_core::SortKey, quickthorn_core::SortDirection),
    Option<String>,
    bool,
) {
    (
        deep(),
        (
            quickthorn_core::SortKey::Name,
            quickthorn_core::SortDirection::Asc,
        ),
        Some("log".to_owned()),
        true,
    )
}

/// The view of an arrival with no preset: the configured `[panel]` defaults
/// (F82). A dropped preset returns here, not to the listing engine's defaults.
fn plain_view() -> (
    VPath,
    (quickthorn_core::SortKey, quickthorn_core::SortDirection),
    Option<String>,
    bool,
) {
    (
        deep(),
        configured_sort(),
        None,
        configured_panel().show_hidden,
    )
}

/// Review finding 11 (task 3.3): a retry's stream lands a row, loses its
/// provider and runs out (Complete) before any window query. That is not a
/// successful arrival: the tab returns to recovery with the preset, and the
/// next retry shows it.
#[test]
fn a_retry_completing_after_its_provider_was_lost_keeps_the_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (_, _, right_tab) = first_side_in_recovery(&mut fx);
    let gate = retry_streaming(&mut fx, right_tab);
    fx.provider.lose_connection(true);
    gate.open();
    {
        let session = tab(&fx.ws, right_tab).file().expect("file").session();
        let deadline = Instant::now() + WAIT;
        while session.enumeration_phase() != quickthorn_core::EnumerationPhase::Complete {
            assert!(Instant::now() < deadline, "the stream never ran out");
            std::thread::yield_now();
        }
    }
    lose_into_recovery(&mut fx, right_tab);
    assert_eq!(final_retry_view(&mut fx, right_tab), first_view());
}

/// Review finding 12 (task 3.3): a pair with another preset reaching the tab
/// while its retry streams reapplies that preset (selection kept), and the
/// recovery the stream then falls back to keeps the newer preset.
#[test]
fn a_streaming_retry_reactivated_with_another_preset_keeps_the_newer_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (_, second, right_tab) = first_side_in_recovery(&mut fx);
    let gate = retry_streaming(&mut fx, right_tab);
    fx.ws.set_active_side(PaneSide::Right);
    fx.ws.cursor_first().expect("cursor");
    fx.ws.cursor_down().expect("first content row");
    fx.ws.toggle_selection().expect("mark");
    let marked = |ws: &Workspace| tab(ws, right_tab).file().expect("file").selection().len();
    assert_eq!(marked(&fx.ws), 1);
    let right_tabs = fx.ws.column(PaneSide::Right).tabs().len();
    let again = go(&mut fx.ws, json!({"id": second})).expect("second");
    assert_eq!(
        again.right.outcome,
        PlaceOpenOutcome::Reused { tab: right_tab }
    );
    assert_eq!(fx.ws.column(PaneSide::Right).tabs().len(), right_tabs);
    assert_eq!(marked(&fx.ws), 1, "the selection is kept");
    let session = tab(&fx.ws, right_tab).file().expect("file").session();
    assert_eq!(session.filter().as_deref(), Some("."));
    lose_into_recovery(&mut fx, right_tab);
    gate.open();
    let (sort, filter, hidden, _) = second_view();
    assert_eq!(
        final_retry_view(&mut fx, right_tab),
        (deep(), sort, filter, hidden)
    );
}

/// The recovery-arrival table: a reactivation without a preset while the
/// retry streams leaves the retained preset (no preset leaves the view).
#[test]
fn a_streaming_retry_reactivated_without_a_preset_keeps_its_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (_, _, right_tab) = first_side_in_recovery(&mut fx);
    let share = fx.smb.clone();
    let plain = add_pair(
        &mut fx,
        place(local("/remote"), None),
        place(smb(&share, "deep"), None),
    );
    let gate = retry_streaming(&mut fx, right_tab);
    let again = go(&mut fx.ws, json!({"id": plain})).expect("plain");
    assert_eq!(
        again.right.outcome,
        PlaceOpenOutcome::Reused { tab: right_tab }
    );
    lose_into_recovery(&mut fx, right_tab);
    gate.open();
    assert_eq!(final_retry_view(&mut fx, right_tab), first_view());
}

/// The recovery-arrival table: a retry the user cancels is abandoned; the
/// recovery it falls back to has no preset.
#[test]
fn a_cancelled_retry_drops_the_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (_, _, right_tab) = first_side_in_recovery(&mut fx);
    let gate = retry_streaming(&mut fx, right_tab);
    fx.ws.set_active_side(PaneSide::Right);
    fx.ws.cancel_active_enumeration().expect("cancel");
    lose_into_recovery(&mut fx, right_tab);
    gate.open();
    assert_eq!(final_retry_view(&mut fx, right_tab), plain_view());
}

/// The recovery-arrival table: navigating away during a retry abandons it;
/// coming Back opens a listing at the configured defaults, and the later
/// recovery has no preset.
#[test]
fn navigating_away_from_a_retry_drops_the_preset() {
    let (mut fx, _opener) = fixture(&[MOUNT], None, false);
    let (_, _, right_tab) = first_side_in_recovery(&mut fx);
    let gate = retry_streaming(&mut fx, right_tab);
    gate.open();
    fx.ws.set_active_side(PaneSide::Right);
    fx.ws
        .navigate(PaneSide::Right, path("/home"))
        .expect("navigate away");
    fx.ws.history_back().expect("back");
    assert_eq!(tab(&fx.ws, right_tab).file().expect("file").path(), &deep());
    lose_into_recovery(&mut fx, right_tab);
    assert_eq!(final_retry_view(&mut fx, right_tab), plain_view());
}

// ------------------------------------------------------ round 6, finding 13

/// Review finding 13 (task 3.3): an initial place arrival whose listing the
/// user cancelled stays Cancelled when its provider then reports the
/// connection lost, in either polling order. The tab may enter the shared
/// recovery state for the lost endpoint, but without the cancelled preset:
/// the retry reaches the deep folder at the configured `[panel]` defaults
/// and with no landing.
#[test]
fn a_cancelled_initial_arrival_stays_cancelled_when_its_provider_is_lost() {
    for intent_first in [true, false] {
        let (mut fx, _opener) = fixture(&[MOUNT], None, false);
        let preset = FavoriteViewPreset {
            sort: None,
            filter: Some("log".into()),
            hidden: None,
            landing: Some(quickthorn_api::FavoriteLanding::NewestFile),
        };
        let (right_tab, intent, gate) = streaming_side(&mut fx, Some(preset));
        fx.ws.set_active_side(PaneSide::Right);
        assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
        fx.ws.cancel_active_enumeration().expect("cancel");
        fx.provider.lose_connection(true);
        let order = if intent_first {
            "intent first"
        } else {
            "window first"
        };
        if intent_first {
            let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
            assert_eq!(
                (receipt.status, receipt.tab),
                (FolderWorkStatus::Cancelled, Some(right_tab)),
                "{order}: {receipt:?}"
            );
        }
        let _ = list_window(&mut fx.ws, right_tab);
        assert!(
            matches!(
                tab(&fx.ws, right_tab).route(),
                PaneRoute::Unavailable { .. }
            ),
            "{order}: {:?}",
            tab(&fx.ws, right_tab).route()
        );
        let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
        assert_eq!(
            (receipt.status, receipt.tab),
            (FolderWorkStatus::Cancelled, Some(right_tab)),
            "{order}: {receipt:?}"
        );

        fx.provider.lose_connection(false);
        gate.open();
        assert_eq!(
            final_retry_view(&mut fx, right_tab),
            plain_view(),
            "{order}"
        );
        let window = list_window(&mut fx.ws, right_tab).expect("window");
        assert_eq!(
            window.cursor_index,
            Some(0),
            "{order}: ordinary parent landing"
        );
        assert_eq!(window.rows[0].name, "..", "{order}: no newest-file landing");
        assert_eq!(
            fx.ws.folder_open_result(&intent).expect("receipt").status,
            FolderWorkStatus::Cancelled,
            "{order}"
        );
    }
}
