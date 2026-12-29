#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Command, ConflictPolicy, ErrorPolicy, JobState, JobSubmission, QueryResult};
use quickthorn_core::folder_tree::{FolderTree, TreeViewId};
use quickthorn_core::{build_registry, handle_command, PaneSide, Workspace};
use quickthorn_testkit::{FakeVfs, OpKind};
use quickthorn_vfs::{
    Metadata, MountTable, ProviderKind, VPath, VfsProvider, WatchEvent, WatchEventKind,
};

const VIEW: TreeViewId = TreeViewId::Shared;

fn path(value: &str) -> VPath {
    VPath::parse(value).unwrap()
}

fn fixture(vfs: &Arc<FakeVfs>, left: &str) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    Workspace::new(mounts, path(left), path("/right")).unwrap()
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "work did not settle");
        std::thread::yield_now();
    }
}

fn pane_settled(workspace: &Workspace, side: PaneSide) {
    until(|| {
        workspace
            .column(side)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
    });
}

fn tree_settled(workspace: &mut Workspace) -> &mut FolderTree {
    until(|| {
        let tree = workspace.folder_tree_mut().unwrap();
        tree.poll();
        tree.pending_loads() == 0
    });
    workspace.folder_tree_mut().unwrap()
}

fn children(tree: &FolderTree, parent: &VPath) -> Vec<VPath> {
    tree.children(parent)
        .unwrap()
        .iter()
        .map(|child| child.path.clone())
        .collect()
}

#[test]
fn completed_pane_listing_and_scripted_watch_patch_replace_children_without_a_tree_read() {
    let project = path("/project");
    let initial = path("/project/initial");
    let from_listing = path("/project/.listed");
    let from_patch = path("/project/new");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir(&project.display())
            .dir(&initial.display())
            .build(),
    );
    let script = vfs.watch_script(&project);
    let mut workspace = fixture(&vfs, "/left");
    workspace
        .show_following_folder_tree(VIEW)
        .unwrap()
        .expand(VIEW, &project);
    assert_eq!(
        children(tree_settled(&mut workspace), &project),
        std::slice::from_ref(&initial)
    );
    pane_settled(&workspace, PaneSide::Left);
    pane_settled(&workspace, PaneSide::Right);

    vfs.mkdir(&from_listing).unwrap();
    workspace.navigate(PaneSide::Left, project.clone()).unwrap();
    pane_settled(&workspace, PaneSide::Left);
    let before_watch = vfs.call_count(OpKind::List);
    assert_eq!(
        children(tree_settled(&mut workspace), &project),
        [from_listing.clone(), initial.clone()]
    );
    assert_eq!(vfs.call_count(OpKind::List), before_watch);

    let session = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .unwrap()
        .session();
    let prior = session.generation();
    vfs.mkdir(&from_patch).unwrap();
    vfs.delete(&initial, quickthorn_vfs::DeleteMode::Single)
        .unwrap();
    script.emit(WatchEvent {
        path: from_patch.clone(),
        kind: WatchEventKind::Created,
    });
    script.emit(WatchEvent {
        path: initial,
        kind: WatchEventKind::Deleted,
    });
    until(|| session.generation() > prior);
    until(|| {
        let session = workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .session();
        let (ids, _) = session.resolve_basenames(&["initial", "new"]);
        ids[0].is_none() && ids[1].is_some()
    });
    assert_eq!(
        children(tree_settled(&mut workspace), &project),
        [from_listing, from_patch]
    );
    assert_eq!(vfs.call_count(OpKind::List), before_watch);
}

#[test]
fn mkdir_reloads_a_displayed_node_once_and_a_collapsed_node_on_expand() {
    let project = path("/project");
    let folders = [path("/project/build"), path("/project/dist")];
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir(&project.display())
            .build(),
    );
    let mut workspace = fixture(&vfs, "/left");
    let engine = Arc::new(quickthorn_ops::Engine::new(
        vfs.clone(),
        workspace.job_event_sink(),
    ));
    workspace.attach_engine(engine.clone());
    let registry = build_registry().unwrap();
    workspace
        .show_following_folder_tree(VIEW)
        .unwrap()
        .expand(VIEW, &project);
    tree_settled(&mut workspace);
    pane_settled(&workspace, PaneSide::Left);
    pane_settled(&workspace, PaneSide::Right);
    let mkdir = |workspace: &mut Workspace, folder: &VPath| {
        let result = handle_command(
            workspace,
            &registry,
            Command::SubmitJob {
                submission: JobSubmission::Mkdir {
                    path: folder.display().into(),
                },
                conflict: ConflictPolicy::Fail,
                error: ErrorPolicy::Continue,
            },
        )
        .unwrap();
        let Some(QueryResult::JobQueued(job)) = result else {
            panic!("mkdir must queue")
        };
        assert_eq!(engine.wait(job), Some(JobState::Completed));
        workspace.reconcile_completed_operations();
    };

    let before = vfs.call_count(OpKind::List);
    mkdir(&mut workspace, &folders[0]);
    assert_eq!(
        children(tree_settled(&mut workspace), &project),
        folders[..1]
    );
    assert_eq!(
        vfs.call_count(OpKind::List) - before,
        [&project].len() as u64
    );

    workspace
        .folder_tree_mut()
        .unwrap()
        .collapse(VIEW, &project);
    let before = vfs.call_count(OpKind::List);
    mkdir(&mut workspace, &folders[1]);
    assert_eq!(
        children(tree_settled(&mut workspace), &project),
        folders[..1]
    );
    assert_eq!(vfs.call_count(OpKind::List), before);
    workspace.folder_tree_mut().unwrap().expand(VIEW, &project);
    assert_eq!(children(tree_settled(&mut workspace), &project), folders);
    assert_eq!(
        vfs.call_count(OpKind::List) - before,
        [&project].len() as u64
    );
}

#[test]
fn leaving_the_archive_removes_cached_nodes_and_refuses_later_loads() {
    let archive_root = path("/parent/fixture.zip");
    let child = path("/parent/fixture.zip/child");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/parent")
            .dir("/right")
            .file(&archive_root.display(), 1)
            .build(),
    );
    let archive = Arc::new(
        FakeVfs::builder()
            .dir("/child")
            .build()
            .with_kind(ProviderKind::Archive),
    );
    let mut workspace = fixture(&vfs, "/parent");
    let mounts = workspace.mounted_provider();
    mounts.mount_temporary_archive(archive_root.clone(), archive.clone());
    workspace
        .navigate(PaneSide::Left, archive_root.clone())
        .unwrap();
    pane_settled(&workspace, PaneSide::Left);
    let tree = workspace.show_following_folder_tree(VIEW).unwrap();
    tree.expand(VIEW, &archive_root);
    tree.expand(VIEW, &child);
    let tree = tree_settled(&mut workspace);
    let before = tree.retained_nodes();
    let removed = [&archive_root, &child]
        .into_iter()
        .map(|folder| 1 + children(tree, folder).len())
        .sum::<usize>();
    let archive_reads = archive.call_count(OpKind::List);

    workspace.parent().unwrap();
    assert!(matches!(
        mounts.metadata(&archive_root).unwrap(),
        Metadata {
            file_type: quickthorn_vfs::FileType::File,
            ..
        }
    ));
    let tree = workspace.folder_tree_mut().unwrap();
    tree.reload(VIEW, &archive_root);
    tree.expand(VIEW, &child);
    let tree = tree_settled(&mut workspace);
    assert_eq!(tree.retained_nodes(), before - removed);
    assert!(tree
        .window(VIEW, 0, usize::MAX)
        .unwrap()
        .rows
        .iter()
        .all(|row| row.path != archive_root && row.path != child));
    assert_eq!(archive.call_count(OpKind::List), archive_reads);
}
