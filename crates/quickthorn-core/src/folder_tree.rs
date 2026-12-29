//! Workspace-owned folder contents and independent tree view state.

use std::cmp::Ordering;
use std::collections::hash_map::RandomState;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use quickthorn_api::{
    ApiError, FolderTreeLoadingPhase, FolderTreeNodeKind, FolderTreeNodeState, FolderTreeResult,
    FolderTreeRow, FolderTreeStatus, FolderTreeUnavailableReason, VPathRepr,
};
use quickthorn_vfs::{
    DirEntry, FileType, MountedProvider, ProviderKind, TargetKind, VPath, VfsError, VfsName,
    VfsProvider,
};

use crate::listing::natural_cmp;
use crate::listing_deadline::classify_listing_budget;
use crate::session::TreeEnumerationUpdate;
use crate::workspace::TaggedEvent;
use crate::{
    Clock, CoreError, EnumerationPhase, ListingBudgets, ListingSession, Location, PaneSide, TabId,
};

mod events;
use events::TreeEvents;

pub use quickthorn_api::FolderTreeView as TreeViewId;

const MAX_WORKSPACE_LOADS: usize = 4;
const MAX_MOUNT_LOADS: usize = 2;
const MAX_CHILDREN: usize = 10_000;
const MAX_RETAINED_NODES: usize = 100_000;
const MAX_WINDOW_ROWS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeState {
    NotLoaded,
    Loading(EnumerationPhase),
    Expanded,
    Collapsed,
    NoSubfolders,
    Truncated { omitted: usize },
    Failed(CoreError),
    Unavailable(VfsError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderChild {
    pub path: VPath,
    pub name: VfsName,
    pub is_hidden: bool,
    pub is_link: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    pub node_id: String,
    pub path: VPath,
    pub name: String,
    pub depth: usize,
    pub is_hidden: bool,
    pub is_link: bool,
    pub kind: FolderTreeNodeKind,
    pub is_expanded: bool,
    pub is_followed: bool,
    pub has_cursor: bool,
    pub state: NodeState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeWindow {
    pub rows: Vec<TreeRow>,
    pub total: usize,
    pub cursor_index: Option<usize>,
}

pub struct TreeView {
    pub root: VPath,
    pub followed: VPath,
    pub cursor: VPath,
    pub pane: PaneSide,
    pub tab: TabId,
    pub status: TreeViewStatus,
    follows_workspace: bool,
    root_label: String,
    show_hidden: bool,
    archive_nodes: HashMap<VPath, FolderChild>,
    expanded: HashSet<VPath>,
    collapsed_reveal: HashSet<VPath>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeViewStatus {
    Folder,
    NoFolderTree,
    Unavailable(quickthorn_api::UnavailableCause),
}

pub(crate) struct FollowTarget {
    pub root: VPath,
    pub label: String,
    pub path: VPath,
    pub pane: PaneSide,
    pub tab: TabId,
    pub status: TreeViewStatus,
    pub show_hidden: bool,
    pub follows_workspace: bool,
}

fn reveal_contains(root: &VPath, followed: &VPath, candidate: &VPath) -> bool {
    candidate == root
        || (candidate.segments().starts_with(root.segments())
            && followed.segments().starts_with(candidate.segments())
            && candidate != followed)
}

impl TreeView {
    pub fn is_expanded(&self, path: &VPath) -> bool {
        self.expanded.contains(path)
            || (reveal_contains(&self.root, &self.followed, path)
                && !self.collapsed_reveal.contains(path))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NodeKey {
    mount: VPath,
    path: VPath,
}

struct LoadRoute {
    key: NodeKey,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    relative: VPath,
}

struct FolderEntry {
    name: VfsName,
    order_name: String,
    sequence: usize,
    is_hidden: bool,
    is_link: bool,
}

impl FolderEntry {
    fn from_entry(entry: DirEntry, sequence: usize) -> Option<Self> {
        let is_link = match entry.metadata.file_type {
            FileType::Dir => false,
            FileType::Symlink {
                target: Some(TargetKind::Dir),
            } => true,
            _ => return None,
        };
        Some(Self {
            order_name: entry.name.display().to_lowercase(),
            sequence,
            name: entry.name,
            is_hidden: entry.metadata.is_hidden,
            is_link,
        })
    }

    fn into_child(self, parent: &VPath) -> FolderChild {
        let mut path = parent.clone();
        path.push(self.name.clone());
        FolderChild {
            path,
            name: self.name,
            is_hidden: self.is_hidden,
            is_link: self.is_link,
        }
    }
}

impl Ord for FolderEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        natural_cmp(&self.order_name, &other.order_name)
            .then_with(|| self.sequence.cmp(&other.sequence))
    }
}

impl PartialOrd for FolderEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for FolderEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for FolderEntry {}

#[derive(Default)]
struct FolderEntries {
    first: BinaryHeap<FolderEntry>,
    total: usize,
}

impl FolderEntries {
    fn accept(&mut self, entry: DirEntry) {
        let Some(entry) = FolderEntry::from_entry(entry, self.total) else {
            return;
        };
        self.push(entry);
    }

    fn push(&mut self, entry: FolderEntry) {
        self.total += 1;
        if self.first.len() < MAX_CHILDREN {
            self.first.push(entry);
        } else if let Some(mut last) = self.first.peek_mut() {
            if entry < *last {
                *last = entry;
            }
        }
    }

    fn finish(self, parent: &VPath) -> FolderContents {
        let omitted = self.total - self.first.len();
        let children = self
            .first
            .into_sorted_vec()
            .into_iter()
            .map(|entry| entry.into_child(parent))
            .collect();
        FolderContents { children, omitted }
    }
}

#[derive(PartialEq, Eq)]
struct FolderContents {
    children: Vec<FolderChild>,
    omitted: usize,
}

struct CachedNode {
    contents: Result<FolderContents, CoreError>,
    last_used: u64,
    pane_revision: u64,
    stale: bool,
}

fn retained_cost(contents: &Result<FolderContents, CoreError>) -> usize {
    // Budget the cache record itself and every child row it keeps alive.
    1 + contents.as_ref().map_or(0, |loaded| loaded.children.len())
}

enum RequestKind {
    Reveal,
    Expand,
    Reload,
}

/// A shared load can outlive one view's demand while another still needs it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Demand {
    Reveal,
    Explicit,
}

type Demands = HashMap<TreeViewId, Demand>;

struct QueuedLoad {
    key: NodeKey,
    demands: Demands,
}

struct Load {
    reported: Arc<AtomicBool>,
    demands: Demands,
    session: ListingSession,
    entries: Arc<Mutex<FolderEntries>>,
}

impl Load {
    fn cancel(&self) {
        self.reported.store(true, AtomicOrdering::Relaxed);
        self.session.cancel_enumeration();
    }
}

struct TransportLoss {
    provider: Weak<dyn VfsProvider + Send + Sync>,
    error: VfsError,
    pane_watermark: u64,
}

impl TransportLoss {
    fn applies_to(&self, route: &LoadRoute) -> bool {
        self.provider.ptr_eq(&Arc::downgrade(&route.provider))
    }
}

pub struct FolderTree {
    events: Option<Arc<TreeEvents>>,
    mounts: MountedProvider,
    clock: Arc<dyn Clock>,
    locations: Vec<Location>,
    views: HashMap<TreeViewId, TreeView>,
    node_ids: RandomState,
    nodes: HashMap<NodeKey, CachedNode>,
    retained: usize,
    last_use: u64,
    running: HashMap<NodeKey, Load>,
    queued: Vec<QueuedLoad>,
    provider_workers: HashMap<NodeKey, Weak<()>>,
    known_mounts: HashSet<VPath>,
    transport_losses: HashMap<VPath, TransportLoss>,
    mount_revision: u64,
    job_cursor: u64,
}

impl FolderTree {
    pub fn new(mounts: MountedProvider, clock: Arc<dyn Clock>) -> Self {
        let mount_revision = mounts.routing_revision();
        Self {
            events: None,
            mounts,
            clock,
            locations: Vec::new(),
            views: HashMap::new(),
            node_ids: RandomState::new(),
            nodes: HashMap::new(),
            retained: 0,
            last_use: 0,
            running: HashMap::new(),
            queued: Vec::new(),
            provider_workers: HashMap::new(),
            known_mounts: HashSet::new(),
            transport_losses: HashMap::new(),
            mount_revision,
            job_cursor: 0,
        }
    }

    pub(crate) fn with_events(mut self, sender: Sender<TaggedEvent>) -> Self {
        self.events = Some(Arc::new(TreeEvents::new(sender)));
        self
    }

    pub(crate) fn invalidate_view(&self, view: TreeViewId) {
        if let Some(events) = self.events.as_ref() {
            events.update_view(view, true);
        }
    }

    fn invalidate_all(&self) {
        if let Some(events) = self.events.as_ref() {
            events.invalidate_all();
        }
    }

    pub(crate) fn set_locations(&mut self, locations: Vec<Location>) {
        self.locations = locations;
    }

    pub fn show_view(
        &mut self,
        id: TreeViewId,
        root: VPath,
        followed: VPath,
        pane: PaneSide,
        tab: TabId,
    ) {
        let label = root
            .segments()
            .last()
            .map_or_else(|| "/".into(), VfsName::display);
        self.follow(
            id,
            FollowTarget {
                root,
                label,
                path: followed,
                pane,
                tab,
                status: TreeViewStatus::Folder,
                show_hidden: true,
                follows_workspace: false,
            },
        );
    }

    pub(crate) fn view_ids(&self) -> impl Iterator<Item = TreeViewId> + '_ {
        self.views.keys().copied()
    }

    pub(crate) fn workspace_view_ids(&self) -> impl Iterator<Item = TreeViewId> + '_ {
        self.views
            .iter()
            .filter_map(|(&id, view)| view.follows_workspace.then_some(id))
    }

    pub(crate) fn has_provider_workers(&self) -> bool {
        self.provider_workers
            .values()
            .any(|worker| worker.strong_count() > 0)
    }

    pub(crate) fn follow(&mut self, id: TreeViewId, target: FollowTarget) {
        let FollowTarget {
            root,
            label,
            path: followed,
            pane,
            tab,
            status,
            show_hidden,
            follows_workspace,
        } = target;
        if self.views.get(&id).is_some_and(|view| {
            view.root == root
                && view.root_label == label
                && view.followed == followed
                && view.pane == pane
                && view.tab == tab
                && view.status == status
                && view.show_hidden == show_hidden
                && view.follows_workspace == follows_workspace
        }) {
            return;
        }
        let mut archive_nodes = HashMap::new();
        if status == TreeViewStatus::Folder {
            for depth in root.segments().len() + 1..=followed.segments().len() {
                let path = VPath::from_segments(followed.segments()[..depth].to_vec());
                if self
                    .mounts
                    .resolve(&path)
                    .is_ok_and(|(provider, relative)| {
                        relative == VPath::root() && provider.kind() == ProviderKind::Archive
                    })
                {
                    let name = followed.segments()[depth - 1].clone();
                    let parent = VPath::from_segments(followed.segments()[..depth - 1].to_vec());
                    archive_nodes.insert(
                        parent,
                        FolderChild {
                            path,
                            name,
                            is_hidden: false,
                            is_link: false,
                        },
                    );
                }
            }
        }
        let view = self.views.entry(id).or_insert_with(|| TreeView {
            root: root.clone(),
            followed: followed.clone(),
            cursor: followed.clone(),
            pane,
            tab,
            status,
            follows_workspace,
            root_label: String::new(),
            show_hidden,
            archive_nodes: HashMap::new(),
            expanded: HashSet::new(),
            collapsed_reveal: HashSet::new(),
        });
        if view.root != root {
            view.expanded.clear();
        }
        if view.followed != followed
            || view.root != root
            || view.pane != pane
            || view.tab != tab
            || view.status != status
        {
            view.cursor = followed.clone();
            view.collapsed_reveal.clear();
        }
        view.root = root.clone();
        view.followed = followed.clone();
        view.pane = pane;
        view.tab = tab;
        view.status = status;
        view.follows_workspace = follows_workspace;
        view.root_label = label;
        view.show_hidden = show_hidden;
        view.archive_nodes = archive_nodes;
        self.invalidate_view(id);

        self.withdraw(id, |path, demand| {
            status != TreeViewStatus::Folder
                || !path.segments().starts_with(root.segments())
                || (demand == Demand::Reveal && !reveal_contains(&root, &followed, path))
        });
        if status != TreeViewStatus::Folder {
            self.schedule();
            return;
        }
        self.request_reveal(id, &root);
        if followed.segments().starts_with(root.segments()) {
            for depth in root.segments().len() + 1..followed.segments().len() {
                let ancestor = VPath::from_segments(followed.segments()[..depth].to_vec());
                self.request_reveal(id, &ancestor);
            }
        }
        self.schedule();
    }

    fn request_reveal(&mut self, id: TreeViewId, path: &VPath) {
        if self
            .views
            .get(&id)
            .is_some_and(|view| view.is_expanded(path))
        {
            self.request(id, path, RequestKind::Reveal);
        }
    }

    /// Returns true when no visible view needs this store.
    pub fn hide_view(&mut self, id: TreeViewId) -> bool {
        if self.views.remove(&id).is_some() {
            if let Some(events) = self.events.as_ref() {
                events.update_view(id, false);
            }
        }
        self.withdraw(id, |_, _| true);
        self.schedule();
        if self.views.is_empty() {
            self.nodes.clear();
            self.retained = 0;
            self.known_mounts.clear();
            self.transport_losses.clear();
            return true;
        }
        false
    }

    pub fn view(&self, id: TreeViewId) -> Option<&TreeView> {
        self.views.get(&id)
    }

    pub fn set_cursor(&mut self, id: TreeViewId, path: VPath) {
        if let Some(view) = self.views.get_mut(&id).filter(|view| view.cursor != path) {
            view.cursor = path;
            self.invalidate_view(id);
        }
    }

    pub fn expand(&mut self, id: TreeViewId, path: &VPath) {
        if let Some(view) = self.views.get_mut(&id) {
            view.expanded.insert(path.clone());
            view.collapsed_reveal.remove(path);
            self.request(id, path, RequestKind::Expand);
            self.schedule();
            self.invalidate_all();
        }
    }

    pub fn collapse(&mut self, id: TreeViewId, path: &VPath) {
        if let Some(view) = self.views.get_mut(&id) {
            view.expanded.remove(path);
            if reveal_contains(&view.root, &view.followed, path) {
                view.collapsed_reveal.insert(path.clone());
            }
            self.withdraw(id, |candidate, _| candidate == path);
            self.schedule();
            self.invalidate_all();
        }
    }

    pub fn reload(&mut self, id: TreeViewId, path: &VPath) {
        if self.views.contains_key(&id) {
            self.request(id, path, RequestKind::Reload);
            self.schedule();
            self.invalidate_all();
        }
    }

    pub fn children(&self, path: &VPath) -> Option<&[FolderChild]> {
        let cached = self.nodes.get(&self.resolve(path).ok()?.key)?;
        Some(&cached.contents.as_ref().ok()?.children)
    }

    pub fn node_state(&self, id: TreeViewId, path: &VPath) -> NodeState {
        let key = match self.resolve(path) {
            Ok(route) => route.key,
            Err(error) => return NodeState::Unavailable(error),
        };
        if let Some(load) = self.running.get(&key) {
            // Terminal outcomes are committed together with the retained rows in poll().
            let phase = match load.session.enumeration_phase() {
                EnumerationPhase::Slow => EnumerationPhase::Slow,
                EnumerationPhase::Stalled => EnumerationPhase::Stalled,
                _ => EnumerationPhase::Streaming,
            };
            return NodeState::Loading(phase);
        }
        if self.queued.iter().any(|load| load.key == key) {
            return NodeState::Loading(EnumerationPhase::Streaming);
        }
        match self.nodes.get(&key).map(|node| &node.contents) {
            None => NodeState::NotLoaded,
            Some(Err(error)) => NodeState::Failed(error.clone()),
            Some(Ok(contents)) if contents.omitted > 0 => NodeState::Truncated {
                omitted: contents.omitted,
            },
            Some(Ok(contents)) if contents.children.is_empty() => NodeState::NoSubfolders,
            Some(Ok(_)) if self.view(id).is_some_and(|view| view.is_expanded(path)) => {
                NodeState::Expanded
            }
            Some(Ok(_)) => NodeState::Collapsed,
        }
    }

    pub fn pending_loads(&self) -> usize {
        self.running.len() + self.queued.len()
    }

    pub fn retained_nodes(&self) -> usize {
        self.retained
    }

    pub fn window(&self, id: TreeViewId, offset: usize, len: usize) -> Option<TreeWindow> {
        let view = self.view(id)?;
        let len = len.min(MAX_WINDOW_ROWS);
        let mut rows = Vec::with_capacity(len);
        let mut total = 0;
        let mut cursor_index = None;
        self.visit_visible(view, |path, entry, depth| {
            let has_cursor = *path == view.cursor;
            if has_cursor {
                cursor_index = Some(total);
            }
            if total >= offset && rows.len() < len {
                let name = if depth == 0 {
                    view.root_label.clone()
                } else {
                    path.segments()
                        .last()
                        .map_or_else(|| "/".to_owned(), VfsName::display)
                };
                rows.push(TreeRow {
                    node_id: self.node_id(path),
                    path: path.clone(),
                    name,
                    depth,
                    is_hidden: entry.is_some_and(|child| child.is_hidden),
                    is_link: entry.is_some_and(|child| child.is_link),
                    kind: if entry.is_some_and(|child| child.is_link) {
                        FolderTreeNodeKind::Link
                    } else if self.mounts.resolve(path).is_ok_and(|(provider, relative)| {
                        relative == VPath::root() && provider.kind() == ProviderKind::Archive
                    }) {
                        FolderTreeNodeKind::Archive
                    } else {
                        FolderTreeNodeKind::Folder
                    },
                    is_expanded: view.is_expanded(path),
                    is_followed: *path == view.followed,
                    has_cursor,
                    state: self.node_state(id, path),
                });
            }
            total += 1;
        });
        Some(TreeWindow {
            rows,
            total,
            cursor_index,
        })
    }

    pub(crate) fn api_window(
        &mut self,
        id: TreeViewId,
        offset: usize,
        len: usize,
        focused: bool,
    ) -> Option<FolderTreeResult> {
        // Sample before polling. A completion arriving during the walk must
        // remain newer than this response so clients can act on its event.
        let generation = self
            .events
            .as_ref()
            .map_or(0, |events| events.generation(id));
        self.poll();
        let view = self.view(id)?;
        let window = self.window(id, offset, len)?;
        Some(FolderTreeResult {
            status: match view.status {
                TreeViewStatus::Folder => FolderTreeStatus::Folder,
                TreeViewStatus::NoFolderTree => FolderTreeStatus::NoFolderTree,
                TreeViewStatus::Unavailable(cause) => FolderTreeStatus::Unavailable { cause },
            },
            root_label: view.root_label.clone(),
            root_path: VPathRepr::new(view.root.display()),
            followed_pane: view.pane,
            followed_tab: view.tab,
            generation,
            total: window.total,
            cursor_index: window.cursor_index,
            focused,
            pending_loads: self.pending_loads(),
            rows: window.rows.into_iter().map(FolderTreeRow::from).collect(),
        })
    }

    // Keep native names lossless and allow an old row to identify an unavailable
    // mount after its cached children have been removed.
    fn node_id(&self, path: &VPath) -> String {
        let mut id = format!("{:016x}", self.node_ids.hash_one(path));
        for segment in path.segments() {
            let (encoding, bytes) = quickthorn_platform::native_names::encode(segment.as_os_str());
            id.push('/');
            id.push_str(encoding);
            id.push(':');
            id.push_str(&bytes);
        }
        id
    }

    pub(crate) fn path_for_node(&self, id: &str) -> Option<VPath> {
        let mut components = id.split('/');
        let hash = u64::from_str_radix(components.next()?, 16).ok()?;
        let segments = components
            .map(|part| {
                let (encoding, value) = part.split_once(':')?;
                quickthorn_platform::native_names::decode(encoding, value)
                    .ok()
                    .map(VfsName::from)
            })
            .collect::<Option<Vec<_>>>()?;
        let path = VPath::from_segments(segments);
        (self.node_ids.hash_one(&path) == hash).then_some(path)
    }

    pub(crate) fn contains_visible_path(&self, view: &TreeView, path: &VPath) -> bool {
        let Some(relative) = path.segments().strip_prefix(view.root.segments()) else {
            return false;
        };
        let mut parent = &view.root;
        for name in relative {
            let Some(child) = self
                .visible_children(view, parent)
                .find(|child| &child.name == name)
            else {
                return false;
            };
            parent = &child.path;
        }
        true
    }

    pub(crate) fn first_visible_child(&self, id: TreeViewId, path: &VPath) -> Option<VPath> {
        self.visible_children(self.view(id)?, path)
            .next()
            .map(|child| child.path.clone())
    }

    pub(crate) fn check_node_route(&self, path: &VPath) -> crate::Result<()> {
        self.resolve(path).map(|_| ()).map_err(|error| match error {
            VfsError::NoMount { path } => CoreError::UnavailableRoute {
                cause: quickthorn_api::UnavailableCause::UnresolvedEndpoint,
                target: path,
            },
            error => error.into(),
        })
    }

    pub(crate) fn mark_missing(&mut self, path: &VPath, error: CoreError) {
        let Ok(route) = self.resolve_mount(path) else {
            return;
        };
        self.queued.retain(|load| load.key != route.key);
        if let Some(load) = self.running.remove(&route.key) {
            load.cancel();
        }
        self.cache(route.key.clone(), Err(error));
        if let Some(node) = self.nodes.get_mut(&route.key) {
            node.stale = true;
        }
        self.schedule();
        self.invalidate_all();
    }

    fn visit_visible<'a>(
        &'a self,
        view: &'a TreeView,
        mut visit: impl FnMut(&'a VPath, Option<&'a FolderChild>, usize),
    ) {
        if view.status == TreeViewStatus::NoFolderTree {
            return;
        }
        visit(&view.root, None, 0);
        let mut stack = vec![self.visible_children(view, &view.root)];
        while !stack.is_empty() {
            let depth = stack.len();
            let Some(child) = stack.last_mut().and_then(Iterator::next) else {
                stack.pop();
                continue;
            };
            visit(&child.path, Some(child), depth);
            stack.push(self.visible_children(view, &child.path));
        }
    }

    fn visible_children<'a>(
        &'a self,
        view: &'a TreeView,
        path: &VPath,
    ) -> impl Iterator<Item = &'a FolderChild> {
        let expanded = view.status == TreeViewStatus::Folder && view.is_expanded(path);
        let mut archive = expanded
            .then(|| view.archive_nodes.get(path))
            .flatten()
            .filter(|child| self.resolve(&child.path).is_ok());
        let mut children = if expanded {
            self.children(path).unwrap_or_default().iter()
        } else {
            [].iter()
        };
        std::iter::from_fn(move || loop {
            if let Some(extra) = archive {
                if children.as_slice().first().is_none_or(|child| {
                    natural_cmp(
                        &extra.name.display().to_lowercase(),
                        &child.name.display().to_lowercase(),
                    ) == Ordering::Less
                }) {
                    return archive.take();
                }
            }
            let child = children.next()?;
            if view.show_hidden
                || !child.is_hidden
                || view.followed.segments().starts_with(child.path.segments())
            {
                return Some(child);
            }
        })
    }

    /// Collect completed listings without waiting on provider I/O.
    pub fn poll(&mut self) {
        self.prune_removed_mounts();
        let finished: Vec<_> = self
            .running
            .iter()
            .filter(|(_, load)| load.session.is_complete())
            .map(|(key, _)| key.clone())
            .collect();
        for key in finished {
            let Some(load) = self.running.remove(&key) else {
                continue;
            };
            let result = if let Some(error) = load.session.first_error() {
                self.observe_transport_loss(&key, &load.session, &error);
                Err(error)
            } else {
                let entries = std::mem::take(
                    &mut *load.entries.lock().unwrap_or_else(PoisonError::into_inner),
                );
                Ok(entries.finish(&key.path))
            };
            self.cache(key, result);
            if let Some(events) = self.events.as_ref() {
                events.complete_load(&load.reported);
            }
        }
        self.schedule();
    }

    fn observe_transport_loss(
        &mut self,
        key: &NodeKey,
        session: &ListingSession,
        error: &CoreError,
    ) {
        let CoreError::Vfs(vfs_error) = error else {
            return;
        };
        let Ok(route) = self.resolve_mount(&key.path) else {
            return;
        };
        if route.key != *key
            || route.provider.kind() != ProviderKind::Sftp
            || crate::workspace::classify_unavailable_cause(error)
                != quickthorn_api::UnavailableCause::UnreachableHost
            || !session
                .serving_provider()
                .is_some_and(|provider| Arc::ptr_eq(&provider, &route.provider))
        {
            return;
        }
        self.transport_losses.insert(
            key.mount.clone(),
            TransportLoss {
                provider: Arc::downgrade(&route.provider),
                error: vfs_error.clone(),
                pane_watermark: ListingSession::folder_rows_watermark(),
            },
        );
        self.queued.retain(|load| load.key.mount != key.mount);
        self.running.retain(|other, load| {
            if other.mount == key.mount {
                load.cancel();
                return false;
            }
            true
        });
    }

    fn cache(&mut self, key: NodeKey, mut contents: Result<FolderContents, CoreError>) {
        let old = self.nodes.get(&key);
        let pane_revision = old.map_or(0, |node| node.pane_revision);
        let old_cost = old.map_or(0, |node| retained_cost(&node.contents));
        let target = MAX_RETAINED_NODES + old_cost - retained_cost(&contents);
        if self.retained > target {
            self.evict_to(target, &key);
        }
        self.remove_cached(&key);
        if self.retained >= MAX_RETAINED_NODES {
            self.make_room_for_cache_record(&key);
        }
        // Keep the terminal record even if protected rows leave no room for it.
        let available_children = MAX_RETAINED_NODES.saturating_sub(self.retained + 1);
        if let Ok(contents) = &mut contents {
            let retained_children = contents.children.len().min(available_children);
            if retained_children < contents.children.len() {
                contents.omitted += contents.children.len() - retained_children;
                contents.children.truncate(retained_children);
                contents.children.shrink_to_fit();
            }
        }
        self.retained += retained_cost(&contents);
        self.last_use += 1;
        self.nodes.insert(
            key,
            CachedNode {
                contents,
                last_used: self.last_use,
                pane_revision,
                stale: false,
            },
        );
    }

    fn make_room_for_cache_record(&mut self, incoming: &NodeKey) {
        // At the exact cap, trade a trailing row for the incoming record.
        // Keep each listing in tree order and preserve active branches.
        let candidate = self
            .nodes
            .values_mut()
            .filter_map(|node| {
                let contents = node.contents.as_mut().ok()?;
                let child = contents.children.last()?;
                let prefix = child.path.segments();
                if incoming.path.segments().starts_with(prefix)
                    || self.views.values().any(|view| {
                        view.followed.segments().starts_with(prefix)
                            || view.cursor.segments().starts_with(prefix)
                            || view.is_expanded(&child.path)
                    })
                {
                    return None;
                }
                Some((node.last_used, contents))
            })
            .min_by_key(|(last_used, _)| *last_used);
        if let Some((_, contents)) = candidate {
            contents.children.truncate(contents.children.len() - 1);
            contents.omitted += 1;
            self.retained -= 1;
            if contents.children.capacity() / 2 > contents.children.len() {
                contents.children.shrink_to_fit();
            }
        }
    }

    fn remove_cached(&mut self, key: &NodeKey) -> Option<CachedNode> {
        let node = self.nodes.remove(key)?;
        self.retained -= retained_cost(&node.contents);
        Some(node)
    }

    pub(crate) fn reconcile_pane_listing(&mut self, path: &VPath, session: &ListingSession) {
        let Ok(route) = self.resolve_mount(path) else {
            return;
        };
        if route.provider.lost_provider_signal(&route.relative) {
            return;
        }
        if let Some(loss) = self.transport_losses.get(&route.key.mount) {
            if loss.applies_to(&route)
                && session.folder_revision_for(&route.provider, &route.relative)
                    <= loss.pane_watermark
            {
                return;
            }
            self.transport_losses.remove(&route.key.mount);
        }
        let Some(node) = self
            .nodes
            .get(&route.key)
            .filter(|node| node.contents.is_ok())
        else {
            return;
        };
        let mut entries = FolderEntries::default();
        let revision = session.visit_updated_folders(
            node.pane_revision,
            &route.provider,
            &route.relative,
            |name, order_name, is_hidden, is_link| {
                entries.push(FolderEntry {
                    name: name.clone(),
                    order_name: order_name.to_owned(),
                    sequence: entries.total,
                    is_hidden,
                    is_link,
                });
            },
        );
        if let Some(revision) = revision {
            let contents = entries.finish(path);
            let mut changed = node.contents.as_ref() != Ok(&contents);
            if let Some(load) = self.running.remove(&route.key) {
                load.cancel();
                changed = true;
            }
            changed |= self.queued.iter().any(|load| load.key == route.key);
            self.queued.retain(|load| load.key != route.key);
            self.cache(route.key.clone(), Ok(contents));
            if let Some(node) = self.nodes.get_mut(&route.key) {
                node.pane_revision = revision;
            }
            if changed {
                self.invalidate_all();
            }
        }
    }

    pub(crate) fn set_job_cursor(&mut self, cursor: u64) {
        self.job_cursor = cursor;
    }

    pub(crate) fn reconcile_jobs(&mut self, engine: &quickthorn_ops::Engine) {
        if engine.terminal_sequence_cursor() <= self.job_cursor {
            return;
        }
        let keys: Vec<_> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.contents.is_ok())
            .map(|(key, _)| key.clone())
            .collect();
        let targets: Vec<_> = keys
            .iter()
            .map(|key| quickthorn_ops::MutationTarget {
                path: &key.path,
                include_descendants: false,
            })
            .collect();
        let (matched, cursor) = engine.settled_folder_mutations(self.job_cursor, &targets);
        self.job_cursor = cursor;
        let mut stale = HashSet::new();
        for index in matched {
            let key = &keys[index];
            if let Some(node) = self.nodes.get_mut(key) {
                node.stale = true;
            }
            if let Some(load) = self.running.remove(key) {
                load.cancel();
            }
            stale.insert(&key.path);
        }
        if stale.is_empty() {
            return;
        }
        let mut reloads = Vec::new();
        for (&id, view) in &self.views {
            self.visit_visible(view, |path, _, _| {
                if stale.contains(path) && view.is_expanded(path) {
                    reloads.push((id, path.clone()));
                }
            });
        }
        for (id, path) in reloads {
            self.request(id, &path, RequestKind::Reload);
        }
        self.schedule();
    }

    pub(crate) fn remove_mount(&mut self, mount: &VPath) {
        let under_mount = |path: &VPath| path.segments().starts_with(mount.segments());
        self.known_mounts.insert(mount.clone());
        self.transport_losses.retain(|point, _| !under_mount(point));
        self.queued.retain(|load| !under_mount(&load.key.path));
        self.running.retain(|key, load| {
            if under_mount(&key.path) {
                load.cancel();
                return false;
            }
            true
        });
        let removed: Vec<_> = self
            .nodes
            .keys()
            .filter(|key| under_mount(&key.path))
            .cloned()
            .collect();
        for key in removed {
            self.remove_cached(&key);
        }
        for view in self.views.values_mut() {
            view.expanded.retain(|path| !under_mount(path));
            view.collapsed_reveal.retain(|path| !under_mount(path));
            view.archive_nodes
                .retain(|_, child| !under_mount(&child.path));
        }
        self.invalidate_all();
    }

    fn prune_removed_mounts(&mut self) {
        let revision = self.mounts.routing_revision();
        if revision != self.mount_revision {
            self.mount_revision = revision;
            let removed: Vec<_> = self
                .known_mounts
                .iter()
                .filter(|path| {
                    !self
                        .mounts
                        .resolve(path)
                        .is_ok_and(|(_, relative)| relative == VPath::root())
                })
                .cloned()
                .collect();
            for mount in removed {
                self.remove_mount(&mount);
            }
        }
    }

    fn evict_to(&mut self, target: usize, incoming: &NodeKey) {
        let mut visible = HashSet::new();
        for view in self.views.values() {
            self.visit_visible(view, |path, _, _| {
                visible.insert(path);
            });
        }
        let mut candidates: Vec<_> = self
            .nodes
            .iter()
            .filter(|(key, _)| {
                *key != incoming
                    && !visible.contains(&key.path)
                    && !self.running.contains_key(*key)
                    && !self.queued.iter().any(|load| load.key == **key)
                    && !self.views.values().any(|view| {
                        key.path == view.followed
                            || reveal_contains(&view.root, &view.followed, &key.path)
                    })
            })
            .map(|(key, node)| (node.last_used, key.clone()))
            .collect();
        candidates.sort_unstable_by_key(|(last_used, _)| *last_used);
        let mut eligible: HashSet<_> = candidates.iter().map(|(_, key)| key.clone()).collect();
        for (_, root) in candidates {
            if self.retained <= target {
                break;
            }
            let mut branch = vec![root];
            while let Some(key) = branch.pop() {
                if !eligible.remove(&key) {
                    continue;
                }
                let Some(node) = self.remove_cached(&key) else {
                    continue;
                };
                for view in self.views.values_mut() {
                    view.expanded.remove(&key.path);
                }
                if let Ok(contents) = node.contents {
                    branch.extend(contents.children.iter().filter_map(|child| {
                        let key = self.resolve(&child.path).ok()?.key;
                        eligible.contains(&key).then_some(key)
                    }));
                }
            }
        }
    }

    fn resolve(&self, path: &VPath) -> quickthorn_vfs::Result<LoadRoute> {
        let route = self.resolve_mount(path)?;
        if let Some(loss) = self
            .transport_losses
            .get(&route.key.mount)
            .filter(|loss| loss.applies_to(&route))
        {
            return Err(loss.error.clone());
        }
        if route.provider.lost_provider_signal(&route.relative) {
            return Err(VfsError::Io {
                message: "provider connection lost".into(),
            });
        }
        Ok(route)
    }

    fn resolve_mount(&self, path: &VPath) -> quickthorn_vfs::Result<LoadRoute> {
        let (provider, relative) = self.mounts.resolve(path)?;
        // Both explicit mounts and native UNC routes strip the serving prefix.
        let prefix_len = path.segments().len() - relative.segments().len();
        let mount = VPath::from_segments(path.segments()[..prefix_len].to_vec());
        if self.known_mounts.iter().any(|point| {
            point.segments().len() > prefix_len && path.segments().starts_with(point.segments())
        }) {
            return Err(VfsError::NoMount {
                path: path.display(),
            });
        }
        Ok(LoadRoute {
            key: NodeKey {
                mount,
                path: path.clone(),
            },
            provider,
            relative,
        })
    }

    fn request(&mut self, id: TreeViewId, path: &VPath, kind: RequestKind) {
        if self
            .view(id)
            .is_none_or(|view| view.status != TreeViewStatus::Folder)
        {
            return;
        }
        let Ok(route) = self.resolve(path) else {
            return;
        };
        if route.key.mount != VPath::root() {
            self.known_mounts.insert(route.key.mount.clone());
        }
        let demand = match kind {
            RequestKind::Reveal => Demand::Reveal,
            RequestKind::Expand | RequestKind::Reload => Demand::Explicit,
        };
        let existing = self
            .running
            .get_mut(&route.key)
            .map(|load| &mut load.demands)
            .or_else(|| {
                self.queued
                    .iter_mut()
                    .find(|load| load.key == route.key)
                    .map(|load| &mut load.demands)
            });
        if let Some(demands) = existing {
            let previous = demands.entry(id).or_insert(demand);
            if demand == Demand::Explicit {
                *previous = demand;
            }
            return;
        }
        let mut cached = self.nodes.get_mut(&route.key);
        if let Some(node) = &mut cached {
            self.last_use += 1;
            node.last_used = self.last_use;
        }
        let needs_read = match kind {
            RequestKind::Reveal => cached.is_none_or(|node| node.stale),
            RequestKind::Expand => cached.is_none_or(|node| node.stale || node.contents.is_err()),
            RequestKind::Reload => true,
        };
        if needs_read {
            self.queued.push(QueuedLoad {
                key: route.key,
                demands: HashMap::from([(id, demand)]),
            });
        }
    }

    fn withdraw(&mut self, id: TreeViewId, cancel: impl Fn(&VPath, Demand) -> bool) {
        let mut cancelled = Vec::new();
        self.queued.retain_mut(|load| {
            if load
                .demands
                .get(&id)
                .is_some_and(|demand| cancel(&load.key.path, *demand))
            {
                load.demands.remove(&id);
            }
            if load.demands.is_empty() {
                cancelled.push(load.key.clone());
            }
            !load.demands.is_empty()
        });
        self.running.retain(|key, load| {
            if load
                .demands
                .get(&id)
                .is_some_and(|demand| cancel(&key.path, *demand))
            {
                load.demands.remove(&id);
            }
            if load.demands.is_empty() {
                load.cancel();
                cancelled.push(key.clone());
            }
            !load.demands.is_empty()
        });
        for key in cancelled {
            self.remove_cached(&key);
        }
    }

    fn occupied_load_slots(&self) -> impl Iterator<Item = &NodeKey> {
        self.provider_workers.keys().chain(
            self.running
                .keys()
                .filter(|key| !self.provider_workers.contains_key(*key)),
        )
    }

    fn schedule(&mut self) {
        self.provider_workers
            .retain(|_, worker| worker.strong_count() > 0);
        // Cancelled loads still occupy a slot until their provider worker exits.
        while self.occupied_load_slots().count() < MAX_WORKSPACE_LOADS {
            let next = self
                .queued
                .iter()
                .enumerate()
                .filter(|(_, load)| {
                    !self.provider_workers.contains_key(&load.key)
                        && self
                            .occupied_load_slots()
                            .filter(|key| key.mount == load.key.mount)
                            .count()
                            < MAX_MOUNT_LOADS
                })
                .min_by_key(|(index, load)| (self.priority(load), *index));
            let Some((index, _)) = next else {
                break;
            };
            let next = self.queued.remove(index);
            let Ok(route) = self.resolve(&next.key.path) else {
                continue;
            };
            if route.key == next.key {
                self.start(route, next.demands);
            }
        }
    }

    fn priority(&self, load: &QueuedLoad) -> u8 {
        load.demands
            .iter()
            .map(|(id, demand)| match demand {
                Demand::Explicit
                    if self
                        .views
                        .get(id)
                        .is_some_and(|view| view.cursor == load.key.path) =>
                {
                    0
                }
                Demand::Reveal => 1,
                Demand::Explicit => 2,
            })
            .min()
            .unwrap_or(2)
    }

    fn start(
        &mut self,
        LoadRoute {
            key,
            provider,
            relative,
        }: LoadRoute,
        demands: Demands,
    ) {
        let class = classify_listing_budget(provider.kind(), &key.path, &self.locations);
        let policy = ListingBudgets::default().for_class(class);
        let entries = Arc::new(Mutex::new(FolderEntries::default()));
        // A provider may remain blocked after cancellation. Dropping the load
        // still releases its accumulator even if the listing worker survives.
        let target = Arc::downgrade(&entries);
        let sink = Arc::new(move |batch: &mut Vec<DirEntry>| {
            if let Some(target) = target.upgrade() {
                let mut entries = target.lock().unwrap_or_else(PoisonError::into_inner);
                for entry in batch.drain(..) {
                    entries.accept(entry);
                }
            } else {
                batch.clear();
            }
        });
        let worker = Arc::new(());
        self.provider_workers
            .insert(key.clone(), Arc::downgrade(&worker));
        let reported = Arc::new(AtomicBool::new(false));
        let observer = self.events.as_ref().map(|events| {
            let events = Arc::downgrade(events);
            let reported = Arc::downgrade(&reported);
            let notify = move |update| {
                let Some(events) = events.upgrade() else {
                    return;
                };
                match update {
                    TreeEnumerationUpdate::LoadingPhaseChanged => {
                        if reported
                            .upgrade()
                            .is_some_and(|reported| !reported.load(AtomicOrdering::Relaxed))
                        {
                            events.invalidate_all();
                        }
                    }
                    TreeEnumerationUpdate::CancelledWorkerReleased => events.invalidate_all(),
                    TreeEnumerationUpdate::Finished => {
                        if let Some(reported) = reported.upgrade() {
                            events.complete_load(&reported);
                        }
                    }
                }
            };
            Box::new(notify) as Box<dyn Fn(TreeEnumerationUpdate) + Send + Sync>
        });
        let result = ListingSession::open_tree_enumeration(
            provider,
            relative,
            Arc::clone(&self.clock),
            policy,
            sink,
            worker,
            observer,
        );
        match result {
            Ok(session) => {
                // Tree loads use their own lifecycle. No pane consumes these events.
                drop(session.events());
                self.running.insert(
                    key,
                    Load {
                        reported,
                        demands,
                        session,
                        entries,
                    },
                );
            }
            Err(error) => {
                self.cache(key, Err(error));
            }
        }
    }
}

impl From<TreeRow> for FolderTreeRow {
    fn from(row: TreeRow) -> Self {
        Self {
            node_id: row.node_id,
            name: row.name,
            path: VPathRepr::new(row.path.display()),
            depth: row.depth,
            kind: row.kind,
            is_hidden: row.is_hidden,
            is_expanded: row.is_expanded,
            is_followed: row.is_followed,
            has_cursor: row.has_cursor,
            state: match row.state {
                NodeState::NotLoaded => FolderTreeNodeState::NotLoaded,
                NodeState::Loading(phase) => FolderTreeNodeState::Loading {
                    phase: match phase {
                        EnumerationPhase::Slow => FolderTreeLoadingPhase::Slow,
                        EnumerationPhase::Stalled => FolderTreeLoadingPhase::Stalled,
                        _ => FolderTreeLoadingPhase::Streaming,
                    },
                },
                NodeState::Expanded => FolderTreeNodeState::Expanded,
                NodeState::Collapsed => FolderTreeNodeState::Collapsed,
                NodeState::NoSubfolders => FolderTreeNodeState::NoSubfolders,
                NodeState::Truncated { omitted } => FolderTreeNodeState::Truncated { omitted },
                NodeState::Failed(error) => FolderTreeNodeState::Failed {
                    error: ApiError::from(error),
                },
                NodeState::Unavailable(error) => FolderTreeNodeState::Unavailable {
                    reason: match error {
                        VfsError::NoMount { .. } => FolderTreeUnavailableReason::MountRemoved,
                        error => FolderTreeUnavailableReason::ProviderUnavailable {
                            error: ApiError::from(CoreError::from(error)),
                        },
                    },
                },
            },
        }
    }
}

#[cfg(test)]
#[path = "folder_tree_tests.rs"]
mod tests;
