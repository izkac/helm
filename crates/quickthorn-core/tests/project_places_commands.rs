//! Project-places task 5.4: shared hotlist commands and their availability.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, CommandInfo, FolderSearchArgs, FolderSearchSource, PaneSide,
    ProjectPlacesShowFileArgs, ProjectPlacesStatus, Query, QueryResult,
};
use quickthorn_core::{
    build_registry, default_keymap, favorite_local_target, favorite_target_display, handle_command,
    handle_query, HotlistStore, SettingsStore, Workspace, SCHEMA_VERSION,
};
use quickthorn_testkit::{FakeVfs, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsProvider};
use serde_json::{json, Value};

const RELOAD: &str = "hotlist.project_reload";
const SHOW: &str = "hotlist.project_show_file";
const ADD: &str = "hotlist.project_add_favorite";

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

fn document(label: &str, target: &str) -> Vec<u8> {
    format!("version = 1\n\n[[place]]\nlabel = \"{label}\"\ntarget = \"{target}\"\n").into_bytes()
}

fn local(builder: quickthorn_testkit::FakeVfsBuilder, kind: ProviderKind) -> Arc<FakeVfs> {
    Arc::new(builder.build().with_kind(kind))
}

fn workspace_at(vfs: &Arc<FakeVfs>, left: &str, right: &str) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    Workspace::new(mounts, path(left), path(right)).expect("workspace")
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "condition was not reached");
}

fn wait_listed(workspace: &Workspace, side: PaneSide) {
    let session = workspace
        .column(side)
        .active()
        .file()
        .expect("file tab")
        .session();
    wait_until(|| session.is_complete());
}

fn wait_settled(workspace: &Workspace) {
    wait_until(|| {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .all(|side| workspace.project_places_state(side).status != ProjectPlacesStatus::Pending)
    });
}

fn project_tree(kind: ProviderKind) -> Arc<FakeVfs> {
    local(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/quickthorn")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content(
                "/work/quickthorn/.quickthorn/places.toml",
                document("Docs", "docs"),
            )
            .dir("/work/quickthorn/docs")
            .dir("/work/quickthorn/src")
            .dir("/other")
            .dir("/other/.quickthorn")
            .file_with_content("/other/.quickthorn/places.toml", document("Other", ".")),
        kind,
    )
}

#[allow(clippy::panic)]
fn commands(workspace: &mut Workspace, query: Option<&str>) -> Vec<CommandInfo> {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let result = handle_query(
        Some(workspace),
        &registry,
        &keymap,
        Query::Commands {
            query: query.map(str::to_owned),
        },
    )
    .expect("command list");
    let QueryResult::Commands(commands) = result else {
        panic!("commands result");
    };
    commands
}

fn command<'a>(commands: &'a [CommandInfo], id: &str) -> &'a CommandInfo {
    commands.iter().find(|command| command.id == id).expect(id)
}

fn execute(
    workspace: &mut Workspace,
    id: &str,
    args: Value,
) -> Result<Option<QueryResult>, ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute": {"id": id, "args": args}})).expect("command");
    let registry = build_registry().expect("registry");
    handle_command(workspace, &registry, command)
}

fn place_id(workspace: &Workspace, side: PaneSide, target: &str) -> Option<String> {
    let context = workspace.capture_folder_context(Some(side));
    workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Project,
            context: Some(context.source),
            len: 50,
            ..Default::default()
        })
        .expect("project rows")
        .rows
        .into_iter()
        .find(|row| {
            row.project
                .as_ref()
                .is_some_and(|project| project.relative_target == target)
        })
        .map(|row| row.id)
}

fn cursor_name(workspace: &Workspace, side: PaneSide) -> Option<String> {
    let file = workspace.column(side).active().file().expect("file tab");
    file.cursor()
        .and_then(|id| file.session().entry(id).map(|row| row.name))
}

fn writes(vfs: &FakeVfs) -> u64 {
    vfs.call_count(OpKind::Write) + vfs.call_count(OpKind::WriteChunk)
}

fn discovery(vfs: &FakeVfs) -> (u64, u64) {
    (
        vfs.call_count(OpKind::MetadataNoFollow),
        vfs.call_count(OpKind::ReadBoundedNoFollow),
    )
}

fn attach_store(workspace: &mut Workspace) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("favorites dir");
    workspace
        .attach_hotlist_store(HotlistStore::at(dir.path().join("hotlist.toml")))
        .expect("attach favorites");
    dir
}

fn disabled_workspace(vfs: &Arc<FakeVfs>) -> (tempfile::TempDir, Workspace) {
    let dir = tempfile::tempdir().expect("settings dir");
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    let body = format!("version = {SCHEMA_VERSION}\n\n[navigation]\nproject_places = false\n");
    std::fs::write(store.path(), body).expect("settings");
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let workspace = Workspace::new_with_clock_drives_and_settings(
        mounts,
        path("/work/quickthorn/src"),
        path("/other"),
        Arc::new(quickthorn_testkit::TestClock::new(Duration::ZERO)),
        quickthorn_platform::drives::DriveCache::native(),
        Some(store),
    )
    .expect("disabled workspace");
    (dir, workspace)
}

#[test]
fn palette_lists_project_commands_without_bindings_when_a_project_is_active() {
    let vfs = project_tree(ProviderKind::Local);
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/other");
    wait_until(|| place_id(&workspace, PaneSide::Left, "docs").is_some());
    let _store = attach_store(&mut workspace);
    let listed = commands(&mut workspace, Some("project places"));
    for id in [RELOAD, SHOW, ADD] {
        let command = command(&listed, id);
        assert!(command.bindings.is_empty(), "{id}");
        assert_eq!(command.unavailable_reason, None, "{id}");
    }
}

#[test]
fn disabled_reload_and_add_name_the_setting_and_do_not_discover() {
    let vfs = project_tree(ProviderKind::Local);
    let (_settings, mut workspace) = disabled_workspace(&vfs);
    wait_settled(&workspace);
    let before = discovery(&vfs);
    let listed = commands(&mut workspace, None);
    for id in [RELOAD, ADD] {
        let reason = command(&listed, id).unavailable_reason.clone().expect(id);
        assert!(
            reason.contains("navigation.project_places"),
            "{id}: {reason}"
        );
    }
    let reload = execute(&mut workspace, RELOAD, Value::Null).expect_err("disabled reload");
    assert_eq!(reload.kind, ApiErrorKind::ProjectPlacesDisabled);
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let add = execute(
        &mut workspace,
        ADD,
        json!({"context": context, "id": "missing"}),
    )
    .expect_err("disabled add");
    assert_eq!(add.kind, ApiErrorKind::ProjectPlacesDisabled);
    assert_eq!(discovery(&vfs), before);
}

#[test]
fn an_unsupported_route_names_the_route_and_reload_does_not_discover() {
    let vfs = project_tree(ProviderKind::Archive);
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/other");
    wait_settled(&workspace);
    assert_eq!(
        workspace.project_places_state(PaneSide::Left).status,
        ProjectPlacesStatus::NotApplicable
    );
    let before = discovery(&vfs);
    let listed = commands(&mut workspace, None);
    for id in [RELOAD, SHOW, ADD] {
        let reason = command(&listed, id).unavailable_reason.clone().expect(id);
        assert!(
            reason.contains("not supported on this route"),
            "{id}: {reason}"
        );
    }
    let error = execute(&mut workspace, RELOAD, Value::Null).expect_err("route");
    assert_eq!(error.kind, ApiErrorKind::ProjectPlacesUnsupportedRoute);
    assert_eq!(discovery(&vfs), before);
}

#[test]
fn no_project_hides_show_and_add_and_leaves_reload_available() {
    let vfs = local(
        FakeVfs::builder().dir("/plain").dir("/other"),
        ProviderKind::Local,
    );
    let mut workspace = workspace_at(&vfs, "/plain", "/other");
    wait_settled(&workspace);
    let listed = commands(&mut workspace, None);
    for id in [SHOW, ADD] {
        let reason = command(&listed, id).unavailable_reason.clone().expect(id);
        assert!(
            reason.to_lowercase().contains("no project"),
            "{id}: {reason}"
        );
    }
    assert_eq!(command(&listed, RELOAD).unavailable_reason, None);
}

#[test]
fn an_invalid_file_keeps_show_file_and_does_not_change_the_file() {
    let bytes = b"version = 2\n".to_vec();
    let vfs = local(
        FakeVfs::builder()
            .dir("/work")
            .dir("/work/quickthorn")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content("/work/quickthorn/.quickthorn/places.toml", bytes.clone())
            .dir("/other"),
        ProviderKind::Local,
    );
    let mut workspace = workspace_at(&vfs, "/work/quickthorn", "/other");
    wait_until(|| {
        workspace.project_places_state(PaneSide::Left).status == ProjectPlacesStatus::Invalid
    });
    let listed = commands(&mut workspace, None);
    assert_eq!(command(&listed, SHOW).unavailable_reason, None);
    for id in [RELOAD, ADD] {
        let reason = command(&listed, id).unavailable_reason.clone().expect(id);
        assert!(reason.to_lowercase().contains("invalid"), "{id}: {reason}");
    }
    let before_writes = writes(&vfs);
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let receipt = execute(
        &mut workspace,
        SHOW,
        serde_json::to_value(ProjectPlacesShowFileArgs { context }).expect("args"),
    )
    .expect("show invalid file");
    let Some(QueryResult::FolderOpen(receipt)) = receipt else {
        panic!("show must return its navigation receipt");
    };
    workspace
        .wait_folder_open(&receipt.intent, Duration::from_secs(5))
        .expect("show arrival");
    wait_listed(&workspace, PaneSide::Left);
    workspace.apply_pending_session_rebinds();
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file tab")
            .path()
            .display(),
        "/work/quickthorn/.quickthorn"
    );
    assert_eq!(
        cursor_name(&workspace, PaneSide::Left).as_deref(),
        Some("places.toml")
    );
    assert_eq!(writes(&vfs), before_writes);
    let after = vfs
        .read_bounded_no_follow(
            &path("/work/quickthorn/.quickthorn/places.toml"),
            bytes.len(),
        )
        .expect("read places");
    assert_eq!(after, bytes);
}

#[test]
fn a_missing_favorites_store_hides_only_add() {
    let vfs = project_tree(ProviderKind::Local);
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/other");
    wait_until(|| place_id(&workspace, PaneSide::Left, "docs").is_some());
    let listed = commands(&mut workspace, None);
    assert_eq!(command(&listed, RELOAD).unavailable_reason, None);
    assert_eq!(command(&listed, SHOW).unavailable_reason, None);
    let reason = command(&listed, ADD)
        .unavailable_reason
        .clone()
        .expect("add");
    assert!(reason.to_lowercase().contains("store"), "{reason}");
    let id = place_id(&workspace, PaneSide::Left, "docs").expect("docs");
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let error =
        execute(&mut workspace, ADD, json!({"context": context, "id": id})).expect_err("no store");
    assert_eq!(error.kind, ApiErrorKind::HotlistIo);
}

#[test]
fn add_favorite_persists_and_an_existing_target_is_unchanged() {
    let vfs = project_tree(ProviderKind::Local);
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/other");
    wait_until(|| place_id(&workspace, PaneSide::Left, "docs").is_some());
    let dir = attach_store(&mut workspace);
    let id = place_id(&workspace, PaneSide::Left, "docs").expect("docs");
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let before_writes = writes(&vfs);
    let first = execute(
        &mut workspace,
        ADD,
        json!({"context": context.clone(), "id": id.clone()}),
    )
    .expect("add");
    let Some(QueryResult::FavoriteMutation(added)) = first else {
        panic!("add result: {first:?}");
    };
    assert!(added.changed);
    let saved = HotlistStore::at(dir.path().join("hotlist.toml"))
        .load()
        .expect("load favorites");
    assert_eq!(saved.entries().len(), 1);
    assert_eq!(saved.entries()[0].name, "Docs");
    assert_eq!(
        favorite_target_display(saved.entries()[0].folder_target().expect("folder")),
        favorite_target_display(&favorite_local_target(&path("/work/quickthorn/docs")))
    );
    let second =
        execute(&mut workspace, ADD, json!({"context": context, "id": id})).expect("add again");
    let Some(QueryResult::FavoriteMutation(again)) = second else {
        panic!("second add result: {second:?}");
    };
    assert!(!again.changed);
    assert_eq!(again.record_id, added.record_id);
    assert_eq!(writes(&vfs), before_writes);
}

#[test]
fn reload_rediscovers_without_writing_the_project() {
    let vfs = project_tree(ProviderKind::Local);
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/other");
    wait_until(|| place_id(&workspace, PaneSide::Left, "docs").is_some());
    let replacement = document("Src", "src");
    let mut handle = vfs
        .write(
            &path("/work/quickthorn/.quickthorn/places.toml"),
            quickthorn_vfs::WriteOptions::default(),
        )
        .expect("rewrite");
    handle.write(&replacement).expect("bytes");
    handle.finish().expect("publish");
    let before_writes = writes(&vfs);
    execute(&mut workspace, RELOAD, Value::Null).expect("reload");
    wait_until(|| {
        place_id(&workspace, PaneSide::Left, "docs").is_none()
            && place_id(&workspace, PaneSide::Left, "src").is_some()
    });
    assert_eq!(writes(&vfs), before_writes);
}

#[test]
fn a_removed_place_is_stale_for_add_and_writes_nothing() {
    let vfs = project_tree(ProviderKind::Local);
    let mut workspace = workspace_at(&vfs, "/work/quickthorn/src", "/other");
    wait_until(|| place_id(&workspace, PaneSide::Left, "docs").is_some());
    let dir = attach_store(&mut workspace);
    let id = place_id(&workspace, PaneSide::Left, "docs").expect("docs");
    let replacement = document("Src", "src");
    let mut handle = vfs
        .write(
            &path("/work/quickthorn/.quickthorn/places.toml"),
            quickthorn_vfs::WriteOptions::default(),
        )
        .expect("rewrite");
    handle.write(&replacement).expect("bytes");
    handle.finish().expect("publish");
    workspace.reload_project_places();
    wait_until(|| {
        place_id(&workspace, PaneSide::Left, "docs").is_none()
            && place_id(&workspace, PaneSide::Left, "src").is_some()
    });
    let before_writes = writes(&vfs);
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let error =
        execute(&mut workspace, ADD, json!({"context": context, "id": id})).expect_err("stale");
    assert_eq!(error.kind, ApiErrorKind::ProjectPlaceStale);
    assert!(HotlistStore::at(dir.path().join("hotlist.toml"))
        .load()
        .expect("favorites")
        .entries()
        .is_empty());
    assert_eq!(writes(&vfs), before_writes);
}
