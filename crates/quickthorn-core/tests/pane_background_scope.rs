//! Pane background clicks have explicit scope (`pane-mouse-actions` 1.2).
//!
//! Runtime callers: the desktop background click runs `select.clear` through
//! the shell gateway; the background right-click prepares a **folder** scope
//! through `select.context_prepare {"folder":true}`, validates it with
//! `select.context_validate`, and opens folder Properties through
//! `Query::FolderPropertiesRoute` / `Command::PrepareFolderProperties`.
//! `quickthorn-cli workspace` reaches all of them through `exec`, `query-api` and
//! `command`.
//!
//! New API shapes are sent as JSON on purpose: the wire form is the contract
//! frontends use.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, ApiErrorKind, Command, PaneSide, Query, QueryResult, WindowResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Registry, Workspace,
};
use quickthorn_platform::file_properties::{FakeSystemProperties, SystemProperties};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};

/// The OS path `LocalProvider` hands out for `path`: the same path, `\\?\`-prefixed
/// on Windows (not canonicalized, so an 8.3 short name survives).
fn provider_os_path(path: &std::path::Path) -> std::path::PathBuf {
    if cfg!(windows) {
        let mut verbatim = std::ffi::OsString::from(r"\\?\");
        verbatim.push(path);
        verbatim.into()
    } else {
        path.to_path_buf()
    }
}

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid fixture path")
}

fn wait_complete(workspace: &Workspace, side: PaneSide) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !workspace
        .column(side)
        .active()
        .file()
        .expect("file fixture")
        .session()
        .is_complete()
    {
        assert!(
            Instant::now() < deadline,
            "{side:?} listing never completed"
        );
        std::thread::yield_now();
    }
}

fn fixture() -> FakeVfs {
    FakeVfs::builder()
        .dir("/left")
        .dir("/left/sub")
        .dir("/right")
        .dir("/empty")
        .file("/left/alpha.txt", 50)
        .file("/left/bravo.txt", 10)
        .file("/left/charlie.log", 30)
        .file("/left/delta.txt", 20)
        .file("/left/sub/inner.txt", 5)
        .file("/right/one.txt", 1)
        .file("/right/two.txt", 2)
        .build()
}

fn open_fake(left: &str) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(fixture()));
    let workspace = Workspace::new(mounts, path(left), path("/right")).expect("workspace opens");
    wait_complete(&workspace, PaneSide::Left);
    wait_complete(&workspace, PaneSide::Right);
    workspace
}

fn window(workspace: &Workspace, side: PaneSide) -> WindowResult {
    workspace
        .column(side)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, u32::MAX)
}

fn index_of(workspace: &Workspace, side: PaneSide, name: &str) -> u64 {
    window(workspace, side)
        .rows
        .iter()
        .position(|row| row.name == name)
        .unwrap_or_else(|| panic!("fixture row {name:?} must be visible")) as u64
}

fn selected(workspace: &Workspace, side: PaneSide) -> BTreeSet<String> {
    window(workspace, side)
        .rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.name.clone())
        .collect()
}

fn cursor_name(workspace: &Workspace, side: PaneSide) -> Option<String> {
    let window = window(workspace, side);
    window
        .cursor_index
        .and_then(|index| window.rows.get(index as usize))
        .map(|row| row.name.clone())
}

fn try_exec(
    workspace: &mut Workspace,
    registry: &Registry<Workspace>,
    id: &str,
    args: Value,
) -> Result<Option<QueryResult>, ApiError> {
    handle_command(
        workspace,
        registry,
        Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        },
    )
}

fn exec(
    workspace: &mut Workspace,
    registry: &Registry<Workspace>,
    id: &str,
    args: Value,
) -> Option<QueryResult> {
    try_exec(workspace, registry, id, args)
        .unwrap_or_else(|error| panic!("{id} Execute must succeed, got {error:?}"))
}

fn selection_summary(
    workspace: &mut Workspace,
    side: PaneSide,
) -> quickthorn_api::SelectionSummary {
    let tab = workspace.column(side).active().id();
    match handle_query(
        Some(workspace),
        &build_registry().unwrap(),
        &default_keymap().unwrap(),
        Query::SelectionSummary { tab },
    )
    .unwrap()
    {
        QueryResult::SelectionSummary(summary) => summary,
        other => panic!("expected a selection summary, got {other:?}"),
    }
}

/// `select.context_prepare {"folder":true, …}` for the left pane's rendered
/// listing, answered as the wire JSON a frontend reads.
fn prepare_folder(workspace: &mut Workspace, registry: &Registry<Workspace>) -> Value {
    let rendered = window(workspace, PaneSide::Left);
    let tab = workspace.column(PaneSide::Left).active().id();
    let result = exec(
        workspace,
        registry,
        "select.context_prepare",
        json!({
            "folder": true,
            "pane": "left",
            "tab": tab.get(),
            "source_id": rendered.source_id,
            "generation": rendered.generation,
        }),
    )
    .expect("folder prepare answers a scope");
    serde_json::to_value(result).unwrap()["ContextScope"].clone()
}

fn query_json(workspace: &mut Workspace, query: Value) -> Result<Value, ApiError> {
    let query: Query = serde_json::from_value(query).expect("query must be public API");
    handle_query(
        Some(workspace),
        &build_registry().unwrap(),
        &default_keymap().unwrap(),
        query,
    )
    .map(|result| serde_json::to_value(result).unwrap())
}

fn command_json(workspace: &mut Workspace, command: Value) -> Result<Value, ApiError> {
    let command: Command = serde_json::from_value(command).expect("command must be public API");
    handle_command(workspace, &build_registry().unwrap(), command)
        .map(|result| serde_json::to_value(result).unwrap())
}

// --- select.clear ---------------------------------------------------------

#[test]
fn select_clear_removes_every_mark_and_keeps_the_existing_cursor() {
    let mut ws = open_fake("/left");
    let registry = build_registry().unwrap();

    // Marks on the right pane first: clearing the left must not reach them.
    exec(&mut ws, &registry, "panel.switch", Value::Null);
    let one = index_of(&ws, PaneSide::Right, "one.txt");
    exec(
        &mut ws,
        &registry,
        "select.toggle_at",
        json!({ "index": one }),
    );
    let right_marks = selected(&ws, PaneSide::Right);
    assert!(!right_marks.is_empty(), "fixture must mark the right pane");
    exec(&mut ws, &registry, "panel.switch", Value::Null);

    let alpha = index_of(&ws, PaneSide::Left, "alpha.txt");
    let charlie = index_of(&ws, PaneSide::Left, "charlie.log");
    let delta = index_of(&ws, PaneSide::Left, "delta.txt");
    exec(
        &mut ws,
        &registry,
        "select.toggle_at",
        json!({ "index": alpha }),
    );
    exec(
        &mut ws,
        &registry,
        "select.toggle_at",
        json!({ "index": charlie }),
    );
    exec(&mut ws, &registry, "cursor.to", json!({ "index": delta }));
    // Hide one mark behind a filter: a blank click clears it too.
    exec(
        &mut ws,
        &registry,
        "nav.quick_filter",
        json!({ "pattern": "*.txt" }),
    );
    let before = selection_summary(&mut ws, PaneSide::Left);
    assert!(before.selected_count >= 2 && before.hidden_selected_count >= 1);
    let cursor_before = cursor_name(&ws, PaneSide::Left);
    assert!(cursor_before.is_some(), "fixture must place a cursor");

    exec(&mut ws, &registry, "select.clear", Value::Null);

    let after = selection_summary(&mut ws, PaneSide::Left);
    assert_eq!(after.selected_count, 0, "every visible mark clears");
    assert_eq!(after.hidden_selected_count, 0, "hidden marks clear as well");
    assert!(
        after.revision != before.revision,
        "marks changed, so the revision moves"
    );
    assert_eq!(cursor_name(&ws, PaneSide::Left), cursor_before);
    assert_eq!(selected(&ws, PaneSide::Right), right_marks);
}

#[test]
fn select_clear_on_an_empty_listing_keeps_the_parent_cursor() {
    let mut ws = open_fake("/empty");
    let registry = build_registry().unwrap();
    assert_eq!(window(&ws, PaneSide::Left).total, 0);

    exec(&mut ws, &registry, "select.clear", Value::Null);

    assert_eq!(selection_summary(&mut ws, PaneSide::Left).selected_count, 0);
    assert_eq!(cursor_name(&ws, PaneSide::Left).as_deref(), Some(".."));
}

#[test]
fn select_clear_is_catalogued_without_a_default_chord() {
    let registry = build_registry().unwrap();
    let meta = registry
        .enumerate()
        .into_iter()
        .find(|meta| meta.id.as_str() == "select.clear")
        .expect("select.clear must be catalogued");
    assert_eq!(meta.category, quickthorn_core::Category::Selection);
    assert_eq!(meta.default_binding, None);
}

// --- folder context -------------------------------------------------------

#[test]
fn folder_prepare_captures_the_current_folder_without_touching_marks_or_cursor() {
    let mut ws = open_fake("/left");
    let registry = build_registry().unwrap();
    let alpha = index_of(&ws, PaneSide::Left, "alpha.txt");
    let delta = index_of(&ws, PaneSide::Left, "delta.txt");
    exec(
        &mut ws,
        &registry,
        "select.toggle_at",
        json!({ "index": alpha }),
    );
    exec(&mut ws, &registry, "cursor.to", json!({ "index": delta }));
    let marks = selected(&ws, PaneSide::Left);
    let cursor = cursor_name(&ws, PaneSide::Left);
    let revision = selection_summary(&mut ws, PaneSide::Left).revision;
    let rendered = window(&ws, PaneSide::Left);
    let tab = ws.column(PaneSide::Left).active().id();
    let folder_path = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .path()
        .to_string();

    let scope = prepare_folder(&mut ws, &registry);

    assert_eq!(
        scope["folder"],
        json!({
            "pane": "left",
            "tab": tab.get(),
            "source_id": rendered.source_id,
            "path": folder_path,
        })
    );
    assert_eq!(scope["parent_only"], json!(false));
    assert_eq!(selected(&ws, PaneSide::Left), marks, "marks never change");
    assert_eq!(
        cursor_name(&ws, PaneSide::Left),
        cursor,
        "cursor never moves"
    );
    assert_eq!(
        selection_summary(&mut ws, PaneSide::Left).revision,
        revision
    );
}

#[test]
fn folder_prepare_refuses_a_replaced_listing_and_changes_nothing() {
    let mut ws = open_fake("/left");
    let registry = build_registry().unwrap();
    let alpha = index_of(&ws, PaneSide::Left, "alpha.txt");
    exec(
        &mut ws,
        &registry,
        "select.toggle_at",
        json!({ "index": alpha }),
    );
    let marks = selected(&ws, PaneSide::Left);
    let rendered = window(&ws, PaneSide::Left);
    let tab = ws.column(PaneSide::Left).active().id();

    let error = try_exec(
        &mut ws,
        &registry,
        "select.context_prepare",
        json!({
            "folder": true,
            "pane": "left",
            "tab": tab.get(),
            "source_id": rendered.source_id + 1_000,
        }),
    )
    .expect_err("a menu opened over a replaced listing must refuse");

    assert_eq!(error.kind, ApiErrorKind::ContextScopeStale);
    assert_eq!(selected(&ws, PaneSide::Left), marks);
}

#[test]
fn folder_scope_ignores_mark_changes_but_refuses_after_a_tab_change() {
    let mut ws = open_fake("/left");
    let registry = build_registry().unwrap();
    let token = prepare_folder(&mut ws, &registry)["token"]
        .as_u64()
        .unwrap();

    // Marks are not the folder's target, so changing them keeps it valid.
    let bravo = index_of(&ws, PaneSide::Left, "bravo.txt");
    exec(
        &mut ws,
        &registry,
        "select.toggle_at",
        json!({ "index": bravo }),
    );
    exec(
        &mut ws,
        &registry,
        "select.context_validate",
        json!({ "token": token }),
    );

    exec(&mut ws, &registry, "tab.new", Value::Null);
    wait_complete(&ws, PaneSide::Left);
    let error = try_exec(
        &mut ws,
        &registry,
        "select.context_validate",
        json!({ "token": token }),
    )
    .expect_err("another tab is not the captured folder");
    assert_eq!(error.kind, ApiErrorKind::ContextScopeStale);
}

#[test]
fn folder_scope_survives_a_listing_generation_change_from_sorting() {
    let mut ws = open_fake("/left");
    let registry = build_registry().unwrap();
    let token = prepare_folder(&mut ws, &registry)["token"]
        .as_u64()
        .unwrap();

    // A row scope refuses a new generation (`selection_context.rs`), because the
    // row it named may have moved. A folder scope must not: the folder is the
    // same folder however its rows are ordered or restreamed, and refusing here
    // would break the folder menu on any sorting or still-streaming directory.
    let generation_before = window(&ws, PaneSide::Left).generation;
    exec(
        &mut ws,
        &registry,
        "view.sort",
        json!({ "key": "Size", "direction": "Desc" }),
    );
    let generation_after = window(&ws, PaneSide::Left).generation;
    assert_ne!(
        generation_after, generation_before,
        "sort must change generation, or this test proves nothing"
    );

    exec(
        &mut ws,
        &registry,
        "select.context_validate",
        json!({ "token": token }),
    );
}

#[test]
fn a_navigated_pane_refuses_the_folder_scope_instead_of_redirecting() {
    let mut ws = open_fake("/left");
    let registry = build_registry().unwrap();
    let scope = prepare_folder(&mut ws, &registry);
    let token = scope["token"].as_u64().unwrap();

    handle_command(
        &mut ws,
        &registry,
        Command::Navigate {
            path: "/left/sub".into(),
        },
    )
    .unwrap();
    wait_complete(&ws, PaneSide::Left);

    let error = try_exec(
        &mut ws,
        &registry,
        "select.context_validate",
        json!({ "token": token }),
    )
    .expect_err("the pane shows another folder now");
    assert_eq!(error.kind, ApiErrorKind::ContextScopeStale);

    let refused = query_json(
        &mut ws,
        json!({ "FolderPropertiesRoute": { "folder": scope["folder"].clone() } }),
    )
    .expect_err("Properties must not follow the pane to /left/sub");
    assert_eq!(refused.kind, ApiErrorKind::ContextScopeStale);

    let refused = command_json(
        &mut ws,
        json!({ "PrepareFolderProperties": { "folder": scope["folder"].clone() } }),
    )
    .expect_err("the fallback dialog must not follow the pane either");
    assert_eq!(refused.kind, ApiErrorKind::ContextScopeStale);
}

// --- folder Properties targets the folder, never the marks ---------------

fn local(root: &Path) -> (Workspace, Arc<FakeSystemProperties>) {
    let folder = VPath::from_os_path(root).unwrap();
    let mut ws = Workspace::new(MountTable::platform_local(), folder.clone(), folder).unwrap();
    let platform = Arc::new(FakeSystemProperties::available());
    ws.set_system_properties(Arc::clone(&platform) as Arc<dyn SystemProperties>);
    wait_complete(&ws, PaneSide::Left);
    (ws, platform)
}

#[test]
fn folder_properties_target_the_captured_folder_while_marks_remain() {
    let root = tempfile::tempdir().unwrap();
    for name in ["marked-one.txt", "marked-two.txt"] {
        std::fs::write(root.path().join(name), b"x").unwrap();
    }
    let (mut ws, platform) = local(root.path());
    let registry = build_registry().unwrap();
    exec(&mut ws, &registry, "select.all", Value::Null);
    let marks = selected(&ws, PaneSide::Left);
    assert_eq!(marks.len(), 2, "both fixture files are marked");

    let scope = prepare_folder(&mut ws, &registry);
    let folder = scope["folder"].clone();
    let expected_os_path = provider_os_path(root.path()).to_str().unwrap().to_owned();

    let route = query_json(
        &mut ws,
        json!({ "FolderPropertiesRoute": { "folder": folder } }),
    )
    .expect("the captured folder has a route");
    assert_eq!(route["PropertiesRoute"]["route"], json!("System"));
    assert_eq!(
        route["PropertiesRoute"]["paths"],
        json!([expected_os_path]),
        "the folder itself is the target, not its marked files"
    );
    assert!(platform.requested().is_empty(), "deciding opens nothing");

    let started = command_json(
        &mut ws,
        json!({ "PrepareFolderProperties": { "folder": scope["folder"].clone() } }),
    )
    .expect("the fallback dialog starts for the folder");
    assert_eq!(started["FileToolStarted"]["total"], json!(1));
    let request = started["FileToolStarted"]["request_id"].as_u64().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let rows = loop {
        let window = query_json(
            &mut ws,
            json!({ "FileTool": { "request_id": request, "offset": 0, "len": 16 } }),
        )
        .unwrap();
        let rows = window["FileTool"]["rows"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if !rows.is_empty() {
            break rows;
        }
        assert!(
            Instant::now() < deadline,
            "file tool never produced its row"
        );
        std::thread::yield_now();
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["file"]["path"], scope["folder"]["path"]);
    assert_eq!(rows[0]["file"]["os_path"], json!(expected_os_path));

    assert_eq!(selected(&ws, PaneSide::Left), marks, "marks remain");
}
