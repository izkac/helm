//! Keyboard range-session contract: inclusive Shift navigation, reversal,
//! Ctrl+Shift baseline preservation, offscreen pages, boundaries, and
//! sort/filter/rescan races. Driven through `Command::Execute`.
#![allow(clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Command, PaneSide, SortDirection, SortKey, WindowResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, Registry, Resolution, Workspace,
};
use quickthorn_testkit::{FakeVfs, TestClock};
use quickthorn_vfs::{MountTable, VPath, VfsProvider, WatchEvent, WatchEventKind};
use serde_json::{json, Value};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid fixture path")
}

fn wait_complete(workspace: &Workspace) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session()
        .is_complete()
    {
        assert!(Instant::now() < deadline, "left listing never completed");
        std::thread::yield_now();
    }
}

fn open_workspace(vfs: FakeVfs) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    let workspace = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace opens");
    wait_complete(&workspace);
    workspace
}

fn range_fixture() -> FakeVfs {
    // Name order and size order genuinely disagree so a sort-race cannot
    // keep the same neighbour by coincidence.
    FakeVfs::builder()
        .dir("/left")
        .dir("/right")
        .file("/left/alpha.txt", 50)
        .file("/left/bravo.txt", 10)
        .file("/left/charlie.txt", 30)
        .file("/left/delta.txt", 20)
        .file("/left/echo.txt", 40)
        .file("/left/foxtrot.txt", 15)
        .file("/left/golf.txt", 25)
        .file("/left/hotel.txt", 5)
        .build()
}

fn window(workspace: &Workspace) -> WindowResult {
    workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, u32::MAX)
}

fn visible_names(workspace: &Workspace) -> Vec<String> {
    window(workspace)
        .rows
        .iter()
        .map(|row| row.name.clone())
        .collect()
}

fn index_of(workspace: &Workspace, name: &str) -> u64 {
    window(workspace)
        .rows
        .iter()
        .position(|row| row.name == name)
        .unwrap_or_else(|| panic!("fixture row {name:?} must be visible")) as u64
}

fn selected_names(workspace: &Workspace) -> BTreeSet<String> {
    let tab = workspace.column(PaneSide::Left).active();
    tab.file()
        .expect("file fixture")
        .selection()
        .iter()
        .filter_map(|&id| {
            tab.file()
                .expect("file fixture")
                .session()
                .entry(id)
                .map(|row| row.name)
        })
        .collect()
}

fn cursor_name(workspace: &Workspace) -> Option<String> {
    let window = window(workspace);
    window
        .cursor_index
        .and_then(|index| window.rows.get(index as usize))
        .map(|row| row.name.clone())
}

fn names<I, S>(slice: I) -> BTreeSet<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    slice
        .into_iter()
        .map(|name| name.as_ref().to_owned())
        .collect()
}

fn names_slice(order: &[String], start: usize, end_inclusive: usize) -> BTreeSet<String> {
    names(&order[start..=end_inclusive])
}

fn exec(workspace: &mut Workspace, registry: &Registry<Workspace>, id: &str, args: Value) {
    handle_command(
        workspace,
        registry,
        Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        },
    )
    .unwrap_or_else(|error| panic!("{id} Execute must succeed, got {error:?}"));
}

fn cursor_to(workspace: &mut Workspace, registry: &Registry<Workspace>, name: &str) {
    exec(
        workspace,
        registry,
        "cursor.to",
        json!({ "index": index_of(workspace, name) }),
    );
}

/// Inclusive Shift+Down, then an offscreen page step, then reversal around
/// the original anchor.
#[test]
fn extend_and_reverse_offscreen_page_range() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(range_fixture());
    let order = visible_names(&workspace);
    let page = 3_u32;
    assert!(
        (page as usize) < order.len(),
        "fixture must be larger than the page so the page step includes offscreen rows"
    );
    let anchor = &order[1];
    cursor_to(&mut workspace, &registry, anchor);

    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    let after_down = selected_names(&workspace);
    let down_cursor = cursor_name(&workspace).expect("cursor after range down");
    let down_end = order
        .iter()
        .position(|name| name == &down_cursor)
        .expect("range-down cursor stays in the fixture");
    assert_eq!(after_down, names_slice(&order, 1, down_end));
    assert_eq!(down_cursor, order[2], "one Shift+Down step from the anchor");

    exec(
        &mut workspace,
        &registry,
        "select.range_page_down",
        json!({ "additive": false, "rows": page }),
    );
    let after_page = selected_names(&workspace);
    let page_cursor = cursor_name(&workspace).expect("cursor after page range");
    let page_end = order
        .iter()
        .position(|name| name == &page_cursor)
        .expect("page cursor stays in the fixture");
    assert!(
        page_end > down_end,
        "page step must move past the previous cursor"
    );
    assert_eq!(after_page, names_slice(&order, 1, page_end));
    assert!(
        page_end > page as usize,
        "the inclusive range must cover more rows than the rendered page"
    );

    exec(
        &mut workspace,
        &registry,
        "select.range_page_up",
        json!({ "additive": false, "rows": page }),
    );
    let after_reverse = selected_names(&workspace);
    let reverse_cursor = cursor_name(&workspace).expect("cursor after reverse");
    let reverse_end = order
        .iter()
        .position(|name| name == &reverse_cursor)
        .expect("reversed cursor stays in the fixture");
    assert_eq!(after_reverse, names_slice(&order, 1, reverse_end));
    assert!(
        reverse_end < page_end,
        "Shift+PageUp must contract the range rather than keep the page-down extent"
    );
    assert!(
        after_reverse.contains(anchor),
        "the original anchor must remain marked through reversal"
    );
    assert_eq!(reverse_cursor, order[reverse_end]);
}

/// UX-13 (Total Commander behaviour): the shipped Shift+Down / Shift+Up
/// chords keep Insert/Space marks made before the gesture — they extend and
/// contract the range around them instead of replacing the selection.
#[test]
fn default_shift_chords_keep_insert_marks() {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("default keymap");
    let press = |workspace: &mut Workspace, chord: &str| {
        let parsed = chord.parse().expect("chord parses");
        match keymap.resolver().feed(parsed) {
            Resolution::Command { id, args } => exec(workspace, &registry, &id, args),
            other => panic!("{chord} must resolve to a command, got {other:?}"),
        }
    };
    let mut workspace = open_workspace(range_fixture());
    let order = visible_names(&workspace);
    let marked = order[1].clone();
    cursor_to(&mut workspace, &registry, &marked);
    press(&mut workspace, "Insert");
    assert_eq!(selected_names(&workspace), names([&marked]));
    cursor_to(&mut workspace, &registry, &order[4]);

    press(&mut workspace, "Shift+Down");
    press(&mut workspace, "Shift+Down");
    let mut expected = names_slice(&order, 4, 6);
    expected.insert(marked.clone());
    assert_eq!(
        selected_names(&workspace),
        expected,
        "Shift+Down must add the range and keep the Insert mark"
    );

    press(&mut workspace, "Shift+Up");
    let mut contracted = names_slice(&order, 4, 5);
    contracted.insert(marked);
    assert_eq!(
        selected_names(&workspace),
        contracted,
        "reversing the Shift range contracts it and still keeps the Insert mark"
    );
}

/// Ctrl+Shift adds the inclusive range onto marks captured before the gesture;
/// reversing must not erase those earlier marks.
#[test]
fn additive_range_preserves_baseline_on_reversal() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(range_fixture());
    let order = visible_names(&workspace);
    let baseline_name = &order[1];
    let anchor = &order[3];
    let baseline_index = index_of(&workspace, baseline_name);
    exec(
        &mut workspace,
        &registry,
        "select.toggle_at",
        json!({ "index": baseline_index }),
    );
    assert_eq!(selected_names(&workspace), names([baseline_name]));
    cursor_to(&mut workspace, &registry, anchor);

    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": true }),
    );
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": true }),
    );
    let extended = selected_names(&workspace);
    assert!(
        extended.contains(baseline_name.as_str()),
        "additive range must keep the pre-gesture mark"
    );
    assert!(extended.contains(anchor.as_str()));

    exec(
        &mut workspace,
        &registry,
        "select.range_up",
        json!({ "additive": true }),
    );
    let reversed = selected_names(&workspace);
    assert!(
        reversed.contains(baseline_name.as_str()),
        "reversing an additive range must not erase the pre-gesture mark"
    );
    assert!(
        reversed.contains(anchor.as_str()),
        "the range anchor stays marked while the extent contracts"
    );
    let far = &order[5];
    assert!(
        !reversed.contains(far.as_str()),
        "contraction must drop range-only marks that are no longer in the extent"
    );
}

/// Non-additive ranges replace visible marks and keep filtered-out marks.
#[test]
fn non_additive_range_replaces_visible_and_preserves_hidden() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .file("/left/alpha.txt", 1)
            .file("/left/bravo.txt", 1)
            .file("/left/charlie.txt", 1)
            .file("/left/hidden.log", 1)
            .build(),
    );
    let hidden = "hidden.log";
    let hidden_index = index_of(&workspace, hidden);
    exec(
        &mut workspace,
        &registry,
        "select.toggle_at",
        json!({ "index": hidden_index }),
    );
    workspace
        .quick_filter("txt")
        .expect("hide the log while leaving the txt files visible");
    let visible: Vec<String> = window(&workspace)
        .rows
        .iter()
        .filter(|row| !row.is_parent)
        .map(|row| row.name.clone())
        .collect();
    assert!(
        visible.iter().all(|name| name.contains("txt")),
        "filter must hide the log"
    );
    let outsider = visible
        .iter()
        .find(|name| name.as_str() == "alpha.txt")
        .expect("alpha stays visible")
        .clone();
    let outsider_index = index_of(&workspace, &outsider);
    exec(
        &mut workspace,
        &registry,
        "select.toggle_at",
        json!({ "index": outsider_index }),
    );
    let anchor = visible
        .iter()
        .find(|name| name.as_str() == "bravo.txt")
        .expect("bravo stays visible")
        .clone();
    cursor_to(&mut workspace, &registry, &anchor);
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );

    workspace.quick_filter("").expect("clear filter");
    let selected = selected_names(&workspace);
    assert!(
        selected.contains(hidden),
        "a filtered-out mark must survive a non-additive range"
    );
    assert!(
        !selected.contains(&outsider),
        "a visible outsider must be replaced by the new range"
    );
    assert!(
        selected.contains(&anchor),
        "the range itself must be marked"
    );
}

/// Empty view and a later sort/rescan refuse stale range intent: nothing
/// unrelated is selected, and the next valid gesture starts a fresh anchor.
#[test]
fn empty_view_and_sort_refuse_stale_range_intent() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(range_fixture());
    let order = visible_names(&workspace);
    let anchor = &order[1];
    cursor_to(&mut workspace, &registry, anchor);
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    let before_empty = selected_names(&workspace);
    assert_eq!(
        before_empty,
        names([&order[1], &order[2], &order[3]]),
        "two Shift+Down steps from the fixture's second row"
    );

    workspace
        .quick_filter("no-such-entry-zzz")
        .expect("empty the view");
    assert_eq!(window(&workspace).total, 0);
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    assert_eq!(
        selected_names(&workspace),
        before_empty,
        "an empty view must mutate nothing"
    );

    workspace.quick_filter("").expect("restore the view");
    cursor_to(&mut workspace, &registry, &order[3]);
    workspace
        .apply_sort(SortKey::Size, Some(SortDirection::Asc))
        .expect("sort by size");
    let size_order = visible_names(&workspace);
    assert_ne!(
        size_order, order,
        "size order must differ from name order so a stale name-index is visible"
    );
    let cursor_after_sort = cursor_name(&workspace).expect("cursor rebinds across sort");
    let cursor_at = size_order
        .iter()
        .position(|name| name == &cursor_after_sort)
        .expect("rebinding cursor is in the sorted view");
    let next = size_order
        .get(cursor_at + 1)
        .expect("cursor is not on the last row so a fresh down step has a neighbour");
    let stale_neighbour = &order[4];
    assert_ne!(
        next, stale_neighbour,
        "the sorted neighbour must differ from the next name-order row"
    );

    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    let after_sort = selected_names(&workspace);
    assert_eq!(
        after_sort,
        names([&cursor_after_sort, next]),
        "a sort must end the range session so the next gesture uses a fresh anchor"
    );
    assert!(
        !after_sort.contains(stale_neighbour.as_str()),
        "stale name-order continuation must not mark an unrelated row"
    );
}

/// Plain cursor movement and the pointer `select.range_to` command end the
/// keyboard range session, so the next Shift step starts a new anchor.
#[test]
fn plain_cursor_and_pointer_range_end_the_keyboard_session() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(range_fixture());
    let order = visible_names(&workspace);
    cursor_to(&mut workspace, &registry, &order[1]);
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    assert_eq!(
        selected_names(&workspace),
        names([&order[1], &order[2], &order[3]])
    );

    exec(&mut workspace, &registry, "cursor.down", Value::Null);
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    let after_cursor = selected_names(&workspace);
    let fresh_cursor = cursor_name(&workspace).expect("fresh range cursor");
    assert_eq!(
        after_cursor,
        names([&order[4], &fresh_cursor]),
        "plain cursor.down must end the session so Shift+Down starts at the new row"
    );
    assert!(
        !after_cursor.contains(order[1].as_str()),
        "the previous keyboard anchor must not remain the extent origin"
    );

    cursor_to(&mut workspace, &registry, &order[1]);
    let pointer_target = index_of(&workspace, &order[3]);
    exec(
        &mut workspace,
        &registry,
        "select.range_to",
        json!({ "index": pointer_target, "additive": false }),
    );
    assert_eq!(
        selected_names(&workspace),
        names([&order[1], &order[2], &order[3]]),
        "pointer range_to must keep working"
    );
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    let after_pointer = selected_names(&workspace);
    assert!(
        !after_pointer.contains(order[1].as_str()),
        "a pointer range must end the keyboard session rather than extend from its original click"
    );
}

/// Page ranges clamp at the last selectable row; Home/End jump to the
/// ends; a missing `rows` argument degrades to one row.
#[test]
fn range_boundaries_clamp_and_page_args_default_to_one_row() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(range_fixture());
    let order = visible_names(&workspace);
    assert!(
        window(&workspace)
            .rows
            .first()
            .is_some_and(|row| row.is_parent && row.name == ".."),
        "the parent entry leads the view"
    );
    cursor_to(&mut workspace, &registry, order.last().expect("non-empty"));
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    assert_eq!(
        selected_names(&workspace),
        names([order.last().expect("last row")]),
        "Shift+Down at the last row clamps rather than wrapping"
    );
    assert_eq!(
        cursor_name(&workspace).as_deref(),
        Some(order.last().expect("last").as_str())
    );

    cursor_to(&mut workspace, &registry, &order[2]);
    exec(
        &mut workspace,
        &registry,
        "select.range_last",
        json!({ "additive": false }),
    );
    assert_eq!(selected_names(&workspace), names(&order[2..]));
    exec(
        &mut workspace,
        &registry,
        "select.range_first",
        json!({ "additive": false }),
    );
    assert_eq!(
        selected_names(&workspace),
        names(&order[1..=2]),
        "Shift+Home contracts/extends around the original anchor at order[2], skipping the parent entry"
    );

    cursor_to(&mut workspace, &registry, &order[1]);
    exec(
        &mut workspace,
        &registry,
        "select.range_page_down",
        json!({}),
    );
    assert_eq!(
        selected_names(&workspace),
        names([&order[1], &order[2]]),
        "omitted rows must degrade to a one-row page, the same default as cursor.page_down"
    );
}

/// UX audit 2026-11-17 (T1): a rescan keeps every surviving entry's id, so a
/// keyboard range survives it — Shift+Down after the rescan extends the same
/// range by one row instead of restarting it (which is how Shift+Down during
/// a copy into the pane never got past two marks).
#[test]
fn a_keyboard_range_continues_across_a_rescan() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/left")
            .dir("/right")
            .file("/left/alpha.txt", 1)
            .file("/left/bravo.txt", 1)
            .file("/left/charlie.txt", 1)
            .file("/left/delta.txt", 1)
            .build(),
    );
    let script = vfs.watch_script(&path("/left"));
    let clock = TestClock::new(Duration::ZERO);
    let mut mounts = MountTable::new();
    mounts_from(&mut mounts, Arc::clone(&vfs));
    let mut workspace = Workspace::new_with_clock(
        mounts,
        path("/left"),
        path("/right"),
        Arc::new(clock.clone()),
    )
    .expect("workspace opens");
    wait_complete(&workspace);
    let registry = build_registry().expect("registry");
    let order = visible_names(&workspace);
    cursor_to(&mut workspace, &registry, &order[1]);
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    let before = selected_names(&workspace);
    let generation_before = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session()
        .generation();

    vfs.mkdir(&path("/left/aaa-newdir")).expect("mkdir");
    script.emit(WatchEvent {
        path: path("/left"),
        kind: WatchEventKind::Rescan,
    });
    std::thread::sleep(Duration::from_millis(100));
    clock.advance(Duration::from_millis(100));
    let deadline = Instant::now() + Duration::from_secs(30);
    while workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session()
        .generation()
        == generation_before
    {
        assert!(Instant::now() < deadline, "rescan never landed");
        std::thread::yield_now();
    }

    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    let after = selected_names(&workspace);
    assert!(
        before.is_subset(&after),
        "the range keeps its pre-rescan marks: {before:?} -> {after:?}"
    );
    assert_eq!(
        after.len(),
        before.len() + 1,
        "and grows by exactly one row"
    );
    assert!(
        !after.contains("aaa-newdir"),
        "the new directory is not swallowed into the range"
    );
}

fn mounts_from(table: &mut MountTable, vfs: Arc<FakeVfs>) {
    table.mount(
        VPath::from_segments(Vec::new()),
        vfs as Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync>,
    );
}
