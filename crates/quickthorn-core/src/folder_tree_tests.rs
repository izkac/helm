use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, TargetKind, VPath, VfsError, VfsName};

use super::{
    FolderChild, FolderContents, FolderTree, NodeState, TreeViewId, MAX_CHILDREN, MAX_MOUNT_LOADS,
    MAX_RETAINED_NODES, MAX_WORKSPACE_LOADS,
};
use crate::{CoreError, PaneSide, TabId, Workspace};

fn path(value: &str) -> VPath {
    VPath::parse(value).unwrap()
}

fn workspace(vfs: &Arc<FakeVfs>, root: &str) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let workspace = Workspace::new(mounts, path(root), path(root)).unwrap();
    until(|| vfs.call_count(OpKind::List) == [PaneSide::Left, PaneSide::Right].len() as u64);
    workspace
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "work did not reach the expected state"
        );
        std::thread::yield_now();
    }
}

fn settled(tree: &mut FolderTree) {
    until(|| {
        tree.poll();
        tree.pending_loads() == 0
    });
}

#[test]
fn folder_tree_expanding_reads_exactly_one_folder() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/proj")
            .dir("/proj/a")
            .dir("/proj/a/nested")
            .dir("/proj/b")
            .dir("/proj/c")
            .build(),
    );
    let mut workspace = workspace(&vfs, "/proj");
    let view = TreeViewId::Shared;
    let root = path("/proj");
    let tree =
        workspace.show_folder_tree_view(view, root.clone(), root, PaneSide::Left, TabId::new(1));
    settled(tree);
    let before = vfs.call_count(OpKind::List);
    let requested = [path("/proj/a")];
    tree.expand(view, &requested[0]);
    settled(tree);

    assert_eq!(
        vfs.call_count(OpKind::List) - before,
        requested.len() as u64
    );
    assert_eq!(
        tree.children(&requested[0]).unwrap()[0].path,
        path("/proj/a/nested")
    );
    for sibling in ["/proj/b", "/proj/c"] {
        assert!(matches!(
            tree.node_state(view, &path(sibling)),
            NodeState::NotLoaded
        ));
    }
}

#[test]
fn folder_tree_two_views_share_one_read() {
    let directories = ["/work/sub"];
    let vfs = Arc::new(FakeVfs::builder().dir("/work").dir(directories[0]).build());
    let mut workspace = workspace(&vfs, "/work");
    let before = vfs.call_count(OpKind::List);
    let roots = [path("/work")];
    for (index, side) in [PaneSide::Left, PaneSide::Right].into_iter().enumerate() {
        workspace.show_folder_tree_view(
            TreeViewId::Side(side),
            roots[0].clone(),
            roots[0].clone(),
            side,
            TabId::new(index as u64 + 1),
        );
    }
    let tree = workspace.folder_tree_mut().unwrap();
    settled(tree);
    assert_eq!(vfs.call_count(OpKind::List) - before, roots.len() as u64);
    assert_eq!(
        tree.children(&roots[0])
            .unwrap()
            .iter()
            .map(|child| child.path.clone())
            .collect::<Vec<_>>(),
        directories.map(path)
    );
    for side in [PaneSide::Left, PaneSide::Right] {
        assert!(matches!(
            tree.node_state(TreeViewId::Side(side), &roots[0]),
            NodeState::Expanded
        ));
    }
    workspace.hide_folder_tree_view(TreeViewId::Side(PaneSide::Left));
    assert!(workspace.folder_tree_mut().is_some());
    workspace.hide_folder_tree_view(TreeViewId::Side(PaneSide::Right));
    assert!(workspace.folder_tree_mut().is_none());
}

#[test]
fn folder_tree_off_does_no_tree_work() {
    let destinations = (0..10)
        .map(|index| format!("/folder{index}"))
        .collect::<Vec<_>>();
    let mut builder = FakeVfs::builder().dir("/");
    for destination in &destinations {
        builder = builder.dir(destination);
    }
    let vfs = Arc::new(builder.build());
    let mut workspace = workspace(&vfs, "/");
    let before = vfs.call_count(OpKind::List);
    for destination in &destinations {
        workspace
            .navigate(PaneSide::Left, path(destination))
            .unwrap();
        until(|| {
            workspace
                .column(PaneSide::Left)
                .active()
                .file()
                .unwrap()
                .session()
                .is_complete()
        });
        assert!(workspace.folder_tree_mut().is_none());
    }
    until(|| vfs.call_count(OpKind::List) >= before + destinations.len() as u64);
    assert_eq!(
        vfs.call_count(OpKind::List) - before,
        destinations.len() as u64
    );
}

#[test]
fn folder_tree_files_and_unresolved_links_are_not_nodes() {
    let folders = ["/work/directory", "/work/link"];
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/work")
            .dir(folders[0])
            .symlink(folders[1], Some(TargetKind::Dir))
            .symlink("/work/unresolved", None)
            .symlink("/work/file-link", Some(TargetKind::File))
            .file("/work/file", 1)
            .build(),
    );
    let mut workspace = workspace(&vfs, "/work");
    let before = vfs.call_count(OpKind::Metadata);
    let root = path("/work");
    let tree = workspace.show_folder_tree_view(
        TreeViewId::Shared,
        root.clone(),
        root.clone(),
        PaneSide::Left,
        TabId::new(1),
    );
    settled(tree);
    let children = tree.children(&root).unwrap();
    assert_eq!(
        children
            .iter()
            .map(|child| child.path.clone())
            .collect::<Vec<_>>(),
        folders.map(path)
    );
    assert!(children[1].is_link);
    assert_eq!(vfs.call_count(OpKind::Metadata), before);
}

struct GatedList(quickthorn_testkit::HangGate);

impl GatedList {
    fn new(vfs: &FakeVfs, folder: Option<&VPath>) -> Self {
        let (rule, gate) = quickthorn_testkit::FaultRule::hang(OpKind::List);
        vfs.schedule(folder.map_or_else(|| rule.clone(), |path| rule.clone().on_path(path)));
        Self(gate)
    }

    fn entered(&self) {
        assert!(self.0.wait_until_entered(Duration::from_secs(10)));
    }

    fn release(&self) {
        self.0.release();
    }
}

impl Drop for GatedList {
    fn drop(&mut self) {
        self.release();
    }
}

fn scheduler_fixture(vfs: &Arc<FakeVfs>, clock: Arc<dyn crate::Clock>) -> FolderTree {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    FolderTree::new(quickthorn_vfs::MountedProvider::new(mounts), clock)
}

fn show(tree: &mut FolderTree, id: TreeViewId, root: &str, followed: &str) {
    tree.show_view(
        id,
        path(root),
        path(followed),
        PaneSide::Left,
        TabId::new(1),
    );
}

#[test]
fn folder_tree_scheduler_cancelled_call_holds_its_slot_until_it_returns() {
    let vfs = Arc::new(FakeVfs::builder().dir("/a").dir("/b").dir("/next").build());
    let clock = Arc::new(crate::clock::test_support::LocalTestClock::new());
    let mut tree = scheduler_fixture(&vfs, clock.clone());
    let view = TreeViewId::Shared;
    show(&mut tree, view, "/", "/");
    settled(&mut tree);

    let stalled = [path("/a"), path("/b")];
    let gates = stalled
        .each_ref()
        .map(|folder| GatedList::new(&vfs, Some(folder)));
    let next = path("/next");
    let next_gate = GatedList::new(&vfs, Some(&next));
    for folder in stalled.iter().chain([&next]) {
        tree.expand(view, folder);
    }
    for gate in &gates {
        gate.entered();
    }
    clock.advance(crate::ListingDeadlinePolicy::default().stall_after);
    until(|| {
        matches!(
            tree.node_state(view, &stalled[0]),
            NodeState::Loading(crate::EnumerationPhase::Stalled)
        )
    });

    tree.collapse(view, &stalled[0]);
    assert!(matches!(
        tree.node_state(view, &stalled[0]),
        NodeState::NotLoaded
    ));
    let next_key = tree.resolve(&next).unwrap().key;
    assert!(tree.queued.iter().any(|load| load.key == next_key));
    assert!(!tree.running.contains_key(&next_key));
    assert_eq!(tree.pending_loads(), stalled.len());
    gates[0].release();
    until(|| {
        tree.poll();
        next_gate.0.waiting() == 1
    });
    for gate in &gates {
        gate.release();
    }
    next_gate.release();
    settled(&mut tree);
    assert!(matches!(
        tree.node_state(view, &stalled[0]),
        NodeState::NotLoaded
    ));
    assert!(matches!(
        tree.node_state(view, &next),
        NodeState::NoSubfolders
    ));
}

#[test]
fn folder_tree_scheduler_cancelled_calls_count_toward_both_caps() {
    let folders = ["/one", "/two", "/three", "/four", "/five"];
    let roots = ["/mount-a", "/mount-b", "/mount-c"];
    let views = [
        TreeViewId::Shared,
        TreeViewId::Side(PaneSide::Left),
        TreeViewId::Side(PaneSide::Right),
    ];
    let providers = roots.map(|_| {
        Arc::new(
            folders
                .iter()
                .fold(FakeVfs::builder(), |builder, folder| builder.dir(folder))
                .build(),
        )
    });
    let mut mounts = MountTable::new();
    for (root, provider) in roots.iter().zip(&providers) {
        mounts.mount(path(root), provider.clone());
    }
    let clock = Arc::new(crate::clock::test_support::LocalTestClock::new());
    let mut tree = FolderTree::new(quickthorn_vfs::MountedProvider::new(mounts), clock);
    for (root, view) in roots.iter().zip(views) {
        show(&mut tree, view, root, root);
        settled(&mut tree);
    }
    let gates = providers
        .each_ref()
        .map(|provider| GatedList::new(provider, None));
    for (mount, (root, view)) in roots.iter().zip(views).enumerate() {
        for (index, folder) in folders.iter().enumerate() {
            let folder = path(&format!("{root}{folder}"));
            tree.expand(view, &folder);
            let accepted =
                mount * MAX_MOUNT_LOADS + index < MAX_WORKSPACE_LOADS && index < MAX_MOUNT_LOADS;
            if accepted {
                assert!(gates[mount]
                    .0
                    .wait_until_waiting(index + 1, Duration::from_secs(10)));
                tree.collapse(view, &folder);
                assert_eq!(tree.node_state(view, &folder), NodeState::NotLoaded);
                tree.expand(view, &folder);
            }
            let key = tree.resolve(&folder).unwrap().key;
            assert!(tree.queued.iter().any(|load| load.key == key));
            assert!(tree.provider_workers.len() <= MAX_WORKSPACE_LOADS);
            assert!(
                tree.provider_workers
                    .keys()
                    .filter(|key| key.mount == path(root))
                    .count()
                    <= MAX_MOUNT_LOADS
            );
            tree.collapse(view, &folder);
        }
    }
    assert_eq!(
        gates.each_ref().map(|gate| gate.0.waiting()),
        [MAX_MOUNT_LOADS, MAX_MOUNT_LOADS, 0]
    );
}

#[test]
fn folder_tree_scheduler_cursor_precedes_reveal_and_other_work() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/a")
            .dir("/b")
            .dir("/other")
            .dir("/cursor")
            .dir("/reveal")
            .dir("/reveal/followed")
            .build(),
    );
    let mut tree = scheduler_fixture(&vfs, Arc::new(crate::SystemClock));
    let view = TreeViewId::Shared;
    show(&mut tree, view, "/", "/");
    settled(&mut tree);

    let a = GatedList::new(&vfs, Some(&path("/a")));
    let b = GatedList::new(&vfs, Some(&path("/b")));
    let other = GatedList::new(&vfs, Some(&path("/other")));
    let cursor = GatedList::new(&vfs, Some(&path("/cursor")));
    let reveal = GatedList::new(&vfs, Some(&path("/reveal")));
    tree.expand(view, &path("/a"));
    tree.expand(view, &path("/b"));
    a.entered();
    b.entered();

    tree.expand(view, &path("/other"));
    show(
        &mut tree,
        TreeViewId::Side(PaneSide::Left),
        "/",
        "/reveal/followed",
    );
    tree.set_cursor(view, path("/cursor"));
    tree.expand(view, &path("/cursor"));

    a.release();
    until(|| {
        tree.poll();
        cursor.0.waiting() > 0
    });
    assert_eq!(reveal.0.waiting() + other.0.waiting(), 0);

    cursor.release();
    until(|| {
        tree.poll();
        reveal.0.waiting() > 0
    });
    assert_eq!(other.0.waiting(), 0);
    reveal.release();
    until(|| {
        tree.poll();
        other.0.waiting() > 0
    });
    b.release();
    other.release();
    settled(&mut tree);
}

#[test]
fn folder_tree_scheduler_follow_change_cancels_old_reveal() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/old")
            .dir("/old/current")
            .dir("/new")
            .build(),
    );
    let mut tree = scheduler_fixture(&vfs, Arc::new(crate::SystemClock));
    let view = TreeViewId::Shared;
    let old = path("/old");
    let old_load = GatedList::new(&vfs, Some(&old));
    show(&mut tree, view, "/", "/old/current");
    old_load.entered();

    show(&mut tree, view, "/", "/new");
    assert!(matches!(tree.node_state(view, &old), NodeState::NotLoaded));
    old_load.release();
    settled(&mut tree);
    assert_eq!(tree.view(view).unwrap().cursor, path("/new"));
    assert_eq!(vfs.call_count(OpKind::List), ["/", "/old"].len() as u64);
}

#[test]
fn folder_tree_scheduler_limits_preserve_pane_batches() {
    // One file, so the listing cannot arrive in two batches on a slow machine.
    let pane_names = ["alpha"];
    let mut pane = FakeVfs::builder().dir("/pane").dir("/paneload");
    for name in pane_names {
        pane = pane.file(&format!("/paneload/{name}"), 1);
    }
    let pane = Arc::new(pane.build());
    let mut baseline = workspace(&pane, "/pane");
    let baseline_batches = read_pane_batches(&mut baseline);
    assert_eq!(baseline_batches.0, pane_names);

    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), pane);
    let destinations = (0..10)
        .map(|index| format!("dir{index}"))
        .collect::<Vec<_>>();
    let views = [
        TreeViewId::Shared,
        TreeViewId::Side(PaneSide::Left),
        TreeViewId::Side(PaneSide::Right),
    ];
    let providers = views.each_ref().map(|_| {
        let mut builder = FakeVfs::builder();
        for destination in &destinations {
            builder = builder.dir(&format!("/{destination}"));
        }
        Arc::new(builder.build())
    });
    let roots = ["/mount-a", "/mount-b", "/mount-c"];
    for (root, provider) in roots.iter().zip(&providers) {
        mounts.mount(path(root), provider.clone());
    }
    let clock = Arc::new(crate::clock::test_support::LocalTestClock::new());
    let mut workspace =
        Workspace::new_with_clock(mounts, path("/pane"), path("/pane"), clock.clone()).unwrap();
    for (root, view) in roots.iter().zip(views) {
        let tree = workspace.show_folder_tree_view(
            view,
            path(root),
            path(root),
            PaneSide::Left,
            TabId::new(1),
        );
        settled(tree);
    }
    let gates = providers
        .each_ref()
        .map(|provider| GatedList::new(provider, None));
    let first_mounts = &gates[..2];
    let first_folders = &destinations[..2];

    let tree = workspace.folder_tree_mut().unwrap();
    for (root, view) in roots.iter().zip(views) {
        for destination in &destinations {
            tree.expand(view, &path(&format!("{root}/{destination}")));
        }
    }
    for gate in first_mounts {
        assert!(gate
            .0
            .wait_until_waiting(first_folders.len(), Duration::from_secs(10)));
    }
    clock.advance(crate::ListingDeadlinePolicy::default().stall_after);
    until(|| {
        roots
            .iter()
            .zip(views)
            .take(first_mounts.len())
            .all(|(root, view)| {
                first_folders.iter().all(|folder| {
                    matches!(
                        tree.node_state(view, &path(&format!("{root}/{folder}"))),
                        NodeState::Loading(crate::EnumerationPhase::Stalled)
                    )
                })
            })
    });
    assert_eq!(
        gates
            .iter()
            .map(|gate| gate.0.waiting())
            .collect::<Vec<_>>(),
        [first_folders.len(), first_folders.len(), 0]
    );
    assert_eq!(tree.pending_loads(), roots.len() * destinations.len());
    assert_eq!(read_pane_batches(&mut workspace), baseline_batches);

    for gate in &gates {
        gate.release();
    }
    settled(workspace.folder_tree_mut().unwrap());
}

fn read_pane_batches(workspace: &mut Workspace) -> (Vec<String>, u64) {
    // Drain both original listings before switching to the benchmark fixture.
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
    workspace
        .navigate(PaneSide::Left, path("/paneload"))
        .unwrap();
    let session = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .unwrap()
        .session();
    until(|| session.is_complete());
    let result = session.query_window(0, 16);
    (
        result.rows.into_iter().map(|row| row.name).collect(),
        result.generation,
    )
}

#[test]
fn folder_tree_bounds_keep_first_children_in_natural_order() {
    let folders = (0..12_000)
        .map(|index| format!("/folder{index}"))
        .collect::<Vec<_>>();
    let mut builder = FakeVfs::builder();
    for folder in folders.iter().rev() {
        builder = builder.dir(folder);
    }
    let vfs = Arc::new(
        builder
            .file("/folder-file", 1)
            .symlink("/unknown", None)
            .build(),
    );
    let mut tree = scheduler_fixture(&vfs, Arc::new(crate::SystemClock));
    let view = TreeViewId::Shared;
    show(&mut tree, view, "/", "/");
    settled(&mut tree);

    let (expected, excluded) = folders.split_at(folders.len() * 5 / 6);
    assert_eq!(
        tree.node_state(view, &VPath::root()),
        NodeState::Truncated {
            omitted: excluded.len()
        }
    );
    let children = tree.children(&VPath::root()).unwrap();
    assert_eq!(children.len(), expected.len());
    assert!(children
        .iter()
        .zip(expected)
        .all(|(child, name)| child.path == path(name)));
}

#[test]
fn folder_tree_bounds_evict_oldest_hidden_branch() {
    let view = TreeViewId::Shared;
    let old = "/parking/old";
    let recent = "/parking/recent";
    let visible = (0..9)
        .map(|index| format!("/wide{index}"))
        .collect::<Vec<_>>();
    let branches = [old, recent]
        .into_iter()
        .chain(visible.iter().map(String::as_str))
        .collect::<Vec<_>>();
    let children = (0..10_000)
        .map(|index| format!("dir{index}"))
        .collect::<Vec<_>>();
    let keep_per_branch = children.len() - children.len() / 20;
    let mut builder = FakeVfs::builder().dir("/parking");
    for branch in &branches {
        builder = builder.dir(branch);
        for child in &children[..keep_per_branch] {
            builder = builder.dir(&format!("{branch}/{child}"));
        }
    }
    let vfs = Arc::new(builder.build());
    let mut tree = scheduler_fixture(&vfs, Arc::new(crate::SystemClock));
    show(&mut tree, view, "/", "/");
    settled(&mut tree);
    for folder in ["/parking", old, recent] {
        tree.expand(view, &path(folder));
        settled(&mut tree);
    }
    tree.collapse(view, &path("/parking"));
    for branch in &visible {
        tree.expand(view, &path(branch));
        settled(&mut tree);
    }

    let retained = branches
        .iter()
        .map(|branch| tree.children(&path(branch)).map_or(0, <[_]>::len))
        .sum::<usize>();
    let budget = (branches.len() - 1) * children.len();
    assert!(tree.retained_nodes() <= budget);
    assert!(
        retained <= budget,
        "retained {retained} children for a budget of {budget}"
    );
    assert!(matches!(
        tree.node_state(view, &path(old)),
        NodeState::NotLoaded
    ));
    assert_eq!(tree.children(&path(recent)).unwrap().len(), keep_per_branch);
    for branch in &visible {
        assert_eq!(tree.children(&path(branch)).unwrap().len(), keep_per_branch);
    }
}

#[test]
fn folder_tree_bounds_window_caps_rows_and_keeps_total() {
    let first_page = (0..256)
        .map(|index| format!("/folder{index}"))
        .collect::<Vec<_>>();
    let extras = (first_page.len()..4_999)
        .map(|index| format!("/folder{index}"))
        .collect::<Vec<_>>();
    let mut builder = FakeVfs::builder();
    for folder in first_page.iter().chain(&extras).rev() {
        builder = builder.dir(folder);
    }
    let vfs = Arc::new(builder.build());
    let mut tree = scheduler_fixture(&vfs, Arc::new(crate::SystemClock));
    let view = TreeViewId::Shared;
    show(&mut tree, view, "/", "/");
    settled(&mut tree);

    let window = tree.window(view, 1, 1_000).unwrap();
    assert_eq!(window.total, first_page.len() + extras.len() + ["/"].len());
    assert_eq!(
        window
            .rows
            .iter()
            .map(|row| row.path.clone())
            .collect::<Vec<_>>(),
        first_page.iter().map(|name| path(name)).collect::<Vec<_>>()
    );
}

#[test]
fn folder_tree_bounds_window_reaches_deep_followed_folder() {
    let mut builder = FakeVfs::builder();
    let mut levels = vec![String::from("/")];
    for index in 0..80 {
        let parent = levels.last().unwrap().trim_end_matches('/');
        levels.push(format!("{parent}/level{index}"));
        builder = builder.dir(levels.last().unwrap());
    }
    let followed = levels.last().unwrap();
    let vfs = Arc::new(builder.build());
    let mut tree = scheduler_fixture(&vfs, Arc::new(crate::SystemClock));
    let view = TreeViewId::Shared;
    show(&mut tree, view, "/", followed);
    settled(&mut tree);

    let tail = &levels[levels.len() - 3..];
    let window = tree
        .window(view, levels.len() - tail.len(), tail.len())
        .unwrap();
    assert_eq!(window.total, levels.len());
    assert_eq!(
        window
            .rows
            .iter()
            .map(|row| row.path.clone())
            .collect::<Vec<_>>(),
        tail.iter().map(|name| path(name)).collect::<Vec<_>>()
    );
    assert_eq!(window.rows.last().unwrap().depth, levels.len() - 1);
    assert!(window.rows.last().unwrap().has_cursor);
    assert_eq!(vfs.call_count(OpKind::List), (levels.len() - 1) as u64);
}

fn full_protected_cache(vfs: &Arc<FakeVfs>, incoming: &VPath) -> FolderTree {
    let mut tree = scheduler_fixture(vfs, Arc::new(crate::SystemClock));
    let view = TreeViewId::Shared;
    show(&mut tree, view, "/", "/");
    settled(&mut tree);

    // Seed visible cache rows directly so the provider only loads the incoming folder.
    let child = |parent: &str, name: String| FolderChild {
        path: path(&format!("{parent}/{name}")),
        name: VfsName::from(name.as_str()),
        is_hidden: false,
        is_link: false,
    };
    let mut branches = (0..MAX_RETAINED_NODES.div_ceil(MAX_CHILDREN + 1))
        .map(|index| child("", format!("branch{index}")))
        .collect::<Vec<_>>();
    let branch_paths = branches
        .iter()
        .map(|branch| branch.path.clone())
        .collect::<Vec<_>>();
    branches.push(child(
        "",
        incoming.display().trim_start_matches('/').to_owned(),
    ));
    let root = tree.resolve(&VPath::root()).unwrap().key;
    tree.cache(
        root,
        Ok(FolderContents {
            children: branches,
            omitted: 0,
        }),
    );

    for branch in branch_paths {
        let rows = (MAX_RETAINED_NODES - tree.retained_nodes() - 1).min(MAX_CHILDREN);
        let children = (0..rows)
            .map(|index| child(&branch.display(), format!("child{index}")))
            .collect::<Vec<_>>();
        let expanded = &mut tree.views.get_mut(&view).unwrap().expanded;
        expanded.insert(branch.clone());
        expanded.insert(children.last().unwrap().path.clone());
        let key = tree.resolve(&branch).unwrap().key;
        tree.cache(
            key,
            Ok(FolderContents {
                children,
                omitted: 0,
            }),
        );
    }
    assert_eq!(tree.retained_nodes(), MAX_RETAINED_NODES);
    tree
}

#[test]
fn folder_tree_full_cache_records_a_finished_load_with_all_children_omitted() {
    let incoming = path("/incoming");
    let children = ["/incoming/alpha", "/incoming/beta"];
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/incoming")
            .dir(children[0])
            .dir(children[1])
            .build(),
    );
    let mut tree = full_protected_cache(&vfs, &incoming);
    let view = TreeViewId::Shared;
    tree.expand(view, &incoming);
    settled(&mut tree);

    assert_eq!(
        tree.node_state(view, &incoming),
        NodeState::Truncated {
            omitted: children.len()
        }
    );
    assert_eq!(tree.children(&incoming), Some([].as_slice()));
    assert_eq!(tree.retained_nodes(), MAX_RETAINED_NODES + 1);
}

#[test]
fn folder_tree_full_cache_records_a_failed_load_with_its_typed_error() {
    let incoming = path("/incoming");
    let vfs = Arc::new(FakeVfs::builder().dir("/incoming").build());
    let mut tree = full_protected_cache(&vfs, &incoming);
    let view = TreeViewId::Shared;
    let error = VfsError::AccessDenied {
        path: incoming.display(),
    };
    vfs.schedule(FaultRule::fail(OpKind::List, error.clone()).on_path(&incoming));
    tree.expand(view, &incoming);
    settled(&mut tree);

    assert_eq!(
        tree.node_state(view, &incoming),
        NodeState::Failed(CoreError::Vfs(error))
    );
    assert_eq!(tree.retained_nodes(), MAX_RETAINED_NODES + 1);
}
