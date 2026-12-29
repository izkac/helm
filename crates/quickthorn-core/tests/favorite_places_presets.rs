//! favorite-places task 3.3: arrival presets (design Decision 5).
//!
//! A preset belongs to the activation: `hotlist.go` on a folder favorite (every
//! destination mode), a pair side and a group entry apply the target's sort,
//! filter and hidden visibility to the arrival listing before its tab is
//! installed, over the configured `[panel]` defaults of a created tab. An
//! activation that lands on a tab already at its target reapplies the preset in
//! place. Navigating away, Back, a typed path and session restore never apply
//! it. Every test drives the shared dispatch and asserts tab state, window rows
//! and pane chrome.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, FavoriteHiddenEntries, FavoriteMutation, FavoritePlace, FavoritePlaceTarget,
    FavoriteRecord, FavoriteSortDirection, FavoriteSortKey, FavoriteTarget, FavoriteViewPreset,
    FavoriteViewSort, FolderWorkStatus, PaneSide, PlaceOpenOutcome, QueryResult, TabId,
};
use quickthorn_core::{
    build_registry, favorite_local_target, handle_command, ConnectionKind, ConnectionStore,
    FavoriteStore, PanelSettings, SavedConnection, SessionStore, Settings, SettingsStore,
    SortDirection, SortKey, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsError, VfsProvider};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(15);

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

fn local(value: &str) -> FavoriteTarget {
    favorite_local_target(&path(value))
}

/// A fixture file: name, size, hidden.
type Spec = (&'static str, u64, bool);

/// The preset folder: names, sizes and hidden flags make the engine default
/// (name ascending), the configured default (name descending) and the preset
/// (size descending, "log" only, hidden shown) give three different windows.
const LOGS: &[Spec] = &[
    ("a.log", 10, false),
    ("b.log", 300, false),
    ("c.log", 50, false),
    ("d.txt", 999, false),
    (".hid.log", 20, true),
    (".hid.txt", 5000, true),
];
/// A subfolder of the preset folder whose name passes the preset filter.
const SUB: &[Spec] = &[
    ("x.log", 5, false),
    ("y.txt", 900, false),
    ("z.log", 70, false),
    (".h.log", 40, true),
];
const PLAIN: &[Spec] = &[("f.txt", 1, false)];

/// A provider that counts every call it forwards to its `FakeVfs`.
struct Counted {
    inner: Arc<FakeVfs>,
    calls: AtomicU64,
}

impl Counted {
    fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }
    fn hit(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

impl VfsProvider for Counted {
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
        self.hit();
        self.inner.metadata(path)
    }
    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        self.hit();
        self.inner.list(path, opts)
    }
    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
        self.hit();
        self.inner.read(path)
    }
    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        self.hit();
        self.inner.write(path, opts)
    }
    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.hit();
        self.inner.mkdir(path)
    }
    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> Result<(), VfsError> {
        self.hit();
        self.inner.delete(path, mode)
    }
    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> Result<(), VfsError> {
        self.hit();
        self.inner.rename(from, to, opts)
    }
    fn discard_incomplete(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::StagingTag,
    ) -> Result<(), VfsError> {
        self.hit();
        self.inner.discard_incomplete(path, tag)
    }
}

struct Fixture {
    ws: Workspace,
    store: FavoriteStore,
    provider: Arc<Counted>,
    dir: tempfile::TempDir,
}

fn provider_with(dirs: &[(&str, &[Spec])]) -> Arc<Counted> {
    let mut builder = FakeVfs::builder();
    for (dir, files) in dirs {
        builder = builder.dir(dir);
        for (name, size, hidden) in *files {
            let full = format!("{dir}/{name}");
            builder = if *hidden {
                builder.hidden_file(&full, *size)
            } else {
                builder.file(&full, *size)
            };
        }
    }
    Arc::new(Counted {
        inner: Arc::new(builder.build().with_kind(ProviderKind::Local)),
        calls: AtomicU64::new(0),
    })
}

fn mounts(provider: &Arc<Counted>) -> MountTable {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        provider.clone() as Arc<dyn VfsProvider + Send + Sync>,
    );
    mounts
}

/// The fixture's configured `[panel]` defaults: name descending, hidden off.
fn configured_panel() -> PanelSettings {
    PanelSettings {
        sort_key: quickthorn_api::SortKey::Name,
        sort_direction: quickthorn_api::SortDirection::Desc,
        show_hidden: false,
    }
}

/// The standard tree, with `[panel]` defaults name descending, hidden off.
fn fixture(left: &str, right: &str) -> Fixture {
    let provider = provider_with(&[
        ("/left", PLAIN),
        ("/right", PLAIN),
        ("/logs", LOGS),
        ("/logs/sublogs", SUB),
        ("/data", LOGS),
        ("/elsewhere", PLAIN),
    ]);
    let dir = tempfile::tempdir().expect("tempdir");
    let settings = SettingsStore::at(dir.path().join("settings.toml"));
    settings
        .save(&Settings {
            panel: configured_panel(),
            ..Default::default()
        })
        .expect("settings");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut ws =
        Workspace::new_with_settings(mounts(&provider), path(left), path(right), Some(settings))
            .expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("store");
    wait_pane(&ws, PaneSide::Left);
    wait_pane(&ws, PaneSide::Right);
    Fixture {
        ws,
        store,
        provider,
        dir,
    }
}

fn configured() -> (SortKey, SortDirection) {
    let panel = configured_panel();
    let key = match panel.sort_key {
        quickthorn_api::SortKey::Name => SortKey::Name,
        quickthorn_api::SortKey::Ext => SortKey::Ext,
        quickthorn_api::SortKey::Size => SortKey::Size,
        quickthorn_api::SortKey::Mtime => SortKey::Mtime,
    };
    let direction = match panel.sort_direction {
        quickthorn_api::SortDirection::Asc => SortDirection::Asc,
        quickthorn_api::SortDirection::Desc => SortDirection::Desc,
    };
    (key, direction)
}

fn preset(
    sort: Option<(FavoriteSortKey, FavoriteSortDirection)>,
    filter: Option<&str>,
    hidden: Option<FavoriteHiddenEntries>,
) -> FavoriteViewPreset {
    FavoriteViewPreset {
        sort: sort.map(|(key, direction)| FavoriteViewSort { key, direction }),
        filter: filter.map(str::to_owned),
        hidden,
        landing: None,
    }
}

/// Size descending, "log" only, hidden shown: the preset most tests use.
fn logs_preset() -> FavoriteViewPreset {
    preset(
        Some((FavoriteSortKey::Size, FavoriteSortDirection::Desc)),
        Some("log"),
        Some(FavoriteHiddenEntries::Show),
    )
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

fn mutate(fx: &Fixture, mutation: FavoriteMutation) -> quickthorn_api::FavoriteMutationResult {
    let current = fx.store.load().expect("load");
    fx.store
        .mutate(Some(&current.revision()), mutation)
        .expect("mutation")
        .1
}

fn refresh(fx: &mut Fixture) {
    execute(&mut fx.ws, "hotlist.refresh", Value::Null).expect("refresh");
}

fn add_folder(
    fx: &mut Fixture,
    group: Option<&str>,
    name: &str,
    target: FavoriteTarget,
    view: Option<FavoriteViewPreset>,
) -> String {
    let id = mutate(
        fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                group_id: group.map(str::to_owned),
                place: FavoritePlace::Folder(FavoritePlaceTarget { target, view }),
                ..FavoriteRecord::folder("", name, local("/left"))
            },
        },
    )
    .record_id
    .expect("id");
    refresh(fx);
    id
}

fn add_pair(fx: &mut Fixture, left: FavoritePlaceTarget, right: FavoritePlaceTarget) -> String {
    let id = mutate(
        fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                place: FavoritePlace::Pair { left, right },
                ..FavoriteRecord::folder("", "Pair", local("/left"))
            },
        },
    )
    .record_id
    .expect("id");
    refresh(fx);
    id
}

fn add_group(fx: &mut Fixture) -> String {
    mutate(
        fx,
        FavoriteMutation::SaveGroup {
            group: quickthorn_api::FavoriteGroup {
                id: String::new(),
                name: "Group".into(),
            },
        },
    );
    let id = fx.store.load().expect("load").groups()[0].id.clone();
    refresh(fx);
    id
}

fn wait_pane(ws: &Workspace, side: PaneSide) {
    let session = ws.column(side).active().file().expect("file tab").session();
    let deadline = Instant::now() + WAIT;
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

fn find_tab(ws: &Workspace, tab: TabId) -> &quickthorn_core::Tab {
    [PaneSide::Left, PaneSide::Right]
        .into_iter()
        .find_map(|side| ws.column(side).tabs().iter().find(|t| t.id() == tab))
        .expect("tab is open")
}

/// Everything a user sees of a tab's view once its listing completed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct View {
    path: VPath,
    sort: (SortKey, SortDirection),
    filter: Option<String>,
    hidden: bool,
    rows: Vec<String>,
}

fn view_of_tab(ws: &Workspace, tab: TabId) -> View {
    let file = find_tab(ws, tab).file().expect("file tab");
    let session = file.session();
    let deadline = Instant::now() + WAIT;
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
    View {
        path: file.path().clone(),
        sort: session.sort(),
        filter: session.filter(),
        hidden: session.show_hidden(),
        rows: file
            .query_window(0, 200)
            .rows
            .into_iter()
            .map(|row| row.name)
            .collect(),
    }
}

fn view_of(ws: &Workspace, side: PaneSide) -> View {
    view_of_tab(ws, ws.column(side).active().id())
}

/// The rows a preset of size descending over `files` shows, derived from the
/// fixture: folders first (the engine always lists them first), then files by
/// size descending; names containing `filter`, hidden ones only when shown.
fn size_desc(files: &[Spec], dirs: &[&str], filter: Option<&str>, hidden: bool) -> Vec<String> {
    let passes = |name: &str| filter.is_none_or(|filter| name.contains(filter));
    let mut rows: Vec<&Spec> = files
        .iter()
        .filter(|(name, _, is_hidden)| (hidden || !is_hidden) && passes(name))
        .collect();
    rows.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    let mut names: Vec<String> = dirs
        .iter()
        .copied()
        .filter(|name| passes(name))
        .chain(rows.into_iter().map(|(name, _, _)| *name))
        .map(str::to_owned)
        .collect();
    // The parent entry stays pinned at view index 0, including under a filter.
    names.insert(0, "..".to_owned());
    names
}

/// The subfolders of a fixture folder.
fn subfolders(at: &str) -> &'static [&'static str] {
    if at == "/logs" {
        &["sublogs"]
    } else {
        &[]
    }
}

/// The view a size-descending `preset` gives over the fixture folder `at`.
fn expected(files: &[Spec], at: &str, preset: &FavoriteViewPreset) -> View {
    let hidden = preset.hidden == Some(FavoriteHiddenEntries::Show);
    View {
        path: path(at),
        sort: (SortKey::Size, SortDirection::Desc),
        filter: preset.filter.clone(),
        hidden,
        rows: size_desc(files, subfolders(at), preset.filter.as_deref(), hidden),
    }
}

fn folder_receipt(result: Option<QueryResult>) -> quickthorn_api::FolderOpenResult {
    match result {
        Some(QueryResult::FolderOpen(result)) => result,
        other => panic!("expected a folder receipt, got {other:?}"),
    }
}

/// `hotlist.go` on a folder favorite: the arrival in every destination mode
/// already shows the preset when its tab first appears, the pane chrome reports
/// it, and the created tabs' configured `[panel]` defaults lose to it.
#[test]
fn folder_preset_reaches_the_first_window_in_every_destination_mode() {
    for (mode, pane, creates) in [
        ("current", PaneSide::Left, false),
        ("new_tab", PaneSide::Left, true),
        ("other", PaneSide::Right, false),
        ("other_new_tab", PaneSide::Right, true),
    ] {
        let mut fx = fixture("/left", "/right");
        let id = add_folder(&mut fx, None, "Logs", local("/logs"), Some(logs_preset()));
        let tabs_before = fx.ws.column(pane).tabs().len();
        let receipt = folder_receipt(
            execute(&mut fx.ws, "hotlist.go", json!({"id": id, "mode": mode})).expect("open"),
        );
        let opened = fx
            .ws
            .wait_folder_open(&receipt.intent, WAIT)
            .expect("opens");
        assert_eq!(opened.status, FolderWorkStatus::Opened, "{mode}");
        let tab = opened.tab.expect("tab");
        assert_eq!(
            fx.ws.column(pane).tabs().len(),
            tabs_before + usize::from(creates),
            "{mode}"
        );

        // The first observation of the installed tab already has the preset,
        // before its listing is waited for.
        let session = find_tab(&fx.ws, tab).file().expect("file").session();
        assert_eq!(
            (session.sort(), session.filter(), session.show_hidden()),
            (
                (SortKey::Size, SortDirection::Desc),
                Some("log".to_owned()),
                true
            ),
            "{mode}: first observation"
        );
        let chrome = fx.ws.pane_chrome(tab).expect("chrome");
        assert_eq!(
            (chrome.sort_key, chrome.sort_direction, chrome.filter),
            (
                quickthorn_api::SortKey::Size,
                quickthorn_api::SortDirection::Desc,
                Some("log".to_owned())
            ),
            "{mode}: chrome"
        );
        assert_eq!(
            view_of_tab(&fx.ws, tab),
            expected(LOGS, "/logs", &logs_preset()),
            "{mode}"
        );
    }
}

/// Absent preset fields leave the configured `[panel]` defaults in effect,
/// whether the arrival creates a tab or navigates the current one.
#[test]
fn absent_preset_fields_leave_the_tab_defaults_in_effect() {
    let only_filter = preset(None, Some("log"), None);
    for mode in ["new_tab", "current"] {
        let mut fx = fixture("/left", "/right");
        let id = add_folder(
            &mut fx,
            None,
            "Logs",
            local("/logs"),
            Some(only_filter.clone()),
        );
        let receipt = folder_receipt(
            execute(&mut fx.ws, "hotlist.go", json!({"id": id, "mode": mode})).expect("open"),
        );
        let tab = fx
            .ws
            .wait_folder_open(&receipt.intent, WAIT)
            .expect("opens")
            .tab
            .expect("tab");
        let view = view_of_tab(&fx.ws, tab);
        assert_eq!(
            (view.sort, view.filter.as_deref(), view.hidden),
            (configured(), Some("log"), configured_panel().show_hidden),
            "{mode}"
        );
    }
}

/// Pair sides and group entries carry their own presets through the same path.
#[test]
fn pair_sides_and_group_entries_apply_their_own_presets() {
    let mut fx = fixture("/left", "/right");
    let right_preset = preset(
        Some((FavoriteSortKey::Size, FavoriteSortDirection::Desc)),
        None,
        Some(FavoriteHiddenEntries::Show),
    );
    let pair = add_pair(
        &mut fx,
        FavoritePlaceTarget {
            target: local("/logs"),
            view: Some(logs_preset()),
        },
        FavoritePlaceTarget {
            target: local("/data"),
            view: Some(right_preset.clone()),
        },
    );
    let result = match execute(&mut fx.ws, "hotlist.go", json!({"id": pair})).expect("pair") {
        Some(QueryResult::PairOpen(result)) => result,
        other => panic!("expected a pair result, got {other:?}"),
    };
    let tab_of = |outcome: &PlaceOpenOutcome| match outcome {
        PlaceOpenOutcome::Opened { tab } => *tab,
        other => panic!("expected opened, got {other:?}"),
    };
    assert_eq!(
        view_of_tab(&fx.ws, tab_of(&result.left.outcome)),
        expected(LOGS, "/logs", &logs_preset())
    );
    assert_eq!(
        view_of_tab(&fx.ws, tab_of(&result.right.outcome)),
        expected(LOGS, "/data", &right_preset)
    );

    // Current-tabs mode: the sides navigate the captured tabs. A preset's set
    // fields win; a side with no preset starts from the configured defaults.
    let mut fx = fixture("/left", "/right");
    let pair = add_pair(
        &mut fx,
        FavoritePlaceTarget {
            target: local("/logs"),
            view: Some(logs_preset()),
        },
        FavoritePlaceTarget {
            target: local("/data"),
            view: None,
        },
    );
    execute(
        &mut fx.ws,
        "hotlist.go",
        json!({"id": pair, "pair_mode": "current_tabs"}),
    )
    .expect("pair");
    assert_eq!(
        view_of(&fx.ws, PaneSide::Left),
        expected(LOGS, "/logs", &logs_preset())
    );
    let right = view_of(&fx.ws, PaneSide::Right);
    assert_eq!(
        (right.sort, right.filter, right.hidden),
        (configured(), None, configured_panel().show_hidden),
        "a side without a preset gets the configured panel defaults"
    );

    // Group entries: one with a preset, one without.
    let mut fx = fixture("/left", "/right");
    let group = add_group(&mut fx);
    add_folder(
        &mut fx,
        Some(&group),
        "Logs",
        local("/logs"),
        Some(logs_preset()),
    );
    add_folder(&mut fx, Some(&group), "Data", local("/data"), None);
    let result = match execute(
        &mut fx.ws,
        "hotlist.open_group",
        json!({"group_id": group, "accept_truncation": false}),
    )
    .expect("group")
    {
        Some(QueryResult::GroupOpen(result)) => result,
        other => panic!("expected a group result, got {other:?}"),
    };
    let tabs: Vec<TabId> = result
        .entries
        .iter()
        .map(|entry| tab_of(&entry.outcome))
        .collect();
    assert_eq!(
        view_of_tab(&fx.ws, tabs[0]),
        expected(LOGS, "/logs", &logs_preset())
    );
    let plain = view_of_tab(&fx.ws, tabs[1]);
    assert_eq!(
        (plain.sort, plain.filter, plain.hidden),
        (configured(), None, false),
        "a created group tab without a preset keeps the configured defaults"
    );
}

/// The arrival does the same provider work with or without a preset: the
/// setters run on the session already opened, no extra listing or metadata.
#[test]
fn a_preset_arrival_makes_the_same_provider_calls_as_a_plain_one() {
    let calls = |view: Option<FavoriteViewPreset>| {
        let mut fx = fixture("/left", "/right");
        let id = add_folder(&mut fx, None, "Logs", local("/logs"), view);
        let before = fx.provider.calls();
        let receipt = folder_receipt(
            execute(
                &mut fx.ws,
                "hotlist.go",
                json!({"id": id, "mode": "new_tab"}),
            )
            .expect("open"),
        );
        let tab = fx
            .ws
            .wait_folder_open(&receipt.intent, WAIT)
            .expect("opens")
            .tab
            .expect("tab");
        let view = view_of_tab(&fx.ws, tab);
        (fx.provider.calls() - before, view)
    };
    let (plain_calls, plain_view) = calls(None);
    let (preset_calls, preset_view) = calls(Some(logs_preset()));
    assert_ne!(plain_view, preset_view, "the preset must change the view");
    assert!(plain_calls > 0, "the arrival lists the folder");
    assert_eq!(preset_calls, plain_calls);
}

/// Spec "Leaving the folder drops the preset" and "Other routes into the folder
/// do not apply it": after a preset arrival, entering a subfolder, Back and a
/// typed path each give exactly the view the same steps give after an arrival
/// without a preset. If view state were carried across navigation, the preset's
/// filter, size order and hidden rows would reach the subfolder.
#[test]
fn preset_is_not_sticky_subfolder_back_and_typed_path_get_the_ordinary_view() {
    let walk = |view: Option<FavoriteViewPreset>| -> Vec<View> {
        let mut fx = fixture("/left", "/right");
        let id = add_folder(&mut fx, None, "Logs", local("/logs"), view);
        let receipt = folder_receipt(
            execute(
                &mut fx.ws,
                "hotlist.go",
                json!({"id": id, "mode": "new_tab"}),
            )
            .expect("open"),
        );
        fx.ws
            .wait_folder_open(&receipt.intent, WAIT)
            .expect("opens");
        let mut seen = vec![view_of(&fx.ws, PaneSide::Left)];

        // Enter the subfolder from the arrival listing.
        let index = seen[0]
            .rows
            .iter()
            .position(|name| name == "sublogs")
            .expect("the subfolder is listed");
        fx.ws.cursor_to(index as u64).expect("cursor");
        fx.ws.enter().expect("enter");
        seen.push(view_of(&fx.ws, PaneSide::Left));

        // Back to the preset folder.
        fx.ws.history_back().expect("back");
        seen.push(view_of(&fx.ws, PaneSide::Left));

        // Away, then a typed path back into the preset folder.
        fx.ws
            .navigate(PaneSide::Left, path("/elsewhere"))
            .expect("away");
        let context = fx.ws.capture_folder_context(Some(PaneSide::Left));
        let receipt = folder_receipt(
            execute(
                &mut fx.ws,
                "folders.open",
                json!({
                    "destination": {"path": "/logs", "source": "all"},
                    "context": context,
                    "mode": "current",
                    "intent": "typed-path",
                }),
            )
            .expect("typed path"),
        );
        assert_eq!(
            fx.ws
                .wait_folder_open(&receipt.intent, WAIT)
                .expect("typed path opens")
                .status,
            FolderWorkStatus::Opened
        );
        seen.push(view_of(&fx.ws, PaneSide::Left));
        seen
    };
    let ordinary = walk(None);
    let with_preset = walk(Some(logs_preset()));

    assert_eq!(with_preset[0], expected(LOGS, "/logs", &logs_preset()));
    assert_ne!(ordinary[0], with_preset[0], "the arrivals differ");
    assert_eq!(ordinary[1].path, path("/logs/sublogs"));
    // The fixture would show the preset if it were carried into the subfolder.
    assert_ne!(
        ordinary[1],
        View {
            path: path("/logs/sublogs"),
            ..expected(SUB, "/logs/sublogs", &logs_preset())
        }
    );
    assert_eq!(with_preset[1], ordinary[1], "subfolder");
    assert_eq!(with_preset[2], ordinary[2], "Back");
    assert_eq!(with_preset[3], ordinary[3], "typed path");
    for view in &with_preset[1..] {
        assert_eq!(view.filter, None, "no preset filter after leaving");
    }
}

/// Spec "Re-activating in place reapplies the preset": the same-folder current
/// tab gets the preset again, with no new listing, history entry, tab, mark
/// change or provider call. A favorite without a preset stays a pure no-op.
#[test]
fn reactivating_in_place_reapplies_the_preset_and_keeps_marks_and_history() {
    let mut fx = fixture("/logs", "/right");
    // One record per target: it is saved without a preset, then edited.
    let id = add_folder(&mut fx, None, "Logs", local("/logs"), None);
    fx.ws.set_active_side(PaneSide::Left);
    fx.ws
        .set_sort(SortKey::Name, SortDirection::Desc)
        .expect("sort");
    fx.ws.cursor_first().expect("cursor");
    fx.ws.cursor_down().expect("first content row");
    for _ in 0..2 {
        fx.ws.toggle_selection().expect("mark and advance");
    }
    let state = |ws: &Workspace| {
        let tab = ws.column(PaneSide::Left).active();
        let file = tab.file().expect("file");
        // Marks by name, whether or not the filter shows them.
        let mut marks: Vec<String> = file
            .selection()
            .iter()
            .filter_map(|id| file.session().entry(*id))
            .map(|row| row.name)
            .collect();
        marks.sort();
        (
            tab.id(),
            tab.route_generation(),
            tab.history().back().len(),
            ws.column(PaneSide::Left).tabs().len(),
            file.selection().clone(),
            marks,
        )
    };
    let before = state(&fx.ws);
    assert_eq!(before.5.len(), 2, "two files are marked");

    // No preset: nothing changes, the user's sort stays.
    let calls = fx.provider.calls();
    let receipt = folder_receipt(
        execute(
            &mut fx.ws,
            "hotlist.go",
            json!({"id": id, "mode": "current"}),
        )
        .expect("plain"),
    );
    assert_eq!(receipt.status, FolderWorkStatus::Unchanged);
    assert_eq!(view_of(&fx.ws, PaneSide::Left).sort, configured());
    assert_eq!(state(&fx.ws), before);

    // With a preset: the view changes in place, nothing else does.
    mutate(
        &fx,
        FavoriteMutation::Edit {
            record: FavoriteRecord {
                place: FavoritePlace::Folder(FavoritePlaceTarget {
                    target: local("/logs"),
                    view: Some(logs_preset()),
                }),
                ..FavoriteRecord::folder(id.clone(), "Logs", local("/logs"))
            },
        },
    );
    refresh(&mut fx);
    let receipt = folder_receipt(
        execute(
            &mut fx.ws,
            "hotlist.go",
            json!({"id": id, "mode": "current"}),
        )
        .expect("preset"),
    );
    assert_eq!(receipt.status, FolderWorkStatus::Unchanged);
    let view = view_of(&fx.ws, PaneSide::Left);
    assert_eq!(
        (view.sort, view.filter.as_deref(), view.hidden),
        ((SortKey::Size, SortDirection::Desc), Some("log"), true)
    );
    assert_eq!(view.rows, size_desc(LOGS, &["sublogs"], Some("log"), true));
    assert_eq!(
        state(&fx.ws),
        before,
        "same tab, session, history and marks"
    );
    assert_eq!(fx.provider.calls(), calls, "no provider call");
}

/// A tab a pair side or a group entry reuses gets its preset in place too,
/// without a mark change, history entry or provider call.
#[test]
fn reused_pair_and_group_tabs_reapply_their_presets_in_place() {
    let mut fx = fixture("/left", "/right");
    // An inactive left tab already at /logs, with marks and the user's sort.
    fx.ws.new_tab(PaneSide::Left).expect("tab");
    fx.ws.navigate(PaneSide::Left, path("/logs")).expect("logs");
    wait_pane(&fx.ws, PaneSide::Left);
    fx.ws
        .set_sort(SortKey::Name, SortDirection::Asc)
        .expect("sort");
    fx.ws.cursor_first().expect("cursor");
    fx.ws.cursor_down().expect("first content row");
    fx.ws.toggle_selection().expect("mark");
    let reused = fx.ws.column(PaneSide::Left).active().id();
    let first = fx.ws.column(PaneSide::Left).tabs()[0].id();
    fx.ws
        .activate_tab_by_id(first)
        .expect("back to the first tab");
    let marks = |ws: &Workspace| {
        let tab = find_tab(ws, reused);
        (
            tab.file().expect("file").selection().clone(),
            tab.history().back().len(),
            tab.route_generation(),
        )
    };
    let before = marks(&fx.ws);
    assert_eq!(before.0.len(), 1);

    let group = add_group(&mut fx);
    let pair_preset = preset(
        Some((FavoriteSortKey::Size, FavoriteSortDirection::Asc)),
        None,
        None,
    );
    let pair = add_pair(
        &mut fx,
        FavoritePlaceTarget {
            target: local("/logs"),
            view: Some(pair_preset),
        },
        FavoritePlaceTarget {
            target: local("/data"),
            view: None,
        },
    );
    add_folder(
        &mut fx,
        Some(&group),
        "Logs",
        local("/logs"),
        Some(logs_preset()),
    );

    let calls = fx.provider.calls();
    let result = match execute(&mut fx.ws, "hotlist.go", json!({"id": pair})).expect("pair") {
        Some(QueryResult::PairOpen(result)) => result,
        other => panic!("expected a pair result, got {other:?}"),
    };
    assert_eq!(
        result.left.outcome,
        PlaceOpenOutcome::Reused { tab: reused }
    );
    assert_eq!(
        view_of_tab(&fx.ws, reused).sort,
        (SortKey::Size, SortDirection::Asc)
    );
    assert_eq!(marks(&fx.ws), before);
    // Only the new right tab listed anything.
    wait_pane(&fx.ws, PaneSide::Right);
    let after_pair = fx.provider.calls();
    assert!(after_pair > calls);

    let result = match execute(
        &mut fx.ws,
        "hotlist.open_group",
        json!({"group_id": group, "accept_truncation": false}),
    )
    .expect("group")
    {
        Some(QueryResult::GroupOpen(result)) => result,
        other => panic!("expected a group result, got {other:?}"),
    };
    assert_eq!(
        result.entries[0].outcome,
        PlaceOpenOutcome::Reused { tab: reused }
    );
    let view = view_of_tab(&fx.ws, reused);
    assert_eq!(
        (view.sort, view.filter.as_deref(), view.hidden),
        ((SortKey::Size, SortDirection::Desc), Some("log"), true)
    );
    assert_eq!(marks(&fx.ws), before);
    assert_eq!(fx.provider.calls(), after_pair, "no provider call");
}

/// Spec "Restore does not reapply": the restored tab keeps its saved view, and
/// restore never applies the preset again.
#[test]
fn restore_keeps_the_saved_view_and_does_not_reapply_the_preset() {
    let mut fx = fixture("/left", "/right");
    let session_path = fx.dir.path().join("session.toml");
    fx.ws.set_session_store(SessionStore::at(&session_path));
    let id = add_folder(&mut fx, None, "Logs", local("/logs"), Some(logs_preset()));
    let receipt = folder_receipt(
        execute(
            &mut fx.ws,
            "hotlist.go",
            json!({"id": id, "mode": "new_tab"}),
        )
        .expect("open"),
    );
    fx.ws
        .wait_folder_open(&receipt.intent, WAIT)
        .expect("opens");
    assert_eq!(
        view_of(&fx.ws, PaneSide::Left),
        expected(LOGS, "/logs", &logs_preset())
    );
    fx.ws
        .set_sort(SortKey::Ext, SortDirection::Asc)
        .expect("sort");
    fx.ws.flush_session().expect("flush");
    let provider = fx.provider.clone();
    drop(fx.ws);

    let restored = Workspace::open_from_session(
        mounts(&provider),
        SessionStore::at(&session_path),
        path("/left"),
    )
    .expect("restore");
    let view = view_of(&restored, PaneSide::Left);
    assert_eq!(view.path, path("/logs"));
    assert_eq!(
        (view.sort, view.filter, view.hidden),
        ((SortKey::Ext, SortDirection::Asc), None, true),
        "the saved sort and hidden visibility, no filter, no preset sort"
    );
}

/// A saved SFTP connection whose port refuses connections.
fn refused_connection(fx: &mut Fixture) -> SavedConnection {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    };
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let saved = connections
        .create(SavedConnection {
            id: String::new(),
            nickname: "Refused".into(),
            kind: ConnectionKind::Sftp,
            host: "127.0.0.1".into(),
            port,
            username: "nobody".into(),
            remote_root: Some("/base".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("save");
    fx.ws.set_connection_store(connections);
    saved
}

fn remote(connection_id: &str, relative_path: &str) -> FavoriteTarget {
    FavoriteTarget::SavedConnection {
        connection_id: connection_id.into(),
        relative_path: relative_path.into(),
    }
}

/// The remote endpoint coming back, with its deep folder.
fn remote_endpoint(saved: &SavedConnection) -> (quickthorn_core::Location, Arc<FakeVfs>) {
    let location = quickthorn_core::Location::sftp(
        &saved.username,
        &saved.host,
        saved.port,
        saved.remote_root.as_deref().unwrap_or("/"),
    );
    let mut builder = FakeVfs::builder().dir("/deep");
    for (name, size, hidden) in LOGS {
        let full = format!("/deep/{name}");
        builder = if *hidden {
            builder.hidden_file(&full, *size)
        } else {
            builder.file(&full, *size)
        };
    }
    (
        location,
        Arc::new(builder.build().with_kind(ProviderKind::Sftp)),
    )
}

/// Open a pair whose right side is the refused connection and wait for that
/// side to fail; answers the right side's tab.
fn failed_remote_side(fx: &mut Fixture, saved: &SavedConnection) -> TabId {
    let pair = add_pair(
        fx,
        FavoritePlaceTarget {
            target: local("/data"),
            view: None,
        },
        FavoritePlaceTarget {
            target: remote(&saved.id, "deep"),
            view: Some(logs_preset()),
        },
    );
    let result = match execute(&mut fx.ws, "hotlist.go", json!({"id": pair})).expect("pair") {
        Some(QueryResult::PairOpen(result)) => result,
        other => panic!("expected a pair result, got {other:?}"),
    };
    let PlaceOpenOutcome::PendingConnection {
        intent,
        tab: Some(tab),
        ..
    } = result.right.outcome
    else {
        panic!("the remote side is pending: {:?}", result.right);
    };
    let deadline = Instant::now() + WAIT;
    loop {
        let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
        if receipt.status != FolderWorkStatus::Pending {
            assert_eq!(receipt.status, FolderWorkStatus::Failed, "{receipt:?}");
            break;
        }
        assert!(Instant::now() < deadline, "the attempt never finished");
        std::thread::sleep(Duration::from_millis(5));
    }
    tab
}

/// A remote side keeps its preset intent past a failed attempt: the shared
/// retry that first installs a session in that unchanged tab applies it.
#[test]
fn a_failed_remote_side_applies_its_preset_on_the_retry_into_the_same_tab() {
    let mut fx = fixture("/left", "/right");
    let saved = refused_connection(&mut fx);
    let tab = failed_remote_side(&mut fx, &saved);
    let (location, provider) = remote_endpoint(&saved);
    let location_id = location.id.clone();
    fx.ws
        .register_remote(location, provider)
        .expect("endpoint back");
    fx.ws.set_active_side(PaneSide::Right);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), tab);
    let intent = fx.ws.capture_open_intent(PaneSide::Right);
    assert!(fx
        .ws
        .navigate_captured_open(intent, &location_id)
        .expect("retry"));
    let view = view_of_tab(&fx.ws, tab);
    assert_eq!(
        (view.sort, view.filter.clone(), view.hidden, view.rows),
        (
            (SortKey::Size, SortDirection::Desc),
            Some("log".to_owned()),
            true,
            size_desc(LOGS, &[], Some("log"), true)
        )
    );
}

/// The preset intent is dropped once the user navigates the tab: coming Back
/// to the same recovery route and retrying gives the configured `[panel]`
/// defaults (F82), not the listing engine's Name/Asc.
#[test]
fn a_failed_remote_side_drops_its_preset_once_the_user_navigates_the_tab() {
    let mut fx = fixture("/left", "/right");
    let saved = refused_connection(&mut fx);
    let tab = failed_remote_side(&mut fx, &saved);
    fx.ws.set_active_side(PaneSide::Right);
    fx.ws
        .navigate(PaneSide::Right, path("/elsewhere"))
        .expect("away");
    fx.ws.history_back().expect("back to the recovery route");
    assert!(matches!(
        find_tab(&fx.ws, tab).route(),
        quickthorn_api::PaneRoute::Unavailable { .. }
    ));
    let (location, provider) = remote_endpoint(&saved);
    let location_id = location.id.clone();
    fx.ws
        .register_remote(location, provider)
        .expect("endpoint back");
    let intent = fx.ws.capture_open_intent(PaneSide::Right);
    assert!(fx
        .ws
        .navigate_captured_open(intent, &location_id)
        .expect("retry"));
    let view = view_of_tab(&fx.ws, tab);
    assert_eq!(
        (view.sort, view.filter, view.hidden),
        (configured(), None, configured_panel().show_hidden)
    );
}

/// A remote side that connects applies its preset when the session installs in
/// the tab it was accepted into (real SFTP fixture, shared coordinator).
#[test]
fn a_remote_side_applies_its_preset_when_it_arrives() {
    let server = FixtureServer::start(&[(
        "base",
        FixtureNode::Dir(&[(
            "deep",
            FixtureNode::Dir(&[
                ("a.log", FixtureNode::File(b"x")),
                ("b.log", FixtureNode::File(b"x")),
                ("d.txt", FixtureNode::File(b"x")),
            ]),
        )]),
    )]);
    let mut fx = fixture("/left", "/right");
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let connection = connections
        .create(SavedConnection {
            id: String::new(),
            nickname: "Vault".into(),
            kind: ConnectionKind::Sftp,
            host: server.addr().ip().to_string(),
            port: server.addr().port(),
            username: FIXTURE_USER.into(),
            remote_root: Some("/base".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("save")
        .id;
    fx.ws.set_connection_store(connections);
    let credentials = Arc::new(quickthorn_platform::credentials::FakeCredentialStore::new());
    quickthorn_platform::credentials::CredentialStore::set(
        credentials.as_ref(),
        quickthorn_platform::credentials::SFTP_SERVICE,
        &quickthorn_platform::credentials::sftp_account(
            FIXTURE_USER,
            &server.addr().ip().to_string(),
            server.addr().port(),
        ),
        FIXTURE_PASS,
    )
    .expect("credential");
    fx.ws.set_credential_store(credentials);
    fx.ws
        .set_folder_connection_options(quickthorn_core::AutoReconnectOptions {
            insecure_accept_any_host_key: true,
            ..Default::default()
        });
    // Filter only: the fixture's sizes and hidden flags are its own.
    let only_filter = preset(None, Some("log"), None);
    let pair = add_pair(
        &mut fx,
        FavoritePlaceTarget {
            target: local("/data"),
            view: None,
        },
        FavoritePlaceTarget {
            target: remote(&connection, "deep"),
            view: Some(only_filter),
        },
    );
    let result = match execute(&mut fx.ws, "hotlist.go", json!({"id": pair})).expect("pair") {
        Some(QueryResult::PairOpen(result)) => result,
        other => panic!("expected a pair result, got {other:?}"),
    };
    let PlaceOpenOutcome::PendingConnection { intent, .. } = result.right.outcome else {
        panic!("the remote side is pending: {:?}", result.right);
    };
    let tab = fx
        .ws
        .wait_folder_open(&intent, WAIT)
        .expect("arrives")
        .tab
        .expect("tab");
    let file = find_tab(&fx.ws, tab).file().expect("file");
    assert_eq!(
        file.session().filter().as_deref(),
        Some("log"),
        "first observation"
    );
    let view = view_of_tab(&fx.ws, tab);
    let mut rows = view.rows.clone();
    rows.sort();
    assert_eq!(rows, ["..", "a.log", "b.log"], "the filter hides d.txt");
}
