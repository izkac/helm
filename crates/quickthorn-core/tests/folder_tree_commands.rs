#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Command, Query, QueryResult, UnavailableCause};
use quickthorn_core::folder_tree::{FolderTree, NodeState, TreeViewId};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, CoreError, PaneSide, Registry,
    Workspace,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{DeleteMode, MountTable, ProviderKind, VPath, VfsError, VfsProvider};
use serde_json::{json, Value};

const SOURCE: &str = "/source";
const OTHER: &str = "/other";
const CHILD: &str = "/source/src";
const GRANDCHILD: &str = "/source/src/nested";

fn path(value: &str) -> VPath {
    VPath::parse(value).unwrap()
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "work did not settle");
        std::thread::yield_now();
    }
}

fn fixture() -> (Workspace, Arc<FakeVfs>, Registry<Workspace>) {
    let provider = Arc::new(
        FakeVfs::builder()
            .dir(SOURCE)
            .dir(OTHER)
            .dir(CHILD)
            .dir(GRANDCHILD)
            .file("/source/marked.txt", 1)
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider.clone());
    let ws = Workspace::new(mounts, path(SOURCE), path(OTHER)).unwrap();
    for pane in [PaneSide::Left, PaneSide::Right] {
        until(|| {
            ws.column(pane)
                .active()
                .file()
                .unwrap()
                .session()
                .is_complete()
        });
    }
    (ws, provider, build_registry().unwrap())
}

fn execute(ws: &mut Workspace, registry: &Registry<Workspace>, id: &str, args: Value) {
    handle_command(
        ws,
        registry,
        Command::Execute {
            id: id.into(),
            args,
            binding_chord: None,
        },
    )
    .unwrap();
}

fn settled(ws: &mut Workspace) -> &mut FolderTree {
    until(|| ws.folder_tree_mut().unwrap().pending_loads() == 0);
    ws.folder_tree_mut().unwrap()
}

fn attach_settings(ws: &mut Workspace) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    ws.set_settings_store(quickthorn_core::SettingsStore::at(
        dir.path().join("settings.toml"),
    ));
    dir
}

#[test]
fn focus_is_temporary_when_layout_is_off_and_refuses_file_operations() {
    let (mut ws, _, registry) = fixture();
    ws.set_active_side(PaneSide::Right);
    let before = ws.session_snapshot();
    execute(&mut ws, &registry, "tree.focus", Value::Null);
    assert_eq!(
        settled(&mut ws).view(TreeViewId::Shared).unwrap().followed,
        path(OTHER)
    );
    let error = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "file.mkdir".into(),
            args: json!({"name": "refused"}),
            binding_chord: None,
        },
    )
    .unwrap_err();
    assert_eq!(error.action.as_deref(), Some("Open the folder in a pane"));
    assert_eq!(ws.active_side(), PaneSide::Right);
    assert_eq!(ws.session_snapshot(), before);
    execute(&mut ws, &registry, "tree.unfocus", Value::Null);
    assert!(ws.folder_tree_mut().is_none());
}

#[test]
fn arrow_commands_use_tree_state_without_opening_a_pane_listing() {
    let (mut ws, provider, registry) = fixture();
    execute(&mut ws, &registry, "tree.focus", Value::Null);
    let view = TreeViewId::Shared;
    settled(&mut ws);
    let before = ws.session_snapshot();
    execute(
        &mut ws,
        &registry,
        "tree.expand",
        json!({"view":"shared", "path":SOURCE}),
    );
    settled(&mut ws);
    execute(
        &mut ws,
        &registry,
        "tree.expand",
        json!({"view":"shared", "path":SOURCE}),
    );
    assert_eq!(settled(&mut ws).view(view).unwrap().cursor, path(CHILD));
    execute(&mut ws, &registry, "tree.expand", Value::Null);
    settled(&mut ws);
    execute(&mut ws, &registry, "tree.expand", Value::Null);
    assert_eq!(
        settled(&mut ws).view(view).unwrap().cursor,
        path(GRANDCHILD)
    );
    let reads = provider.call_count(OpKind::List);
    execute(&mut ws, &registry, "tree.collapse", Value::Null);
    execute(&mut ws, &registry, "tree.collapse", Value::Null);
    let tree = settled(&mut ws).view(view).unwrap();
    assert_eq!(tree.cursor, path(CHILD));
    assert!(!tree.is_expanded(&path(CHILD)));
    execute(&mut ws, &registry, "tree.cursor", json!({"move":"home"}));
    assert_eq!(settled(&mut ws).view(view).unwrap().cursor, VPath::root());
    assert_eq!(provider.call_count(OpKind::List), reads);
    assert_eq!(ws.session_snapshot(), before);
    execute(&mut ws, &registry, "tree.reload", json!({"path":CHILD}));
    settled(&mut ws);
    assert_eq!(provider.call_count(OpKind::List), reads + 1);
}

#[test]
fn panel_cycle_and_pane_toggle_keep_the_saved_tab() {
    let (mut ws, _, registry) = fixture();
    let _settings = attach_settings(&mut ws);
    let tab = TreeViewId::Tab(ws.column(PaneSide::Left).active().id());
    let before = ws.session_snapshot();
    execute(&mut ws, &registry, "tree.panel_cycle", Value::Null);
    assert!(settled(&mut ws).view(TreeViewId::Shared).is_some());
    execute(&mut ws, &registry, "tree.panel_cycle", Value::Null);
    let tree = settled(&mut ws);
    assert!(tree.view(TreeViewId::Shared).is_none());
    assert!(tree.view(TreeViewId::Side(PaneSide::Left)).is_some());
    assert!(tree.view(TreeViewId::Side(PaneSide::Right)).is_some());
    execute(&mut ws, &registry, "tree.pane_toggle", Value::Null);
    assert_eq!(settled(&mut ws).view(tab).unwrap().followed, path(SOURCE));
    execute(&mut ws, &registry, "tree.panel_cycle", Value::Null);
    assert!(settled(&mut ws)
        .view(TreeViewId::Side(PaneSide::Left))
        .is_none());
    assert!(settled(&mut ws).view(tab).is_some());
    execute(&mut ws, &registry, "tree.pane_toggle", Value::Null);
    assert!(ws.folder_tree_mut().is_none());
    assert_eq!(ws.session_snapshot(), before);
}

#[test]
fn pane_toggle_hides_tree_after_tab_leaves_file_route() {
    let (mut ws, _, registry) = fixture();
    let tab = TreeViewId::Tab(ws.column(PaneSide::Left).active().id());
    execute(&mut ws, &registry, "tree.pane_toggle", Value::Null);
    assert!(settled(&mut ws).view(tab).is_some());

    execute(
        &mut ws,
        &registry,
        "locations.browse_network",
        json!({"pane":"left"}),
    );
    assert!(ws.column(PaneSide::Left).active().file().is_err());
    assert!(settled(&mut ws).view(tab).is_some());
    execute(&mut ws, &registry, "tree.pane_toggle", Value::Null);
    assert!(ws.folder_tree_mut().is_none());
}

#[test]
fn find_results_refuse_pane_toggle_and_keep_the_rows() {
    let (mut ws, _, registry) = fixture();
    execute(
        &mut ws,
        &registry,
        "find.start",
        json!({"name":"*.txt", "root":SOURCE}),
    );
    until(|| ws.find_session().unwrap().is_complete());
    execute(&mut ws, &registry, "find.feed_to_listbox", Value::Null);
    let tab = ws.column(PaneSide::Left).active().id();
    let keymap = default_keymap().unwrap();
    let rows = |ws: &mut Workspace| {
        let query = Query::ListWindow {
            tab,
            offset: 0,
            len: 10,
        };
        let QueryResult::Window(window) =
            handle_query(Some(ws), &registry, &keymap, query).unwrap()
        else {
            panic!("expected a pane window");
        };
        window.rows
    };
    let before = rows(&mut ws);
    let error = registry
        .dispatch(&mut ws, "tree.pane_toggle", Value::Null)
        .unwrap_err();
    assert_eq!(error, CoreError::FolderTreeOverFindResults);
    assert_eq!(rows(&mut ws), before);
    assert!(ws.folder_tree_mut().is_none());
}

fn show_source_children(ws: &mut Workspace, registry: &Registry<Workspace>, view: &str) {
    settled(ws);
    execute(
        ws,
        registry,
        "tree.expand",
        json!({"view":view, "path":SOURCE}),
    );
    settled(ws);
}

#[test]
fn open_other_from_shared_preserves_source_and_accepts_a_node_id() {
    let (mut ws, _, registry) = fixture();
    let _settings = attach_settings(&mut ws);
    ws.cursor_last().unwrap();
    ws.toggle_selection().unwrap();
    let source = ws.column(PaneSide::Left).active().file().unwrap();
    let marks = source.selection().clone();
    assert!(!marks.is_empty());
    execute(&mut ws, &registry, "tree.panel_cycle", Value::Null);
    execute(&mut ws, &registry, "tree.focus", Value::Null);
    show_source_children(&mut ws, &registry, "shared");
    let node = settled(&mut ws)
        .window(TreeViewId::Shared, 0, 100)
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.path == path(CHILD))
        .unwrap()
        .node_id;

    execute(
        &mut ws,
        &registry,
        "tree.open",
        json!({"node":node, "target":"other"}),
    );

    let source = ws.column(PaneSide::Left).active().file().unwrap();
    assert_eq!(source.path(), &path(SOURCE));
    assert_eq!(source.selection(), &marks);
    assert_eq!(
        ws.column(PaneSide::Right).active().file().unwrap().path(),
        &path(CHILD)
    );
    assert_eq!(ws.active_side(), PaneSide::Left);
    assert_eq!(ws.focused_folder_tree(), Some(TreeViewId::Shared));
}

#[test]
fn open_targets_in_pane_follow_the_tab_and_close_only_when_opening_its_own_pane() {
    let (mut ws, _, registry) = fixture();
    let tab = ws.column(PaneSide::Left).active().id();
    let view = TreeViewId::Tab(tab);
    execute(&mut ws, &registry, "tree.pane_toggle", Value::Null);
    show_source_children(&mut ws, &registry, &format!("tab:{}", tab.get()));
    execute(&mut ws, &registry, "tree.open", json!({"path":CHILD}));
    assert_eq!(
        ws.column(PaneSide::Right).active().file().unwrap().path(),
        &path(CHILD)
    );
    assert_eq!(
        ws.column(PaneSide::Left).active().file().unwrap().path(),
        &path(SOURCE)
    );
    assert_eq!(ws.focused_folder_tree(), Some(view));

    execute(
        &mut ws,
        &registry,
        "tree.open",
        json!({"path":CHILD, "target":"other"}),
    );

    assert_eq!(ws.column(PaneSide::Left).active().id(), tab);
    assert_eq!(
        ws.column(PaneSide::Left).active().file().unwrap().path(),
        &path(CHILD)
    );
    assert!(ws.folder_tree_mut().is_none());
    assert_eq!(ws.focused_folder_tree(), None);
}

#[test]
fn open_temporary_tree_closes_and_focuses_the_destination() {
    let (mut ws, _, registry) = fixture();
    execute(&mut ws, &registry, "tree.focus", Value::Null);
    show_source_children(&mut ws, &registry, "shared");
    execute(
        &mut ws,
        &registry,
        "tree.open",
        json!({"path":CHILD, "target":"other"}),
    );
    assert_eq!(ws.active_side(), PaneSide::Right);
    assert_eq!(
        ws.column(PaneSide::Right).active().file().unwrap().path(),
        &path(CHILD)
    );
    assert_eq!(ws.focused_folder_tree(), None);
    assert!(ws.folder_tree_mut().is_none());
}

#[test]
fn open_same_folder_does_not_replace_the_listing() {
    let (mut ws, provider, registry) = fixture();
    let _settings = attach_settings(&mut ws);
    execute(&mut ws, &registry, "tree.panel_cycle", Value::Null);
    execute(&mut ws, &registry, "tree.focus", Value::Null);
    settled(&mut ws);
    let before = ws.session_snapshot();
    let reads = provider.call_count(OpKind::List);
    let metadata_calls = provider.call_count(OpKind::Metadata);
    execute(&mut ws, &registry, "tree.open", Value::Null);
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(provider.call_count(OpKind::List), reads);
    assert_eq!(provider.call_count(OpKind::Metadata), metadata_calls);
}

#[test]
fn open_deleted_local_node_keeps_tab_and_marks_node_failed() {
    let (mut ws, provider, registry) = fixture();
    execute(&mut ws, &registry, "tree.focus", Value::Null);
    show_source_children(&mut ws, &registry, "shared");
    execute(&mut ws, &registry, "tree.expand", json!({"path":CHILD}));
    settled(&mut ws);
    let before = ws.session_snapshot();
    provider
        .delete(&path(CHILD), DeleteMode::Recursive)
        .unwrap();
    let error = registry
        .dispatch(&mut ws, "tree.open", json!({"path":CHILD}))
        .unwrap_err();
    assert!(
        matches!(error, CoreError::Vfs(VfsError::NotFound { .. })),
        "{error}"
    );
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(
        settled(&mut ws).node_state(TreeViewId::Shared, &path(CHILD)),
        NodeState::Failed(error)
    );
}

#[test]
fn open_refuses_a_route_replaced_during_local_validation() {
    let (mut ws, provider, registry) = fixture();
    execute(&mut ws, &registry, "tree.focus", Value::Null);
    show_source_children(&mut ws, &registry, "shared");
    let before = ws.session_snapshot();
    let mounts = ws.mounted_provider();
    let (rule, gate) = FaultRule::hang(OpKind::Metadata);
    provider.schedule(rule.on_path(&path(CHILD)));
    let (error, validated) = std::thread::scope(|scope| {
        let replace = scope.spawn(|| {
            let validated = gate.wait_until_entered(Duration::from_secs(5));
            if validated {
                let replacement = FakeVfs::builder()
                    .dir(CHILD)
                    .build()
                    .with_kind(ProviderKind::Local);
                mounts.mount(VPath::root(), Arc::new(replacement));
            }
            gate.release();
            validated
        });
        let error = registry
            .dispatch(&mut ws, "tree.open", json!({"path":CHILD}))
            .unwrap_err();
        (error, replace.join().unwrap())
    });
    assert_eq!(error, CoreError::FolderTargetStale);
    assert!(validated);
    assert_eq!(ws.session_snapshot(), before);
}

#[test]
fn open_old_node_id_refuses_an_unmounted_route_even_with_a_fallback_provider() {
    let (mut ws, _, registry) = fixture();
    let mounts = ws.mounted_provider();
    let mounted = FakeVfs::builder()
        .dir("/nested")
        .build()
        .with_kind(ProviderKind::Local);
    mounts.mount(path(CHILD), Arc::new(mounted));
    ws.navigate(PaneSide::Left, path(CHILD)).unwrap();
    execute(&mut ws, &registry, "tree.focus", Value::Null);
    settled(&mut ws);
    execute(&mut ws, &registry, "tree.expand", json!({"path":CHILD}));
    let node = settled(&mut ws)
        .window(TreeViewId::Shared, 0, 100)
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.path == path(GRANDCHILD))
        .unwrap()
        .node_id;

    mounts.unmount(&path(CHILD));
    let before = ws.session_snapshot();
    let error = registry
        .dispatch(&mut ws, "tree.open", json!({"node":node}))
        .unwrap_err();

    assert_eq!(
        error,
        CoreError::UnavailableRoute {
            target: GRANDCHILD.into(),
            cause: UnavailableCause::UnresolvedEndpoint,
        }
    );
    assert_eq!(ws.session_snapshot(), before);
}
