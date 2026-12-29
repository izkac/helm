//! Regression contracts for workspace-favorites-navigation (distinct src and captured panes).
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Command, PaneSide};
use quickthorn_core::{build_registry, handle_command, HotlistStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture path")
}

fn workspace() -> Workspace {
    let vfs = FakeVfs::builder()
        .dir("/client-a/src")
        .dir("/client-b/src")
        .dir("/elsewhere")
        .file("/client-a/src/marked.txt", 6)
        .build()
        .with_kind(quickthorn_vfs::ProviderKind::Local);
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(vfs));
    let workspace =
        Workspace::new(mounts, path("/client-a/src"), path("/client-b/src")).expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = workspace
            .column(side)
            .active()
            .file()
            .expect("file")
            .session();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    workspace
}

fn execute(workspace: &mut Workspace, id: &str, args: Value) {
    let result = handle_command(
        workspace,
        &build_registry().expect("registry"),
        Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        },
    )
    .expect("favorite command");
    if let Some(quickthorn_api::QueryResult::FolderOpen(result)) = result {
        workspace
            .wait_folder_open(&result.intent, Duration::from_secs(5))
            .expect("folder open completes");
    }
}

fn capture(workspace: &Workspace, pane: PaneSide) -> Value {
    let tab = workspace.column(pane).active();
    json!({"pane": pane, "tab": tab.id(), "route_generation": tab.route_generation()})
}

#[test]
fn favorites_folder_context_add_revalidates_the_original_scope_and_never_changes_marks() {
    let dir = tempfile::tempdir().expect("store");
    let mut ws = workspace();
    ws.attach_hotlist_store(HotlistStore::at(dir.path().join("hotlist.toml")))
        .expect("attach");
    ws.cursor_first().expect("cursor");
    ws.toggle_selection().expect("mark");
    let before = ws.session_snapshot();
    let registry = build_registry().expect("registry");
    let Some(quickthorn_api::QueryResult::ContextScope(scope)) = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "select.context_prepare".into(),
            args: json!({"folder":true}),
        },
    )
    .expect("capture") else {
        panic!("expected folder scope");
    };
    execute(
        &mut ws,
        "hotlist.add",
        json!({"folder_context":scope.token}),
    );
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(ws.hotlist().entries().len(), 1);
    ws.navigate(PaneSide::Left, path("/elsewhere"))
        .expect("new route");
    assert!(matches!(
        handle_command(
            &mut ws,
            &registry,
            Command::Execute {
                binding_chord: None,
                id: "hotlist.add".into(),
                args: json!({"folder_context":scope.token}),
            }
        ),
        Err(quickthorn_api::ApiError {
            kind: quickthorn_api::ApiErrorKind::ContextScopeStale,
            ..
        })
    ));
    assert_eq!(ws.hotlist().entries().len(), 1);
}

#[test]
fn favorite_management_search_retains_alias_records_and_queries_ids_beyond_the_first_page() {
    let dir = tempfile::tempdir().expect("store");
    let file = dir.path().join("hotlist.toml");
    let mut legacy = "[[entry]]\nname = \"First alias\"\npath = \"/client-a/src\"\n[[entry]]\nname = \"Second alias\"\npath = \"/client-a/src\"\n".to_owned();
    for index in 0..250 {
        legacy.push_str(&format!(
            "[[entry]]\nname = \"Record {index}\"\npath = \"/collection/{index}\"\n"
        ));
    }
    std::fs::write(&file, legacy).expect("legacy fixture");
    let mut ws = workspace();
    ws.attach_hotlist_store(HotlistStore::at(file))
        .expect("migration");
    let aliases = ws
        .hotlist_window_filtered(0, 50, None, Some("alias"))
        .expect("manager search");
    assert_eq!(aliases.total, 2);
    assert_eq!(aliases.entries.len(), 2);
    assert_ne!(aliases.entries[0].id, aliases.entries[1].id);
    assert_eq!(aliases.entries[0].target, aliases.entries[1].target);
    let last = ws.hotlist().entries().last().expect("last").id.clone();
    let registry = build_registry().expect("registry");
    let keymap = quickthorn_core::default_keymap().expect("default keymap");
    let quickthorn_api::QueryResult::Hotlist(detail) = quickthorn_core::handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        quickthorn_api::Query::Favorite { id: last.clone() },
    )
    .expect("bounded stable-ID detail") else {
        panic!("expected favorite detail");
    };
    assert_eq!(detail.entries.len(), 1);
    assert_eq!(detail.entries[0].id, last);
    assert_eq!(detail.offset, 251);
    assert_eq!(detail.entries[0].name, "Record 249");
    assert!(ws
        .hotlist_window_filtered(0, 50, None, Some(&"x".repeat(1025)))
        .is_err());
}

#[test]
fn favorites_distinct_src_folders_never_overwrite_each_other() {
    let dir = tempfile::tempdir().expect("store directory");
    let mut workspace = workspace();
    workspace
        .attach_hotlist_store(HotlistStore::at(dir.path().join("hotlist.toml")))
        .expect("attach");
    execute(&mut workspace, "hotlist.add", Value::Null);
    workspace.set_active_side(PaneSide::Right);
    execute(&mut workspace, "hotlist.add", Value::Null);
    assert_eq!(
        workspace.hotlist().entries().len(),
        2,
        "same basename is not identity"
    );
}

#[test]
fn favorites_current_folder_go_preserves_cursor_selection_and_history() {
    let dir = tempfile::tempdir().expect("store directory");
    let mut workspace = workspace();
    workspace
        .attach_hotlist_store(HotlistStore::at(dir.path().join("hotlist.toml")))
        .expect("attach");
    execute(&mut workspace, "hotlist.add", Value::Null);
    let content = workspace
        .column(workspace.active_side())
        .active()
        .file()
        .expect("file")
        .query_window(0, 64)
        .rows
        .iter()
        .position(|row| !row.is_parent)
        .expect("content row") as u64;
    workspace.toggle_selection_at(content).expect("mark source");
    let tab = workspace.column(PaneSide::Left).active();
    let generation = tab.route_generation();
    let file = tab.file().expect("file");
    let selection = file.selection().clone();
    let cursor = file.cursor();
    execute(&mut workspace, "hotlist.go", json!({"name": "src"}));
    let tab = workspace.column(PaneSide::Left).active();
    assert_eq!(
        tab.route_generation(),
        generation,
        "same folder must not replace the route"
    );
    assert_eq!(tab.file().expect("file").selection(), &selection);
    assert_eq!(tab.file().expect("file").cursor(), cursor);
}

#[test]
fn favorites_add_captures_inactive_pane_without_switching_focus() {
    let dir = tempfile::tempdir().expect("store directory");
    let mut workspace = workspace();
    workspace
        .attach_hotlist_store(HotlistStore::at(dir.path().join("hotlist.toml")))
        .expect("attach");
    let content = workspace
        .column(workspace.active_side())
        .active()
        .file()
        .expect("file")
        .query_window(0, 64)
        .rows
        .iter()
        .position(|row| !row.is_parent)
        .expect("content row") as u64;
    workspace.toggle_selection_at(content).expect("mark source");
    let source = capture(&workspace, PaneSide::Right);
    execute(&mut workspace, "hotlist.add", json!({"source": source}));
    assert_eq!(workspace.active_side(), PaneSide::Left);
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .selection()
            .len(),
        1
    );
    assert_eq!(
        quickthorn_core::favorite_local_path(
            workspace.hotlist().entries()[0]
                .folder_target()
                .expect("folder")
        )
        .expect("exact target"),
        path("/client-b/src")
    );
}

#[test]
fn favorites_go_targets_the_captured_inactive_pane_and_preserves_source_marks() {
    let dir = tempfile::tempdir().expect("store directory");
    let store = HotlistStore::at(dir.path().join("hotlist.toml"));
    store
        .upsert("away", path("/elsewhere"))
        .expect("seed destination");
    let mut workspace = workspace();
    workspace.attach_hotlist_store(store).expect("attach");
    let content = workspace
        .column(workspace.active_side())
        .active()
        .file()
        .expect("file")
        .query_window(0, 64)
        .rows
        .iter()
        .position(|row| !row.is_parent)
        .expect("content row") as u64;
    workspace.toggle_selection_at(content).expect("mark source");
    let context = json!({"source": capture(&workspace, PaneSide::Right), "other": capture(&workspace, PaneSide::Left)});
    execute(
        &mut workspace,
        "hotlist.go",
        json!({"name": "away", "context": context}),
    );
    let left = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("left");
    assert_eq!(left.path(), &path("/client-a/src"));
    assert_eq!(left.selection().len(), 1);
    assert_eq!(
        workspace
            .column(PaneSide::Right)
            .active()
            .file()
            .expect("right")
            .path(),
        &path("/elsewhere")
    );
}

#[test]
fn favorites_external_refresh_keeps_last_valid_data_until_repaired() {
    let dir = tempfile::tempdir().expect("store directory");
    let store = HotlistStore::at(dir.path().join("hotlist.toml"));
    let mut workspace = workspace();
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach");
    execute(&mut workspace, "hotlist.add", Value::Null);
    let before = workspace.hotlist_window(0, 50, None).expect("cached page");
    let valid = std::fs::read(store.path()).expect("valid document");
    std::fs::write(store.path(), "version=2\nbroken=[").expect("external invalid edit");
    // Cached reads never reopen storage, even while the file is malformed.
    assert_eq!(
        workspace.hotlist_window(0, 50, None).expect("cached"),
        before
    );
    let refresh = workspace
        .prepare_favorites_refresh_if_changed(false)
        .expect("prepare");
    assert!(workspace.finish_favorite_write(refresh.perform()).is_err());
    let failed = workspace.hotlist_window(0, 50, None).expect("last valid");
    assert_eq!(failed.entries, before.entries);
    assert!(!failed.mutations_available);
    assert!(failed.diagnostic.is_some());
    assert!(workspace
        .prepare_hotlist_add(quickthorn_api::HotlistAddArgs::NoArgs(()))
        .is_err());
    std::fs::write(store.path(), valid).expect("repair external file");
    workspace.hotlist_refresh().expect("recover");
    assert!(
        workspace
            .hotlist_window(0, 50, None)
            .expect("recovered")
            .mutations_available
    );
    store
        .upsert("external", path("/elsewhere"))
        .expect("another process writes");
    let refresh = workspace
        .prepare_favorites_refresh_if_changed(false)
        .expect("prepare");
    workspace
        .finish_favorite_write(refresh.perform())
        .expect("observe change");
    assert_eq!(workspace.hotlist().entries().len(), 2);
    assert!(workspace
        .hotlist_window(0, 50, Some(&before.revision))
        .is_err());
}

#[test]
fn favorites_invalid_draft_keeps_writes_available_but_invalid_store_disables_them() {
    let dir = tempfile::tempdir().expect("store directory");
    let store = HotlistStore::at(dir.path().join("hotlist.toml"));
    let mut workspace = workspace();
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach");
    execute(&mut workspace, "hotlist.add", Value::Null);
    let revision = workspace.hotlist().revision();
    let mut record = workspace.hotlist().entries()[0].clone();
    record.alias = Some("x".repeat(65));
    let write = workspace
        .prepare_favorite_mutation(quickthorn_api::FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: revision.clone(),
            mutation: quickthorn_api::FavoriteMutation::Edit { record },
        })
        .expect("prepare");
    assert!(workspace.finish_favorite_write(write.perform()).is_err());
    assert!(
        workspace
            .hotlist_window(0, 50, None)
            .expect("bad draft is field-local")
            .mutations_available
    );
    let mut invalid: toml::Value =
        toml::from_str(&std::fs::read_to_string(store.path()).expect("document")).expect("TOML");
    invalid["favorite"][0]
        .as_table_mut()
        .expect("favorite table")
        .insert("alias".into(), toml::Value::String("x".repeat(65)));
    std::fs::write(
        store.path(),
        toml::to_string(&invalid).expect("invalid store document"),
    )
    .expect("external edit");
    let write = workspace
        .prepare_hotlist_add(quickthorn_api::HotlistAddArgs::NoArgs(()))
        .expect("prepared before detecting external invalid data");
    assert!(workspace.finish_favorite_write(write.perform()).is_err());
    let page = workspace.hotlist_window(0, 50, None).expect("last valid");
    assert!(!page.mutations_available);
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.revision, revision);
}

#[test]
fn favorites_delayed_writer_and_refresh_never_rewind_live_cache() {
    let dir = tempfile::tempdir().expect("store directory");
    let mut workspace = workspace();
    workspace
        .attach_hotlist_store(HotlistStore::at(dir.path().join("hotlist.toml")))
        .expect("attach");
    let left = workspace.capture_folder_pane(PaneSide::Left);
    let right = workspace.capture_folder_pane(PaneSide::Right);
    let prepare = |workspace: &Workspace, source| {
        workspace
            .prepare_hotlist_add(serde_json::from_value(json!({"source": source})).expect("args"))
            .expect("prepare")
    };
    let first = prepare(&workspace, left).perform();
    let refresh = workspace
        .prepare_favorites_refresh()
        .expect("prepare refresh")
        .perform();
    let second = prepare(&workspace, right).perform();
    workspace
        .finish_favorite_write(second)
        .expect("newer writer lands first");
    workspace
        .finish_favorite_write(first)
        .expect("older acknowledgement");
    assert_eq!(workspace.hotlist().entries().len(), 2);
    assert!(
        workspace.finish_favorite_write(refresh).is_err(),
        "old refresh refuses to rewind"
    );
    assert_eq!(workspace.hotlist().entries().len(), 2);
}

#[test]
fn favorites_lock_wait_runs_outside_the_workspace_critical_section() {
    let dir = tempfile::tempdir().expect("store directory");
    let store = HotlistStore::at(dir.path().join("hotlist.toml"));
    let mut workspace = workspace();
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach");
    store
        .upsert("seed", path("/elsewhere"))
        .expect("create lock inode");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.path().join("hotlist.toml.lock"))
        .expect("lock inode");
    lock.lock().expect("other writer holds lock");
    let shared = Arc::new(std::sync::Mutex::new(workspace));
    let write = shared
        .lock()
        .expect("workspace lock")
        .prepare_hotlist_add(quickthorn_api::HotlistAddArgs::NoArgs(()))
        .expect("capture write");
    let worker = std::thread::spawn(move || write.perform());
    // Availability is asserted through successful lock acquisition and domain
    // queries, without a timing threshold on a loaded test runner.
    assert!(shared
        .try_lock()
        .expect("browsing remains available")
        .hotlist_window(0, 50, None)
        .is_ok());
    drop(lock);
    shared
        .lock()
        .expect("publish lock")
        .finish_favorite_write(worker.join().expect("writer thread"))
        .expect("write publishes");
}
