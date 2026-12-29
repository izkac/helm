#![allow(clippy::unwrap_used)]

use std::io::{Cursor, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_core::folder_tree::{FolderTree, NodeState, TreeViewId};
use quickthorn_core::{PaneSide, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{ListOptions, ListingStream, MountTable, ProviderKind, VPath, VfsProvider};

fn path(value: &str) -> VPath {
    VPath::parse(value).unwrap()
}

fn workspace(vfs: &Arc<FakeVfs>, left: &str, right: &str) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    Workspace::new(mounts, path(left), path(right)).unwrap()
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "work did not settle");
        std::thread::yield_now();
    }
}

fn settled(workspace: &mut Workspace) -> &mut FolderTree {
    until(|| {
        let tree = workspace.folder_tree_mut().unwrap();
        tree.poll();
        tree.pending_loads() == 0
    });
    workspace.folder_tree_mut().unwrap()
}

fn show(workspace: &mut Workspace, view: TreeViewId, initial: &VPath) {
    let tree = workspace.show_following_folder_tree(view).unwrap();
    assert_eq!(&tree.view(view).unwrap().followed, initial);
    settled(workspace);
}

#[test]
fn navigation_reveals_only_missing_strict_ancestors_and_the_hidden_path() {
    let start = "/start";
    let parent = "/home";
    let hidden = "/home/.config";
    let sibling = "/home/.scratch";
    let target = "/home/.config/app";
    let provider = Arc::new(TreeReads {
        vfs: FakeVfs::builder()
            .dir(start)
            .dir(parent)
            .hidden_dir(hidden)
            .hidden_dir(sibling)
            .dir(target)
            .build(),
        paths: Mutex::new(Vec::new()),
    });
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider.clone());
    let mut workspace = Workspace::new(mounts, path(start), path(start)).unwrap();
    let view = TreeViewId::Shared;
    show(&mut workspace, view, &path(start));
    provider.paths.lock().unwrap().clear();

    workspace.navigate(PaneSide::Left, path(target)).unwrap();
    let tree = settled(&mut workspace);
    let window = tree.window(view, 0, usize::MAX).unwrap();
    assert_eq!(window.rows[window.cursor_index.unwrap()].path, path(target));
    assert!(window
        .rows
        .iter()
        .any(|row| row.path == path(hidden) && row.is_hidden));
    assert!(window.rows.iter().all(|row| row.path != path(sibling)));
    let mut reads = provider.paths.lock().unwrap().clone();
    reads.sort_by_key(VPath::display);
    assert_eq!(reads, [path(parent), path(hidden)]);

    workspace.set_active_side(PaneSide::Right);
    assert_eq!(
        settled(&mut workspace).view(view).unwrap().cursor,
        path(start)
    );
    workspace.browse_network(PaneSide::Right).unwrap();
    assert!(settled(&mut workspace)
        .window(view, 0, usize::MAX)
        .unwrap()
        .rows
        .is_empty());
}

struct TreeReads {
    vfs: FakeVfs,
    paths: Mutex<Vec<VPath>>,
}

impl VfsProvider for TreeReads {
    fn kind(&self) -> ProviderKind {
        self.vfs.kind()
    }

    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.vfs.capabilities()
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.vfs.metadata(path)
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.vfs.list(path, opts)
    }

    fn list_without_recovery(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> quickthorn_vfs::Result<ListingStream> {
        self.paths.lock().unwrap().push(path.clone());
        self.vfs.list(path, opts)
    }
}

#[test]
fn archive_node_is_visible_only_while_following_the_open_archive() {
    let directory = "/data";
    let archive = "/data/backup.zip";
    let member = "photos/portrait";
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file(member, zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"photo").unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir(directory)
            .file_with_content(archive, writer.finish().unwrap().into_inner())
            .build(),
    );
    let mut workspace = workspace(&vfs, directory, directory);
    let view = TreeViewId::Shared;
    show(&mut workspace, view, &path(directory));
    workspace
        .open_archive(PaneSide::Left, path(archive))
        .unwrap();
    let photos = path(&format!("{archive}/{}", member.split('/').next().unwrap()));
    workspace.navigate(PaneSide::Left, photos.clone()).unwrap();

    let window = settled(&mut workspace).window(view, 0, usize::MAX).unwrap();
    let expected = [path(directory), path(archive), photos];
    assert_eq!(
        window
            .rows
            .iter()
            .skip(1)
            .map(|row| &row.path)
            .collect::<Vec<_>>(),
        expected.iter().collect::<Vec<_>>()
    );
    assert_eq!(window.rows[window.cursor_index.unwrap()].path, expected[2]);
    workspace.navigate(PaneSide::Left, path(directory)).unwrap();
    assert!(settled(&mut workspace)
        .window(view, 0, usize::MAX)
        .unwrap()
        .rows
        .iter()
        .all(|row| row.path != path(archive)));
}

#[test]
fn a_removed_mount_cannot_fall_back_to_the_covering_provider() {
    let folder = "/mounted";
    let local = Arc::new(FakeVfs::builder().dir(folder).build());
    let mounted = Arc::new(FakeVfs::builder().dir("/child").build());
    let mut workspace = workspace(&local, "/", "/");
    let mounts = workspace.mounted_provider();
    mounts.mount(path(folder), mounted.clone());
    let view = TreeViewId::Shared;
    show(&mut workspace, view, &VPath::root());
    workspace.navigate(PaneSide::Left, path(folder)).unwrap();
    // Both the pane listing and the tree expansion use the mounted provider.
    until(|| {
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
    });
    settled(&mut workspace).expand(view, &path(folder));
    settled(&mut workspace);
    let count = mounted.call_count(OpKind::List);
    let denied = quickthorn_vfs::VfsError::AccessDenied {
        path: folder.into(),
    };
    local.schedule(FaultRule::fail(OpKind::List, denied).on_path(&path(folder)));
    mounts.unmount(&path(folder));

    let tree = workspace.folder_tree_mut().unwrap();
    tree.expand(view, &path(folder));
    assert!(matches!(
        tree.node_state(view, &path(folder)),
        NodeState::Unavailable(_)
    ));
    assert_eq!(mounted.call_count(OpKind::List), count);
    assert_eq!(local.unfired_faults().len(), [folder].len());
}

struct Remote {
    vfs: FakeVfs,
    dropped: AtomicBool,
}

impl VfsProvider for Remote {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Sftp
    }

    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.vfs.capabilities()
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.vfs.metadata(path)
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.vfs.list(path, opts)
    }

    fn list_without_recovery(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> quickthorn_vfs::Result<ListingStream> {
        self.vfs.list(path, opts)
    }

    fn lost_provider_signal(&self, _: &VPath) -> bool {
        self.dropped.load(Ordering::Acquire)
    }
}

#[test]
fn following_a_disconnected_remote_refuses_another_list() {
    let local = Arc::new(FakeVfs::builder().dir("/").build());
    let remote = Arc::new(Remote {
        vfs: FakeVfs::builder().dir("/child").build(),
        dropped: AtomicBool::new(false),
    });
    let remote_root = std::env::current_dir().unwrap().join("remote-tree-fixture");
    let mount = VPath::from_os_path(&remote_root).unwrap();
    let label = "Remote fixture";
    let mut workspace = workspace(&local, "/", "/");
    workspace
        .register_remote(
            quickthorn_core::Location {
                id: "tree-remote-fixture".into(),
                label: label.into(),
                kind: quickthorn_core::LocationKind::Remote,
                root: remote_root,
                total_bytes: None,
                available_bytes: None,
                smb_identity: None,
            },
            remote.clone(),
        )
        .unwrap();
    workspace.navigate(PaneSide::Left, mount.clone()).unwrap();
    let view = TreeViewId::Shared;
    show(&mut workspace, view, &mount);
    until(|| {
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
    });
    assert_eq!(settled(&mut workspace).view(view).unwrap().root, mount);
    assert_eq!(
        settled(&mut workspace).window(view, 0, 1).unwrap().rows[0].name,
        label
    );

    remote.dropped.store(true, Ordering::Release);
    let before = remote.vfs.call_count(OpKind::List);
    let tree = workspace.folder_tree_mut().unwrap();
    let child = path(&format!("{}/child", mount.display()));
    tree.expand(view, &child);
    assert!(matches!(
        tree.node_state(view, &mount),
        NodeState::Unavailable(_)
    ));
    assert!(matches!(
        tree.node_state(view, &child),
        NodeState::Unavailable(_)
    ));
    assert_eq!(tree.pending_loads(), 0);
    assert_eq!(remote.vfs.call_count(OpKind::List), before);
}

#[test]
fn a_tree_list_that_observes_transport_loss_blocks_other_reads_on_that_mount() {
    let remote = Arc::new(Remote {
        vfs: FakeVfs::builder().dir("/left").dir("/right").build(),
        dropped: AtomicBool::new(false),
    });
    let mount = path("/remote");
    let requested = path("/remote/left");
    let sibling = path("/remote/right");
    let mut mounts = MountTable::new();
    mounts.mount(mount.clone(), remote.clone());
    let mut workspace = Workspace::new(mounts, mount.clone(), mount.clone()).unwrap();
    let view = TreeViewId::Shared;
    show(&mut workspace, view, &mount);
    for side in [PaneSide::Left, PaneSide::Right] {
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

    let before = remote.vfs.call_count(OpKind::List);
    let lost = quickthorn_vfs::VfsError::Io {
        message: "connection reset".into(),
    };
    remote
        .vfs
        .schedule(FaultRule::fail(OpKind::List, lost.clone()).on_path(&path("/left")));
    workspace
        .folder_tree_mut()
        .unwrap()
        .expand(view, &requested);
    let tree = settled(&mut workspace);
    assert_eq!(
        tree.node_state(view, &requested),
        NodeState::Unavailable(lost.clone())
    );
    assert_eq!(
        tree.node_state(view, &sibling),
        NodeState::Unavailable(lost)
    );
    tree.expand(view, &sibling);
    assert_eq!(tree.pending_loads(), 0);
    assert_eq!(
        remote.vfs.call_count(OpKind::List) - before,
        [&requested].len() as u64
    );
}

#[test]
fn folder_tree_bounds_reports_truncation_with_only_protected_nodes() {
    const BUDGET: usize = 100_000;
    const CHILD_LIMIT: usize = 10_000;
    let branches = (0..BUDGET / CHILD_LIMIT)
        .map(|index| format!("/branch{index}"))
        .collect::<Vec<_>>();
    let incoming = path("/incoming");
    let names = ["child1", "child2", "child10"];
    let mut builder = FakeVfs::builder().dir("/").dir("/incoming");
    for name in names.into_iter().rev() {
        builder = builder.dir(&format!("/incoming/{name}"));
    }

    let available = names.len();
    let root_cost = 1 + branches.len() + 1;
    let mut remaining = BUDGET - available - root_cost;
    for branch in &branches {
        builder = builder.dir(branch);
        let children = (remaining - 1).min(CHILD_LIMIT);
        for index in 0..children {
            builder = builder.dir(&format!("{branch}/child{index}"));
        }
        remaining -= children + 1;
    }
    assert_eq!(remaining, 0);
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(builder.build()));
    let mut tree = FolderTree::new(
        quickthorn_vfs::MountedProvider::new(mounts),
        Arc::new(quickthorn_core::SystemClock),
    );
    let view = TreeViewId::Shared;
    let root = VPath::root();
    tree.show_view(
        view,
        root.clone(),
        root,
        PaneSide::Left,
        quickthorn_core::TabId::new(1),
    );
    let settle = |tree: &mut FolderTree| {
        until(|| {
            tree.poll();
            tree.pending_loads() == 0
        });
    };
    settle(&mut tree);
    for branch in &branches {
        tree.expand(view, &path(branch));
        settle(&mut tree);
    }
    assert_eq!(tree.retained_nodes(), BUDGET - available);

    tree.expand(view, &incoming);
    settle(&mut tree);
    let expected = &names[..available - 1];
    assert_eq!(tree.retained_nodes(), BUDGET);
    assert_eq!(
        tree.children(&incoming)
            .unwrap()
            .iter()
            .map(|row| row.name.display())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        tree.node_state(view, &incoming),
        NodeState::Truncated {
            omitted: names.len() - expected.len()
        }
    );

    let next = path(&format!("/incoming/{}", names[0]));
    tree.expand(view, &next);
    settle(&mut tree);
    assert_eq!(tree.node_state(view, &next), NodeState::NoSubfolders);
    assert_eq!(tree.retained_nodes(), BUDGET);
}
