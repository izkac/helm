//! Context-menu target contract: marked/unmarked/hidden rows, captured
//! scope, and stale-menu refusal. Driven through `Command::Execute`.
#![allow(clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, ApiErrorKind, Command, PaneSide, Query, QueryResult, WindowResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Registry, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsName};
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

fn context_fixture() -> FakeVfs {
    FakeVfs::builder()
        .dir("/left")
        .dir("/right")
        .file("/left/alpha.txt", 50)
        .file("/left/bravo.txt", 10)
        .file("/left/charlie.log", 30)
        .file("/left/delta.txt", 20)
        .file("/left/echo.txt", 40)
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
    window(workspace)
        .rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.name.clone())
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

fn exec(
    workspace: &mut Workspace,
    registry: &Registry<Workspace>,
    id: &str,
    args: Value,
) -> Option<QueryResult> {
    handle_command(
        workspace,
        registry,
        Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        },
    )
    .unwrap_or_else(|error| panic!("{id} Execute must succeed, got {error:?}"))
}

fn exec_err(
    workspace: &mut Workspace,
    registry: &Registry<Workspace>,
    id: &str,
    args: Value,
) -> ApiError {
    handle_command(
        workspace,
        registry,
        Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        },
    )
    .expect_err(&format!("{id} must refuse"))
}

fn toggle_named(workspace: &mut Workspace, registry: &Registry<Workspace>, name: &str) {
    exec(
        workspace,
        registry,
        "select.toggle_at",
        json!({ "index": index_of(workspace, name) }),
    );
}

fn prepare(workspace: &mut Workspace, registry: &Registry<Workspace>, args: Value) -> Value {
    let result = exec(workspace, registry, "select.context_prepare", args);
    let value = serde_json::to_value(&result).expect("prepare result serializes");
    value
        .get("ContextScope")
        .cloned()
        .unwrap_or_else(|| panic!("prepare must return ContextScope, got {value}"))
}

fn prepare_at(
    workspace: &mut Workspace,
    registry: &Registry<Workspace>,
    name: Option<&str>,
) -> Value {
    let args = source_args(workspace, name.map(|name| index_of(workspace, name)));
    prepare(workspace, registry, args)
}

fn cursor_to_named(workspace: &mut Workspace, registry: &Registry<Workspace>, name: &str) {
    let index = index_of(workspace, name);
    exec(workspace, registry, "cursor.to", json!({ "index": index }));
}

fn export_names(workspace: &mut Workspace) -> BTreeSet<String> {
    let keymap = default_keymap().expect("keymap");
    let registry = build_registry().expect("registry");
    let tab = workspace.column(PaneSide::Left).active().id();
    let rendered = window(workspace);
    let result = handle_query(
        Some(workspace),
        &registry,
        &keymap,
        Query::ExportFiles {
            source_id: rendered.source_id,
            pane: PaneSide::Left,
            tab,
            generation: rendered.generation,
            fallback_index: None,
            require_native: false,
        },
    )
    .unwrap_or_else(|error| panic!("ExportFiles must succeed, got {error:?}"));
    match result {
        QueryResult::FileExport(export) => {
            export.entries.into_iter().map(|entry| entry.name).collect()
        }
        other => panic!("expected FileExport, got {other:?}"),
    }
}

fn source_args(workspace: &Workspace, index: Option<u64>) -> Value {
    let rendered = window(workspace);
    let tab = workspace.column(PaneSide::Left).active().id();
    let mut args = json!({
        "generation": rendered.generation,
        "source_id": rendered.source_id,
        "pane": "left",
        "tab": tab,
    });
    if let Some(index) = index {
        args["index"] = json!(index);
    }
    args
}

fn assert_stale_refusal(error: &ApiError) {
    let kind = format!("{:?}", error.kind);
    assert!(
        kind.contains("ContextScopeStale") || kind.contains("CursorGenerationMismatch"),
        "stale menu/target must be a typed refusal, got {kind}: {}",
        error.reason
    );
    assert_ne!(
        error.kind,
        ApiErrorKind::UnknownCommand,
        "a missing command is not a stale-scope refusal"
    );
}

fn assert_scope_matches_fixture(scope: &Value, expected: &BTreeSet<String>, target: &str) {
    assert_eq!(
        scope["count"].as_u64().expect("count is a number"),
        expected.len() as u64,
        "captured count must match the expected target set"
    );
    assert_eq!(
        scope["name"].as_str().expect("name is a string"),
        target,
        "captured name must be the prepared row"
    );
    assert!(
        scope["token"].as_u64().is_some(),
        "prepare must return a revision token, got {scope}"
    );
}

/// Marked charlie keeps the whole batch; Copy/export is exactly that batch.
#[test]
fn marked_target_retains_the_batch() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(context_fixture());
    let marked = names(["alpha.txt", "charlie.log"]);
    toggle_named(&mut workspace, &registry, "alpha.txt");
    toggle_named(&mut workspace, &registry, "charlie.log");
    assert_eq!(selected_names(&workspace), marked);

    let target = "charlie.log";
    let scope = prepare_at(&mut workspace, &registry, Some(target));
    assert_eq!(selected_names(&workspace), marked);
    assert_eq!(cursor_name(&workspace).as_deref(), Some(target));
    assert_scope_matches_fixture(&scope, &marked, target);
    assert_eq!(
        export_names(&mut workspace),
        marked,
        "Copy must act on the retained marked set"
    );
}

/// Preparing unmarked echo preserves both the visible and filter-hidden mark.
#[test]
fn unmarked_target_keeps_hidden_marks() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(context_fixture());
    toggle_named(&mut workspace, &registry, "alpha.txt");
    toggle_named(&mut workspace, &registry, "charlie.log");
    let marked = selected_names(&workspace);
    exec(
        &mut workspace,
        &registry,
        "nav.quick_filter",
        json!({ "pattern": "*.txt" }),
    );
    let visible = visible_names(&workspace);
    assert!(
        visible.contains(&"echo.txt".to_owned()) && visible.contains(&"alpha.txt".to_owned()),
        "filter must keep alpha and echo visible"
    );
    assert!(
        !visible.contains(&"charlie.log".to_owned()),
        "filter must hide charlie to exercise hidden-mark preservation"
    );
    assert!(
        selected_names(&workspace).contains("alpha.txt"),
        "visible alpha stays marked before the unmarked prepare"
    );

    let target = "echo.txt";
    assert!(
        !window(&workspace)
            .rows
            .iter()
            .find(|row| row.name == target)
            .expect("echo is visible")
            .selected,
        "echo must be unmarked to get a single-row scope"
    );
    let scope = prepare_at(&mut workspace, &registry, Some(target));
    let only_echo = names([target]);
    assert_eq!(selected_names(&workspace), names(["alpha.txt"]));
    assert_eq!(cursor_name(&workspace).as_deref(), Some(target));
    assert_scope_matches_fixture(&scope, &only_echo, target);
    assert_eq!(export_names(&mut workspace), only_echo);
    exec(
        &mut workspace,
        &registry,
        "select.context_release",
        json!({ "token": scope["token"].as_u64().expect("token") }),
    );

    exec(
        &mut workspace,
        &registry,
        "nav.quick_filter",
        json!({ "pattern": "" }),
    );
    assert_eq!(
        selected_names(&workspace),
        marked,
        "the hidden mark becomes visible when the filter is cleared"
    );
    assert_eq!(export_names(&mut workspace), marked);
}

/// A later select.all is a new set: validate refuses and leaves it alone.
#[test]
fn validate_refuses_after_select_all_without_touching_the_new_set() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(context_fixture());
    toggle_named(&mut workspace, &registry, "alpha.txt");
    let scope = prepare_at(&mut workspace, &registry, Some("alpha.txt"));
    let token = scope["token"].as_u64().expect("token");
    exec(&mut workspace, &registry, "select.all", Value::Null);
    let after_all = selected_names(&workspace);
    assert!(
        after_all.len() > 1,
        "select.all must enlarge the fixture set so a no-op validate cannot hide"
    );

    let error = exec_err(
        &mut workspace,
        &registry,
        "select.context_validate",
        json!({ "token": token }),
    );
    assert_stale_refusal(&error);
    assert_eq!(
        selected_names(&workspace),
        after_all,
        "a stale menu must not rewrite the newer selected set"
    );
}

/// Sort bumps listing generation; validate of the captured token refuses.
#[test]
fn validate_refuses_after_a_listing_generation_change() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(context_fixture());
    let target = "bravo.txt";
    let scope = prepare_at(&mut workspace, &registry, Some(target));
    let token = scope["token"].as_u64().expect("token");
    let before = selected_names(&workspace);
    let generation_before = window(&workspace).generation;
    exec(
        &mut workspace,
        &registry,
        "view.sort",
        json!({ "key": "Size", "direction": "Desc" }),
    );
    let generation_after = window(&workspace).generation;
    assert_ne!(
        generation_after, generation_before,
        "sort must change generation so the stale token is distinguishable"
    );

    let error = exec_err(
        &mut workspace,
        &registry,
        "select.context_validate",
        json!({ "token": token }),
    );
    assert_stale_refusal(&error);
    assert_eq!(selected_names(&workspace), before);
}

/// Stale source identity/generation on prepare mutates nothing.
#[test]
fn stale_prepare_identity_mutates_nothing() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(context_fixture());
    toggle_named(&mut workspace, &registry, "alpha.txt");
    let before = selected_names(&workspace);
    let cursor_before = cursor_name(&workspace);
    let rendered = window(&workspace);
    let tab = workspace.column(PaneSide::Left).active().id();
    let target = index_of(&workspace, "echo.txt");

    let generation_error = exec_err(
        &mut workspace,
        &registry,
        "select.context_prepare",
        json!({
            "index": target,
            "generation": rendered.generation.saturating_add(9),
            "source_id": rendered.source_id,
            "pane": "left",
            "tab": tab,
        }),
    );
    assert_stale_refusal(&generation_error);
    assert_eq!(selected_names(&workspace), before);
    assert_eq!(cursor_name(&workspace), cursor_before);

    let source_error = exec_err(
        &mut workspace,
        &registry,
        "select.context_prepare",
        json!({
            "index": target,
            "generation": rendered.generation,
            "source_id": 0,
            "pane": "left",
            "tab": tab,
        }),
    );
    assert_stale_refusal(&source_error);
    assert_eq!(selected_names(&workspace), before);
    assert_eq!(cursor_name(&workspace), cursor_before);
}

/// Keyboard invocation (no index) uses the marks with the cursor on any row.
#[test]
fn keyboard_prepare_uses_marks_from_an_unmarked_cursor_row() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(context_fixture());
    toggle_named(&mut workspace, &registry, "alpha.txt");
    toggle_named(&mut workspace, &registry, "charlie.log");
    let marked = selected_names(&workspace);
    cursor_to_named(&mut workspace, &registry, "echo.txt");
    let scope = prepare_at(&mut workspace, &registry, None);
    assert_eq!(selected_names(&workspace), marked);
    assert_eq!(cursor_name(&workspace).as_deref(), Some("echo.txt"));
    assert_scope_matches_fixture(&scope, &marked, "echo.txt");
    assert_eq!(export_names(&mut workspace), marked);
}

/// A conventional parent basename is never marked; scope is navigation-only.
#[test]
fn synthetic_parent_row_is_never_marked() {
    let registry = build_registry().expect("registry");
    let vfs = FakeVfs::builder()
        .dir("/left")
        .dir("/right")
        .file("/left/alpha.txt", 11)
        .file_named("/left", VfsName::from(".."), 3)
        .build();
    let mut workspace = open_workspace(vfs);
    let parent = "..";
    assert!(
        visible_names(&workspace).contains(&parent.to_owned()),
        "fixture must include a parent-named row"
    );
    toggle_named(&mut workspace, &registry, "alpha.txt");
    let marked = selected_names(&workspace);
    let scope = prepare_at(&mut workspace, &registry, Some(parent));
    assert_eq!(selected_names(&workspace), marked);
    assert!(
        !selected_names(&workspace).contains(parent),
        "synthetic parent rows must never become marked"
    );
    assert_eq!(cursor_name(&workspace).as_deref(), Some(parent));
    assert_eq!(scope["name"].as_str(), Some(parent));
    assert_eq!(scope["count"].as_u64().expect("count"), 0);
    assert_eq!(
        scope["parent_only"].as_bool(),
        Some(true),
        "parent rows expose only navigation/folder actions"
    );
}

/// Pointer context prepare ends a keyboard range session.
#[test]
fn prepare_ends_the_keyboard_range_session() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(context_fixture());
    let order = visible_names(&workspace);
    cursor_to_named(&mut workspace, &registry, &order[1]);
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
    let ranged = selected_names(&workspace);
    assert_eq!(ranged, names([&order[1], &order[2], &order[3]]));

    let target = order[4].clone();
    prepare_at(&mut workspace, &registry, Some(&target));
    exec(
        &mut workspace,
        &registry,
        "select.range_down",
        json!({ "additive": false }),
    );
    let after = selected_names(&workspace);
    let fresh_cursor = cursor_name(&workspace).expect("fresh range cursor");
    assert_eq!(after, names([target.as_str(), fresh_cursor.as_str()]));
    assert!(
        !after.contains(order[3].as_str()),
        "context prepare must end the keyboard range session"
    );
}

/// Unchanged scope validates; the commands are catalogued for quickthorn-cli exec.
#[test]
fn unchanged_scope_validates_and_commands_are_discoverable() {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let mut workspace = open_workspace(context_fixture());
    let target = "delta.txt";
    let scope = prepare_at(&mut workspace, &registry, Some(target));
    let token = scope["token"].as_u64().expect("token");
    let selected = selected_names(&workspace);
    let result = exec(
        &mut workspace,
        &registry,
        "select.context_validate",
        json!({ "token": token }),
    );
    assert!(
        result.is_none(),
        "validate succeeds with nothing to report, got {result:?}"
    );
    assert_eq!(selected_names(&workspace), selected);

    let commands = match handle_query(None, &registry, &keymap, Query::Commands { query: None })
        .expect("registry query")
    {
        QueryResult::Commands(commands) => commands,
        other => panic!("expected Commands, got {other:?}"),
    };
    for id in ["select.context_prepare", "select.context_validate"] {
        assert!(
            commands.iter().any(|command| command.id == id),
            "{id} must be discoverable for quickthorn-cli exec"
        );
    }
}

/// Right-click an unmarked row, then dismiss. The marks survive both commands.
#[test]
fn release_ends_the_scope_and_preserves_marks_and_cursor() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(context_fixture());
    toggle_named(&mut workspace, &registry, "alpha.txt");
    toggle_named(&mut workspace, &registry, "charlie.log");
    let before = selected_names(&workspace);

    let scope = prepare_at(&mut workspace, &registry, Some("echo.txt"));
    assert_eq!(selected_names(&workspace), before);
    let token = scope["token"].as_u64().expect("token");
    let cursor = cursor_name(&workspace);
    assert_eq!(cursor.as_deref(), Some("echo.txt"));
    let result = exec(
        &mut workspace,
        &registry,
        "select.context_release",
        json!({ "token": token }),
    );
    assert!(result.is_none());
    assert_eq!(selected_names(&workspace), before);
    assert_eq!(cursor_name(&workspace), cursor);
    assert_stale_refusal(&exec_err(
        &mut workspace,
        &registry,
        "select.context_validate",
        json!({ "token": token }),
    ));

    // With nothing marked before, release leaves nothing marked.
    exec(&mut workspace, &registry, "select.clear", Value::Null);
    assert!(selected_names(&workspace).is_empty());
    let scope = prepare_at(&mut workspace, &registry, Some("bravo.txt"));
    assert!(selected_names(&workspace).is_empty());
    assert_eq!(cursor_name(&workspace).as_deref(), Some("bravo.txt"));
    exec(
        &mut workspace,
        &registry,
        "select.context_release",
        json!({ "token": scope["token"].as_u64().expect("token") }),
    );
    assert!(selected_names(&workspace).is_empty());
}

/// A stale release (the selection moved on after prepare) changes nothing,
/// and a marked target's release keeps the retained batch.
#[test]
fn stale_or_retained_release_changes_nothing() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(context_fixture());
    toggle_named(&mut workspace, &registry, "alpha.txt");
    let scope = prepare_at(&mut workspace, &registry, Some("delta.txt"));
    let token = scope["token"].as_u64().expect("token");
    toggle_named(&mut workspace, &registry, "bravo.txt");
    let newer = selected_names(&workspace);
    exec(
        &mut workspace,
        &registry,
        "select.context_release",
        json!({ "token": token }),
    );
    assert_eq!(selected_names(&workspace), newer, "newer marks win");

    let marked = selected_names(&workspace);
    let scope = prepare_at(&mut workspace, &registry, Some("bravo.txt"));
    assert_eq!(selected_names(&workspace), marked);
    exec(
        &mut workspace,
        &registry,
        "select.context_release",
        json!({ "token": scope["token"].as_u64().expect("token") }),
    );
    assert_eq!(selected_names(&workspace), marked);
}

/// Repeated prepares leave the marks in place and replace the scope token.
#[test]
fn release_after_repeated_prepares_leaves_the_original_marks() {
    let registry = build_registry().expect("registry");
    let mut workspace = open_workspace(context_fixture());
    toggle_named(&mut workspace, &registry, "alpha.txt");
    toggle_named(&mut workspace, &registry, "charlie.log");
    let before = selected_names(&workspace);

    let first = prepare_at(&mut workspace, &registry, Some("echo.txt"));
    assert_eq!(selected_names(&workspace), before);
    prepare_at(&mut workspace, &registry, Some("echo.txt"));
    let scope = prepare_at(&mut workspace, &registry, Some("bravo.txt"));
    assert_eq!(selected_names(&workspace), before);
    exec(
        &mut workspace,
        &registry,
        "select.context_release",
        json!({ "token": first["token"].as_u64().expect("token") }),
    );
    exec(
        &mut workspace,
        &registry,
        "select.context_validate",
        json!({ "token": scope["token"].as_u64().expect("token") }),
    );
    assert_eq!(cursor_name(&workspace).as_deref(), Some("bravo.txt"));
    exec(
        &mut workspace,
        &registry,
        "select.context_release",
        json!({ "token": scope["token"].as_u64().expect("token") }),
    );
    assert_eq!(selected_names(&workspace), before);
}
