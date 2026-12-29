//! Directory decorations share the Git Changes scan. Discovery and ignore
//! work run on a separate worker, which publishes after updating the cache.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use quickthorn_api::{GitAheadBehind, GitMarker, GitScanState, GitWindow, Row, TabId};
use quickthorn_vcs::{EntryMarker, IgnoreCache, ScanState, Scans};
use quickthorn_vfs::{
    LocalProvider, TryRecvResult, VPath, VfsName, VfsProvider, WatchEventKind, WatchStream,
};

use super::TaggedEvent;

#[cfg(test)]
mod git_rescan_tests;

mod svn_pane;
use svn_pane::{svn_index, svn_window, SvnPaneIndex};

const DISCOVERY_LIMIT: usize = 32;
const WATCH_TICK: Duration = Duration::from_millis(50);
const WATCH_DEBOUNCE: Duration = Duration::from_millis(100);
const FOLDER_WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

#[derive(Clone)]
enum Directory {
    Pending(u64),
    OutsideWorktree,
    Svn {
        root: PathBuf,
        path: PathBuf,
    },
    Unavailable(String),
    Worktree {
        root: PathBuf,
        path: PathBuf,
        git_dir: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum PaneVcs {
    Git,
    Svn,
}

impl Directory {
    fn repository(&self) -> Option<(PaneVcs, &PathBuf)> {
        match self {
            Self::Worktree { root, .. } => Some((PaneVcs::Git, root)),
            Self::Svn { root, .. } => Some((PaneVcs::Svn, root)),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Checked {
    generation: u64,
    pending: bool,
    names: HashMap<VfsName, bool>,
    previous: HashMap<VfsName, bool>,
}

struct Cache {
    scans: Scans,
    svn_scans: Scans<SvnPaneIndex>,
    directories: VecDeque<(PathBuf, Directory)>,
    checked: HashMap<PathBuf, Checked>,
    tabs: HashMap<TabId, PathBuf>,
    visible: [Option<TabId>; 2],
    worker: Option<Sender<Work>>,
    discovery_ticket: u64,
    generation: u64,
}

impl Cache {
    fn directory(&self, path: &Path) -> Option<&Directory> {
        self.directories
            .iter()
            .find_map(|(key, value)| (key == path).then_some(value))
    }

    fn tab_directory(&self, tab: TabId) -> Option<&Directory> {
        self.directory(self.tabs.get(&tab)?)
    }

    fn provisional_directory(
        &self,
        visible_path: &Path,
        git: bool,
        svn: bool,
    ) -> Option<Directory> {
        let mut best_ancestor: Option<(usize, Directory)> = None;
        for (cached_visible, entry) in &self.directories {
            let (is_git, root, cached_path, git_dir) = match entry {
                Directory::Worktree {
                    root,
                    path,
                    git_dir,
                } if git => (true, root, path, git_dir.clone()),
                Directory::Svn { root, path } if svn => (false, root, path, None),
                _ => continue,
            };
            if let Ok(rel) = visible_path.strip_prefix(cached_visible) {
                if !rel.as_os_str().is_empty() {
                    let depth = cached_visible.components().count();
                    let next_path = cached_path.join(rel);
                    let provisional = if is_git {
                        Directory::Worktree {
                            root: root.clone(),
                            path: next_path,
                            git_dir,
                        }
                    } else {
                        Directory::Svn {
                            root: root.clone(),
                            path: next_path,
                        }
                    };
                    if best_ancestor.as_ref().is_none_or(|(d, _)| depth > *d) {
                        best_ancestor = Some((depth, provisional));
                    }
                }
            }
        }
        if let Some((_, directory)) = best_ancestor {
            return Some(directory);
        }

        for (cached_visible, entry) in &self.directories {
            let (is_git, root, cached_path, git_dir) = match entry {
                Directory::Worktree {
                    root,
                    path,
                    git_dir,
                } if git => (true, root, path, git_dir.clone()),
                Directory::Svn { root, path } if svn => (false, root, path, None),
                _ => continue,
            };
            if let Ok(rel) = cached_visible.strip_prefix(visible_path) {
                let steps = rel.components().count();
                if steps == 0 {
                    continue;
                }
                let mut candidate = cached_path.as_path();
                for _ in 0..steps {
                    let Some(parent) = candidate.parent() else {
                        candidate = Path::new("");
                        break;
                    };
                    candidate = parent;
                }
                if !candidate.as_os_str().is_empty()
                    && candidate.starts_with(root)
                    && candidate.join(rel) == *cached_path
                {
                    return Some(if is_git {
                        Directory::Worktree {
                            root: root.clone(),
                            path: candidate.to_path_buf(),
                            git_dir,
                        }
                    } else {
                        Directory::Svn {
                            root: root.clone(),
                            path: candidate.to_path_buf(),
                        }
                    });
                }
            }
        }
        None
    }

    fn visible_worktrees(&self) -> impl Iterator<Item = (&PathBuf, &Option<PathBuf>)> {
        self.visible
            .iter()
            .flatten()
            .filter_map(|tab| match self.tab_directory(*tab) {
                Some(Directory::Worktree { root, git_dir, .. }) => Some((root, git_dir)),
                _ => None,
            })
    }

    fn rescan(&mut self, vcs: PaneVcs, root: &Path) {
        match vcs {
            PaneVcs::Git => self.scans.request(root, true),
            PaneVcs::Svn => self.svn_scans.request(root, true),
        }
    }

    fn notify(
        &mut self,
        events: &Sender<TaggedEvent>,
        changed: impl Fn(&Path, Option<&Directory>) -> bool,
    ) {
        self.generation += 1;
        for (&tab, path) in &self.tabs {
            if changed(path, self.directory(path)) {
                let _ = events.send(TaggedEvent::GitMarkersChanged {
                    tab,
                    generation: self.generation,
                });
            }
        }
    }
}

struct Shared {
    cache: Mutex<Cache>,
    events: Sender<TaggedEvent>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn settle_scans(&self) {
        let mut cache = self.lock();
        let svn = cache.svn_scans.settle();
        if !svn.is_empty() {
            cache.notify(
                &self.events,
                |_, entry| matches!(entry, Some(Directory::Svn { root, .. }) if svn.contains(root)),
            );
        }
        let changed = cache.scans.settle();
        if !changed.is_empty() {
            cache.notify(&self.events, |_, entry| {
                matches!(entry, Some(Directory::Worktree { root, .. }) if changed.contains(root))
            });
        }
    }

    fn request_tab_rescans(&self, tabs: impl IntoIterator<Item = TabId>) {
        let mut cache = self.lock();
        let roots: HashSet<_> = tabs
            .into_iter()
            .filter_map(|tab| {
                cache
                    .tab_directory(tab)?
                    .repository()
                    .map(|(vcs, root)| (vcs, root.clone()))
            })
            .collect();
        for (vcs, root) in roots {
            cache.rescan(vcs, &root);
        }
    }

    fn folder_changed(&self, tab: TabId) {
        let mut cache = self.lock();
        if !cache.visible.contains(&Some(tab)) {
            return;
        }
        if let Some((vcs, root)) = cache.tab_directory(tab).and_then(Directory::repository) {
            let root = root.clone();
            if let Some(worker) = &cache.worker {
                let _ = worker.send(Work::FolderChanged { vcs, root });
            } else {
                cache.rescan(vcs, &root);
            }
        }
    }
}

enum Work {
    SyncWatches,
    FolderChanged {
        vcs: PaneVcs,
        root: PathBuf,
    },
    Discover {
        path: PathBuf,
        ticket: u64,
        git: bool,
        svn: bool,
    },
    Check {
        root: PathBuf,
        path: PathBuf,
        generation: u64,
        names: Vec<VfsName>,
    },
}

pub(super) struct GitMarkers {
    shared: Arc<Shared>,
    worker: Option<Sender<Work>>,
    worker_handle: Option<std::thread::JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
}

impl GitMarkers {
    pub(super) fn new(events: Sender<TaggedEvent>) -> Self {
        let shared = Arc::new_cyclic(|shared: &Weak<Shared>| {
            let weak = shared.clone();
            let wake = Arc::new(move || {
                if let Some(shared) = weak.upgrade() {
                    shared.settle_scans();
                }
            });
            let scans = Scans::default().with_waker(wake.clone());
            let svn_scans = Scans::new(svn_index).with_waker(wake);
            Shared {
                cache: Mutex::new(Cache {
                    scans,
                    svn_scans,
                    directories: VecDeque::new(),
                    checked: HashMap::new(),
                    tabs: HashMap::new(),
                    visible: [None, None],
                    worker: None,
                    discovery_ticket: 0,
                    generation: 0,
                }),
                events,
            }
        });
        Self {
            shared,
            worker: None,
            worker_handle: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) fn with_scans<T>(&self, read: impl FnOnce(&mut Scans) -> T) -> T {
        read(&mut self.shared.lock().scans)
    }

    /// The status-scan change for `name` in the folder `tab` shows, once
    /// that worktree's scan is ready. Never starts Git.
    pub(super) fn change_for(
        &self,
        tab: TabId,
        name: &std::ffi::OsStr,
    ) -> Option<super::git_file_diff::GitTarget> {
        let mut cache = self.shared.lock();
        let Some(Directory::Worktree { root, path, .. }) = cache.tab_directory(tab).cloned() else {
            return None;
        };
        let wanted = path.strip_prefix(&root).ok()?.join(name);
        let ScanState::Ready { status, .. } = cache.scans.state(&root) else {
            return None;
        };
        let change = status.changes.iter().find(|change| change.path == wanted)?;
        Some(super::git_file_diff::GitTarget {
            root: root.clone(),
            path: change.path.clone(),
            original: change.original.clone(),
            markers: change.markers,
            conflict: change.conflict,
        })
    }

    /// Queue a refresh of a known canonical worktree. Watch and focus
    /// handlers can use the same path as the Git Changes refresh command.
    pub(super) fn request_rescan(&self, root: &Path) {
        self.with_scans(|scans| scans.request(root, true));
    }

    pub(super) fn forget_tab(&self, tab: TabId) {
        if self.shared.lock().tabs.remove(&tab).is_some() {
            self.sync_watches();
        }
    }

    pub(super) fn set_visible(&self, tabs: [Option<TabId>; 2]) {
        let mut cache = self.shared.lock();
        if cache.visible != tabs {
            cache.visible = tabs;
            drop(cache);
            self.sync_watches();
        }
    }

    pub(super) fn folder_watch_hook(&self, tab: TabId) -> impl Fn() + Send + Sync + 'static {
        let shared = Arc::downgrade(&self.shared);
        move || {
            if let Some(shared) = shared.upgrade() {
                shared.folder_changed(tab);
            }
        }
    }

    pub(super) fn rescan_tabs(&self, tabs: impl IntoIterator<Item = TabId>) {
        self.shared.request_tab_rescans(tabs);
    }

    fn sync_watches(&self) {
        if let Some(worker) = &self.worker {
            let _ = worker.send(Work::SyncWatches);
        }
    }

    pub(super) fn clear(&mut self, keep_git_scans: bool) {
        self.cancel.store(true, Ordering::Release);
        self.worker = None;
        let worker_handle = self.worker_handle.take();
        self.cancel = Arc::new(AtomicBool::new(false));
        let scan_workers = {
            let mut cache = self.shared.lock();
            cache.notify(&self.shared.events, |_, _| true);
            cache.tabs.clear();
            cache.worker = None;
            let mut scan_workers = cache.svn_scans.cancel_and_take_workers();
            cache.svn_scans.reset();
            if !keep_git_scans {
                scan_workers.extend(cache.scans.cancel_and_take_workers());
                cache.scans.reset();
            }
            cache.directories.clear();
            cache.checked.clear();
            scan_workers
        };
        if let Some(handle) = worker_handle {
            let _ = handle.join();
        }
        for handle in scan_workers {
            let _ = handle.join();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn window(
        &mut self,
        tab: TabId,
        path: PathBuf,
        rows: &[Row],
        names: &[Option<VfsName>],
        git: bool,
        svn: bool,
        listing_complete: bool,
    ) -> PaneWindows {
        let worker = match self.worker() {
            Ok(worker) => worker,
            Err(error) => {
                return empty_pane_window(
                    git,
                    GitScanState::Unavailable,
                    Some(error.to_string()),
                    rows.len(),
                );
            }
        };
        let mut cache = self.shared.lock();
        if cache.tabs.get(&tab) != Some(&path) {
            cache.tabs.insert(tab, path.clone());
            let _ = worker.send(Work::SyncWatches);
        }
        let current = cache.directories.iter().position(|(key, _)| *key == path);
        let entry =
            if let Some((_, entry)) = current.and_then(|index| cache.directories.remove(index)) {
                entry
            } else if !listing_complete {
                // While the folder is still streaming its initial directory
                // enumeration, serve any already-cached provisional parent scan
                // immediately, or report Pending without spawning competing
                // `git.exe` discovery/status walks against the active listing.
                if let Some(provisional) = cache.provisional_directory(&path, git, svn) {
                    match provisional {
                        Directory::Worktree { root, path, .. }
                            if !matches!(cache.scans.state(&root), ScanState::Pending) =>
                        {
                            return (
                                Some(Box::new(scan_window(
                                    cache.scans.state(&root),
                                    &path,
                                    rows,
                                    names,
                                ))),
                                None,
                            );
                        }
                        Directory::Svn { root, path }
                            if !matches!(cache.svn_scans.state(&root), ScanState::Pending) =>
                        {
                            return (
                                None,
                                Some(Box::new(svn_window(
                                    cache.svn_scans.state(&root),
                                    &path,
                                    rows,
                                    names,
                                ))),
                            );
                        }
                        _ => {}
                    }
                }
                return empty_pane_window(git, GitScanState::Pending, None, rows.len());
            } else {
                cache.discovery_ticket += 1;
                let ticket = cache.discovery_ticket;
                match worker.send(Work::Discover {
                    path: path.clone(),
                    ticket,
                    git,
                    svn,
                }) {
                    Ok(()) => Directory::Pending(ticket),
                    Err(error) => Directory::Unavailable(error.to_string()),
                }
            };
        let visible_path = path.clone();
        cache.directories.push_back((path, entry.clone()));
        if cache.directories.len() > DISCOVERY_LIMIT {
            if let Some((_, Directory::Worktree { path, .. })) = cache.directories.pop_front() {
                if !cache.directories.iter().any(|(_, entry)| {
                    matches!(entry, Directory::Worktree { path: other, .. } if *other == path)
                }) {
                    cache.checked.remove(&path);
                }
            }
        }
        let window = match entry {
            Directory::Pending(_) => {
                if let Some(provisional) = cache.provisional_directory(&visible_path, git, svn) {
                    match provisional {
                        Directory::Worktree { root, path, .. }
                            if !matches!(cache.scans.state(&root), ScanState::Pending) =>
                        {
                            return (
                                Some(Box::new(scan_window(
                                    cache.scans.state(&root),
                                    &path,
                                    rows,
                                    names,
                                ))),
                                None,
                            );
                        }
                        Directory::Svn { root, path }
                            if !matches!(cache.svn_scans.state(&root), ScanState::Pending) =>
                        {
                            return (
                                None,
                                Some(Box::new(svn_window(
                                    cache.svn_scans.state(&root),
                                    &path,
                                    rows,
                                    names,
                                ))),
                            );
                        }
                        _ => {}
                    }
                }
                return empty_pane_window(git, GitScanState::Pending, None, rows.len());
            }
            Directory::OutsideWorktree => return (None, None),
            Directory::Svn { root, path } => {
                if listing_complete {
                    cache.svn_scans.request(&root, false);
                }
                return (
                    None,
                    Some(Box::new(svn_window(
                        cache.svn_scans.state(&root),
                        &path,
                        rows,
                        names,
                    ))),
                );
            }
            Directory::Unavailable(reason) => {
                return empty_pane_window(git, GitScanState::Unavailable, Some(reason), rows.len());
            }
            Directory::Worktree { root, path, .. } => {
                if listing_complete {
                    cache.scans.request(&root, false);
                }
                let generation = cache.scans.successful_generation(&root);
                let mut window = scan_window(cache.scans.state(&root), &path, rows, names);
                if generation != 0 {
                    let checked = cache.checked.entry(path.clone()).or_default();
                    if checked.generation != generation {
                        let mut previous = std::mem::take(&mut checked.previous);
                        previous.extend(std::mem::take(&mut checked.names));
                        *checked = Checked {
                            generation,
                            pending: false,
                            names: HashMap::new(),
                            previous,
                        };
                    }
                    let mut missing = Vec::new();
                    for (marker, name) in window.markers.iter_mut().zip(names) {
                        if let (None, Some(name)) = (*marker, name) {
                            match checked.names.get(name) {
                                Some(true) => *marker = Some(GitMarker::Ignored),
                                Some(false) => {}
                                None => {
                                    if checked.previous.get(name) == Some(&true) {
                                        *marker = Some(GitMarker::Ignored);
                                    }
                                    if !checked.pending && window.state == GitScanState::Current {
                                        missing.push(name.clone());
                                    }
                                }
                            }
                        }
                    }
                    if !missing.is_empty() {
                        checked.pending = worker
                            .send(Work::Check {
                                root,
                                path,
                                generation,
                                names: missing,
                            })
                            .is_ok();
                    }
                }
                window
            }
        };
        (Some(Box::new(window)), None)
    }

    fn worker(&mut self) -> std::io::Result<Sender<Work>> {
        if let Some(worker) = &self.worker {
            return Ok(worker.clone());
        }
        let (send, receive) = mpsc::channel();
        let shared = Arc::downgrade(&self.shared);
        let cancel = Arc::clone(&self.cancel);
        let handle = std::thread::Builder::new()
            .name("quickthorn-git-markers".into())
            .spawn(move || run_worker(receive, &shared, &cancel))?;
        self.shared.lock().worker = Some(send.clone());
        self.worker = Some(send.clone());
        self.worker_handle = Some(handle);
        Ok(send)
    }
}

impl Drop for GitMarkers {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.worker = None;
        {
            let mut cache = self.shared.lock();
            cache.worker = None;
        }
        if let Some(handle) = self.worker_handle.take() {
            let _ = handle.join();
        }
        let scan_workers = {
            let mut cache = self.shared.lock();
            let mut workers = cache.scans.cancel_and_take_workers();
            workers.extend(cache.svn_scans.cancel_and_take_workers());
            workers
        };
        for handle in scan_workers {
            let _ = handle.join();
        }
    }
}

type PaneWindows = (
    Option<Box<GitWindow>>,
    Option<Box<quickthorn_api::SvnWindow>>,
);

fn empty_pane_window(
    git: bool,
    state: GitScanState,
    reason: Option<String>,
    len: usize,
) -> PaneWindows {
    if git {
        let mut window = blank_window(state, len);
        window.reason = reason;
        (Some(Box::new(window)), None)
    } else {
        (
            None,
            Some(Box::new(quickthorn_api::SvnWindow {
                state,
                branch: None,
                revision: None,
                repository_url: None,
                reason,
                markers: vec![None; len],
            })),
        )
    }
}

fn blank_window(state: GitScanState, len: usize) -> GitWindow {
    GitWindow {
        state,
        branch: None,
        detached_commit: None,
        ahead_behind: None,
        reason: None,
        markers: vec![None; len],
    }
}

fn scan_window(
    scan: ScanState<'_, quickthorn_vcs::Status>,
    path: &Path,
    rows: &[Row],
    names: &[Option<VfsName>],
) -> GitWindow {
    let (status, refreshing, error) = match scan {
        ScanState::Pending => return blank_window(GitScanState::Pending, rows.len()),
        ScanState::Unavailable(error) => {
            let mut window = blank_window(GitScanState::Unavailable, rows.len());
            window.reason = Some(error.to_owned());
            return window;
        }
        ScanState::Ready {
            status,
            refreshing,
            error,
        } => (status, refreshing, error),
    };
    let state = match (refreshing, error.is_some()) {
        (true, _) => GitScanState::Refreshing,
        (false, true) => GitScanState::Stale,
        (false, false) => GitScanState::Current,
    };
    let mut window = blank_window(state, rows.len());
    if status.branch.as_deref() == Some("(detached)") {
        window.detached_commit = status.oid.as_ref().map(|oid| oid.chars().take(7).collect());
    } else {
        window.branch = status.branch.clone();
    }
    window.ahead_behind = status
        .ahead_behind
        .map(|(ahead, behind)| GitAheadBehind { ahead, behind });
    window.reason = error.map(str::to_owned);
    if let Some(index) = &status.marker_index {
        for ((marker, row), name) in window.markers.iter_mut().zip(rows).zip(names) {
            *marker = name
                .as_ref()
                .and_then(|name| index.lookup(path, name.as_os_str(), row.is_dir))
                .map(|entry| match entry {
                    EntryMarker::Change { markers, conflict } => GitMarker::Change {
                        index: char::from(markers[0]),
                        worktree: char::from(markers[1]),
                        conflicted: conflict,
                    },
                    EntryMarker::Folder {
                        changed_descendants,
                    } => GitMarker::Folder {
                        changed_descendants,
                    },
                });
        }
    }
    window
}

fn run_worker(receive: Receiver<Work>, shared: &Weak<Shared>, cancel: &AtomicBool) {
    let mut ignore = IgnoreCache::default();
    let mut watches = HashMap::new();
    let mut folder_deadlines: HashMap<(PaneVcs, PathBuf), Instant> = HashMap::new();
    loop {
        let polling = !folder_deadlines.is_empty()
            || watches
                .values()
                .any(|watch: &MetadataWatch| watch.stream.is_some());
        let work = if !polling {
            match receive.recv() {
                Ok(work) => Some(work),
                Err(_) => break,
            }
        } else {
            match receive.recv_timeout(WATCH_TICK) {
                Ok(work) => Some(work),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        };
        let Some(shared) = shared.upgrade() else {
            break;
        };
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let sync = matches!(work, Some(Work::Discover { .. } | Work::SyncWatches));
        match work {
            Some(Work::Discover {
                path,
                ticket,
                git,
                svn,
            }) => {
                discover(&shared, cancel, &path, ticket, git, svn, &mut watches);
            }
            Some(Work::FolderChanged { vcs, root }) => {
                folder_deadlines.insert((vcs, root), Instant::now() + FOLDER_WATCH_DEBOUNCE);
            }
            Some(Work::Check {
                root,
                path,
                generation,
                names,
            }) => {
                check_ignored(
                    &shared,
                    cancel,
                    &mut ignore,
                    &root,
                    &path,
                    generation,
                    names,
                );
            }
            Some(Work::SyncWatches) | None => {}
        }
        if sync {
            sync_metadata_watches(&shared, &mut watches);
        }
        poll_metadata_watches(&shared, &mut watches);
        poll_folder_deadlines(&shared, &mut folder_deadlines);
    }
}

fn poll_folder_deadlines(shared: &Shared, deadlines: &mut HashMap<(PaneVcs, PathBuf), Instant>) {
    if deadlines.is_empty() {
        return;
    }
    let now = Instant::now();
    deadlines.retain(|(vcs, root), deadline| {
        if *deadline > now {
            return true;
        }
        let mut cache = shared.lock();
        if cache.visible.iter().flatten().any(|tab| {
            cache.tab_directory(*tab).and_then(Directory::repository) == Some((*vcs, root))
        }) {
            cache.rescan(*vcs, root);
        }
        false
    });
}

struct MetadataWatch {
    stream: Option<WatchStream>,
    last_change: Option<Instant>,
}

impl MetadataWatch {
    fn new(git_dir: PathBuf) -> Self {
        // Watch the containing directory so atomic replacements of either
        // file keep the watch alive. Filter out refs, locks and access events.
        let stream = LocalProvider::new(git_dir).watch(&VPath::root()).ok();
        Self {
            stream,
            last_change: None,
        }
    }

    fn changed(&mut self, now: Instant) -> bool {
        if let Some(stream) = &self.stream {
            while let TryRecvResult::Event(event) = stream.try_recv() {
                if event.is_ok_and(|event| {
                    event.kind == WatchEventKind::Rescan
                        || event.path.segments().last().is_some_and(|name| {
                            name.as_os_str() == "HEAD" || name.as_os_str() == "index"
                        })
                }) {
                    self.last_change = Some(now);
                }
            }
        }
        if self
            .last_change
            .is_some_and(|last| now.duration_since(last) >= WATCH_DEBOUNCE)
        {
            self.last_change = None;
            return true;
        }
        false
    }
}

fn sync_metadata_watches(shared: &Shared, watches: &mut HashMap<PathBuf, MetadataWatch>) {
    let desired: HashMap<_, _> = shared
        .lock()
        .visible_worktrees()
        .filter_map(|(root, git_dir)| Some((root.clone(), git_dir.as_ref()?.clone())))
        .collect();
    watches.retain(|root, _| desired.contains_key(root));
    for (root, git_dir) in desired {
        watches
            .entry(root)
            .or_insert_with(|| MetadataWatch::new(git_dir));
    }
}

fn poll_metadata_watches(shared: &Shared, watches: &mut HashMap<PathBuf, MetadataWatch>) {
    let now = Instant::now();
    for (root, watch) in watches.iter_mut() {
        if watch.changed(now) {
            let mut cache = shared.lock();
            if cache
                .visible_worktrees()
                .any(|(visible, _)| visible == root)
            {
                cache.scans.request(root, true);
            }
        }
    }
}

fn is_discovery(cache: &Cache, path: &Path, ticket: u64) -> bool {
    matches!(cache.directory(path), Some(Directory::Pending(current)) if *current == ticket)
}

fn discover(
    shared: &Shared,
    cancel: &AtomicBool,
    visible: &Path,
    ticket: u64,
    git: bool,
    svn: bool,
    watches: &mut HashMap<PathBuf, MetadataWatch>,
) {
    if !is_discovery(&shared.lock(), visible, ticket) {
        return;
    }
    // Both discovery and lookup use the canonical directory, even when the
    // pane opened via a junction, a short name, or a verbatim Windows path.
    let result = std::fs::canonicalize(visible).and_then(|path| {
        let svn_root = svn
            .then(|| path.ancestors().find(|p| p.join(".svn/wc.db").is_file()))
            .flatten();
        let git_discovered = if git {
            quickthorn_vcs::discover_optional_with_git_dir(&path, cancel)
        } else {
            Ok(None)
        };
        if let Some(root) = svn_root {
            if !matches!(&git_discovered, Ok(Some((g, _))) if g.starts_with(root)) {
                // Scope SVN pane scans to the displayed folder rather than the
                // working-copy root so deep folders inside large monorepo
                // checkouts don't scan unrelated projects and time out.
                return Ok((Some((PaneVcs::Svn, path.clone(), None)), path));
            }
        }
        git_discovered.map(|found| {
            (
                found.map(|(root, git_dir)| (PaneVcs::Git, root, git_dir)),
                path,
            )
        })
    });
    let git_dir = if let Ok((Some((PaneVcs::Git, root, discovered_git_dir)), _)) = &result {
        discovered_git_dir.clone().or_else(|| {
            let known = shared
                .lock()
                .directories
                .iter()
                .find_map(|(_, entry)| match entry {
                    Directory::Worktree {
                        root: known_root,
                        git_dir,
                        ..
                    } if known_root == root => Some(git_dir.clone()),
                    _ => None,
                });
            known.unwrap_or_else(|| quickthorn_vcs::git_dir(root, cancel).ok())
        })
    } else {
        None
    };
    if let (Ok((Some((PaneVcs::Git, root, _)), _)), Some(git_dir)) = (&result, &git_dir) {
        let visible_in_pane = {
            let cache = shared.lock();
            cache
                .visible
                .iter()
                .flatten()
                .any(|tab| cache.tabs.get(tab).is_some_and(|path| path == visible))
        };
        if visible_in_pane {
            watches
                .entry(root.clone())
                .or_insert_with(|| MetadataWatch::new(git_dir.clone()));
        }
    }
    let mut cache = shared.lock();
    if cancel.load(Ordering::Acquire) || !is_discovery(&cache, visible, ticket) {
        return;
    }
    let (entry, settled) = match result {
        Ok((Some((PaneVcs::Git, root, _)), path)) => {
            cache.scans.request(&root, false);
            let settled = !matches!(cache.scans.state(&root), ScanState::Pending);
            (
                Directory::Worktree {
                    root,
                    path,
                    git_dir,
                },
                settled,
            )
        }
        Ok((Some((PaneVcs::Svn, root, _)), path)) => {
            cache.svn_scans.request(&root, false);
            let settled = !matches!(cache.svn_scans.state(&root), ScanState::Pending);
            (Directory::Svn { root, path }, settled)
        }
        Ok((None, _)) => (Directory::OutsideWorktree, true),
        Err(error) => (Directory::Unavailable(error.to_string()), true),
    };
    if let Some((_, current)) = cache
        .directories
        .iter_mut()
        .find(|(path, _)| path == visible)
    {
        *current = entry;
    }
    if settled {
        cache.notify(&shared.events, |path, _| path == visible);
    }
}

fn check_ignored(
    shared: &Shared,
    cancel: &AtomicBool,
    ignore: &mut IgnoreCache,
    root: &Path,
    path: &Path,
    generation: u64,
    names: Vec<VfsName>,
) {
    if !ignore_generation_is_current(&shared.lock(), root, path, generation) {
        return;
    }
    let native: Vec<_> = names.iter().map(VfsName::as_os_str).collect();
    let flags = ignore.check_window(path, generation, &native, cancel).ok();
    publish_checked(shared, cancel, root, path, generation, names, flags);
}

fn ignore_generation_is_current(cache: &Cache, root: &Path, path: &Path, generation: u64) -> bool {
    cache.scans.successful_generation(root) == generation
        && cache
            .checked
            .get(path)
            .is_some_and(|entry| entry.generation == generation)
}

fn publish_checked(
    shared: &Shared,
    cancel: &AtomicBool,
    root: &Path,
    path: &Path,
    generation: u64,
    names: Vec<VfsName>,
    flags: Option<Vec<bool>>,
) {
    let mut cache = shared.lock();
    if cancel.load(Ordering::Acquire)
        || !ignore_generation_is_current(&cache, root, path, generation)
    {
        return;
    }
    let mut visible_changed = false;
    if let Some(checked) = cache.checked.get_mut(path) {
        checked.pending = false;
        // A failed batch keeps each entry's previous known ignore state (or
        // false when never checked) until the next scan generation, so polling
        // cannot retry it in a tight loop and a transient error never drops
        // known ignored markers.
        match flags {
            Some(flags) => {
                for (name, ignored) in names.into_iter().zip(flags) {
                    let was_ignored = checked
                        .previous
                        .remove(&name)
                        .or_else(|| checked.names.get(&name).copied())
                        .unwrap_or(false);
                    if was_ignored != ignored {
                        visible_changed = true;
                    }
                    checked.names.insert(name, ignored);
                }
            }
            None => {
                for name in names {
                    let preserved = checked
                        .previous
                        .remove(&name)
                        .or_else(|| checked.names.get(&name).copied())
                        .unwrap_or(false);
                    checked.names.insert(name, preserved);
                }
            }
        }
    }
    if visible_changed {
        cache.notify(&shared.events, |_, entry| {
            matches!(entry, Some(Directory::Worktree { path: current, .. }) if current == path)
        });
    }
}
