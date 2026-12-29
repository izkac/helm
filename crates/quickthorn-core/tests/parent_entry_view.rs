//! Parent-entry view contract (pane-parent-entry task 1.3).
//!
//! These tests are red until the view emits the pinned `..` row. They go
//! through `Workspace` / `Query::ListWindow` so cursor landings and find
//! windows are the ones the panes poll.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, Command, PaneSide, Query, QueryResult, WindowResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, SortDirection,
    SortKey, Workspace,
};
use quickthorn_testkit::{FakeVfs, TestClock};
use quickthorn_vfs::{DeleteMode, MountTable, VPath, VfsProvider, WatchEvent, WatchEventKind};
use serde_json::{json, Value};

const DOCS: &str = "/docs";
const OTHER: &str = "/other";

struct Panel {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid fixture path")
}

fn content_fixture() -> FakeVfs {
    // Sizes and extensions disagree with name order, so a sort that only
    // looks sorted by accident cannot hide a parent row that moved.
    FakeVfs::builder()
        .dir("/")
        .dir(DOCS)
        .dir("/docs/nest")
        .file("/docs/nest/inside.txt", 1)
        .file("/docs/alpha.txt", 30)
        .file("/docs/bravo.dat", 10)
        .file("/docs/mid.log", 20)
        .dir(OTHER)
        .file("/other/keep.txt", 1)
        .build()
}

fn file_ext(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((_, ext)) => ext,
        None => "",
    }
}

fn content_names(key: SortKey, direction: SortDirection) -> Vec<&'static str> {
    let mut files = ["alpha.txt", "bravo.dat", "mid.log"];
    let size = |name: &str| match name {
        "alpha.txt" => 30u64,
        "bravo.dat" => 10,
        "mid.log" => 20,
        _ => 0,
    };
    let ext = file_ext;
    files.sort_by(|left, right| {
        let primary = match key {
            SortKey::Name => left.cmp(right),
            SortKey::Ext => ext(left).cmp(ext(right)),
            SortKey::Size => size(left).cmp(&size(right)),
            // FakeVfs reports no mtime, so every comparison ties.
            SortKey::Mtime => std::cmp::Ordering::Equal,
        };
        let directed = match direction {
            SortDirection::Asc => primary,
            SortDirection::Desc => primary.reverse(),
        };
        if key == SortKey::Name || directed != std::cmp::Ordering::Equal {
            directed
        } else {
            left.cmp(right)
        }
    });
    let mut names = vec!["nest"];
    names.extend(files);
    names
}

fn wait_listed(ws: &Workspace) {
    let deadline = Instant::now() + Duration::from_secs(30);
    for side in [PaneSide::Left, PaneSide::Right] {
        let Some(file) = ws.column(side).active().file().ok() else {
            continue;
        };
        while !file.session().is_complete() {
            assert!(Instant::now() < deadline, "listing never completed");
            std::thread::yield_now();
        }
    }
}

fn attach_engine(ws: &mut Workspace, vfs: &Arc<FakeVfs>) {
    let provider = Arc::clone(vfs) as Arc<dyn VfsProvider + Send + Sync>;
    let engine = quickthorn_ops::Engine::new(provider, ws.job_event_sink());
    ws.attach_engine(Arc::new(engine));
}

impl Panel {
    fn open(vfs: FakeVfs, left: &str) -> Self {
        let vfs = Arc::new(vfs);
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let ws = Workspace::new(mounts, vp(left), vp(OTHER)).expect("workspace opens");
        wait_listed(&ws);
        Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
        }
    }

    fn open_clock(vfs: Arc<FakeVfs>, clock: &TestClock, left: &str) -> Self {
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let ws = Workspace::new_with_clock(mounts, vp(left), vp(OTHER), Arc::new(clock.clone()))
            .expect("workspace opens");
        wait_listed(&ws);
        Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
        }
    }

    fn tab(&self) -> quickthorn_api::TabId {
        self.ws.column(PaneSide::Left).active().id()
    }

    fn window_at(&mut self, offset: u64, len: u32) -> WindowResult {
        let tab = self.tab();
        match handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            Query::ListWindow { tab, offset, len },
        )
        .expect("list window")
        {
            QueryResult::Window(window) => window,
            other => panic!("expected a window, got {other:?}"),
        }
    }

    fn window(&mut self) -> WindowResult {
        self.window_at(0, u32::MAX)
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

    fn path(&self) -> VPath {
        self.ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file tab")
            .path()
            .clone()
    }

    fn cursor_to(&mut self, index: u64) {
        self.exec("cursor.to", json!({ "index": index }))
            .unwrap_or_else(|error| panic!("cursor.to {index} failed: {error:?}"));
    }

    fn job_state(&mut self, job: quickthorn_api::JobId) -> Option<quickthorn_api::JobState> {
        match handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            Query::Job { job },
        )
        .expect("job query")
        {
            QueryResult::Job(Some(info)) => Some(info.state),
            QueryResult::Job(None) => None,
            other => panic!("expected a job, got {other:?}"),
        }
    }
}

fn index_of(window: &WindowResult, name: &str) -> u64 {
    window
        .rows
        .iter()
        .position(|row| row.name == name)
        .unwrap_or_else(|| {
            panic!(
                "fixture row {name} must be visible, saw {:?}",
                names(window)
            )
        }) as u64
}

fn names(window: &WindowResult) -> Vec<&str> {
    window.rows.iter().map(|row| row.name.as_str()).collect()
}

fn parent_gap(window: &WindowResult) -> Option<String> {
    let lead = window.rows.first();
    let pinned = window.has_parent_entry
        && lead.is_some_and(|row| row.is_parent && row.name == ".." && row.entry_token.is_none());
    let content_ok = window
        .rows
        .iter()
        .skip(1)
        .all(|row| !row.is_parent && row.entry_token.is_some());
    if pinned && content_ok {
        None
    } else {
        Some(format!(
            "has_parent_entry={} total={} rows={:?}",
            window.has_parent_entry,
            window.total,
            names(window)
        ))
    }
}

fn cursor_name(window: &WindowResult) -> Option<&str> {
    window
        .cursor_index
        .and_then(|index| window.rows.get(index as usize))
        .map(|row| row.name.as_str())
}

#[test]
fn non_root_window_pins_parent_and_counts_content_only() {
    let mut panel = Panel::open(content_fixture(), DOCS);
    let full = panel.window();
    let expected = content_names(SortKey::Name, SortDirection::Asc);
    let shifted = panel.window_at(1, 2);
    let content_at_offset = full.rows.get(1).map(|row| row.name.as_str());
    assert!(
        parent_gap(&full).is_none()
            && full.total == expected.len() as u64
            && names(&full)[1..] == expected
            && shifted.has_parent_entry
            && shifted.total == full.total
            && shifted.rows.first().map(|row| row.name.as_str()) == content_at_offset
            && shifted.rows.first().is_some_and(|row| !row.is_parent),
        "full {:?} shifted {:?} has_parent_entry={} total={} expected {expected:?}",
        names(&full),
        names(&shifted),
        shifted.has_parent_entry,
        shifted.total
    );
}

#[test]
fn parent_stays_at_view_index_zero_under_every_sort() {
    let mut panel = Panel::open(content_fixture(), DOCS);
    let mut problems = Vec::new();
    for key in [SortKey::Name, SortKey::Ext, SortKey::Size, SortKey::Mtime] {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            panel.ws.set_sort(key, direction).expect("sort");
            let window = panel.window();
            let expected = content_names(key, direction);
            let got: Vec<&str> = names(&window).into_iter().skip(1).collect();
            if parent_gap(&window).is_some()
                || window.total != expected.len() as u64
                || got != expected
            {
                problems.push(format!(
                    "{key:?} {direction:?}: total={} lead={:?} content={got:?} expected={expected:?}",
                    window.total,
                    window.rows.first().map(|row| row.name.as_str()),
                    ));
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn namespace_root_has_no_parent_entry() {
    let mut panel = Panel::open(content_fixture(), "/");
    let root = panel.window();
    let root_clean = !root.has_parent_entry && root.rows.iter().all(|row| !row.is_parent);
    panel.cursor_to(index_of(&root, "docs"));
    panel.ws.enter().expect("enter docs");
    wait_listed(&panel.ws);
    let child = panel.window();
    assert!(
        root_clean && parent_gap(&child).is_none() && panel.path() == vp(DOCS),
        "root has_parent={} names={:?}; child {:?}",
        root.has_parent_entry,
        names(&root),
        parent_gap(&child)
    );
}

#[test]
fn archive_root_parent_matches_nav_parent() {
    let member = "readme.txt";
    let zip_bytes = fixture_zip(member, b"hello-from-zip");
    let vfs = FakeVfs::builder()
        .dir("/data")
        .file_with_content("/data/backup.zip", zip_bytes)
        .dir(OTHER)
        .build();
    let mut via_parent = Panel::open(vfs, "/data");
    let mut via_activate = Panel::open(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/backup.zip", fixture_zip(member, b"hello-from-zip"))
            .dir(OTHER)
            .build(),
        "/data",
    );
    enter_zip(&mut via_parent);
    enter_zip(&mut via_activate);
    let archive = via_activate.window();
    let zip = vp("/data/backup.zip");
    let parent_was_mounted = archive_mounted(&via_parent.ws, &zip);
    let activate_was_mounted = archive_mounted(&via_activate.ws, &zip);
    via_parent.ws.parent().expect("nav.parent");
    wait_listed(&via_parent.ws);
    via_activate.cursor_to(0);
    let activated = via_activate.exec("file.activate", json!(null));
    wait_listed(&via_activate.ws);
    let parent_still_mounted = archive_mounted(&via_parent.ws, &zip);
    let activate_still_mounted = archive_mounted(&via_activate.ws, &zip);
    assert!(
        parent_gap(&archive).is_none()
            && parent_was_mounted
            && activate_was_mounted
            && activated.is_ok()
            && via_activate.path() == via_parent.path()
            && via_activate.path() == vp("/data")
            && !parent_still_mounted
            && !activate_still_mounted,
        "archive {:?} activate={activated:?} activate_path={} parent_path={} parent_mounted {parent_was_mounted}->{parent_still_mounted} activate_mounted {activate_was_mounted}->{activate_still_mounted}",
        parent_gap(&archive),
        via_activate.path(),
        via_parent.path()
    );
}

/// Exact mount point: resolve's provider-relative path is `/`, the same check
/// `parent_from_archive_root_unmounts_when_unused` uses.
fn archive_mounted(ws: &Workspace, path: &VPath) -> bool {
    match ws.mounted_provider().resolve(path) {
        Ok((_, relative)) => relative.segments().is_empty(),
        Err(_) => false,
    }
}

fn enter_zip(panel: &mut Panel) {
    let window = panel.window();
    panel.cursor_to(index_of(&window, "backup.zip"));
    panel.ws.enter().expect("enter zip");
    wait_listed(&panel.ws);
}

fn fixture_zip(member_name: &str, member_bytes: &[u8]) -> Vec<u8> {
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file(member_name, opts).expect("start member");
        zip.write_all(member_bytes).expect("write member");
        zip.finish().expect("finish zip");
    }
    cursor.into_inner()
}

#[test]
fn filter_keeps_the_parent_entry() {
    let mut panel = Panel::open(content_fixture(), DOCS);
    panel.ws.quick_filter("zzz-no-such").expect("filter");
    let empty = panel.window();
    panel.ws.quick_filter("alpha").expect("filter");
    let partial = panel.window();
    let partial_content: Vec<&str> = names(&partial).into_iter().skip(1).collect();
    assert!(
        empty.has_parent_entry
            && empty.total == 0
            && names(&empty) == [".."]
            && empty.rows.first().is_some_and(|row| row.is_parent)
            && partial.has_parent_entry
            && partial.total == 1
            && partial_content == ["alpha.txt"],
        "empty {:?} partial {:?}",
        names(&empty),
        names(&partial)
    );
}

#[test]
fn watch_and_rescan_keep_parent_without_an_entry_id() {
    let vfs = Arc::new(content_fixture());
    let script = vfs.watch_script(&vp(DOCS));
    let clock = TestClock::new(Duration::ZERO);
    let mut panel = Panel::open_clock(Arc::clone(&vfs), &clock, DOCS);
    let mut problems = Vec::new();
    if let Some(gap) = parent_gap(&panel.window()) {
        problems.push(format!("before watch: {gap}"));
    }
    vfs.mkdir(&vp("/docs/aaa-new")).expect("mkdir");
    script.emit(WatchEvent {
        path: vp("/docs/aaa-new"),
        kind: WatchEventKind::Created,
    });
    poll_watch(
        &clock,
        || names(&panel.window()).contains(&"aaa-new"),
        "created name aaa-new to appear",
    );
    let created = panel.window();
    if parent_gap(&created).is_some() || !names(&created).contains(&"aaa-new") {
        problems.push(format!("after create: {:?}", names(&created)));
    }
    if created
        .rows
        .first()
        .is_some_and(|row| row.name == "aaa-new")
    {
        problems.push("created entry took view index 0".to_owned());
    }
    vfs.delete(&vp("/docs/aaa-new"), DeleteMode::Single)
        .expect("delete");
    script.emit(WatchEvent {
        path: vp("/docs/aaa-new"),
        kind: WatchEventKind::Deleted,
    });
    poll_watch(
        &clock,
        || !names(&panel.window()).contains(&"aaa-new"),
        "removed name aaa-new to disappear",
    );
    let removed = panel.window();
    if parent_gap(&removed).is_some() || names(&removed).contains(&"aaa-new") {
        problems.push(format!("after delete: {:?}", names(&removed)));
    }
    let epoch = panel
        .ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file tab")
        .session()
        .generation();
    script.emit(WatchEvent {
        path: vp(DOCS),
        kind: WatchEventKind::Rescan,
    });
    poll_watch(
        &clock,
        || {
            panel
                .ws
                .column(PaneSide::Left)
                .active()
                .file()
                .expect("file tab")
                .session()
                .generation()
                != epoch
        },
        "rescan to change the enumeration epoch",
    );
    let rescanned = panel.window();
    let session = panel
        .ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file tab")
        .session();
    if let Some(gap) = parent_gap(&rescanned) {
        problems.push(format!("after rescan: {gap}"));
    }
    let total = session.query_window(0, 0).total;
    for index in 0..total {
        if let Some(id) = session.id_at(index) {
            if session.entry(id).is_some_and(|row| row.name == "..") {
                problems.push(format!("content index {index} is a stored '..' row"));
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

/// Advance the test clock past the watch debounce, then poll until `ready`.
/// A late worker can stamp its batch after the first step, so a failed poll
/// steps the clock again. The attempt cap is the failure, not a fixed sleep.
fn poll_watch(clock: &TestClock, mut ready: impl FnMut() -> bool, what: &str) {
    const ATTEMPTS: u32 = 2_000;
    clock.advance(Duration::from_millis(100));
    for attempt in 0..ATTEMPTS {
        if ready() {
            return;
        }
        if attempt % 25 == 24 {
            clock.advance(Duration::from_millis(100));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("{what} did not hold after {ATTEMPTS} polls");
}

#[test]
fn cursor_up_from_first_content_lands_on_parent() {
    let mut panel = Panel::open(content_fixture(), DOCS);
    let first = panel
        .window()
        .rows
        .iter()
        .position(|row| !row.is_parent)
        .expect("content row") as u64;
    panel.cursor_to(first);
    panel.exec("cursor.up", json!(null)).expect("cursor.up");
    let window = panel.window();
    let on_parent = window.cursor_index.is_some_and(|index| {
        window
            .rows
            .get(index as usize)
            .is_some_and(|row| row.is_parent && row.name == "..")
    });
    assert!(
        on_parent,
        "cursor {:?} rows {:?}",
        window.cursor_index,
        names(&window)
    );
}

#[test]
fn entering_a_directory_lands_on_the_parent_entry() {
    let mut panel = Panel::open(content_fixture(), DOCS);
    let nest = index_of(&panel.window(), "nest");
    panel.cursor_to(nest);
    panel.ws.enter().expect("enter nest");
    wait_listed(&panel.ws);
    let window = panel.window();
    assert!(
        panel.path() == vp("/docs/nest")
            && window.cursor_index == Some(0)
            && parent_gap(&window).is_none(),
        "path={} cursor={:?} {:?}",
        panel.path(),
        window.cursor_index,
        parent_gap(&window)
    );
}

#[test]
fn nav_parent_lands_on_the_exited_directory_by_name() {
    let mut panel = Panel::open(content_fixture(), DOCS);
    let nest = index_of(&panel.window(), "nest");
    panel.cursor_to(nest);
    panel.ws.enter().expect("enter nest");
    wait_listed(&panel.ws);
    panel.ws.parent().expect("nav.parent");
    wait_listed(&panel.ws);
    let window = panel.window();
    assert!(
        panel.path() == vp(DOCS)
            && cursor_name(&window) == Some("nest")
            && parent_gap(&window).is_none(),
        "path={} cursor={:?} {:?}",
        panel.path(),
        cursor_name(&window),
        parent_gap(&window)
    );
}

#[test]
fn cursor_commands_address_view_indexes() {
    let mut panel = Panel::open(content_fixture(), DOCS);
    let expected = content_names(SortKey::Name, SortDirection::Asc);
    panel
        .exec("cursor.first", json!(null))
        .expect("cursor.first");
    let home = panel.window();
    panel.exec("cursor.last", json!(null)).expect("cursor.last");
    let end = panel.window();
    let to_end = panel.exec("cursor.to", json!({ "index": end.total }));
    let landed = panel.window();
    panel
        .exec("cursor.page_up", json!({ "rows": 50 }))
        .expect("page up");
    let paged = panel.window();
    panel.exec("cursor.down", json!(null)).expect("cursor.down");
    let down = panel.window();
    let home_parent = home.cursor_index == Some(0) && parent_gap(&home).is_none();
    let end_on_last =
        end.cursor_index == Some(end.total) && cursor_name(&end) == expected.last().copied();
    let page_parent = paged.cursor_index.is_some_and(|index| {
        paged
            .rows
            .get(index as usize)
            .is_some_and(|row| row.is_parent)
    });
    let down_on_first_content = cursor_name(&down) == expected.first().copied();
    assert!(
        home_parent
            && end_on_last
            && to_end.is_ok()
            && cursor_name(&landed) == expected.last().copied()
            && page_parent
            && down_on_first_content,
        "home={:?} end_index={:?} total={} to_end={to_end:?} landed={:?} paged={:?} down={:?}",
        cursor_name(&home),
        end.cursor_index,
        end.total,
        cursor_name(&landed),
        cursor_name(&paged),
        cursor_name(&down)
    );
}

#[test]
fn activating_the_parent_entry_matches_nav_parent() {
    let mut via_parent = Panel::open(content_fixture(), DOCS);
    let mut via_activate = Panel::open(content_fixture(), DOCS);
    let before = via_activate.window();
    via_parent.ws.parent().expect("nav.parent");
    wait_listed(&via_parent.ws);
    via_activate.cursor_to(0);
    let activated = via_activate.exec("file.activate", json!(null));
    wait_listed(&via_activate.ws);
    let activate_window = via_activate.window();
    assert!(
        parent_gap(&before).is_none()
            && activated.is_ok()
            && via_activate.path() == via_parent.path()
            && cursor_name(&activate_window) == cursor_name(&via_parent.window()),
        "before {:?} activate={activated:?} activate_path={} parent_path={} cursors {:?} / {:?}",
        parent_gap(&before),
        via_activate.path(),
        via_parent.path(),
        cursor_name(&activate_window),
        cursor_name(&via_parent.window())
    );
}

#[test]
fn rename_reveal_keeps_parent_at_index_zero() {
    let vfs = Arc::new(content_fixture());
    let script = vfs.watch_script(&vp(DOCS));
    let clock = TestClock::new(Duration::ZERO);
    let mut panel = Panel::open_clock(Arc::clone(&vfs), &clock, DOCS);
    attach_engine(&mut panel.ws, &vfs);
    let alpha = index_of(&panel.window(), "alpha.txt");
    panel.cursor_to(alpha);
    let renamed = panel.exec("file.rename", json!({ "name": "zed.txt" }));
    let job = match &renamed {
        Ok(Some(QueryResult::JobQueued(id))) => Some(*id),
        _ => None,
    };
    // Query::Job does not reconcile, so the cursor rule stays pending until
    // the rename's own Created/Deleted events have landed and the next
    // list-window poll applies them. A Rescan would bump the epoch and drop
    // that rule before the parent assertion could see it.
    let completed = job.is_some_and(|id| {
        wait_briefly(|| {
            panel
                .job_state(id)
                .is_some_and(|state| state == quickthorn_api::JobState::Completed)
        })
    });
    script.emit(WatchEvent {
        path: vp("/docs/zed.txt"),
        kind: WatchEventKind::Created,
    });
    script.emit(WatchEvent {
        path: vp("/docs/alpha.txt"),
        kind: WatchEventKind::Deleted,
    });
    poll_watch(
        &clock,
        || {
            let window = panel.window();
            let listed = names(&window);
            listed.contains(&"zed.txt") && !listed.contains(&"alpha.txt")
        },
        "rename reveal to list zed.txt and drop alpha.txt",
    );
    let window = panel.window();
    assert!(
        renamed.is_ok()
            && completed
            && parent_gap(&window).is_none()
            && cursor_name(&window) == Some("zed.txt")
            && names(&window).contains(&"zed.txt")
            && !names(&window).contains(&"alpha.txt"),
        "renamed={renamed:?} completed={completed} cursor={:?} rows={:?} {:?}",
        cursor_name(&window),
        names(&window),
        parent_gap(&window)
    );
}

fn wait_briefly(mut ready: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if ready() {
            return true;
        }
        std::thread::yield_now();
    }
    false
}

#[test]
fn find_results_omit_the_parent_entry() {
    let mut panel = Panel::open(content_fixture(), DOCS);
    let directory = panel.window();
    let started = panel.exec(
        "find.start",
        json!({ "name": "alpha.txt", "root": "/docs" }),
    );
    if let Some(session) = panel.ws.find_session() {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
    }
    let fed = panel.exec("find.feed_to_listbox", json!(null));
    let hits = panel.window();
    let hit_names = names(&hits);
    assert!(
        parent_gap(&directory).is_none()
            && started.is_ok()
            && fed.is_ok()
            && !hits.has_parent_entry
            && hits.rows.iter().all(|row| !row.is_parent)
            && hit_names.iter().any(|name| name.contains("alpha.txt")),
        "directory {:?} started={started:?} fed={fed:?} hits={hit_names:?}",
        parent_gap(&directory)
    );
}

/// A fed find window is the find session's window. The search root here is
/// not a namespace root, so the directory splice is live: if that splice ran
/// for the fed pane, view index 0 would be the parent entry.
#[test]
fn fed_non_root_find_window_has_no_parent_entry() {
    let mut panel = Panel::open(content_fixture(), DOCS);
    let directory = panel.window();
    assert!(
        parent_gap(&directory).is_none(),
        "search root {DOCS} is not a namespace root: {:?}",
        parent_gap(&directory)
    );
    panel
        .exec("find.start", json!({ "name": "*", "root": DOCS }))
        .expect("find");
    if let Some(session) = panel.ws.find_session() {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
    }
    panel
        .exec("find.feed_to_listbox", json!(null))
        .expect("feed");
    let hits = panel.window();
    assert!(
        !hits.has_parent_entry && hits.rows.iter().all(|row| !row.is_parent) && hits.total > 0,
        "fed window of a non-root search must stay content-only, got {:?}",
        names(&hits)
    );
}
