//! Find roots and scope (change `workspace-find-redesign`, task 6.2;
//! `find-files` "Search scope and criteria are explicit shared state").
//!
//! Driven through the real wire path — `find.start` through the registry,
//! `Query::FindStatus` / `Query::Find` through `handle_query` — over a
//! [`FakeVfs`] wrapped in [`CountingVfs`], whose listing counter is what
//! proves "each eligible entry is visited once":
//!
//! * current / both-pane / selected-folder / custom scopes resolve to
//!   concrete folders once, at submission;
//! * overlapping and duplicate roots never list a folder twice, and hits keep
//!   root order, then walk order;
//! * each root keeps its own status, and one failing root does not fail the
//!   others.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, Command, PaneSide, Query, QueryResult};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, Metadata, MountTable, ReadHandle, VPath, VfsError,
    VfsProvider, WatchStream,
};
use serde_json::{json, Value};

use crate::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};

pub(super) fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// A [`FakeVfs`] that records every path `list` is called on — the "FakeVfs
/// counter" the listing-once and prune-before-list guarantees are proven by.
pub(super) struct CountingVfs {
    inner: Arc<FakeVfs>,
    listed: Mutex<Vec<String>>,
}

impl CountingVfs {
    pub(super) fn new(inner: FakeVfs) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(inner),
            listed: Mutex::new(Vec::new()),
        })
    }

    pub(super) fn fake(&self) -> &FakeVfs {
        &self.inner
    }

    /// Forget every listing so far (the panes' own).
    pub(super) fn reset(&self) {
        self.listed.lock().unwrap().clear();
    }

    /// How often each path was listed since the last [`Self::reset`].
    pub(super) fn listings(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for path in self.listed.lock().unwrap().iter() {
            *counts.entry(path.clone()).or_insert(0) += 1;
        }
        counts
    }
}

impl VfsProvider for CountingVfs {
    fn kind(&self) -> quickthorn_vfs::ProviderKind {
        self.inner.kind()
    }
    fn to_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<std::path::PathBuf> {
        self.inner.to_os_path(path)
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.listed.lock().unwrap().push(path.display());
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.inner.read(path)
    }
    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<WatchStream> {
        self.inner.watch(path)
    }
}

/// A workspace over one or more mounted providers, driven through the wire.
pub(super) struct Wire {
    pub(super) ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
}

impl Wire {
    /// `mounts`: `(mount point, provider)`; panes open at `left` / `right`.
    pub(super) fn new(
        mounts: Vec<(&str, Arc<dyn VfsProvider + Send + Sync>)>,
        left: &str,
        right: &str,
    ) -> Self {
        let mut table = MountTable::new();
        for (at, provider) in mounts {
            table.mount(vp(at), provider);
        }
        let ws = Workspace::new(table, vp(left), vp(right)).expect("workspace");
        for side in [PaneSide::Left, PaneSide::Right] {
            let session = ws.column(side).active().file().expect("file tab").session();
            wait_until(|| session.is_complete(), "listing never completed");
        }
        Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
        }
    }

    pub(super) fn exec(&mut self, id: &str, args: Value) -> Result<Option<QueryResult>, ApiError> {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args,
            },
        )
    }

    pub(super) fn start(&mut self, args: Value) {
        if let Err(err) = self.exec("find.start", args.clone()) {
            panic!("find.start {args} failed: {err:?}");
        }
    }

    pub(super) fn wait(&self) {
        let session = self.ws.find_session().expect("find session");
        wait_until(|| session.is_complete(), "find never settled");
    }

    /// Every hit path, in published order.
    pub(super) fn hits(&mut self) -> Vec<String> {
        match handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            Query::Find {
                offset: 0,
                len: 10_000,
            },
        ) {
            Ok(QueryResult::Find(result)) => result
                .window
                .rows
                .iter()
                .map(|row| row.name.clone())
                .collect(),
            other => panic!("Query::Find answered {other:?}"),
        }
    }

    /// `Query::FindStatus` as JSON.
    pub(super) fn status(&mut self) -> Value {
        match handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            Query::FindStatus { session: None },
        ) {
            Ok(QueryResult::FindStatus(status)) => serde_json::to_value(status).expect("json"),
            other => panic!("Query::FindStatus answered {other:?}"),
        }
    }

    /// Any query, as the wire answers it.
    pub(super) fn query(&mut self, query: Query) -> Result<QueryResult, ApiError> {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
    }

    /// Start, wait, and return (hits, status JSON).
    pub(super) fn search(&mut self, args: Value) -> (Vec<String>, Value) {
        self.start(args);
        self.wait();
        (self.hits(), self.status())
    }

    /// `find.start` must be refused; the typed error kind as JSON.
    pub(super) fn refusal(&mut self, args: Value) -> Value {
        match self.exec("find.start", args.clone()) {
            Ok(_) => panic!("find.start {args} must be refused"),
            Err(err) => serde_json::to_value(&err.kind).expect("kind serializes"),
        }
    }
}

pub(super) fn wait_until(mut done: impl FnMut() -> bool, message: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(done(), "{message}");
}

/// The root states of a status, in submission order.
pub(super) fn root_states(status: &Value) -> Vec<String> {
    status["coverage"]["roots"]
        .as_array()
        .unwrap_or_else(|| panic!("status has no per-root coverage: {status}"))
        .iter()
        .map(|root| root["state"].as_str().expect("state").to_owned())
        .collect()
}

/// The submitted root paths of a status, in submission order.
fn submitted_roots(status: &Value) -> Vec<String> {
    status["query"]["roots"]
        .as_array()
        .expect("submitted roots")
        .iter()
        .map(|root| root["path"]["text"].as_str().expect("path").to_owned())
        .collect()
}

/// Oracle for the serial walk: roots in order (a repeated root once), each
/// breadth-first in listing order, never descending into a folder that is
/// itself one of the roots (it is walked as its own root instead). Reads the
/// fake directly, so it never touches the listing counter.
fn serial_walk(fake: &FakeVfs, roots: &[&str]) -> Vec<String> {
    let mut walked: Vec<VPath> = Vec::new();
    for root in roots {
        let root = vp(root);
        if !walked.contains(&root) {
            walked.push(root);
        }
    }
    let mut hits = Vec::new();
    for root in &walked {
        let mut queue = VecDeque::from([root.clone()]);
        while let Some(dir) = queue.pop_front() {
            for entry in fake.list(&dir, ListOptions::default()).expect("list") {
                let entry = entry.expect("entry");
                let mut child = dir.clone();
                child.push(entry.name.clone());
                hits.push(child.display());
                if entry.metadata.is_dir() && !walked.contains(&child) {
                    queue.push_back(child);
                }
            }
        }
    }
    hits
}

/// Folders under (and including) the roots — what a correct walk lists,
/// each exactly once.
fn folders_under(fake: &FakeVfs, roots: &[&str]) -> BTreeMap<String, usize> {
    let mut seen = BTreeMap::new();
    let mut queue: VecDeque<VPath> = roots.iter().map(|root| vp(root)).collect();
    while let Some(dir) = queue.pop_front() {
        if seen.insert(dir.display(), 1).is_some() {
            continue;
        }
        for entry in fake.list(&dir, ListOptions::default()).expect("list") {
            let entry = entry.expect("entry");
            if entry.metadata.is_dir() {
                let mut child = dir.clone();
                child.push(entry.name.clone());
                queue.push_back(child);
            }
        }
    }
    seen
}

fn work_tree() -> FakeVfs {
    FakeVfs::builder()
        .dir("/")
        .dir("/w")
        .dir("/w/app")
        .dir("/w/app/src")
        .dir("/w/lib")
        .file("/w/top.txt", 1)
        .file("/w/app/a.txt", 1)
        .file("/w/app/src/s.txt", 1)
        .file("/w/lib/l.txt", 1)
        .build()
}

fn single(provider: &Arc<CountingVfs>) -> Vec<(&'static str, Arc<dyn VfsProvider + Send + Sync>)> {
    vec![(
        "/",
        Arc::clone(provider) as Arc<dyn VfsProvider + Send + Sync>,
    )]
}

// -------------------------------------------------- overlaps and order ---

#[test]
fn find_roots_overlapping_and_duplicate_roots_list_every_folder_once_in_root_order() {
    let vfs = CountingVfs::new(work_tree());
    let mut wire = Wire::new(single(&vfs), "/w", "/");
    // Descendant first, then its parent, then the descendant again.
    let roots = ["/w/app", "/w", "/w/app"];
    let expected = serial_walk(vfs.fake(), &roots);
    let expected_listings = folders_under(vfs.fake(), &roots);
    vfs.reset();

    let (hits, status) = wire.search(json!({
        "roots": roots.iter().map(|root| json!({ "path": root })).collect::<Vec<_>>(),
    }));

    assert_eq!(hits, expected, "root order, then walk order; {status}");
    let unique: HashSet<&String> = hits.iter().collect();
    assert_eq!(unique.len(), hits.len(), "a hit appeared twice: {hits:?}");
    assert_eq!(
        vfs.listings(),
        expected_listings,
        "every folder under the roots is listed exactly once"
    );
    assert_eq!(status["outcome"], "exhausted", "{status}");
    assert_eq!(submitted_roots(&status), roots, "{status}");
    assert_eq!(
        root_states(&status),
        ["complete", "complete", "duplicate"],
        "{status}"
    );
    assert_eq!(
        status["coverage"]["roots"][2]["duplicate_of"], 0,
        "{status}"
    );
}

#[test]
fn find_roots_the_same_relative_path_under_two_mounts_is_two_places() {
    let build = || {
        FakeVfs::builder()
            .dir("/")
            .dir("/docs")
            .file("/docs/readme.txt", 1)
            .build()
    };
    let left = CountingVfs::new(build());
    let right = CountingVfs::new(build());
    let mut wire = Wire::new(
        vec![
            (
                "/",
                Arc::new(FakeVfs::builder().dir("/").dir("/one").dir("/two").build()),
            ),
            (
                "/one",
                Arc::clone(&left) as Arc<dyn VfsProvider + Send + Sync>,
            ),
            (
                "/two",
                Arc::clone(&right) as Arc<dyn VfsProvider + Send + Sync>,
            ),
        ],
        "/",
        "/",
    );
    left.reset();
    right.reset();

    let (hits, status) = wire.search(json!({
        "name": "readme",
        "roots": [{ "path": "/one/docs" }, { "path": "/two/docs" }],
    }));

    assert_eq!(
        hits,
        ["/one/docs/readme.txt", "/two/docs/readme.txt"],
        "{status}"
    );
    assert_eq!(root_states(&status), ["complete", "complete"], "{status}");
    assert_eq!(left.listings(), BTreeMap::from([("/docs".to_owned(), 1)]));
    assert_eq!(right.listings(), BTreeMap::from([("/docs".to_owned(), 1)]));
}

#[test]
fn find_roots_sixteen_roots_are_accepted_and_seventeen_are_not() {
    let vfs = CountingVfs::new(work_tree());
    let mut wire = Wire::new(single(&vfs), "/w", "/");
    let roots = |count: usize| -> Value {
        Value::Array(
            (0..count)
                .map(|index| json!({ "path": if index % 2 == 0 { "/w/app" } else { "/w/lib" } }))
                .collect(),
        )
    };
    let (hits, status) = wire.search(json!({ "roots": roots(16) }));
    assert_eq!(hits, serial_walk(vfs.fake(), &["/w/app", "/w/lib"]));
    assert_eq!(root_states(&status).len(), 16, "{status}");
    assert_eq!(
        wire.refusal(json!({ "roots": roots(17) })),
        json!({ "InvalidFindCriteria": { "field": "roots", "problem": { "kind": "too_many", "max": 16 } } })
    );
}

// ---------------------------------------------------------- pane scopes ---

fn scope_tree() -> FakeVfs {
    FakeVfs::builder()
        .dir("/")
        .dir("/s")
        .dir("/s/alpha")
        .dir("/s/beta")
        .dir("/s/gamma")
        .file("/s/alpha/hit-a.txt", 1)
        .file("/s/beta/hit-b.txt", 1)
        .file("/s/gamma/hit-c.txt", 1)
        .file("/s/hit-top.txt", 1)
        .build()
}

#[test]
fn find_roots_both_panes_scope_searches_the_active_pane_then_the_other() {
    let vfs = CountingVfs::new(scope_tree());
    let mut wire = Wire::new(single(&vfs), "/s/beta", "/s/alpha");
    let (hits, status) = wire.search(json!({ "name": "hit", "scope": "both_panes" }));
    // Left is active at start.
    assert_eq!(
        hits,
        ["/s/beta/hit-b.txt", "/s/alpha/hit-a.txt"],
        "{status}"
    );
    assert_eq!(status["query"]["scope"], "both_panes");
    assert_eq!(submitted_roots(&status), ["/s/beta", "/s/alpha"]);
    assert_eq!(root_states(&status), ["complete", "complete"]);

    // Both panes on one folder: searched once, the second marked duplicate.
    let mut same = Wire::new(single(&vfs), "/s/gamma", "/s/gamma");
    let (hits, status) = same.search(json!({ "name": "hit", "scope": "both_panes" }));
    assert_eq!(hits, ["/s/gamma/hit-c.txt"]);
    assert_eq!(root_states(&status), ["complete", "duplicate"]);
}

#[test]
fn find_roots_selected_folder_scope_is_fixed_at_submission() {
    let fake = scope_tree();
    let (hang, gate) = FaultRule::hang(OpKind::List);
    fake.schedule(hang.on_path(&vp("/s/alpha")));
    let vfs = CountingVfs::new(fake);
    let mut wire = Wire::new(single(&vfs), "/s", "/");
    for pattern in ["alpha", "beta", "hit-top.txt"] {
        wire.exec("select.pattern", json!({ "pattern": pattern }))
            .expect("select");
    }

    wire.start(json!({ "name": "hit", "scope": "selected_folders" }));
    assert!(
        gate.wait_until_entered(Duration::from_secs(5)),
        "the walk must be listing a selected folder"
    );
    // The selection changes while the search runs.
    wire.exec("select.clear", Value::Null).expect("clear");
    wire.exec("select.pattern", json!({ "pattern": "gamma" }))
        .expect("select gamma");
    gate.release();
    wire.wait();

    let hits = wire.hits();
    let status = wire.status();
    assert_eq!(
        hits,
        ["/s/alpha/hit-a.txt", "/s/beta/hit-b.txt"],
        "selected folders only (not the selected file, not the later selection)"
    );
    assert_eq!(status["query"]["scope"], "selected_folders");
    assert_eq!(submitted_roots(&status), ["/s/alpha", "/s/beta"]);
    assert_eq!(root_states(&status), ["complete", "complete"]);
}

#[test]
fn find_roots_review_rust_001_selected_folders_enforce_the_root_limit_before_replacing_results() {
    let mut tree = FakeVfs::builder().dir("/").dir("/s");
    for index in 0..17 {
        tree = tree
            .dir(&format!("/s/d{index:02}"))
            .file(&format!("/s/d{index:02}/hit.txt"), 1);
    }
    let vfs = CountingVfs::new(tree.build());
    let mut wire = Wire::new(single(&vfs), "/s", "/");
    wire.search(json!({ "root": "/s/d00", "name": "hit" }));
    let previous = wire.status()["session"].clone();
    wire.exec("select.all", Value::Null)
        .expect("select folders");
    vfs.reset();

    assert_eq!(
        wire.refusal(json!({ "scope": "selected_folders", "name": "hit" })),
        json!({ "InvalidFindCriteria": { "field": "roots", "problem": { "kind": "too_many", "max": 16 } } })
    );
    assert_eq!(wire.status()["session"], previous);
    assert_eq!(wire.hits(), ["/s/d00/hit.txt"]);
    assert!(vfs.listings().is_empty(), "refusal must launch no walk");

    wire.exec("select.clear", Value::Null).expect("clear");
    for index in 0..16 {
        wire.exec(
            "select.pattern",
            json!({ "pattern": format!("d{index:02}") }),
        )
        .expect("select folder");
    }
    let (hits, status) = wire.search(json!({ "scope": "selected_folders", "name": "hit" }));
    assert_eq!(hits.len(), 16);
    assert_eq!(root_states(&status), vec!["complete"; 16]);
}

#[test]
fn find_roots_review_rust_002_selected_folders_keep_native_names() {
    let name = quickthorn_testkit::fixtures()
        .into_iter()
        .find(|fixture| fixture.name.as_os_str().to_str().is_none())
        .expect("native name with invalid encoding")
        .name;
    let vfs = CountingVfs::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/s")
            .dir_named("/s", name)
            .build(),
    );
    let mut wire = Wire::new(single(&vfs), "/s", "/");
    wire.exec("select.all", Value::Null)
        .expect("select native folder");

    let (hits, status) = wire.search(json!({ "scope": "selected_folders" }));
    assert!(hits.is_empty());
    assert_eq!(root_states(&status), ["complete"], "{status}");
    assert_eq!(status["coverage"]["skipped_listing_failures"], 0);
}

#[test]
fn find_roots_selected_folder_scope_without_selected_folders_is_refused() {
    let vfs = CountingVfs::new(scope_tree());
    let mut wire = Wire::new(single(&vfs), "/s", "/");
    let missing =
        json!({ "InvalidFindCriteria": { "field": "scope", "problem": { "kind": "missing" } } });
    assert_eq!(
        wire.refusal(json!({ "scope": "selected_folders" })),
        missing,
        "nothing selected"
    );
    wire.exec("select.pattern", json!({ "pattern": "hit-top.txt" }))
        .expect("select a file");
    assert_eq!(
        wire.refusal(json!({ "scope": "selected_folders" })),
        missing,
        "only a file selected"
    );
}

// -------------------------------------------------------- root failures ---

#[test]
fn find_roots_a_failing_root_does_not_fail_the_others() {
    let vfs = CountingVfs::new(work_tree());
    let mut wire = Wire::new(single(&vfs), "/w", "/");
    let (hits, status) = wire.search(json!({
        "roots": [{ "path": "/w/app" }, { "path": "/w/missing" }, { "path": "/w/lib" }],
    }));
    assert_eq!(hits, serial_walk(vfs.fake(), &["/w/app", "/w/lib"]));
    assert_eq!(status["outcome"], "exhausted", "{status}");
    assert_eq!(
        root_states(&status),
        ["complete", "failed", "complete"],
        "{status}"
    );
    assert!(
        status["coverage"]["roots"][1]["failure"].is_object(),
        "a failed root keeps its cause: {status}"
    );
    assert!(status["coverage"]["roots"][0]["failure"].is_null());

    // Every root failing fails the search.
    let (hits, status) = wire.search(json!({
        "roots": [{ "path": "/w/missing" }, { "path": "/w/gone" }],
    }));
    assert!(hits.is_empty());
    assert_eq!(status["outcome"], "failed", "{status}");
    assert_eq!(root_states(&status), ["failed", "failed"]);
}

#[test]
fn find_roots_an_unlistable_descendant_marks_only_its_root_partial() {
    let fake = work_tree();
    fake.schedule(
        FaultRule::fail(
            OpKind::List,
            VfsError::Io {
                message: "denied".into(),
            },
        )
        .on_path(&vp("/w/app/src")),
    );
    let vfs = CountingVfs::new(fake);
    let mut wire = Wire::new(single(&vfs), "/w", "/");
    let (_, status) = wire.search(json!({
        "roots": [{ "path": "/w/app" }, { "path": "/w/lib" }],
    }));
    assert_eq!(root_states(&status), ["partial", "complete"], "{status}");
    assert!(vfs.fake().unfired_faults().is_empty());
}

// ------------------------------------------------- canonical identity ---

/// `.` and `..` would make one folder look like two roots (`/w` and
/// `/w/app/..`), so a custom root naming them is refused, field-local.
#[test]
fn find_roots_dot_segments_are_refused() {
    let vfs = CountingVfs::new(work_tree());
    let mut wire = Wire::new(single(&vfs), "/w", "/");
    for bad in ["/w/app/..", "/w/./app", "/.."] {
        assert_eq!(
            wire.refusal(json!({ "roots": [{ "path": "/w" }, { "path": bad }] })),
            json!({ "InvalidFindCriteria": {
                "field": "roots[1].path",
                "problem": { "kind": "invalid_value" },
            } }),
            "{bad}"
        );
    }
    // A name that merely contains dots is an ordinary folder name.
    let fake = FakeVfs::builder()
        .dir("/")
        .dir("/w")
        .dir("/w/..x")
        .file("/w/..x/f.txt", 1)
        .build();
    let vfs = CountingVfs::new(fake);
    let mut wire = Wire::new(single(&vfs), "/w", "/");
    let (hits, _) = wire.search(json!({ "roots": [{ "path": "/w/..x" }] }));
    assert_eq!(hits, ["/w/..x/f.txt"]);
}

/// A provider that resolves names case-insensitively (as the local provider
/// does on Windows) over a lowercase [`FakeVfs`], counting listings by the
/// folder each one resolves to.
struct CaseFoldingVfs {
    inner: FakeVfs,
    listed: Mutex<Vec<String>>,
}

impl CaseFoldingVfs {
    fn fold(path: &VPath) -> VPath {
        vp(&path.display().to_lowercase())
    }

    fn listings(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for path in self.listed.lock().unwrap().iter() {
            *counts.entry(path.clone()).or_insert(0) += 1;
        }
        counts
    }
}

impl VfsProvider for CaseFoldingVfs {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn case_insensitive_names(&self, _path: &VPath) -> bool {
        true
    }
    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        let folded = Self::fold(path);
        self.listed.lock().unwrap().push(folded.display());
        self.inner.list(&folded, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(&Self::fold(path))
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.inner.read(&Self::fold(path))
    }
    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<WatchStream> {
        self.inner.watch(&Self::fold(path))
    }
}

/// On a case-insensitive provider `/W/APP` is the folder `/w/app`: inside
/// the root `/w`, it is searched once, as its own root; `/W` repeats `/w`.
#[test]
fn find_roots_case_variants_are_one_folder_on_a_case_insensitive_provider() {
    let vfs = Arc::new(CaseFoldingVfs {
        inner: work_tree(),
        listed: Mutex::new(Vec::new()),
    });
    let mut wire = Wire::new(
        vec![("/", Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>)],
        "/w",
        "/",
    );
    let same_folders = ["/w", "/w/app"];
    let expected = serial_walk(&vfs.inner, &same_folders);
    let expected_listings = folders_under(&vfs.inner, &same_folders);
    vfs.listed.lock().unwrap().clear();

    let (hits, status) = wire.search(json!({
        "roots": [{ "path": "/w" }, { "path": "/W/APP" }],
    }));
    let folded: Vec<String> = hits.iter().map(|hit| hit.to_lowercase()).collect();
    assert_eq!(folded, expected, "{status}");
    assert_eq!(vfs.listings(), expected_listings, "each folder listed once");
    assert_eq!(root_states(&status), ["complete", "complete"], "{status}");

    let (hits, status) = wire.search(json!({ "roots": [{ "path": "/w" }, { "path": "/W" }] }));
    assert_eq!(hits, serial_walk(&vfs.inner, &["/w"]), "{status}");
    assert_eq!(root_states(&status), ["complete", "duplicate"], "{status}");
    assert_eq!(status["coverage"]["roots"][1]["duplicate_of"], 0);
}

/// On a case-sensitive provider `/w` and `/W` are different folders: both
/// are searched in full, neither nested in nor a duplicate of the other.
#[test]
fn find_roots_case_variants_are_distinct_on_a_case_sensitive_provider() {
    let fake = FakeVfs::builder()
        .dir("/")
        .dir("/w")
        .dir("/w/app")
        .dir("/W")
        .dir("/W/app")
        .file("/w/app/lower.txt", 1)
        .file("/W/app/upper.txt", 1)
        .build();
    let vfs = CountingVfs::new(fake);
    let mut wire = Wire::new(single(&vfs), "/w", "/");
    for roots in [["/w", "/W/app"], ["/w", "/W"]] {
        let expected = serial_walk(vfs.fake(), &roots);
        let expected_listings = folders_under(vfs.fake(), &roots);
        vfs.reset();
        let (hits, status) = wire.search(json!({
            "roots": roots.iter().map(|root| json!({ "path": root })).collect::<Vec<_>>(),
        }));
        assert_eq!(hits, expected, "{roots:?}: {status}");
        assert_eq!(vfs.listings(), expected_listings, "{roots:?}");
        assert_eq!(root_states(&status), ["complete", "complete"], "{status}");
    }
}
