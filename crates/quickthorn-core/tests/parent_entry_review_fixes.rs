//! Review fixes for the parent row (pane-parent-entry group 2).
//!
//! An explicit view index of the parent slot is not an omitted index.
#![allow(clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, ApiErrorKind, Command, PaneSide, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use serde_json::{json, Value};

const DOCS: &str = "/docs";

struct Panel {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid fixture path")
}

fn wait_listed(ws: &Workspace) {
    let deadline = Instant::now() + Duration::from_secs(30);
    for side in [PaneSide::Left, PaneSide::Right] {
        let file = ws.column(side).active().file().expect("file tab");
        while !file.session().is_complete() {
            assert!(Instant::now() < deadline, "listing never completed");
            std::thread::yield_now();
        }
    }
}

impl Panel {
    fn open() -> Self {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .dir(DOCS)
                .file("/docs/alpha.txt", 10)
                .file("/docs/bravo.txt", 20)
                .file("/docs/cursor-only.log", 30)
                .dir("/other")
                .file("/other/keep.txt", 1)
                .build(),
        );
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let ws = Workspace::new(mounts, vp(DOCS), vp("/other")).expect("workspace opens");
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

    fn window(&self) -> quickthorn_api::WindowResult {
        self.ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file tab")
            .query_window(0, u32::MAX)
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

    fn command(&mut self, command: Command) -> Result<Option<QueryResult>, ApiError> {
        handle_command(&mut self.ws, &self.registry, command)
    }

    fn query(&mut self, query: Query) -> Result<QueryResult, ApiError> {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
    }
}

fn parent_index(window: &quickthorn_api::WindowResult) -> u64 {
    let index = window
        .rows
        .iter()
        .position(|row| row.is_parent)
        .expect("non-root view leads with the parent row") as u64;
    assert_eq!(index, 0, "the parent slot is view index 0");
    assert!(window.has_parent_entry);
    index
}

fn cursor_name(window: &quickthorn_api::WindowResult) -> String {
    let index = window.cursor_index.expect("cursor rests on a row");
    window
        .rows
        .get(index as usize)
        .expect("cursor index is inside the window")
        .name
        .clone()
}

fn export_names(result: Result<QueryResult, ApiError>) -> Vec<String> {
    match result {
        Ok(QueryResult::FileExport(export)) => {
            export.entries.into_iter().map(|entry| entry.name).collect()
        }
        other => panic!("expected a file export, got {other:?}"),
    }
}

fn assert_parent_address_exports_nothing(
    label: &str,
    result: Result<impl std::fmt::Debug, ApiError>,
    cursor_file: &str,
) {
    match result {
        Err(error) => assert_eq!(
            error.kind,
            ApiErrorKind::NothingChosen,
            "{label} must refuse the parent slot, got {error:?}"
        ),
        Ok(value) => {
            let text = format!("{value:?}");
            assert!(
                !text.contains(cursor_file),
                "{label} exported the cursor file {cursor_file}: {text}"
            );
            panic!("{label} must refuse with NothingChosen, got {text}");
        }
    }
}

/// Cursor on a content file, nothing selected, fallback index = the parent
/// slot. Every capture that shares `capture_file_export` refuses, and the
/// cursor's file is not what comes back.
#[test]
fn parent_fallback_export_refuses_and_skips_the_cursor_file() {
    let mut panel = Panel::open();
    let window = panel.window();
    let parent = parent_index(&window);
    let cursor_at = window.rows.len() as u64 - 1;
    let first_content = window
        .rows
        .iter()
        .find(|row| !row.is_parent)
        .expect("fixture has a content row")
        .name
        .clone();
    panel
        .exec("cursor.to", json!({ "index": cursor_at }))
        .expect("cursor lands on a content row");
    let window = panel.window();
    let cursor_file = cursor_name(&window);
    assert_ne!(
        cursor_file, first_content,
        "the cursor file must differ from the first content row"
    );
    assert!(
        window.rows.iter().all(|row| !row.selected),
        "nothing is selected, so a fallback is what the capture would use"
    );
    assert_eq!(
        export_names(panel.query(export_query(&panel, None))),
        vec![cursor_file.clone()],
        "an omitted index exports the cursor file, which is the file a parent index must not substitute"
    );

    assert_parent_address_exports_nothing(
        "ExportFiles",
        panel.query(export_query(&panel, Some(parent))),
        &cursor_file,
    );

    for id in [
        "file.clipboard_copy",
        "file.clipboard_cut",
        "file.copy_path",
        "file.copy_names",
    ] {
        assert_parent_address_exports_nothing(
            id,
            panel.exec(id, json!({ "fallback_index": parent })),
            &cursor_file,
        );
    }

    for purpose in ["Properties", "OpenWith"] {
        let command = serde_json::from_value(json!({
            "PrepareFileTool": {
                "source": file_source(&panel, parent),
                "purpose": purpose,
            }
        }))
        .expect("PrepareFileTool decodes");
        assert_parent_address_exports_nothing(purpose, panel.command(command), &cursor_file);
    }

    let drag = serde_json::from_value(json!({
        "PrepareRecordedTransfer": {
            "operation": "Copy",
            "source": { "kind": "pane", "source": file_source(&panel, parent) },
            "destination": "/other",
        }
    }))
    .expect("PrepareRecordedTransfer decodes");
    assert_parent_address_exports_nothing("drag", panel.query(drag), &cursor_file);

    let dropped = serde_json::from_value(json!({
        "PrepareDroppedFavorite": {
            "source": { "kind": "pane", "source": file_source(&panel, parent) },
            "intent": "parent-slot",
        }
    }))
    .expect("PrepareDroppedFavorite decodes");
    assert_parent_address_exports_nothing("dropped favorite", panel.query(dropped), &cursor_file);

    let after = panel.window();
    assert_eq!(cursor_name(&after), cursor_file);
    assert!(after
        .rows
        .iter()
        .all(|row| !row.selected && !row.pending_cut));
    assert_eq!(
        export_names(panel.query(export_query(&panel, None))),
        vec![cursor_file],
        "refusing the parent slot must leave the cursor file exportable by an omitted index"
    );
}

fn export_query(panel: &Panel, fallback_index: Option<u64>) -> Query {
    let window = panel.window();
    Query::ExportFiles {
        source_id: window.source_id,
        pane: PaneSide::Left,
        tab: panel.tab(),
        generation: window.generation,
        fallback_index,
        require_native: false,
    }
}

fn file_source(panel: &Panel, fallback_index: u64) -> Value {
    let window = panel.window();
    json!({
        "source_id": window.source_id,
        "pane": "left",
        "tab": panel.tab(),
        "generation": window.generation,
        "fallback_index": fallback_index,
    })
}

fn open_docs(entries: &[(&str, bool)]) -> Panel {
    let mut builder = FakeVfs::builder().dir("/").dir(DOCS).dir("/other");
    for (name, is_dir) in entries {
        let path = format!("/docs/{name}");
        builder = if *is_dir {
            builder.dir(&path)
        } else {
            builder.file(&path, 10)
        };
    }
    let vfs = Arc::new(builder.build());
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_segments(Vec::new()),
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let ws = Workspace::new(mounts, vp(DOCS), vp("/other")).expect("workspace opens");
    wait_listed(&ws);
    Panel {
        ws,
        registry: build_registry().expect("registry"),
        keymap: default_keymap().expect("keymap"),
    }
}

fn content_names(window: &quickthorn_api::WindowResult) -> Vec<String> {
    window
        .rows
        .iter()
        .filter(|row| !row.is_parent)
        .map(|row| row.name.clone())
        .collect()
}

fn selected_names(window: &quickthorn_api::WindowResult) -> BTreeSet<String> {
    window
        .rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.name.clone())
        .collect()
}

fn names_of(order: &[String]) -> BTreeSet<String> {
    order.iter().cloned().collect()
}

/// Shift+End from `..`, then Shift+Up, then Shift+Home. The anchor stays the
/// parent slot, so the second key drops only the far end and the third key
/// marks nothing.
#[test]
fn parent_slot_shift_sequence_keeps_the_parent_anchor() {
    let fixtures: &[&[(&str, bool)]] = &[
        &[("a.txt", false), ("b.txt", false), ("c.txt", false)],
        &[
            ("m.log", false),
            ("n.log", false),
            ("o.log", false),
            ("p.log", false),
        ],
        &[
            ("nest", true),
            ("one.dat", false),
            ("two.dat", false),
            ("three.dat", false),
            ("four.dat", false),
        ],
        &[
            ("aa", true),
            ("zz.txt", false),
            ("mm.txt", false),
            ("bb", true),
        ],
    ];
    for entries in fixtures {
        let mut panel = open_docs(entries);
        panel
            .exec("cursor.to", json!({ "index": 0 }))
            .expect("cursor on the parent slot");
        let start = panel.window();
        assert!(start.rows.first().is_some_and(|row| row.is_parent));
        assert_eq!(cursor_name(&start), "..");
        let order = content_names(&start);
        assert!(
            order.len() >= 3,
            "fixture {entries:?} needs room to shrink a span"
        );

        panel
            .exec("select.range_last", json!({ "additive": false }))
            .expect("Shift+End");
        let after_end = panel.window();
        assert_eq!(
            selected_names(&after_end),
            names_of(&order),
            "Shift+End from .. marks every content row; fixture {entries:?} order {order:?}"
        );
        assert_eq!(cursor_name(&after_end), order[order.len() - 1]);

        panel
            .exec("select.range_up", json!({ "additive": false }))
            .expect("Shift+Up");
        let after_up = panel.window();
        assert_eq!(
            selected_names(&after_up),
            names_of(&order[..order.len() - 1]),
            "Shift+Up shrinks from the far end; fixture {entries:?} order {order:?}"
        );

        panel
            .exec("select.range_first", json!({ "additive": false }))
            .expect("Shift+Home");
        let after_home = panel.window();
        assert!(
            selected_names(&after_home).is_empty(),
            "Shift+Home from a parent anchor marks nothing; fixture {entries:?} selected {:?}",
            selected_names(&after_home)
        );
        assert_eq!(cursor_name(&after_home), "..");
        assert!(after_home
            .rows
            .first()
            .is_some_and(|row| row.is_parent && !row.selected));
    }
}

fn prepare_args(panel: &Panel, index: u64, generation: u64, source_id: u64) -> Value {
    json!({
        "index": index,
        "generation": generation,
        "source_id": source_id,
        "pane": "left",
        "tab": panel.tab(),
    })
}

fn refuse_kind(result: Result<Option<QueryResult>, ApiError>) -> ApiErrorKind {
    match result {
        Err(error) => error.kind,
        Ok(value) => panic!("stale prepare must refuse, got {value:?}"),
    }
}

/// A stale generation or source on the parent slot refuses with the same
/// kind a content row gets, and does not move the cursor or clear marks.
/// A fresh prepare places the cursor on `..` and preserves marks.
#[test]
fn parent_slot_stale_context_prepare_matches_a_content_row() {
    let mut panel = Panel::open();
    let window = panel.window();
    let parent = parent_index(&window);
    let marked = window
        .rows
        .iter()
        .find(|row| !row.is_parent)
        .expect("content row")
        .name
        .clone();
    let marked_index = window
        .rows
        .iter()
        .position(|row| row.name == marked)
        .expect("marked row") as u64;
    let cursor_file = window
        .rows
        .iter()
        .rev()
        .find(|row| !row.is_parent && row.name != marked)
        .expect("a second content row")
        .name
        .clone();
    let cursor_index = window
        .rows
        .iter()
        .position(|row| row.name == cursor_file)
        .expect("cursor row") as u64;
    assert_ne!(marked_index, parent);
    assert_ne!(cursor_index, parent);
    panel
        .exec("select.toggle_at", json!({ "index": marked_index }))
        .expect("mark a content row");
    panel
        .exec("cursor.to", json!({ "index": cursor_index }))
        .expect("cursor on a different content row");

    let before = panel.window();
    let marked_before = selected_names(&before);
    let cursor_before = cursor_name(&before);
    assert_eq!(marked_before, names_of(&[marked]));
    assert_eq!(cursor_before, cursor_file);
    let generation = before.generation.wrapping_add(1);
    let source_id = before.source_id;

    let content_generation = refuse_kind(panel.exec(
        "select.context_prepare",
        prepare_args(&panel, cursor_index, generation, source_id),
    ));
    assert_eq!(selected_names(&panel.window()), marked_before);
    assert_eq!(cursor_name(&panel.window()), cursor_before);
    let parent_generation = refuse_kind(panel.exec(
        "select.context_prepare",
        prepare_args(&panel, parent, generation, source_id),
    ));
    assert_eq!(
        parent_generation, content_generation,
        "a stale parent prepare must use the content row's generation error"
    );
    assert_eq!(selected_names(&panel.window()), marked_before);
    assert_eq!(cursor_name(&panel.window()), cursor_before);

    let content_source = refuse_kind(panel.exec(
        "select.context_prepare",
        prepare_args(&panel, cursor_index, before.generation, 0),
    ));
    assert_eq!(selected_names(&panel.window()), marked_before);
    assert_eq!(cursor_name(&panel.window()), cursor_before);
    let parent_source = refuse_kind(panel.exec(
        "select.context_prepare",
        prepare_args(&panel, parent, before.generation, 0),
    ));
    assert_eq!(
        parent_source, content_source,
        "a stale parent prepare must use the content row's source error"
    );
    assert_eq!(selected_names(&panel.window()), marked_before);
    assert_eq!(cursor_name(&panel.window()), cursor_before);

    let fresh = panel
        .exec(
            "select.context_prepare",
            prepare_args(&panel, parent, before.generation, source_id),
        )
        .expect("a fresh parent prepare succeeds");
    let scope = match fresh {
        Some(QueryResult::ContextScope(scope)) => scope,
        other => panic!("fresh prepare must return a scope, got {other:?}"),
    };
    let after = panel.window();
    assert_eq!(cursor_name(&after), "..");
    assert_eq!(selected_names(&after), marked_before);
    assert_eq!(scope.name, "..");
    assert!(scope.parent_only);
    assert_eq!(scope.count, 0);
}

/// `Tab::query_window_with_ids` ids stay in lockstep with the rows it returns.
/// The parent slot is `None`, so a zip cannot attach the first content id to `..`.
#[test]
fn window_ids_align_with_rows_including_the_parent_slot() {
    let mut panel = Panel::open();
    let first_content = panel
        .window()
        .rows
        .iter()
        .position(|row| !row.is_parent)
        .expect("content row") as u64;
    panel
        .exec("select.toggle_at", json!({ "index": first_content }))
        .expect("mark the first content row");
    let file = panel
        .ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file tab");

    let (window, ids) = file.query_window_with_ids(0, u32::MAX, None);
    assert_eq!(ids.len(), window.rows.len());
    assert!(window.rows[0].is_parent && ids[0].is_none());
    for (row, id) in window.rows.iter().zip(ids.iter()) {
        match (row.is_parent, id) {
            (true, None) => assert!(!row.selected, "the parent slot is never marked"),
            (false, Some(id)) => {
                let entry = file.session().entry(*id).expect("content id resolves");
                assert_eq!(entry.name, row.name);
                assert_eq!(row.selected, file.selection().contains(id));
            }
            (is_parent, id) => panic!("row {is_parent} id {id:?} name {}", row.name),
        }
    }

    let (only_parent, parent_ids) = file.query_window_with_ids(0, 1, None);
    assert_eq!(only_parent.rows.len(), 1);
    assert!(only_parent.rows[0].is_parent);
    assert_eq!(parent_ids, vec![None]);

    let (rest, rest_ids) = file.query_window_with_ids(1, u32::MAX, None);
    assert!(rest.rows.iter().all(|row| !row.is_parent));
    assert_eq!(rest_ids.len(), rest.rows.len());
    for (row, id) in rest.rows.iter().zip(rest_ids.iter()) {
        let id = id.expect("a content page has an id for every row");
        let entry = file.session().entry(id).expect("content id resolves");
        assert_eq!(entry.name, row.name);
    }
}
