use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ChordResolution, Command, PaneSide, Query, QueryResult};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::Value;

use crate::folder_tree::TreeViewId;
use crate::{build_registry, default_keymap, handle_command, handle_query, Workspace};

fn wait_for(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "fixture did not settle");
        std::thread::yield_now();
    }
}

fn workspace() -> Workspace {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .file("/left/one.txt", 1)
            .file("/left/two.txt", 2)
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/left").unwrap(),
        VPath::parse("/right").unwrap(),
    )
    .unwrap();
    ws.attach_engine(Arc::new(quickthorn_ops::Engine::new(
        vfs,
        ws.job_event_sink(),
    )));
    wait_for(|| {
        ws.column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
    });
    ws
}

fn key(ws: &mut Workspace, chord: &str) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    let registry = build_registry().unwrap();
    let QueryResult::ChordResolution(ChordResolution::Command { id, args }) = handle_query(
        Some(ws),
        &registry,
        &default_keymap().unwrap(),
        Query::ResolveChord {
            sequence: vec![chord.into()],
        },
    )?
    else {
        panic!("no command for {chord}");
    };
    handle_command(
        ws,
        &registry,
        Command::Execute {
            id,
            args,
            binding_chord: None,
        },
    )
}

fn tab_tree(ws: &Workspace, pane: PaneSide) -> TreeViewId {
    TreeViewId::Tab(ws.column(pane).active().id())
}

#[test]
fn tree_focus_tab_keeps_copy_away_from_the_hidden_selection() {
    let mut ws = workspace();
    ws.select_by_pattern("*.txt").unwrap();
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .selection()
            .len(),
        2
    );

    key(&mut ws, "Ctrl+F8").unwrap();
    key(&mut ws, "Tab").unwrap();
    assert_eq!(ws.active_side(), PaneSide::Right);
    key(&mut ws, "Tab").unwrap();
    assert_eq!(ws.active_side(), PaneSide::Left);
    assert_eq!(
        ws.focused_folder_tree(),
        Some(tab_tree(&ws, PaneSide::Left))
    );
    let error = key(&mut ws, "F5").unwrap_err();
    assert_eq!(error.action.as_deref(), Some("Open the folder in a pane"));
    assert!(ws.engine().unwrap().jobs().is_empty());
}

#[test]
fn tree_focus_tab_switches_between_tree_panes_and_follows_active_tabs() {
    let mut ws = workspace();
    key(&mut ws, "Ctrl+F8").unwrap();
    let left = ws.column(PaneSide::Left).active().id();
    ws.new_tab(PaneSide::Left).unwrap();
    assert_eq!(ws.focused_folder_tree(), None);
    ws.activate_tab_by_id(left).unwrap();
    assert_eq!(ws.focused_folder_tree(), Some(TreeViewId::Tab(left)));

    ws.set_active_side(PaneSide::Right);
    key(&mut ws, "Ctrl+F8").unwrap();
    key(&mut ws, "Escape").unwrap();
    assert_eq!(ws.active_side(), PaneSide::Left);
    assert_eq!(ws.focused_folder_tree(), Some(TreeViewId::Tab(left)));
    key(&mut ws, "Tab").unwrap();
    assert_eq!(ws.active_side(), PaneSide::Right);
    assert_eq!(
        ws.focused_folder_tree(),
        Some(tab_tree(&ws, PaneSide::Right))
    );
}

#[test]
fn tree_focus_tab_survives_same_side_activation_and_explicit_focus() {
    let mut ws = workspace();
    key(&mut ws, "Ctrl+F8").unwrap();
    let tab = tab_tree(&ws, PaneSide::Left);
    ws.set_active_side(PaneSide::Left);
    assert_eq!(ws.focused_folder_tree(), Some(tab));
    key(&mut ws, "Alt+F10").unwrap();
    assert_eq!(ws.focused_folder_tree(), Some(tab));
}

#[test]
fn tree_focus_tab_takes_over_when_a_panel_tree_releases_focus() {
    use quickthorn_api::FolderTreeLayout;

    let mut ws = workspace();
    ws.set_folder_tree_layout(FolderTreeLayout::Shared);
    key(&mut ws, "Alt+F10").unwrap();
    let tab = tab_tree(&ws, PaneSide::Left);
    ws.show_following_folder_tree(tab).unwrap();
    key(&mut ws, "Escape").unwrap();
    assert_eq!(ws.active_side(), PaneSide::Left);
    assert_eq!(ws.focused_folder_tree(), Some(tab));

    ws.folder_tree_focus = Some(TreeViewId::Shared);
    ws.set_folder_tree_layout(FolderTreeLayout::PerPane);
    assert_eq!(ws.focused_folder_tree(), Some(tab));

    ws.folder_tree_focus = Some(TreeViewId::Side(PaneSide::Left));
    ws.set_folder_tree_layout(FolderTreeLayout::Off);
    assert_eq!(ws.focused_folder_tree(), Some(tab));
}

#[test]
fn tree_focus_tab_takes_over_when_open_closes_a_temporary_tree() {
    let mut ws = workspace();
    key(&mut ws, "Alt+F10").unwrap();
    let tab = tab_tree(&ws, PaneSide::Left);
    ws.show_following_folder_tree(tab).unwrap();
    wait_for(|| {
        ws.folder_tree_mut()
            .unwrap()
            .window(TreeViewId::Shared, 0, 0)
            .unwrap()
            .cursor_index
            .is_some()
    });
    handle_command(
        &mut ws,
        &build_registry().unwrap(),
        Command::Execute {
            id: "tree.open".into(),
            args: Value::Null,
            binding_chord: None,
        },
    )
    .unwrap();
    assert_eq!(ws.active_side(), PaneSide::Left);
    assert_eq!(ws.focused_folder_tree(), Some(tab));
    assert!(ws
        .folder_tree_mut()
        .unwrap()
        .view(TreeViewId::Shared)
        .is_none());
}
