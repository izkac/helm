//! Find result refinement and stable hit identity (change
//! `workspace-find-redesign`, `find-files` requirement "Result refinement and
//! inspection preserve hit identity", `frontend-api` requirement "Expanded
//! criteria and result views are shared bounded contracts", task 7.4).
//!
//! Written RED, before the surface existed: the new query
//! (`Query::FindResults`) and commands (`find.refine`, `find.set_cursor`,
//! `find.jump` with a hit id) are driven through the real wire path from
//! JSON, so until they exist every test fails at runtime on the unknown
//! variant / command / argument rather than on a compile error.
//!
//! Every expected order, count and position is derived from the fixture —
//! the legacy `Query::Find` window is the discovery-order reference, and
//! sort expectations are computed here from those rows — never typed in.
//!
//! What each test refuses:
//!
//! * a refinement computed over one window (a filter match past the first
//!   50 hits must still be found);
//! * an unstable sort (equal keys must come out in hit-id order, also when
//!   descending — which is NOT the reverse of ascending);
//! * a cursor held by row number (incoming hits sorted ahead of it must not
//!   move the cursor off its hit);
//! * acting on a replaced search, or on a view generation the caller did not
//!   see (typed stale errors, never another hit);
//! * refinement that re-walks or re-reads anything (provider call counters);
//! * a feed that hands the pane the filtered window instead of the session.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, Command, PaneSide, Query, QueryResult, Row, WindowResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, ListingSession, Registry,
    Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, Metadata, MountTable, ReadHandle, VPath, VfsProvider,
    WatchStream,
};
use serde_json::{json, Value};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

// ------------------------------------------------------------ providers ---

/// Counts every provider call that could be a walk or a read.
#[derive(Default)]
struct Calls {
    list: AtomicU64,
    metadata: AtomicU64,
    read: AtomicU64,
}

impl Calls {
    fn snapshot(&self) -> (u64, u64, u64) {
        (
            self.list.load(Ordering::SeqCst),
            self.metadata.load(Ordering::SeqCst),
            self.read.load(Ordering::SeqCst),
        )
    }
}

/// Parks the first `list` of one directory once armed, until released.
#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    signal: Condvar,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum GateState {
    #[default]
    Open,
    Armed,
    Parked,
    Released,
}

impl Gate {
    fn arm(&self) {
        *self.state.lock().unwrap() = GateState::Armed;
    }

    fn pass(&self) {
        let mut state = self.state.lock().unwrap();
        if *state != GateState::Armed {
            return;
        }
        *state = GateState::Parked;
        self.signal.notify_all();
        while *state != GateState::Released {
            state = self.signal.wait(state).unwrap();
        }
    }

    fn wait_until_parked(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut state = self.state.lock().unwrap();
        while *state != GateState::Parked {
            assert!(Instant::now() < deadline, "no list call ever parked");
            state = self
                .signal
                .wait_timeout(state, Duration::from_millis(50))
                .unwrap()
                .0;
        }
    }

    fn release(&self) {
        *self.state.lock().unwrap() = GateState::Released;
        self.signal.notify_all();
    }
}

/// A `FakeVfs` that counts calls and can park one directory's listing.
struct Instrumented {
    inner: Arc<FakeVfs>,
    calls: Arc<Calls>,
    gate: Arc<Gate>,
    gated: Option<VPath>,
}

impl VfsProvider for Instrumented {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.calls.list.fetch_add(1, Ordering::SeqCst);
        if self.gated.as_ref() == Some(path) {
            self.gate.pass();
        }
        self.inner.list(path, opts)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.calls.metadata.fetch_add(1, Ordering::SeqCst);
        self.inner.metadata(path)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.calls.read.fetch_add(1, Ordering::SeqCst);
        self.inner.read(path)
    }

    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<WatchStream> {
        self.inner.watch(path)
    }

    fn case_insensitive_names(&self, path: &VPath) -> bool {
        self.inner.case_insensitive_names(path)
    }
}

// -------------------------------------------------------------- fixture ---

/// `/data/dNN/fileMM.txt`: 12 folders × 10 files — the same ten basenames
/// in every folder (equal name keys across folders) with sizes cycling so
/// sizes tie too — plus one `zz-needle.txt` in the LAST folder, which the
/// walk reaches long after the first 50 hits.
fn big_fixture() -> FakeVfs {
    let mut builder = FakeVfs::builder().dir("/").dir("/work").dir("/data");
    for folder in 0..12 {
        let dir = format!("/data/d{folder:02}");
        builder = builder.dir(&dir);
        for file in 0..10 {
            builder = builder.file(&format!("{dir}/file{file:02}.txt"), (file % 3) as u64);
        }
    }
    builder
        .file("/data/d11/zz-needle.txt", 7)
        .file("/work/here.txt", 1)
        .build()
}

fn wait_listing(session: &ListingSession) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

struct Wire {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    calls: Arc<Calls>,
    gate: Arc<Gate>,
}

impl Wire {
    fn with(vfs: FakeVfs, gated: Option<&str>) -> Self {
        let calls = Arc::new(Calls::default());
        let gate = Arc::new(Gate::default());
        let provider = Instrumented {
            inner: Arc::new(vfs),
            calls: Arc::clone(&calls),
            gate: Arc::clone(&gate),
            gated: gated.map(vp),
        };
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            Arc::new(provider) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let ws = Workspace::new(table, vp("/work"), vp("/")).expect("workspace");
        let wire = Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
            calls,
            gate,
        };
        for side in [PaneSide::Left, PaneSide::Right] {
            wait_listing(
                wire.ws
                    .column(side)
                    .active()
                    .file()
                    .expect("file")
                    .session(),
            );
        }
        wire
    }

    fn exec(&mut self, id: &str, args: Value) -> Result<Option<QueryResult>, ApiError> {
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

    fn run(&mut self, id: &str, args: Value) {
        if let Err(err) = self.exec(id, args.clone()) {
            panic!("{id} {args} failed: {err:?}");
        }
    }

    fn ask(&mut self, query: Query) -> Result<QueryResult, ApiError> {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
    }

    /// Any query from its wire JSON — the new variants are named only here.
    fn ask_json(&mut self, query: Value) -> Result<Value, ApiError> {
        let parsed: Query = serde_json::from_value(query.clone())
            .unwrap_or_else(|err| panic!("{query} is not a Query: {err}"));
        self.ask(parsed)
            .map(|result| serde_json::to_value(result).expect("result serializes"))
    }

    /// `Query::FindResults` — one page of the refined view.
    fn results(&mut self, args: Value) -> Result<Value, ApiError> {
        self.ask_json(json!({ "FindResults": args }))
            .map(|value| value["FindResults"].clone())
    }

    fn page(&mut self, args: Value) -> Value {
        self.results(args.clone())
            .unwrap_or_else(|err| panic!("FindResults {args} failed: {err:?}"))
    }

    fn start(&mut self, name: &str, root: &str) -> u64 {
        self.run("find.start", json!({ "name": name, "root": root }));
        self.ws.find_session().expect("session").source_id()
    }

    fn wait_find(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.ws.find_session().expect("session").is_complete() {
            assert!(Instant::now() < deadline, "find never completed");
            std::thread::yield_now();
        }
    }

    /// Every hit of the legacy discovery-order window (`Query::Find`).
    fn discovery_rows(&mut self) -> Vec<Row> {
        let mut rows = Vec::new();
        loop {
            let window = match self.ask(Query::Find {
                offset: rows.len() as u64,
                len: 50,
            }) {
                Ok(QueryResult::Find(result)) => result.window,
                other => panic!("Query::Find answered {other:?}"),
            };
            let total = window.total as usize;
            rows.extend(window.rows);
            if rows.len() >= total {
                return rows;
            }
        }
    }

    fn legacy_find_cursor(&mut self) -> u64 {
        match self.ask(Query::Find { offset: 0, len: 0 }) {
            Ok(QueryResult::Find(result)) => result.find_cursor,
            other => panic!("Query::Find answered {other:?}"),
        }
    }

    fn list_window(&mut self) -> WindowResult {
        let tab = self.ws.column(self.ws.active_side()).active().id();
        match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: 1000,
        }) {
            Ok(QueryResult::Window(window)) => window,
            other => panic!("ListWindow answered {other:?}"),
        }
    }

    fn active_path(&self) -> VPath {
        self.ws
            .column(self.ws.active_side())
            .active()
            .file()
            .expect("file tab")
            .path()
            .clone()
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `(hit, path)` of every row of a results page.
fn page_hits(page: &Value) -> Vec<(u64, String)> {
    page["hits"]
        .as_array()
        .unwrap_or_else(|| panic!("page has no hits array: {page}"))
        .iter()
        .map(|hit| {
            (
                hit["hit"].as_u64().expect("hit id"),
                hit["path"].as_str().expect("hit path").to_owned(),
            )
        })
        .collect()
}

fn u64_of(value: &Value, key: &str) -> u64 {
    value[key]
        .as_u64()
        .unwrap_or_else(|| panic!("`{key}` is not a number in {value}"))
}

/// The whole refined view, paged at the default window.
fn all_pages(wire: &mut Wire) -> Vec<(u64, String)> {
    let mut hits = Vec::new();
    loop {
        let page = wire.page(json!({ "offset": hits.len() as u64 }));
        let filtered = u64_of(&page, "filtered") as usize;
        let rows = page_hits(&page);
        assert!(!rows.is_empty() || hits.len() >= filtered, "empty page");
        hits.extend(rows);
        if hits.len() >= filtered {
            return hits;
        }
    }
}

fn kind_of(err: &ApiError) -> Value {
    serde_json::to_value(&err.kind).expect("kind serializes")
}

// ---------------------------------------------------------------- tests ---

/// find-files "Refinement reaches hits outside the first window": a filter
/// matching only a hit past the first 50 finds it, its id survives sorting
/// and jumping, and no provider call happens while refining.
#[test]
fn refinement_reaches_a_hit_beyond_the_first_window_without_another_walk() {
    let mut wire = Wire::with(big_fixture(), None);
    let session = wire.start("*.txt", "/data");
    wire.wait_find();
    let discovery = wire.discovery_rows();
    let needles: Vec<usize> = discovery
        .iter()
        .enumerate()
        .filter(|(_, row)| row.name.contains("needle"))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(needles.len(), 1, "fixture: exactly one needle hit");
    let needle = needles[0];
    assert!(
        needle >= 50,
        "fixture: the needle must be discovered after the first window (at {needle})"
    );
    let calls_before = wire.calls.snapshot();

    // The default page is bounded to 50 and counts stay distinct.
    let first = wire.page(json!({}));
    assert_eq!(u64_of(&first, "session"), session);
    assert_eq!(u64_of(&first, "collected"), discovery.len() as u64);
    assert_eq!(u64_of(&first, "filtered"), discovery.len() as u64);
    assert_eq!(page_hits(&first).len(), 50, "default window is 50 rows");
    assert_eq!(
        page_hits(&first),
        discovery[..50]
            .iter()
            .enumerate()
            .map(|(index, row)| (index as u64, row.name.clone()))
            .collect::<Vec<_>>(),
        "discovery order is the default and a hit's id is its discovery number"
    );

    wire.run(
        "find.refine",
        json!({ "session": session, "filter": "NEEDLE" }),
    );
    let refined = wire.page(json!({}));
    assert_eq!(u64_of(&refined, "collected"), discovery.len() as u64);
    assert_eq!(u64_of(&refined, "filtered"), 1);
    assert_eq!(
        page_hits(&refined),
        vec![(needle as u64, discovery[needle].name.clone())],
        "the late hit is found, case-insensitively, with its discovery id"
    );

    wire.run(
        "find.refine",
        json!({ "session": session, "filter": "needle", "sort": "name", "descending": true }),
    );
    let sorted = wire.page(json!({}));
    assert_eq!(
        page_hits(&sorted),
        page_hits(&refined),
        "id survives sorting"
    );
    wire.run(
        "find.set_cursor",
        json!({ "session": session, "hit": needle }),
    );
    let with_cursor = wire.page(json!({}));
    assert_eq!(with_cursor["cursor"]["hit"].as_u64(), Some(needle as u64));
    assert_eq!(with_cursor["cursor"]["position"].as_u64(), Some(0));

    assert_eq!(
        wire.calls.snapshot(),
        calls_before,
        "refine / sort / page / cursor must not list, stat or read anything"
    );
    assert!(
        wire.ws.find_session().expect("session").is_complete(),
        "no second walk was started"
    );
    assert_eq!(
        wire.ws.find_session().expect("session").source_id(),
        session
    );

    wire.run("find.jump", json!({ "session": session, "hit": needle }));
    wait_listing(
        wire.ws
            .column(wire.ws.active_side())
            .active()
            .file()
            .expect("file")
            .session(),
    );
    assert_eq!(
        wire.active_path(),
        vp("/data/d11"),
        "jump opens the hit's folder"
    );
    let window = wire.list_window();
    let cursor = window.cursor_index.expect("jump placed the cursor") as usize;
    assert_eq!(
        window.rows[cursor].name,
        basename(&discovery[needle].name),
        "jump by hit id lands on that hit"
    );
}

/// Equal sort keys come out in hit-id (discovery) order in both directions,
/// over the complete collected set, page after page.
#[test]
fn equal_sort_keys_are_ordered_by_hit_id_in_both_directions() {
    let mut wire = Wire::with(big_fixture(), None);
    let session = wire.start("*.txt", "/data");
    wire.wait_find();
    let discovery = wire.discovery_rows();
    let ids: Vec<(u64, String, u64)> = discovery
        .iter()
        .enumerate()
        .map(|(index, row)| (index as u64, row.name.clone(), row.size))
        .collect();

    let mut by_size_asc = ids.clone();
    by_size_asc.sort_by(|a, b| a.2.cmp(&b.2).then(a.0.cmp(&b.0)));
    let mut by_size_desc = ids.clone();
    by_size_desc.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    let reversed: Vec<_> = by_size_asc.iter().rev().cloned().collect();
    assert_ne!(
        by_size_desc, reversed,
        "fixture: ties must make descending differ from reversed ascending"
    );
    // Same-width names: lowercase text order is natural order here.
    let mut by_name = ids.clone();
    by_name.sort_by(|a, b| {
        basename(&a.1)
            .to_lowercase()
            .cmp(&basename(&b.1).to_lowercase())
            .then(a.0.cmp(&b.0))
    });

    for (sort, descending, expected) in [
        ("size", false, &by_size_asc),
        ("size", true, &by_size_desc),
        ("name", false, &by_name),
    ] {
        wire.run(
            "find.refine",
            json!({ "session": session, "sort": sort, "descending": descending }),
        );
        let expected: Vec<(u64, String)> = expected
            .iter()
            .map(|(id, path, _)| (*id, path.clone()))
            .collect();
        assert_eq!(
            all_pages(&mut wire),
            expected,
            "{sort} descending={descending} must tie-break by hit id"
        );
    }

    // `discovery` descending is the one sort whose key is the id itself.
    wire.run(
        "find.refine",
        json!({ "session": session, "sort": "discovery", "descending": true }),
    );
    let newest_first: Vec<(u64, String)> = ids
        .iter()
        .rev()
        .map(|(id, path, _)| (*id, path.clone()))
        .collect();
    assert_eq!(all_pages(&mut wire), newest_first);
}

/// Incoming hits while a search runs: an explicit sort inserts them in place
/// and the cursor stays on its hit (it moves position, not identity). A page
/// pinned to a view generation is answered from that snapshot until the view
/// changes, then refused as stale.
#[test]
fn incoming_hits_keep_the_cursor_on_its_hit_under_an_explicit_sort() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/work")
        .dir("/r")
        .file("/r/m.txt", 1)
        .file("/r/q.txt", 1)
        .dir("/r/late")
        .file("/r/late/a.txt", 1)
        .file("/r/late/b.txt", 1)
        .file("/r/late/z.txt", 1)
        .build();
    let mut wire = Wire::with(vfs, Some("/r/late"));
    wire.gate.arm();
    let session = wire.start("*.txt", "/r");
    wire.gate.wait_until_parked();

    // Only the root's own hits can be published while `/r/late` is parked.
    let deadline = Instant::now() + Duration::from_secs(10);
    let early = loop {
        let page = wire.page(json!({}));
        if u64_of(&page, "collected") >= 2 {
            break page;
        }
        assert!(Instant::now() < deadline, "root hits never published");
        std::thread::yield_now();
    };
    let early_hits = page_hits(&early);
    let m = early_hits
        .iter()
        .find(|(_, path)| path == "/r/m.txt")
        .expect("m.txt is an early hit")
        .0;

    wire.run("find.refine", json!({ "session": session, "sort": "name" }));
    wire.run("find.set_cursor", json!({ "session": session, "hit": m }));
    let before = wire.page(json!({}));
    let generation = u64_of(&before, "view_generation");
    let before_rows = page_hits(&before);
    assert_eq!(
        before["cursor"]["position"].as_u64(),
        before_rows
            .iter()
            .position(|(id, _)| *id == m)
            .map(|p| p as u64)
    );
    assert!(!before["complete"].as_bool().expect("complete flag"));

    wire.gate.release();
    wire.wait_find();

    // Pinned to the generation the caller saw: the same snapshot.
    let pinned = wire.page(json!({ "session": session, "view": generation }));
    assert_eq!(
        page_hits(&pinned),
        before_rows,
        "a pinned page is a snapshot"
    );
    assert_eq!(u64_of(&pinned, "collected"), before_rows.len() as u64);
    assert!(
        !pinned["complete"].as_bool().expect("complete flag"),
        "a snapshot that has not absorbed every hit never claims completion"
    );

    // Following the live view absorbs the late hits, sorted in place.
    let after = wire.page(json!({ "session": session }));
    let discovery = wire.discovery_rows();
    assert_eq!(u64_of(&after, "collected"), discovery.len() as u64);
    let mut expected: Vec<(u64, String)> = discovery
        .iter()
        .enumerate()
        .map(|(index, row)| (index as u64, row.name.clone()))
        .collect();
    expected.sort_by(|a, b| basename(&a.1).cmp(basename(&b.1)).then(a.0.cmp(&b.0)));
    assert_eq!(page_hits(&after), expected, "late hits are sorted in place");
    let position = expected.iter().position(|(id, _)| *id == m).unwrap() as u64;
    assert_ne!(
        Some(position),
        before["cursor"]["position"].as_u64(),
        "fixture: the late hits must sort ahead of the cursor's hit"
    );
    assert_eq!(
        after["cursor"]["hit"].as_u64(),
        Some(m),
        "cursor keeps its hit"
    );
    assert_eq!(after["cursor"]["position"].as_u64(), Some(position));
    assert_ne!(u64_of(&after, "view_generation"), generation);
    assert!(after["complete"].as_bool().expect("complete flag"));
    assert_eq!(wire.legacy_find_cursor(), m, "legacy cursor is the hit id");

    // The snapshot the caller pinned is gone now: typed refusal.
    let err = wire
        .results(json!({ "session": session, "view": generation }))
        .expect_err("an absorbed view generation is stale");
    assert_eq!(
        kind_of(&err),
        json!({ "StaleFindView": {
            "expected": generation,
            "actual": u64_of(&after, "view_generation"),
        } })
    );
}

/// A refinement changes the view generation; a page pinned to the old one is
/// refused, never answered from the new order.
#[test]
fn a_page_pinned_to_an_old_view_generation_is_refused_after_refine() {
    let mut wire = Wire::with(big_fixture(), None);
    let session = wire.start("*.txt", "/data");
    wire.wait_find();
    let first = wire.page(json!({ "session": session }));
    let generation = u64_of(&first, "view_generation");
    let again = wire.page(json!({ "session": session, "view": generation, "offset": 50 }));
    assert_eq!(u64_of(&again, "view_generation"), generation);
    assert_eq!(u64_of(&again, "offset"), 50);

    wire.run("find.refine", json!({ "session": session, "sort": "size" }));
    let err = wire
        .results(json!({ "session": session, "view": generation, "offset": 50 }))
        .expect_err("stale view generation");
    let current = u64_of(&wire.page(json!({})), "view_generation");
    assert_ne!(current, generation);
    assert_eq!(
        kind_of(&err),
        json!({ "StaleFindView": { "expected": generation, "actual": current } })
    );
}

/// "Stale reordered hit action is rejected": naming a replaced search is a
/// typed stale-session refusal for jump, cursor, refine and page — never an
/// action on the same number in the new search. An id past the session's
/// hits is refused too.
#[test]
fn hit_actions_on_a_replaced_session_are_refused() {
    let mut wire = Wire::with(big_fixture(), None);
    let old = wire.start("*.txt", "/data/d00");
    wire.wait_find();
    let new = wire.start("file0*.txt", "/data/d01");
    wire.wait_find();
    assert_ne!(old, new);
    let total = wire.discovery_rows().len() as u64;
    let path_before = wire.active_path();
    let stale = json!({ "StaleFindSession": { "expected": old, "actual": new } });

    for (id, args) in [
        ("find.jump", json!({ "session": old, "hit": 0 })),
        ("find.jump", json!({ "session": old, "index": 0 })),
        ("find.set_cursor", json!({ "session": old, "hit": 0 })),
        ("find.refine", json!({ "session": old, "filter": "x" })),
    ] {
        let err = wire.exec(id, args.clone()).expect_err("stale session");
        assert_eq!(kind_of(&err), stale, "{id} {args}");
    }
    let err = wire
        .results(json!({ "session": old }))
        .expect_err("stale session page");
    assert_eq!(kind_of(&err), stale);

    for (id, args) in [
        ("find.jump", json!({ "session": new, "hit": total })),
        ("find.set_cursor", json!({ "session": new, "hit": total })),
    ] {
        let err = wire.exec(id, args.clone()).expect_err("unknown hit");
        assert_eq!(kind_of(&err), json!("FindHitOutOfRange"), "{id} {args}");
    }
    for args in [
        json!({ "hit": 0 }),
        json!({ "session": new, "hit": 0, "index": 0 }),
        json!({ "session": new, "hti": 0 }),
    ] {
        let err = wire.exec("find.jump", args.clone()).expect_err("ambiguous");
        assert_eq!(kind_of(&err), json!("InvalidArguments"), "{args}");
    }
    assert_eq!(wire.active_path(), path_before, "no refused jump navigated");
    assert_eq!(wire.page(json!({ "session": new }))["cursor"], Value::Null);
}

/// Legacy index semantics: `find.jump {index}` and `Query::Find` keep
/// addressing the unfiltered session in discovery order, whatever the
/// refined view shows.
#[test]
fn legacy_index_jump_addresses_discovery_order_under_refinement() {
    let mut wire = Wire::with(big_fixture(), None);
    let session = wire.start("*.txt", "/data");
    wire.wait_find();
    let discovery = wire.discovery_rows();
    wire.run(
        "find.refine",
        json!({ "session": session, "filter": "file05", "sort": "name", "descending": true }),
    );
    let refined = page_hits(&wire.page(json!({})));
    let index = 3usize;
    assert_ne!(
        refined[index].1, discovery[index].name,
        "fixture: refined row 3 must differ from discovery hit 3"
    );
    assert_eq!(wire.discovery_rows(), discovery, "Query::Find is unrefined");

    wire.run("find.jump", json!({ "index": index }));
    wait_listing(
        wire.ws
            .column(wire.ws.active_side())
            .active()
            .file()
            .expect("file")
            .session(),
    );
    let target = &discovery[index].name;
    let folder = &target[..target.rfind('/').expect("hit has a folder")];
    assert_eq!(wire.active_path(), vp(folder));
    let window = wire.list_window();
    let cursor = window.cursor_index.expect("cursor") as usize;
    assert_eq!(window.rows[cursor].name, basename(&discovery[index].name));
    assert_eq!(wire.legacy_find_cursor(), index as u64);
    assert_eq!(
        wire.page(json!({}))["cursor"]["hit"].as_u64(),
        Some(index as u64),
        "the legacy jump moved the cursor to that hit id"
    );
}

/// The cursor is held by identity: a filter that hides its hit reports no
/// position, and clearing the filter finds it again.
#[test]
fn the_cursor_survives_a_filter_that_hides_its_hit() {
    let mut wire = Wire::with(big_fixture(), None);
    let session = wire.start("*.txt", "/data");
    wire.wait_find();
    let discovery = wire.discovery_rows();
    let target = discovery
        .iter()
        .position(|row| row.name.ends_with("d03/file07.txt"))
        .expect("fixture hit") as u64;
    wire.run(
        "find.set_cursor",
        json!({ "session": session, "hit": target }),
    );
    wire.run(
        "find.refine",
        json!({ "session": session, "filter": "d04" }),
    );
    let hidden = wire.page(json!({}));
    assert_eq!(hidden["cursor"]["hit"].as_u64(), Some(target));
    assert_eq!(hidden["cursor"]["position"], Value::Null);
    assert!(page_hits(&hidden).iter().all(|(id, _)| *id != target));

    wire.run("find.refine", json!({ "session": session, "sort": "size" }));
    let all = all_pages(&mut wire);
    let expected = all.iter().position(|(id, _)| *id == target).unwrap() as u64;
    let page = wire.page(json!({}));
    assert_eq!(page["cursor"]["position"].as_u64(), Some(expected));
}

/// Show in pane feeds the collected session, not the refined window.
#[test]
fn feed_with_a_filter_active_feeds_every_collected_hit() {
    let mut wire = Wire::with(big_fixture(), None);
    let session = wire.start("*.txt", "/data");
    wire.wait_find();
    let discovery = wire.discovery_rows();
    wire.run(
        "find.refine",
        json!({ "session": session, "filter": "needle", "sort": "size" }),
    );
    assert_eq!(u64_of(&wire.page(json!({})), "filtered"), 1);

    wire.run("find.feed_to_listbox", Value::Null);
    let fed = wire.list_window();
    assert_eq!(fed.total, discovery.len() as u64, "every collected hit");
    let names: Vec<&str> = fed.rows.iter().map(|row| row.name.as_str()).collect();
    let expected: Vec<&str> = discovery.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, expected, "in discovery order, unfiltered");
}
