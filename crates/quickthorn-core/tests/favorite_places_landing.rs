//! favorite-places task 3.4: the `newest-file` landing (design Decision 6).
//!
//! A preset with `landing = "newest-file"` puts the cursor, once the arrival
//! listing completes, on the visible non-folder entry with the latest mtime
//! (after the preset's filter and hidden rules), ties to the earlier view row,
//! entries without an mtime never eligible, and the ordinary first-row landing
//! when nothing is eligible. It is one pass over the listing in memory with no
//! provider call, never moves a cursor the user placed while the listing
//! streamed, and is dropped by navigation, a failed listing or a cancel.
//!
//! `FakeVfs` reports no mtime, so the provider here wraps it and stamps the
//! fixture's mtimes onto listed entries; it also counts every call and can hold
//! a listing open. Landings are observed through `Query::ListWindow`, the query
//! the panels poll.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, FavoriteHiddenEntries, FavoriteLanding, FavoriteMutation, FavoritePlace,
    FavoritePlaceTarget, FavoriteRecord, FavoriteSortDirection, FavoriteSortKey,
    FavoriteViewPreset, FavoriteViewSort, FolderWorkStatus, PaneSide, Query, QueryResult, TabId,
    WindowResult,
};
use quickthorn_core::{
    build_registry, default_keymap, favorite_local_target, handle_command, handle_query,
    EnumerationPhase, FavoriteStore, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{ListingStream, MountTable, ProviderKind, VPath, VfsError, VfsProvider};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(15);

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

#[derive(Clone, Copy)]
enum Kind {
    File,
    Hidden,
    Dir,
}

/// A fixture entry: name, kind, mtime (`None`: the provider reports none).
type Entry = (&'static str, Kind, Option<i64>);

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    fn wait(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.changed.wait(open).unwrap();
        }
    }
    fn release(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hold {
    /// Stream every entry but the last, then wait for the gate.
    Last,
    /// Wait for the gate inside `list`, then fail the listing.
    Fail,
}

/// `FakeVfs` with fixture mtimes, a call counter and an optional held listing.
struct Timed {
    inner: Arc<FakeVfs>,
    mtimes: HashMap<String, i64>,
    calls: AtomicU64,
    held: Mutex<Option<(String, Hold, Arc<Gate>)>>,
}

impl Timed {
    fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }
    fn hit(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
    fn hold(&self, dir: &str, hold: Hold) -> Arc<Gate> {
        let gate = Arc::new(Gate::default());
        *self.held.lock().unwrap() = Some((dir.to_owned(), hold, gate.clone()));
        gate
    }
}

impl VfsProvider for Timed {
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
        let mut meta = self.inner.metadata(path)?;
        meta.mtime = self.mtimes.get(&path.display()).copied();
        Ok(meta)
    }
    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> Result<ListingStream, VfsError> {
        self.hit();
        let dir = path.display();
        let held = self
            .held
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(held, _, _)| *held == dir)
            .map(|(_, hold, gate)| (*hold, gate.clone()));
        if let Some((Hold::Fail, gate)) = &held {
            gate.wait();
            return Err(VfsError::NotFound { path: dir });
        }
        let mut entries = self
            .inner
            .list(path, opts)?
            .collect::<Result<Vec<_>, _>>()?;
        for entry in &mut entries {
            entry.metadata.mtime = self
                .mtimes
                .get(&format!("{dir}/{}", entry.name.display()))
                .copied();
        }
        Ok(match held {
            Some((_, gate)) => {
                let last = entries.len().saturating_sub(1);
                ListingStream::from_iter(entries.into_iter().enumerate().map(
                    move |(index, entry)| {
                        if index == last {
                            gate.wait();
                        }
                        Ok(entry)
                    },
                ))
            }
            None => ListingStream::from_entries(entries),
        })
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
    provider: Arc<Timed>,
    _dir: tempfile::TempDir,
}

/// `/left` and `/right` hold one file each; `dirs` are the fixture folders.
fn fixture(left: &str, dirs: &[(&str, &[Entry])]) -> Fixture {
    let mut builder = FakeVfs::builder()
        .dir("/left")
        .file("/left/f.txt", 1)
        .dir("/right")
        .file("/right/f.txt", 1);
    let mut mtimes = HashMap::new();
    for (dir, entries) in dirs {
        builder = builder.dir(dir);
        for (name, kind, mtime) in *entries {
            let full = format!("{dir}/{name}");
            builder = match kind {
                Kind::File => builder.file(&full, 1),
                Kind::Hidden => builder.hidden_file(&full, 1),
                Kind::Dir => builder.dir(&full),
            };
            if let Some(mtime) = mtime {
                mtimes.insert(full, *mtime);
            }
        }
    }
    let provider = Arc::new(Timed {
        inner: Arc::new(builder.build().with_kind(ProviderKind::Local)),
        mtimes,
        calls: AtomicU64::new(0),
        held: Mutex::new(None),
    });
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        provider.clone() as Arc<dyn VfsProvider + Send + Sync>,
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut ws = Workspace::new(mounts, path(left), path("/right")).expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("store");
    for side in [PaneSide::Left, PaneSide::Right] {
        wait_complete(&ws, ws.column(side).active().id());
    }
    Fixture {
        ws,
        store,
        provider,
        _dir: dir,
    }
}

fn landing(
    sort: Option<(FavoriteSortKey, FavoriteSortDirection)>,
    filter: Option<&str>,
    hidden: Option<FavoriteHiddenEntries>,
) -> FavoriteViewPreset {
    FavoriteViewPreset {
        sort: sort.map(|(key, direction)| FavoriteViewSort { key, direction }),
        filter: filter.map(str::to_owned),
        hidden,
        landing: Some(FavoriteLanding::NewestFile),
    }
}

fn newest_only() -> FavoriteViewPreset {
    landing(None, None, None)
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

fn add_folder(fx: &mut Fixture, target: &str, view: FavoriteViewPreset) -> String {
    let current = fx.store.load().expect("load");
    let id = fx
        .store
        .mutate(
            Some(&current.revision()),
            FavoriteMutation::Add {
                record: FavoriteRecord {
                    place: FavoritePlace::Folder(FavoritePlaceTarget {
                        target: favorite_local_target(&path(target)),
                        view: Some(view),
                    }),
                    ..FavoriteRecord::folder("", target, favorite_local_target(&path(target)))
                },
            },
        )
        .expect("favorite")
        .1
        .record_id
        .expect("id");
    execute(&mut fx.ws, "hotlist.refresh", Value::Null).expect("refresh");
    id
}

fn find_tab(ws: &Workspace, tab: TabId) -> &quickthorn_core::Tab {
    [PaneSide::Left, PaneSide::Right]
        .into_iter()
        .find_map(|side| ws.column(side).tabs().iter().find(|t| t.id() == tab))
        .expect("tab is open")
}

fn wait_complete(ws: &Workspace, tab: TabId) {
    let session = find_tab(ws, tab).file().expect("file").session();
    let deadline = Instant::now() + WAIT;
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

/// `hotlist.go` the favorite and answer the installed tab (its listing may
/// still be streaming).
fn go(fx: &mut Fixture, id: &str, mode: &str) -> (TabId, FolderWorkStatus) {
    let receipt =
        match execute(&mut fx.ws, "hotlist.go", json!({"id": id, "mode": mode})).expect("open") {
            Some(QueryResult::FolderOpen(result)) => result,
            other => panic!("expected a folder receipt, got {other:?}"),
        };
    let opened = fx
        .ws
        .wait_folder_open(&receipt.intent, WAIT)
        .expect("opens");
    (opened.tab.expect("tab"), opened.status)
}

/// The window the panels poll; applying a settled landing is part of it.
fn list_window(ws: &mut Workspace, tab: TabId) -> WindowResult {
    match handle_query(
        Some(ws),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::ListWindow {
            tab,
            offset: 0,
            len: 200,
        },
    )
    .expect("ListWindow")
    {
        QueryResult::Window(window) => window,
        other => panic!("expected a window, got {other:?}"),
    }
}

/// The landing the spec asks for, derived from a settled window: the first
/// non-folder row with the greatest mtime, or `None` when none has one.
fn newest_row(window: &WindowResult) -> Option<u64> {
    let mut best: Option<(usize, i64)> = None;
    for (index, row) in window.rows.iter().enumerate() {
        if let (false, Some(mtime)) = (row.is_dir, row.mtime) {
            if best.is_none_or(|(_, newest)| mtime > newest) {
                best = Some((index, mtime));
            }
        }
    }
    best.map(|(index, _)| index as u64)
}

fn visits(ws: &Workspace, tab: TabId) -> u64 {
    find_tab(ws, tab)
        .file()
        .expect("file")
        .newest_file_landing_visits()
}

/// Spec "Cursor lands on the newest file": a newer folder, a newer hidden file
/// the view does not show and a file without an mtime all lose; the landing is
/// one pass over the view and makes no provider call.
#[test]
fn newest_file_lands_on_the_latest_visible_file_in_one_pass_with_no_provider_calls() {
    let dest: &[Entry] = &[
        ("fresh-dir", Kind::Dir, Some(900)),
        ("a.txt", Kind::File, Some(100)),
        ("b.txt", Kind::File, Some(300)),
        ("c.txt", Kind::File, Some(200)),
        (".newer", Kind::Hidden, Some(800)),
        ("unknown.txt", Kind::File, None),
    ];
    let mut fx = fixture("/left", &[("/dest", dest)]);
    let id = add_folder(&mut fx, "/dest", newest_only());
    let (tab, status) = go(&mut fx, &id, "new_tab");
    assert_eq!(status, FolderWorkStatus::Opened);
    wait_complete(&fx.ws, tab);
    let calls = fx.provider.calls();

    let window = list_window(&mut fx.ws, tab);
    let expected = newest_row(&window).expect("an eligible file");
    assert_eq!(window.cursor_index, Some(expected));
    assert_eq!(window.rows[expected as usize].name, "b.txt");
    assert!(window.rows.iter().any(|row| row.name == "fresh-dir"));
    assert!(!window.rows.iter().any(|row| row.name == ".newer"));
    assert_eq!(fx.provider.calls(), calls, "no provider call");
    assert_eq!(
        visits(&fx.ws, tab),
        window.total,
        "one pass: each view row compared once"
    );

    // Settled: later queries neither move the cursor nor walk again.
    let again = list_window(&mut fx.ws, tab);
    assert_eq!(again.cursor_index, Some(expected));
    assert_eq!(visits(&fx.ws, tab), window.total);
}

/// Ties resolve to the entry earlier in the current view, so the preset sort
/// decides between two files with the same mtime.
#[test]
fn ties_go_to_the_entry_earlier_in_the_current_view() {
    let dest: &[Entry] = &[
        ("m-tie.txt", Kind::File, Some(500)),
        ("q-tie.txt", Kind::File, Some(500)),
        ("a.txt", Kind::File, Some(100)),
    ];
    let mut winners = Vec::new();
    for direction in [FavoriteSortDirection::Asc, FavoriteSortDirection::Desc] {
        let mut fx = fixture("/left", &[("/dest", dest)]);
        let id = add_folder(
            &mut fx,
            "/dest",
            landing(Some((FavoriteSortKey::Name, direction)), None, None),
        );
        let (tab, _) = go(&mut fx, &id, "new_tab");
        wait_complete(&fx.ws, tab);
        let window = list_window(&mut fx.ws, tab);
        let expected = newest_row(&window).expect("eligible");
        assert_eq!(window.cursor_index, Some(expected));
        winners.push(window.rows[expected as usize].name.clone());
    }
    assert_eq!(winners, ["m-tie.txt", "q-tie.txt"]);
}

/// The preset's filter and hidden rules decide what is visible, and only
/// visible files are eligible.
#[test]
fn the_landing_runs_after_the_preset_filter_and_hidden_rules() {
    let dest: &[Entry] = &[
        ("z.txt", Kind::File, Some(900)),
        (".other", Kind::Hidden, Some(999)),
        (".h.log", Kind::Hidden, Some(700)),
        ("a.log", Kind::File, Some(300)),
    ];
    let mut fx = fixture("/left", &[("/dest", dest)]);
    let id = add_folder(
        &mut fx,
        "/dest",
        landing(None, Some("log"), Some(FavoriteHiddenEntries::Show)),
    );
    let (tab, _) = go(&mut fx, &id, "new_tab");
    wait_complete(&fx.ws, tab);
    let window = list_window(&mut fx.ws, tab);
    let expected = newest_row(&window).expect("eligible");
    assert_eq!(window.cursor_index, Some(expected));
    assert_eq!(window.rows[expected as usize].name, ".h.log");
    assert_eq!(visits(&fx.ws, tab), window.total);
}

/// Spec "No eligible file uses the ordinary landing": only folders, or a filter
/// that hides every file, lands on the first row without an error.
#[test]
fn no_eligible_file_falls_back_to_the_first_row() {
    let folders: &[Entry] = &[("d1", Kind::Dir, Some(100)), ("d2", Kind::Dir, Some(200))];
    let mixed: &[Entry] = &[
        ("sub1", Kind::Dir, Some(100)),
        ("x.txt", Kind::File, Some(500)),
    ];
    for (dir, preset) in [
        ("/folders", newest_only()),
        ("/mixed", landing(None, Some("sub"), None)),
    ] {
        let mut fx = fixture("/left", &[("/folders", folders), ("/mixed", mixed)]);
        let id = add_folder(&mut fx, dir, preset);
        let (tab, _) = go(&mut fx, &id, "new_tab");
        wait_complete(&fx.ws, tab);
        let window = list_window(&mut fx.ws, tab);
        assert!(window.total > 0, "{dir}");
        assert_eq!(newest_row(&window), None, "{dir}: nothing is eligible");
        assert!(window.has_parent_entry, "{dir}");
        assert_eq!(
            window.cursor_index,
            Some(0),
            "{dir}: ordinary parent landing"
        );
        assert_eq!(window.rows[0].name, "..", "{dir}");
    }
}

const STREAMED: &[Entry] = &[
    ("a.txt", Kind::File, Some(100)),
    ("b.txt", Kind::File, Some(200)),
    ("c.txt", Kind::File, Some(300)),
    ("d.txt", Kind::File, Some(400)),
];

/// Spec "User movement wins over a pending landing".
#[test]
fn a_cursor_the_user_placed_while_streaming_is_not_moved() {
    let mut fx = fixture("/left", &[("/dest", STREAMED)]);
    let id = add_folder(&mut fx, "/dest", newest_only());
    let gate = fx.provider.hold("/dest", Hold::Last);
    let (tab, _) = go(&mut fx, &id, "new_tab");
    let deadline = Instant::now() + WAIT;
    while find_tab(&fx.ws, tab)
        .file()
        .expect("file")
        .query_window(0, 0)
        .total
        == 0
    {
        assert!(Instant::now() < deadline, "no row landed");
        std::thread::yield_now();
    }
    let session_complete = find_tab(&fx.ws, tab)
        .file()
        .expect("file")
        .session()
        .is_complete();
    assert!(!session_complete, "the listing is still streaming");
    fx.ws.cursor_first().expect("the user moves the cursor");
    let chosen = list_window(&mut fx.ws, tab).cursor_index.expect("cursor");
    gate.release();
    wait_complete(&fx.ws, tab);

    let settled = list_window(&mut fx.ws, tab);
    let newest = newest_row(&settled).expect("eligible");
    assert_ne!(newest, chosen, "the landing would have moved it");
    assert_eq!(settled.cursor_index, Some(chosen));
    assert_eq!(visits(&fx.ws, tab), 0, "no landing walk");
}

/// A listing that fails or is cancelled before it completes drops the landing,
/// and navigation drops it too: no newest-file landing reaches that listing or
/// the next one.
#[test]
fn failure_cancel_and_navigation_drop_the_pending_landing() {
    let other: &[Entry] = &[
        ("old.txt", Kind::File, Some(100)),
        ("new.txt", Kind::File, Some(900)),
    ];
    for case in ["fail", "cancel", "navigate"] {
        let mut fx = fixture("/left", &[("/dest", STREAMED), ("/other", other)]);
        let id = add_folder(&mut fx, "/dest", newest_only());
        let hold = if case == "fail" {
            Hold::Fail
        } else {
            Hold::Last
        };
        let gate = fx.provider.hold("/dest", hold);
        let (tab, _) = go(&mut fx, &id, "new_tab");
        match case {
            "fail" => gate.release(),
            "cancel" => {
                fx.ws.cancel_active_enumeration().expect("cancel");
                gate.release();
            }
            _ => {
                fx.ws
                    .navigate(PaneSide::Left, path("/other"))
                    .expect("navigate");
                gate.release();
            }
        }
        wait_complete(&fx.ws, tab);
        let phase = find_tab(&fx.ws, tab)
            .file()
            .expect("file")
            .session()
            .enumeration_phase();
        let expected_phase = match case {
            "fail" => EnumerationPhase::Failed,
            "cancel" => EnumerationPhase::Cancelled,
            _ => EnumerationPhase::Complete,
        };
        assert_eq!(phase, expected_phase, "{case}");
        let window = list_window(&mut fx.ws, tab);
        assert_eq!(
            window.cursor_index,
            Some(0),
            "{case}: ordinary parent cursor"
        );
        assert_eq!(window.rows[0].name, "..", "{case}");

        if case != "navigate" {
            fx.ws
                .navigate(PaneSide::Left, path("/other"))
                .expect("navigate");
            wait_complete(&fx.ws, tab);
        }
        let next = list_window(&mut fx.ws, tab);
        assert!(
            newest_row(&next).is_some(),
            "{case}: /other has a newest file"
        );
        assert_eq!(
            next.cursor_index,
            Some(0),
            "{case}: ordinary parent landing"
        );
        assert_eq!(next.rows[0].name, "..", "{case}");
        assert_eq!(visits(&fx.ws, tab), 0, "{case}: no landing walk");
    }
}

/// An activation that reaches the same-folder current tab runs the landing on
/// the current listing at once, without touching marks, history or providers.
#[test]
fn reactivating_in_place_lands_on_the_current_listing_and_keeps_marks() {
    let mut fx = fixture("/dest", &[("/dest", STREAMED)]);
    fx.ws.set_active_side(PaneSide::Left);
    fx.ws.cursor_first().expect("cursor");
    fx.ws.cursor_down().expect("first content row");
    fx.ws.toggle_selection().expect("mark the first file");
    let tab = fx.ws.column(PaneSide::Left).active().id();
    let before = list_window(&mut fx.ws, tab);
    let marks = |ws: &Workspace| {
        let tab = find_tab(ws, tab);
        (
            tab.file().expect("file").selection().clone(),
            tab.history().back().len(),
            tab.route_generation(),
        )
    };
    let kept = marks(&fx.ws);
    assert_eq!(kept.0.len(), 1);
    let id = add_folder(&mut fx, "/dest", newest_only());
    let calls = fx.provider.calls();

    let (reached, status) = go(&mut fx, &id, "current");
    assert_eq!((reached, status), (tab, FolderWorkStatus::Unchanged));
    let after = list_window(&mut fx.ws, tab);
    let expected = newest_row(&after).expect("eligible");
    assert_ne!(before.cursor_index, Some(expected), "the cursor must move");
    assert_eq!(after.cursor_index, Some(expected));
    assert_eq!(marks(&fx.ws), kept, "marks, history and route unchanged");
    assert_eq!(fx.provider.calls(), calls, "no provider call");
    assert_eq!(visits(&fx.ws, tab), after.total);
}
