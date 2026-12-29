//! Parent-entry exclusions (pane-parent-entry task 1.3).
//!
//! Cursor is placed at view index 0, which is the parent entry once the
//! view emits one. Until then that index is the first content row, so a
//! command that should refuse with `NothingChosen` acts on content instead.
#![allow(clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, ApiErrorKind, Command, PaneSide, Query, QueryResult, WindowResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{ListOptions, MountTable, VPath, VfsProvider};
use serde_json::{json, Value};

const DOCS: &str = "/docs";
const OTHER: &str = "/other";

struct Panel {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    vfs: Arc<FakeVfs>,
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid fixture path")
}

fn fixture() -> FakeVfs {
    FakeVfs::builder()
        .dir("/")
        .dir(DOCS)
        .dir("/docs/nest")
        .file("/docs/nest/inside.txt", 1)
        .file("/docs/alpha.txt", 30)
        .file("/docs/bravo.dat", 10)
        .file("/docs/mid.log", 20)
        .dir(OTHER)
        .dir("/other/bucket")
        .file("/other/keep.txt", 1)
        .build()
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

impl Panel {
    fn open() -> Self {
        let vfs = Arc::new(fixture());
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let mut ws = Workspace::new(mounts, vp(DOCS), vp(OTHER)).expect("workspace opens");
        let provider = Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>;
        let engine = quickthorn_ops::Engine::new(provider, ws.job_event_sink());
        ws.attach_engine(Arc::new(engine));
        wait_listed(&ws);
        Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
            vfs,
        }
    }

    fn tab(&self) -> quickthorn_api::TabId {
        self.ws.column(PaneSide::Left).active().id()
    }

    fn window_for(&mut self, side: PaneSide) -> WindowResult {
        let tab = self.ws.column(side).active().id();
        match handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            Query::ListWindow {
                tab,
                offset: 0,
                len: u32::MAX,
            },
        )
        .expect("list window")
        {
            QueryResult::Window(window) => window,
            other => panic!("expected a window, got {other:?}"),
        }
    }

    fn window(&mut self) -> WindowResult {
        self.window_for(PaneSide::Left)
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

    fn jobs(&mut self) -> usize {
        match handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            Query::Jobs,
        )
        .expect("jobs")
        {
            QueryResult::Jobs(jobs) => jobs.len(),
            other => panic!("expected jobs, got {other:?}"),
        }
    }

    fn summary_count(&mut self) -> (u64, u64) {
        let tab = self.tab();
        match handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            Query::SelectionSummary { tab },
        )
        .expect("summary")
        {
            QueryResult::SelectionSummary(summary) => (summary.selected_count, summary.known_bytes),
            other => panic!("expected a selection summary, got {other:?}"),
        }
    }

    fn path(&self, side: PaneSide) -> VPath {
        self.ws
            .column(side)
            .active()
            .file()
            .expect("file tab")
            .path()
            .clone()
    }

    fn on_view_zero(&mut self) {
        self.exec("cursor.to", json!({ "index": 0 }))
            .expect("cursor.to 0");
    }
}

fn names_at(vfs: &FakeVfs, path: &str) -> BTreeSet<String> {
    vfs.list(&vp(path), ListOptions::default())
        .expect("list")
        .map(|entry| entry.expect("dir entry").name.display())
        .collect()
}

fn selected(window: &WindowResult) -> BTreeSet<&str> {
    window
        .rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.name.as_str())
        .collect()
}

fn content(window: &WindowResult) -> BTreeSet<&str> {
    window
        .rows
        .iter()
        .filter(|row| !row.is_parent)
        .map(|row| row.name.as_str())
        .collect()
}

fn refuses(result: &Result<Option<QueryResult>, ApiError>) -> bool {
    matches!(result, Err(error) if error.kind == ApiErrorKind::NothingChosen)
}

fn lead_is_unselected_parent(window: &WindowResult) -> bool {
    window.rows.first().is_some_and(|row| {
        row.is_parent && row.name == ".." && !row.selected && row.entry_token.is_none()
    }) && window.has_parent_entry
}

#[test]
fn toggling_the_parent_entry_selects_nothing() {
    let mut panel = Panel::open();
    panel.on_view_zero();
    let toggled = panel.exec("select.toggle", json!(null));
    let after_insert = panel.window();
    panel.on_view_zero();
    let toggled_at = panel.exec("select.toggle_at", json!({ "index": 0 }));
    let after_at = panel.window();
    assert!(
        toggled.is_ok()
            && toggled_at.is_ok()
            && selected(&after_insert).is_empty()
            && selected(&after_at).is_empty()
            && lead_is_unselected_parent(&after_insert)
            && lead_is_unselected_parent(&after_at),
        "insert={toggled:?} at={toggled_at:?} after_insert={:?} after_at={:?} leads {:?} / {:?}",
        selected(&after_insert),
        selected(&after_at),
        after_insert.rows.first().map(|row| row.name.as_str()),
        after_at.rows.first().map(|row| row.name.as_str())
    );
}

#[test]
fn select_all_and_invert_skip_the_parent_entry() {
    let mut panel = Panel::open();
    panel.exec("select.all", json!(null)).expect("select.all");
    let all = panel.window();
    panel.exec("select.clear", json!(null)).expect("clear");
    panel.exec("select.invert", json!(null)).expect("invert");
    let inverted = panel.window();
    assert!(
        lead_is_unselected_parent(&all)
            && selected(&all) == content(&all)
            && lead_is_unselected_parent(&inverted)
            && selected(&inverted) == content(&inverted),
        "all selected={:?} inverted={:?}",
        selected(&all),
        selected(&inverted)
    );
}

#[test]
fn range_from_the_parent_selects_content_only() {
    let mut panel = Panel::open();
    let window = panel.window();
    let end = window.total + u64::from(window.has_parent_entry) - 1;
    panel.on_view_zero();
    let ranged = panel.exec("select.range_to", json!({ "index": end }));
    let after = panel.window();
    panel.exec("select.clear", json!(null)).expect("clear");
    let first_content = after
        .rows
        .iter()
        .position(|row| !row.is_parent)
        .expect("content") as u64;
    panel.on_view_zero();
    panel
        .exec("cursor.to", json!({ "index": first_content }))
        .expect("content cursor");
    panel
        .exec("select.range_up", json!({ "additive": false }))
        .expect("range up");
    let shifted = panel.window();
    let anchor = after.rows[first_content as usize].name.clone();
    let covered = selected(&shifted);
    let on_parent = shifted.cursor_index.is_some_and(|index| {
        shifted
            .rows
            .get(index as usize)
            .is_some_and(|row| row.is_parent && row.name == ".." && !row.selected)
    });
    let marked_span = covered.len() == 1 && covered.contains(anchor.as_str());
    assert!(
        ranged.is_ok()
            && lead_is_unselected_parent(&after)
            && selected(&after) == content(&after)
            && on_parent
            && marked_span
            && lead_is_unselected_parent(&shifted),
        "ranged={ranged:?} selected={:?} shifted={:?} cursor={:?} anchor={anchor}",
        selected(&after),
        covered,
        shifted.cursor_index
    );
}

#[test]
fn select_by_pattern_skips_the_parent_entry() {
    let mut panel = Panel::open();
    panel
        .exec("select.pattern", json!({ "pattern": "*" }))
        .expect("pattern");
    let marked = panel.window();
    panel.on_view_zero();
    let prepared = panel.exec("select.context_prepare", json!({ "index": 0 }));
    let prepared_window = panel.window();
    panel
        .exec("select.pattern_deselect", json!({ "pattern": "*" }))
        .expect("deselect");
    let cleared = panel.window();
    assert!(
        lead_is_unselected_parent(&marked)
            && selected(&marked) == content(&marked)
            && prepared.is_ok()
            && lead_is_unselected_parent(&prepared_window)
            && selected(&prepared_window) == selected(&marked)
            && lead_is_unselected_parent(&cleared)
            && selected(&cleared).is_empty(),
        "pattern={:?} prepare={prepared:?} prepared={:?} cleared={:?}",
        selected(&marked),
        selected(&prepared_window),
        selected(&cleared)
    );
}

#[test]
fn selection_summary_counts_content_only() {
    let mut panel = Panel::open();
    panel.exec("select.all", json!(null)).expect("select.all");
    let window = panel.window();
    let bytes: u64 = window
        .rows
        .iter()
        .filter(|row| !row.is_parent)
        .map(|row| row.size)
        .sum();
    let (count, known) = panel.summary_count();
    assert!(
        lead_is_unselected_parent(&window)
            && count == content(&window).len() as u64
            && known == bytes,
        "count={count} known={known} bytes={bytes} lead={:?}",
        window.rows.first().map(|row| row.name.as_str())
    );
}

#[test]
fn delete_on_the_parent_refuses() {
    let problem = refusal_problem("file.delete_permanent", json!({ "confirmed": true }));
    assert!(problem.is_none(), "{problem:?}");
}

#[test]
fn trash_on_the_parent_refuses() {
    let problem = refusal_problem("file.trash", json!({ "confirmed": true }));
    assert!(problem.is_none(), "{problem:?}");
}

#[test]
fn drop_on_the_parent_row_refuses() {
    let mut panel = Panel::open();
    let left = panel.window();
    let alpha = left
        .rows
        .iter()
        .position(|row| row.name == "alpha.txt")
        .expect("alpha.txt") as u64;
    panel
        .exec("cursor.to", json!({ "index": alpha }))
        .expect("cursor on alpha.txt");
    let right = panel.window_for(PaneSide::Right);
    let lead = right.rows.first().expect("right pane has a row");
    let destination = json!({
        "pane": "right",
        "tab": panel.ws.column(PaneSide::Right).active().id().get(),
        "path": panel.path(PaneSide::Right).to_string(),
        "source_id": right.source_id,
        "row": {
            "index": 0,
            "generation": right.generation,
            "entry_token": lead.entry_token.clone(),
        }
    });
    let docs = names_at(&panel.vfs, DOCS);
    let result = panel.exec("file.copy", json!({ "destination": destination }));
    let jobs = panel.jobs();
    let bucket = names_at(&panel.vfs, "/other/bucket");
    let refused = matches!(
        &result,
        Err(error)
            if error.kind == ApiErrorKind::InvalidArguments
                && error.reason.contains("parent row")
    );
    assert!(
        refused && jobs == 0 && bucket.is_empty() && names_at(&panel.vfs, DOCS) == docs,
        "result={result:?} jobs={jobs} bucket={bucket:?} lead={}",
        lead.name
    );
}

#[test]
fn copy_and_move_on_the_parent_refuse() {
    let problems: Vec<_> = ["file.copy", "file.move"]
        .into_iter()
        .filter_map(|id| refusal_problem(id, json!(null)))
        .collect();
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn rename_pack_and_multi_rename_on_the_parent_refuse() {
    let mut problems = Vec::new();
    if let Some(problem) = refusal_problem("file.rename", json!({ "name": "renamed" })) {
        problems.push(problem);
    }
    if let Some(problem) = refusal_problem("file.pack", json!({ "name": "bundle.zip" })) {
        problems.push(problem);
    }
    if let Some(problem) = refusal_problem(
        "file.multi_rename.preview",
        json!({ "search": "nest", "replace": "renamed" }),
    ) {
        problems.push(problem);
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn properties_open_with_and_clipboard_on_the_parent_refuse() {
    let problems: Vec<_> = [
        "file.properties",
        "file.open_with",
        "file.copy_path",
        "file.copy_names",
        "file.clipboard_copy",
        "file.clipboard_cut",
    ]
    .into_iter()
    .filter_map(|id| refusal_problem(id, json!(null)))
    .collect();
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn dir_size_on_the_parent_refuses() {
    let mut panel = Panel::open();
    let before = names_at(&panel.vfs, DOCS);
    panel.on_view_zero();
    let result = panel.exec("select.toggle_size", json!(null));
    let window = panel.window();
    assert!(
        refuses(&result)
            && selected(&window).is_empty()
            && names_at(&panel.vfs, DOCS) == before
            && panel.path(PaneSide::Left) == vp(DOCS),
        "result={result:?} selected={:?} path={}",
        selected(&window),
        panel.path(PaneSide::Left)
    );
}

#[test]
fn view_edit_and_open_in_other_on_the_parent_refuse() {
    let mut problems = Vec::new();
    for id in ["view.open", "file.edit"] {
        if let Some(problem) = view_problem(id) {
            problems.push(problem);
        }
    }
    let mut panel = Panel::open();
    panel.on_view_zero();
    let before_quick = panel.ws.quick_view_enabled();
    let quick = panel.exec("view.quick_toggle", json!(null));
    let after_quick = panel.ws.quick_view_enabled();
    let preview = panel
        .ws
        .quick_view_session()
        .map(|session| session.path().clone());
    if quick.is_err() || after_quick == before_quick || preview.is_some() {
        problems.push(format!(
            "view.quick_toggle result={quick:?} enabled {before_quick}->{after_quick} preview={preview:?}"
        ));
    }
    let mut panel = Panel::open();
    let right = panel.path(PaneSide::Right);
    panel.on_view_zero();
    let opened = panel.exec("nav.open_in_other_pane", json!({ "pane": "right" }));
    if opened.is_err() || panel.path(PaneSide::Right) != right {
        problems.push(format!(
            "nav.open_in_other_pane result={opened:?} right={} was={right}",
            panel.path(PaneSide::Right)
        ));
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

fn view_problem(id: &str) -> Option<String> {
    let mut panel = Panel::open();
    panel.on_view_zero();
    let result = panel.exec(id, json!(null));
    let viewer = panel.ws.viewer_session().is_some();
    if refuses(&result) && !viewer {
        None
    } else {
        Some(format!("{id} result={result:?} viewer={viewer}"))
    }
}

fn refusal_problem(id: &str, args: Value) -> Option<String> {
    let mut panel = Panel::open();
    let docs = names_at(&panel.vfs, DOCS);
    let root = names_at(&panel.vfs, "/");
    let other = names_at(&panel.vfs, OTHER);
    panel.on_view_zero();
    let result = panel.exec(id, args);
    let jobs = panel.jobs();
    let docs_now = names_at(&panel.vfs, DOCS);
    let root_now = names_at(&panel.vfs, "/");
    let other_now = names_at(&panel.vfs, OTHER);
    let stayed = panel.path(PaneSide::Left) == vp(DOCS);
    if refuses(&result)
        && jobs == 0
        && docs_now == docs
        && root_now == root
        && other_now == other
        && stayed
    {
        None
    } else {
        Some(format!(
            "{id} result={result:?} jobs={jobs} docs={docs:?} now={docs_now:?} root_now={root_now:?} other={other:?} now_other={other_now:?} stayed={stayed}"
        ))
    }
}
