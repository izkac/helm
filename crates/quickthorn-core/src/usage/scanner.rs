//! Two-worker LIFO space-usage scanner and coalesced flusher.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quickthorn_vfs::{FileType, ListOptions, TargetKind, VPath, VfsName, VfsProvider, WatchEvent};

use crate::clock::Clock;
#[cfg(test)]
use crate::clock::SystemClock;
use crate::listing::DirSizePrecision;
use crate::session::DirectorySizeHandle;
use crate::usage::tree::{CompletedDir, DirId, UsageRunState, UsageState, UsageTree, ROOT_DIR};
#[cfg(test)]
use crate::usage::tree::{DirRecord, MAX_DIR_RECORDS};
use crate::workspace::TaggedEvent;

/// Baseline concurrency bound for background space-usage scans (used for
/// serial/virtual providers; local SSD/NVMe scales up to [`MAX_WORKERS`]).
pub(crate) const WORKERS: usize = 2;
const MAX_WORKERS: usize = 8;

fn list_for_usage(
    provider: &dyn VfsProvider,
    path: &VPath,
) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
    provider.list(
        path,
        ListOptions {
            max_workers: Some(0),
            ..ListOptions::default()
        },
    )
}

fn on_scan_volume(metadata: &quickthorn_vfs::Metadata, check: bool, volume: Option<u64>) -> bool {
    !check
        || matches!((volume, metadata.object_identity), (Some(expected), Some(actual)) if expected == actual.0[0])
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BoundedSizeError {
    Incomplete,
    UnconfirmedVolume,
    OtherVolume,
}

impl BoundedSizeError {
    pub(crate) fn reason(&self) -> &'static str {
        match self {
            Self::Incomplete => "Size is pending because the scan did not finish.",
            Self::UnconfirmedVolume => {
                "Size unavailable: could not confirm that subfolders are on the same volume"
            }
            Self::OtherVolume => "Size unavailable: a subfolder is on a different volume",
        }
    }
}

/// One-shot scan for consumers that need a size without retaining a workspace
/// tree. Every stream entry costs one unit shared across the report. An
/// incomplete traversal cannot supply an exact size.
pub(crate) fn bounded_folder_bytes(
    provider: &dyn VfsProvider,
    root: &VPath,
    budget: &mut usize,
    check_volume: bool,
    volume: Option<u64>,
) -> Result<u64, BoundedSizeError> {
    use BoundedSizeError::{Incomplete, OtherVolume, UnconfirmedVolume};
    if *budget == 0 {
        return Err(Incomplete);
    }
    let volume = volume.or_else(|| {
        check_volume
            .then(|| native_volume(provider, root))
            .flatten()
    });
    let mut pending = vec![root.clone()];
    let mut bytes = 0u64;
    while let Some(path) = pending.pop() {
        let metadata = provider.metadata_no_follow(&path).map_err(|_| Incomplete)?;
        if !metadata.is_dir() {
            return Err(Incomplete);
        }
        if check_volume && &path != root {
            let actual = metadata
                .object_identity
                .map(|id| id.0[0])
                .or_else(|| native_volume(provider, &path));
            match (volume, actual) {
                (Some(expected), Some(actual)) if expected == actual => {}
                (Some(_), Some(_)) => return Err(OtherVolume),
                _ => return Err(UnconfirmedVolume),
            }
        }
        for entry in list_for_usage(provider, &path).map_err(|_| Incomplete)? {
            *budget = budget.checked_sub(1).ok_or(Incomplete)?;
            let entry = entry.map_err(|_| Incomplete)?;
            match entry.metadata.file_type {
                FileType::File => {
                    bytes = bytes.checked_add(entry.metadata.size).ok_or(Incomplete)?
                }
                FileType::Dir => {
                    let mut child = path.clone();
                    child.push(entry.name);
                    pending.push(child);
                }
                FileType::Symlink { .. } => {}
            }
        }
    }
    Ok(bytes)
}

#[cfg(unix)]
fn native_volume(provider: &dyn VfsProvider, path: &VPath) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let path = provider.to_os_path(path).ok()?;
    let (metadata, link) = quickthorn_platform::fs_no_follow::metadata(&path).ok()?;
    (!link && metadata.is_dir()).then(|| metadata.dev())
}

#[cfg(not(unix))]
fn native_volume(_provider: &dyn VfsProvider, _path: &VPath) -> Option<u64> {
    None
}

/// Minimum interval between non-final progress flushes (at most 4 per second).
pub(crate) const FLUSH_INTERVAL: Duration = Duration::from_millis(250);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

type SizedDirUpdate = (VfsName, u64, DirSizePrecision);

#[derive(Debug)]
struct FlusherInner {
    pending_sizes: HashMap<VPath, Vec<SizedDirUpdate>>,
    dirty: bool,
    last_flush: Instant,
}

/// Coalesces directory-size updates to open listings (`apply_many`) and global
/// `SpaceUsageChanged` invalidation notifications to at most once every
/// [`FLUSH_INTERVAL`] (250 ms), plus an immediate flush on completion/cancel/clear.
///
/// Lock hierarchy across `usage` + `ListingSession` (strict DAG, never inverted):
/// `apply_guard` < `ListingTable` < `UsageScan::tree` < `{inner, open_listings, queue, run_status, root_dev}`.
pub(crate) struct CoalescedFlusher {
    clock: Arc<dyn Clock>,
    global_events: Option<Sender<TaggedEvent>>,
    event_gen: AtomicU64,
    next_listing_token: AtomicU64,
    /// Serializes draining `pending_sizes` + `apply_many` against `apply_clear_many`
    /// and `apply_size_updates_now` so a flush that already drained `pending_sizes`
    /// cannot apply stale totals after a concurrent clear or immediate update.
    apply_guard: Mutex<()>,
    open_listings: Mutex<HashMap<VPath, Vec<(u64, DirectorySizeHandle)>>>,
    inner: Mutex<FlusherInner>,
    trailing_scheduled: AtomicBool,
    #[cfg(test)]
    after_drain_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl CoalescedFlusher {
    pub(crate) fn new(clock: Arc<dyn Clock>, global_events: Option<Sender<TaggedEvent>>) -> Self {
        let start = clock.now();
        Self {
            clock,
            global_events,
            event_gen: AtomicU64::new(0),
            next_listing_token: AtomicU64::new(1),
            apply_guard: Mutex::new(()),
            open_listings: Mutex::new(HashMap::new()),
            inner: Mutex::new(FlusherInner {
                pending_sizes: HashMap::new(),
                dirty: false,
                last_flush: start,
            }),
            trailing_scheduled: AtomicBool::new(false),
            #[cfg(test)]
            after_drain_hook: Mutex::new(None),
        }
    }

    pub(crate) fn lock_apply(&self) -> std::sync::MutexGuard<'_, ()> {
        lock(&self.apply_guard)
    }

    #[cfg(test)]
    pub(crate) fn set_after_drain_hook(&self, hook: impl FnOnce() + Send + 'static) {
        *lock(&self.after_drain_hook) = Some(Box::new(hook));
    }

    pub(crate) fn register_listing(&self, folder: VPath, handle: DirectorySizeHandle) -> u64 {
        let token = self.next_listing_token.fetch_add(1, Ordering::SeqCst);
        lock(&self.open_listings)
            .entry(folder)
            .or_default()
            .push((token, handle));
        token
    }

    pub(crate) fn unregister_listing(&self, folder: &VPath, token: u64) {
        let mut map = lock(&self.open_listings);
        if let Some(entries) = map.get_mut(folder) {
            entries.retain(|(t, _)| *t != token);
            if entries.is_empty() {
                map.remove(folder);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn record_completion(&self, parent_folder: VPath, name: VfsName, bytes: u64) {
        self.record_completion_with_precision(parent_folder, name, bytes, DirSizePrecision::Exact);
    }

    pub(crate) fn record_completion_with_precision(
        &self,
        parent_folder: VPath,
        name: VfsName,
        bytes: u64,
        precision: DirSizePrecision,
    ) {
        let mut inner = lock(&self.inner);
        inner
            .pending_sizes
            .entry(parent_folder)
            .or_default()
            .push((name, bytes, precision));
        inner.dirty = true;
    }

    pub(crate) fn mark_dirty(&self) {
        lock(&self.inner).dirty = true;
    }

    #[cfg(test)]
    pub(crate) fn apply_size_updates_now(&self, updates: HashMap<VPath, Vec<(VfsName, u64)>>) {
        if updates.is_empty() {
            return;
        }
        let typed = updates
            .into_iter()
            .map(|(folder, batch)| {
                (
                    folder,
                    batch
                        .into_iter()
                        .map(|(n, b)| (n, b, DirSizePrecision::Exact))
                        .collect(),
                )
            })
            .collect();
        let guard = self.lock_apply();
        self.apply_size_updates_now_locked(&guard, typed);
    }

    pub(crate) fn apply_size_updates_now_locked(
        &self,
        _guard: &std::sync::MutexGuard<'_, ()>,
        updates: HashMap<VPath, Vec<SizedDirUpdate>>,
    ) {
        if updates.is_empty() {
            return;
        }
        // Drop any buffered older completions for the names we are updating now
        // so a later flush cannot overwrite them with stale bytes.
        {
            let mut inner = lock(&self.inner);
            for (folder, batch) in &updates {
                if let Some(pending) = inner.pending_sizes.get_mut(folder) {
                    pending.retain(|(name, _, _)| !batch.iter().any(|(u, _, _)| u == name));
                    if pending.is_empty() {
                        inner.pending_sizes.remove(folder);
                    }
                }
            }
        }
        type FolderSizeBatch = (Vec<DirectorySizeHandle>, Vec<SizedDirUpdate>);
        let handles_by_folder: Vec<FolderSizeBatch> = {
            let open = lock(&self.open_listings);
            updates
                .into_iter()
                .filter_map(|(folder, batch)| {
                    let handles: Vec<DirectorySizeHandle> =
                        open.get(&folder)?.iter().map(|(_, h)| h.clone()).collect();
                    (!handles.is_empty()).then_some((handles, batch))
                })
                .collect()
        };
        for (handles, batch) in handles_by_folder {
            for handle in handles {
                handle.apply_many_with_precision(&batch);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn apply_clear_many(&self, clears: HashMap<VPath, Vec<VfsName>>) {
        if clears.is_empty() {
            return;
        }
        let guard = self.lock_apply();
        self.apply_clear_many_locked(&guard, clears);
    }

    pub(crate) fn apply_clear_many_locked(
        &self,
        _guard: &std::sync::MutexGuard<'_, ()>,
        clears: HashMap<VPath, Vec<VfsName>>,
    ) {
        if clears.is_empty() {
            return;
        }
        // Remove cleared names from the coalesced buffer so a subsequent flush
        // (including `cancel()`'s immediate final flush) cannot re-mark them
        // `dir_size_computed = true`.
        {
            let mut inner = lock(&self.inner);
            for (folder, names) in &clears {
                if let Some(pending) = inner.pending_sizes.get_mut(folder) {
                    if names.len() > 4 {
                        let clear_set: std::collections::HashSet<&VfsName> = names.iter().collect();
                        pending.retain(|(name, _, _)| !clear_set.contains(name));
                    } else {
                        pending.retain(|(name, _, _)| !names.iter().any(|c| c == name));
                    }
                    if pending.is_empty() {
                        inner.pending_sizes.remove(folder);
                    }
                }
            }
        }
        let handles_by_folder: Vec<(Vec<DirectorySizeHandle>, Vec<VfsName>)> = {
            let open = lock(&self.open_listings);
            clears
                .into_iter()
                .filter_map(|(folder, names)| {
                    let handles: Vec<DirectorySizeHandle> =
                        open.get(&folder)?.iter().map(|(_, h)| h.clone()).collect();
                    (!handles.is_empty()).then_some((handles, names))
                })
                .collect()
        };
        for (handles, names) in handles_by_folder {
            for handle in handles {
                handle.clear_many(&names);
            }
        }
    }

    /// Flush pending `apply_many` batches and emit `SpaceUsageChanged` if
    /// `force` is true (final completion/cancel/clear) or at least
    /// [`FLUSH_INTERVAL`] has elapsed since the previous flush while dirty.
    pub(crate) fn maybe_flush(&self, force: bool) {
        if !force {
            let inner = lock(&self.inner);
            let now = self.clock.now();
            if !inner.dirty || now.saturating_duration_since(inner.last_flush) < FLUSH_INTERVAL {
                return;
            }
        }
        let guard = self.lock_apply();
        self.maybe_flush_locked(&guard, force);
    }

    pub(crate) fn maybe_flush_locked(&self, _guard: &std::sync::MutexGuard<'_, ()>, force: bool) {
        let drained = {
            let mut inner = lock(&self.inner);
            let now = self.clock.now();
            if !force
                && (!inner.dirty
                    || now.saturating_duration_since(inner.last_flush) < FLUSH_INTERVAL)
            {
                return;
            }
            inner.dirty = false;
            inner.last_flush = now;
            std::mem::take(&mut inner.pending_sizes)
        };

        #[cfg(test)]
        if let Some(hook) = lock(&self.after_drain_hook).take() {
            hook();
        }

        if !drained.is_empty() {
            type FolderSizeBatch = (Vec<DirectorySizeHandle>, Vec<SizedDirUpdate>);
            let handles_by_folder: Vec<FolderSizeBatch> = {
                let open = lock(&self.open_listings);
                drained
                    .into_iter()
                    .filter_map(|(folder, updates)| {
                        let handles: Vec<DirectorySizeHandle> =
                            open.get(&folder)?.iter().map(|(_, h)| h.clone()).collect();
                        (!handles.is_empty()).then_some((handles, updates))
                    })
                    .collect()
            };
            for (handles, updates) in handles_by_folder {
                for handle in handles {
                    handle.apply_many_with_precision(&updates);
                }
            }
        }

        let generation = self.event_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(sender) = &self.global_events {
            let _ = sender.send(TaggedEvent::SpaceUsageChanged { generation });
        }
    }

    /// Flush immediately if [`FLUSH_INTERVAL`] has elapsed; otherwise schedule
    /// at most one trailing timer thread so a watch update arriving within
    /// 250 ms of the last flush on an idle scan is never dropped, while rapid
    /// bursts still coalesce to at most 4 events per second.
    pub(crate) fn maybe_flush_or_schedule_trailing(self: &Arc<Self>) {
        self.maybe_flush(false);
        let still_dirty = lock(&self.inner).dirty;
        if !still_dirty {
            return;
        }
        if self
            .trailing_scheduled
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let weak: Weak<Self> = Arc::downgrade(self);
        let spawn_res = thread::Builder::new()
            .name("quickthorn-usage-trailing-flush".to_owned())
            .spawn(move || loop {
                let Some(flusher) = weak.upgrade() else {
                    return;
                };
                let ready = {
                    let inner = lock(&flusher.inner);
                    if !inner.dirty {
                        flusher.trailing_scheduled.store(false, Ordering::SeqCst);
                        return;
                    }
                    flusher
                        .clock
                        .now()
                        .saturating_duration_since(inner.last_flush)
                        >= FLUSH_INTERVAL
                };
                if ready {
                    flusher.maybe_flush(false);
                    flusher.trailing_scheduled.store(false, Ordering::SeqCst);
                    if lock(&flusher.inner).dirty {
                        flusher.maybe_flush_or_schedule_trailing();
                    }
                    return;
                }
                drop(flusher);
                thread::sleep(Duration::from_millis(5));
            });
        if spawn_res.is_err() {
            self.trailing_scheduled.store(false, Ordering::SeqCst);
        }
    }
}

#[derive(Debug)]
enum WorkItem {
    Retained {
        dir_id: DirId,
        provider_path: VPath,
        generation: u64,
    },
    Unretained {
        owner_id: DirId,
        provider_path: VPath,
        generation: u64,
    },
}

#[derive(Debug, Default)]
struct WorkQueue {
    stack: Vec<WorkItem>,
    in_flight: usize,
    active_workers: usize,
    /// Last workers still showing the final sizes in the open listings.
    finishing: usize,
}

#[derive(Debug, Clone, Copy)]
struct RunStatus {
    state: UsageRunState,
    finished_at: Option<i64>,
}

/// Snapshot of one directory record in the retained tree.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DirSnapshot {
    pub(crate) state: UsageState,
    pub(crate) total_bytes: u64,
    pub(crate) detail_retained: bool,
    pub(crate) subfolders_done: u32,
    pub(crate) subfolders_total: u32,
}

#[cfg(test)]
impl From<&DirRecord> for DirSnapshot {
    fn from(rec: &DirRecord) -> Self {
        Self {
            state: rec.state,
            total_bytes: rec.total_bytes,
            detail_retained: rec.detail_retained(),
            subfolders_done: rec.subfolders_done,
            subfolders_total: rec.subfolders_total,
        }
    }
}

/// Remembered workspace space-usage scan.
pub(crate) struct UsageScan {
    provider: Arc<dyn VfsProvider + Send + Sync>,
    worker_limit: usize,
    #[allow(dead_code)] // Used for subtree/path checks in tasks 2.4–3.3.
    root_logical: VPath,
    #[allow(dead_code)] // Used for subtree rescans in task 2.4.
    root_provider: VPath,
    check_cross_volume: bool,
    root_dev: std::sync::OnceLock<Option<u64>>,
    /// Flipped to `true` once [`Self::rescan_subtree`] tombstones any record;
    /// while `false`, `is_aborted_for` skips locking `tree` four times per dir.
    has_subtree_rescan: AtomicBool,
    tree: Mutex<UsageTree>,
    queue: Mutex<WorkQueue>,
    queue_cv: Condvar,
    settled_cv: Condvar,
    cancel: AtomicBool,
    run_status: Mutex<RunStatus>,
    flusher: Arc<CoalescedFlusher>,
}

impl UsageScan {
    /// Start a new background space-usage scan rooted at `root_logical`
    /// (backed by `provider` at `root_provider`). Returns immediately without
    /// waiting on any provider I/O.
    #[cfg(test)]
    pub(crate) fn start(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        root_logical: VPath,
        root_provider: VPath,
        check_cross_volume: bool,
    ) -> Arc<Self> {
        Self::start_with_events(
            provider,
            root_logical,
            root_provider,
            check_cross_volume,
            MAX_DIR_RECORDS,
            Arc::new(SystemClock),
            None,
        )
    }

    pub(crate) fn start_with_events(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        root_logical: VPath,
        root_provider: VPath,
        check_cross_volume: bool,
        max_dir_records: usize,
        clock: Arc<dyn Clock>,
        global_events: Option<Sender<TaggedEvent>>,
    ) -> Arc<Self> {
        let initial_gen = 1u64;
        let mut initial_queue = WorkQueue::default();
        initial_queue.stack.push(WorkItem::Retained {
            dir_id: ROOT_DIR,
            provider_path: root_provider.clone(),
            generation: initial_gen,
        });

        let worker_limit = provider.parallel_items().clamp(WORKERS, MAX_WORKERS);
        let scan = Arc::new(Self {
            provider,
            worker_limit,
            root_logical: root_logical.clone(),
            root_provider,
            check_cross_volume,
            root_dev: std::sync::OnceLock::new(),
            has_subtree_rescan: AtomicBool::new(false),
            tree: Mutex::new(UsageTree::new(root_logical, max_dir_records)),
            queue: Mutex::new(initial_queue),
            queue_cv: Condvar::new(),
            settled_cv: Condvar::new(),
            cancel: AtomicBool::new(false),
            run_status: Mutex::new(RunStatus {
                state: UsageRunState::Running,
                finished_at: None,
            }),
            flusher: Arc::new(CoalescedFlusher::new(clock, global_events)),
        });
        scan.ensure_workers();
        scan
    }

    /// Register an open listing for `logical_folder` so future completions land
    /// via batched `apply_many`. Immediately applies any already-`Done` fresh
    /// direct children in one batch.
    pub(crate) fn register_listing(
        &self,
        logical_folder: VPath,
        handle: DirectorySizeHandle,
    ) -> u64 {
        let token = self
            .flusher
            .register_listing(logical_folder.clone(), handle.clone());
        let _apply_guard = self.flusher.lock_apply();
        let already_sized = {
            let tree = lock(&self.tree);
            tree.resolve_path(&logical_folder)
                .map(|id| tree.sized_children_of(id))
                .unwrap_or_default()
        };
        if !already_sized.is_empty() {
            handle.apply_many_with_precision(&already_sized);
        }
        token
    }

    /// Unregister a previously registered open listing.
    pub(crate) fn unregister_listing(&self, logical_folder: &VPath, token: u64) {
        self.flusher.unregister_listing(logical_folder, token);
    }

    pub(crate) fn root_depth(&self) -> usize {
        self.root_logical.segments().len()
    }

    /// True if `logical_path` equals or lies beneath this scan's logical root.
    pub(crate) fn covers_logical(&self, logical_path: &VPath) -> bool {
        logical_path
            .segments()
            .starts_with(self.root_logical.segments())
    }

    /// Look up a retained total for direct child `child_name` of
    /// `logical_folder`:
    /// - `Done` -> `Some((bytes, Exact))` (`dir_size_computed = true`, sortable)
    /// - `Stale` or `Incomplete` -> `Some((bytes, Approximate))`
    ///   (`dir_size_computed = false`, sortable by scanned/counted bytes)
    /// - `Queued`, `Scanning`, `Excluded`, unretained, or uncovered -> `None`.
    pub(crate) fn known_child_size(
        &self,
        logical_folder: &VPath,
        child_name: &VfsName,
    ) -> Option<(u64, DirSizePrecision)> {
        if !self.covers_logical(logical_folder) {
            return None;
        }
        let tree = lock(&self.tree);
        let dir_id = tree.resolve_path(logical_folder)?;
        let parent_rec = tree.record(dir_id)?;
        if !parent_rec.detail_retained() {
            return None;
        }
        let child_id = tree.find_child(dir_id, child_name)?;
        let child_rec = tree.record(child_id)?;
        match child_rec.state {
            UsageState::Done => Some((child_rec.total_bytes, DirSizePrecision::Exact)),
            UsageState::Stale | UsageState::Incomplete => {
                Some((child_rec.total_bytes, DirSizePrecision::Approximate))
            }
            UsageState::Queued | UsageState::Scanning | UsageState::Excluded => None,
        }
    }

    /// Atomically cancel the scan, drop buffered completions, clear
    /// `dir_size_computed` on every registered open listing, unregister all
    /// listings, and emit the final `SpaceUsageChanged` invalidation under one
    /// `apply_guard` hold — leaving zero window for a worker to re-apply a
    /// `Done` total onto a cleared listing.
    pub(crate) fn cancel_and_clear_all_listings(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        {
            let mut q = lock(&self.queue);
            q.stack.clear();
        }
        {
            let apply_guard = self.flusher.lock_apply();
            let folders: Vec<VPath> = lock(&self.flusher.open_listings).keys().cloned().collect();
            let mut clears: HashMap<VPath, Vec<VfsName>> = HashMap::new();
            {
                let mut tree = lock(&self.tree);
                for folder in folders {
                    if let Some(dir_id) = tree.resolve_path(&folder) {
                        let names = tree.child_names_of(dir_id);
                        if !names.is_empty() {
                            clears.entry(folder).or_default().extend(names);
                        }
                    }
                }
                let invalidated = tree.cancel_unfinished();
                for (parent_id, name) in invalidated {
                    if let Some(parent_path) = tree.path_of(parent_id) {
                        clears.entry(parent_path).or_default().push(name);
                    }
                }
            }
            {
                let mut status = lock(&self.run_status);
                if status.state == UsageRunState::Running {
                    status.state = UsageRunState::Cancelled;
                    status.finished_at = Some(now_unix_ms());
                }
            }
            // Drop every buffered completion before clearing open listings so
            // nothing queued before `cancel` can be flushed.
            lock(&self.flusher.inner).pending_sizes.clear();
            if !clears.is_empty() {
                self.flusher.apply_clear_many_locked(&apply_guard, clears);
            }
            // Unregister every open listing while still holding `apply_guard`.
            lock(&self.flusher.open_listings).clear();
            // Emit final `SpaceUsageChanged` invalidation (both `pending_sizes`
            // and `open_listings` are empty, so no rows can be written).
            self.flusher.maybe_flush_locked(&apply_guard, true);
        }
        self.queue_cv.notify_all();
        self.settled_cv.notify_all();
    }

    /// Build the additive [`quickthorn_api::UsageWindow`] decoration for a window of
    /// `logical_folder`. Returns `None` if `logical_folder` is outside this
    /// scan or has no retained record in the tree.
    pub(crate) fn build_usage_window(
        &self,
        logical_folder: &VPath,
        rows: &[quickthorn_api::Row],
    ) -> Option<quickthorn_api::UsageWindow> {
        if !self.covers_logical(logical_folder) {
            return None;
        }
        let status = *lock(&self.run_status);
        let tree = lock(&self.tree);
        let dir_id = tree.resolve_path(logical_folder)?;
        let folder_rec = *tree.record(dir_id)?;
        let detail_retained = folder_rec.detail_retained();
        let folder_approximate =
            matches!(folder_rec.state, UsageState::Stale | UsageState::Incomplete);
        let folder_denominator = (matches!(
            folder_rec.state,
            UsageState::Done | UsageState::Stale | UsageState::Incomplete
        ) && folder_rec.total_bytes > 0)
            .then_some(folder_rec.total_bytes);

        let folder = quickthorn_api::UsageEntry {
            state: to_api_usage_state(folder_rec.state),
            bytes: folder_rec.total_bytes,
            share_bps: folder_denominator.map(|_| 10_000),
            approximate: folder_approximate,
        };

        let row_entries: Vec<Option<quickthorn_api::UsageEntry>> = rows
            .iter()
            .map(|row| {
                if row.is_parent {
                    return None;
                }
                if row.is_symlink {
                    return Some(quickthorn_api::UsageEntry {
                        state: quickthorn_api::UsageState::Excluded,
                        bytes: 0,
                        share_bps: None,
                        approximate: false,
                    });
                }
                if row.is_dir {
                    if !detail_retained {
                        return None;
                    }
                    let name = VfsName::from(row.name.as_str());
                    if let Some(child_id) = tree.find_child(dir_id, &name) {
                        if let Some(child_rec) = tree.record(child_id) {
                            let row_approx = matches!(
                                child_rec.state,
                                UsageState::Stale | UsageState::Incomplete
                            );
                            let share_bps = folder_denominator.and_then(|denom| {
                                matches!(
                                    child_rec.state,
                                    UsageState::Done | UsageState::Stale | UsageState::Incomplete
                                )
                                .then(|| compute_share_bps(child_rec.total_bytes, denom))
                            });
                            return Some(quickthorn_api::UsageEntry {
                                state: to_api_usage_state(child_rec.state),
                                bytes: child_rec.total_bytes,
                                share_bps,
                                approximate: folder_approximate || row_approx,
                            });
                        }
                    }
                    let state =
                        if matches!(folder_rec.state, UsageState::Queued | UsageState::Scanning) {
                            quickthorn_api::UsageState::Queued
                        } else {
                            quickthorn_api::UsageState::Stale
                        };
                    return Some(quickthorn_api::UsageEntry {
                        state,
                        bytes: 0,
                        share_bps: None,
                        approximate: state == quickthorn_api::UsageState::Stale,
                    });
                }
                Some(quickthorn_api::UsageEntry {
                    state: quickthorn_api::UsageState::Done,
                    bytes: row.size,
                    share_bps: folder_denominator.map(|denom| compute_share_bps(row.size, denom)),
                    approximate: folder_approximate,
                })
            })
            .collect();

        Some(quickthorn_api::UsageWindow {
            scan: to_api_run_state(status.state),
            finished_at: status.finished_at,
            detail_retained,
            folder,
            subfolders_done: folder_rec.subfolders_done,
            subfolders_total: folder_rec.subfolders_total,
            rows: row_entries,
        })
    }

    /// Map a logical path inside `self.root_logical` to the provider's path.
    pub(crate) fn provider_path_for(&self, logical_path: &VPath) -> Option<VPath> {
        let root_segs = self.root_logical.segments();
        let path_segs = logical_path.segments();
        if !path_segs.starts_with(root_segs) {
            return None;
        }
        let mut out = self.root_provider.clone();
        for seg in &path_segs[root_segs.len()..] {
            out.push(seg.clone());
        }
        Some(out)
    }

    /// Rescan a retained subtree in place, incrementing the scan generation and
    /// propagating the signed byte delta to ancestors on completion without
    /// discarding unrelated queued work. Returns `false` if `logical_subtree`
    /// is outside the retained tree, unretained, or still at the record limit
    /// with `detail_not_retained` after compaction (in which case the caller
    /// replaces the scan rooted at `logical_subtree`).
    pub(crate) fn rescan_subtree(self: &Arc<Self>, logical_subtree: &VPath) -> bool {
        let Some(provider_subtree) = self.provider_path_for(logical_subtree) else {
            return false;
        };
        let is_idle = {
            let q = lock(&self.queue);
            q.active_workers == 0 && q.in_flight == 0 && q.stack.is_empty()
        };
        let (target_id, new_gen) = {
            let apply_guard = self.flusher.lock_apply();
            // Collect registered folders at or beneath `logical_subtree` before
            // mutating `tree` (strict DAG: drop `open_listings` before locking
            // `tree`).
            let subtree_open_folders: Vec<VPath> = lock(&self.flusher.open_listings)
                .keys()
                .filter(|folder| folder.segments().starts_with(logical_subtree.segments()))
                .cloned()
                .collect();
            let (target_id, new_gen, clears) = {
                let mut tree = lock(&self.tree);
                if is_idle {
                    tree.compact_deleted();
                }
                let Some(target_id) = tree.resolve_path(logical_subtree) else {
                    return false;
                };
                // If this folder lost detail because other live branches filled
                // the record cap, fall back to replacing the scan rooted here so
                // rescanning restores detail.
                if !tree.detail_retained(target_id) && tree.record_count() >= tree.max_dir_records()
                {
                    return false;
                }
                let mut clears: HashMap<VPath, Vec<VfsName>> = HashMap::new();
                if let Some((parent_path, target_name)) = tree.record(target_id).and_then(|rec| {
                    if rec.parent == u32::MAX {
                        None
                    } else {
                        Some((tree.path_of(rec.parent)?, tree.name_of(target_id)?))
                    }
                }) {
                    clears.entry(parent_path).or_default().push(target_name);
                }
                // Clear `dir_size_computed` for direct children shown in the
                // rescanned folder itself and in any open descendant listing
                // before `begin_subtree_rescan` tombstones the old child records.
                for open_folder in subtree_open_folders {
                    if let Some(open_id) = tree.resolve_path(&open_folder) {
                        let names = tree.child_names_of(open_id);
                        if !names.is_empty() {
                            clears.entry(open_folder).or_default().extend(names);
                        }
                    }
                }
                let Some(new_gen) = tree.begin_subtree_rescan(target_id) else {
                    return false;
                };
                self.has_subtree_rescan.store(true, Ordering::Release);
                self.cancel.store(false, Ordering::SeqCst);
                (target_id, new_gen, clears)
            };
            if !clears.is_empty() {
                self.flusher.apply_clear_many_locked(&apply_guard, clears);
            }
            (target_id, new_gen)
        };
        {
            let mut status = lock(&self.run_status);
            status.state = UsageRunState::Running;
            status.finished_at = None;
        }
        {
            let mut q = lock(&self.queue);
            // Keep unrelated queued work intact; workers check each record's
            // own generation before/after listing and skip superseded items.
            q.stack.push(WorkItem::Retained {
                dir_id: target_id,
                provider_path: provider_subtree,
                generation: new_gen,
            });
        }
        self.queue_cv.notify_all();
        self.ensure_workers();
        true
    }

    /// Handle a raw pre-patch folder-watch batch for open logical folder `folder`.
    pub(crate) fn on_watch_batch(&self, folder: &VPath, events: &[WatchEvent]) {
        let changed = {
            let apply_guard = self.flusher.lock_apply();
            let (changed, updates, clears) = {
                let mut tree = lock(&self.tree);
                let mutation = tree.apply_watch_events(folder, events);
                if !mutation.changed {
                    return;
                }
                let mut updates: HashMap<VPath, Vec<SizedDirUpdate>> = HashMap::new();
                for item in mutation.updated_totals {
                    if let Some(parent_path) = tree.path_of(item.parent) {
                        let precision = if item.exact {
                            DirSizePrecision::Exact
                        } else {
                            DirSizePrecision::Approximate
                        };
                        updates
                            .entry(parent_path)
                            .or_default()
                            .push((item.name, item.bytes, precision));
                    }
                }
                let mut clears: HashMap<VPath, Vec<VfsName>> = HashMap::new();
                for (parent_id, name) in mutation.cleared_computed {
                    if let Some(parent_path) = tree.path_of(parent_id) {
                        clears.entry(parent_path).or_default().push(name);
                    }
                }
                (true, updates, clears)
            };
            if changed {
                if !clears.is_empty() {
                    self.flusher.apply_clear_many_locked(&apply_guard, clears);
                }
                if !updates.is_empty() {
                    self.flusher
                        .apply_size_updates_now_locked(&apply_guard, updates);
                }
                self.flusher.mark_dirty();
            }
            changed
        };
        if changed {
            // Respect the 250 ms coalesce cap for watch-driven `SpaceUsageChanged`
            // notifications while scheduling a trailing flush so idle-scan
            // watch events arriving within 250 ms of completion are never lost.
            self.flusher.maybe_flush_or_schedule_trailing();
        }
    }

    #[cfg(test)]
    pub(crate) fn mark_stale_for_test(&self, logical_path: &VPath) {
        let mut tree = lock(&self.tree);
        if let Some(id) = tree.resolve_path(logical_path) {
            let _ = tree.mark_stale_branch(id);
        }
    }

    /// Cancel the scan immediately. Finished branches remain `Done`; unfinished
    /// branches become `Incomplete`, and any ancestors of an in-place rescan
    /// are updated consistently and marked `Incomplete`.
    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        {
            let mut q = lock(&self.queue);
            q.stack.clear();
        }
        {
            let apply_guard = self.flusher.lock_apply();
            let clears = {
                let mut tree = lock(&self.tree);
                let invalidated = tree.cancel_unfinished();
                let mut clears: HashMap<VPath, Vec<VfsName>> = HashMap::new();
                for (parent_id, name) in invalidated {
                    if let Some(parent_path) = tree.path_of(parent_id) {
                        clears.entry(parent_path).or_default().push(name);
                    }
                }
                clears
            };
            {
                let mut status = lock(&self.run_status);
                if status.state == UsageRunState::Running {
                    status.state = UsageRunState::Cancelled;
                    status.finished_at = Some(now_unix_ms());
                }
            }
            if !clears.is_empty() {
                self.flusher.apply_clear_many_locked(&apply_guard, clears);
            }
            self.flusher.maybe_flush_locked(&apply_guard, true);
        }
        self.queue_cv.notify_all();
        self.settled_cv.notify_all();
    }

    /// Current overall scan run state.
    #[cfg(test)]
    pub(crate) fn run_state(&self) -> UsageRunState {
        lock(&self.run_status).state
    }

    /// Snapshot of a retained directory by logical path, if covered and retained.
    #[cfg(test)]
    pub(crate) fn snapshot_dir(&self, logical_path: &VPath) -> Option<DirSnapshot> {
        let tree = lock(&self.tree);
        let id = tree.resolve_path(logical_path)?;
        tree.record(id).map(DirSnapshot::from)
    }

    /// Current number of retained directory records in the usage tree.
    pub(crate) fn record_count(&self) -> usize {
        lock(&self.tree).record_count()
    }

    /// Block until all worker threads for the current run have exited, or
    /// `timeout` elapses. Returns `true` if settled.
    pub(crate) fn wait_until_settled(&self, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut q = lock(&self.queue);
        let unsettled = |q: &WorkQueue| {
            q.active_workers > 0
                || q.finishing > 0
                || (!self.cancel.load(Ordering::SeqCst) && (!q.stack.is_empty() || q.in_flight > 0))
        };
        while unsettled(&q) {
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return false;
            };
            let (guard, result) = self
                .settled_cv
                .wait_timeout(q, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            q = guard;
            if result.timed_out() && unsettled(&q) {
                return false;
            }
        }
        true
    }

    fn ensure_workers(self: &Arc<Self>) {
        let to_spawn = {
            let mut q = lock(&self.queue);
            let missing = self.worker_limit.saturating_sub(q.active_workers);
            q.active_workers = q.active_workers.saturating_add(missing);
            missing
        };
        for _ in 0..to_spawn {
            let scan = Arc::clone(self);
            let spawn_res = thread::Builder::new()
                .name("quickthorn-usage-worker".to_owned())
                .spawn(move || scan.worker_loop());
            if spawn_res.is_err() {
                let mut q = lock(&self.queue);
                q.active_workers = q.active_workers.saturating_sub(1);
                if q.active_workers == 0 {
                    self.settled_cv.notify_all();
                }
            }
        }
    }

    fn worker_loop(self: Arc<Self>) {
        loop {
            let item = {
                let mut q = lock(&self.queue);
                loop {
                    if self.cancel.load(Ordering::SeqCst) {
                        q.active_workers = q.active_workers.saturating_sub(1);
                        let done = q.active_workers == 0;
                        drop(q);
                        if done {
                            self.settled_cv.notify_all();
                        }
                        return;
                    }
                    if let Some(item) = q.stack.pop() {
                        q.in_flight = q.in_flight.saturating_add(1);
                        break item;
                    }
                    if q.in_flight == 0 {
                        q.active_workers = q.active_workers.saturating_sub(1);
                        let all_done = q.active_workers == 0;
                        if all_done {
                            q.finishing += 1;
                        }
                        drop(q);
                        if all_done {
                            self.finish_run_if_not_cancelled();
                            lock(&self.queue).finishing -= 1;
                            self.settled_cv.notify_all();
                        }
                        return;
                    }
                    q = self
                        .queue_cv
                        .wait(q)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };

            self.process_item(item);
        }
    }

    fn finish_run_if_not_cancelled(&self) {
        if self.cancel.load(Ordering::SeqCst) {
            return;
        }
        {
            let mut status = lock(&self.run_status);
            if status.state == UsageRunState::Running {
                status.state = UsageRunState::Finished;
                status.finished_at = Some(now_unix_ms());
            }
        }
        self.flusher.maybe_flush(true);
    }

    fn record_completions_and_flush(&self, tree: &UsageTree, completed: Vec<CompletedDir>) {
        if completed.is_empty() {
            self.flusher.mark_dirty();
        } else {
            for item in completed {
                if let Some(parent_path) = tree.path_of(item.parent) {
                    let precision = if item.exact {
                        DirSizePrecision::Exact
                    } else {
                        DirSizePrecision::Approximate
                    };
                    self.flusher.record_completion_with_precision(
                        parent_path,
                        item.name,
                        item.bytes,
                        precision,
                    );
                }
            }
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn is_aborted_for(&self, dir_id: DirId, generation: u64) -> bool {
        if self.is_cancelled() {
            return true;
        }
        if !self.has_subtree_rescan.load(Ordering::Acquire) {
            return false;
        }
        !lock(&self.tree).is_valid_work(dir_id, generation)
    }

    fn probe_root_dev(&self, provider_path: &VPath) -> Option<u64> {
        *self.root_dev.get_or_init(|| {
            self.provider
                .metadata(provider_path)
                .ok()
                .and_then(|m| m.object_identity)
                .map(|id| id.0[0])
        })
    }

    fn list_directory_once(
        &self,
        dir_id: DirId,
        provider_path: &VPath,
        generation: u64,
        root_dev: Option<u64>,
    ) -> Option<(u64, Vec<VfsName>, Vec<VfsName>, bool)> {
        if self.is_aborted_for(dir_id, generation) {
            return None;
        }
        if let Some(summary_res) = self.provider.summarize_dir(
            provider_path,
            self.check_cross_volume,
            root_dev,
            &self.cancel,
        ) {
            if self.is_aborted_for(dir_id, generation) {
                return None;
            }
            return match summary_res {
                Ok(summary) => Some((
                    summary.own_bytes,
                    summary.child_dirs,
                    summary.excluded,
                    summary.read_error,
                )),
                Err(_) => Some((0, Vec::new(), Vec::new(), true)),
            };
        }
        let stream = match list_for_usage(self.provider.as_ref(), provider_path) {
            Ok(s) => s,
            Err(_) => {
                if self.is_aborted_for(dir_id, generation) {
                    return None;
                }
                return Some((0, Vec::new(), Vec::new(), true));
            }
        };
        if self.is_aborted_for(dir_id, generation) {
            return None;
        }

        let mut own_bytes = 0u64;
        let mut child_dirs = Vec::new();
        let mut excluded = Vec::new();
        let mut read_error = false;

        for entry_res in stream {
            if self.is_cancelled() {
                return None;
            }
            let Ok(entry) = entry_res else {
                read_error = true;
                continue;
            };
            match entry.metadata.file_type {
                FileType::File => {
                    own_bytes = own_bytes.saturating_add(entry.metadata.size);
                }
                FileType::Symlink { target } => {
                    if matches!(target, Some(TargetKind::Dir) | None) {
                        excluded.push(entry.name);
                    }
                }
                FileType::Dir => {
                    let same_volume =
                        on_scan_volume(&entry.metadata, self.check_cross_volume, root_dev);
                    if same_volume {
                        child_dirs.push(entry.name);
                    } else {
                        excluded.push(entry.name);
                    }
                }
            }
        }
        if self.is_aborted_for(dir_id, generation) {
            return None;
        }
        Some((own_bytes, child_dirs, excluded, read_error))
    }

    fn process_item(&self, item: WorkItem) {
        match item {
            WorkItem::Retained {
                dir_id,
                provider_path,
                generation,
            } => {
                if self.is_aborted_for(dir_id, generation) {
                    self.complete_in_flight(Vec::new());
                    return;
                }
                let root_dev = if dir_id == ROOT_DIR {
                    self.probe_root_dev(&provider_path)
                } else {
                    self.root_dev.get().copied().flatten()
                };
                if !lock(&self.tree).mark_scanning(dir_id, generation) {
                    self.complete_in_flight(Vec::new());
                    return;
                }
                let Some((own_bytes, child_dirs, excluded, read_error)) =
                    self.list_directory_once(dir_id, &provider_path, generation, root_dev)
                else {
                    self.complete_in_flight(Vec::new());
                    return;
                };

                let mut next_items = Vec::new();
                {
                    let mut tree = lock(&self.tree);
                    if self.is_cancelled() || !tree.is_valid_work(dir_id, generation) {
                        drop(tree);
                        self.complete_in_flight(Vec::new());
                        return;
                    }
                    let outcome = tree.begin_directory_with_retention(
                        dir_id, generation, own_bytes, child_dirs, excluded, read_error,
                    );
                    self.record_completions_and_flush(&tree, outcome.completed_for_listings);
                    for (child_id, child_name) in outcome.retained_children.into_iter().rev() {
                        let mut child_path = provider_path.clone();
                        child_path.push(child_name);
                        next_items.push(WorkItem::Retained {
                            dir_id: child_id,
                            provider_path: child_path,
                            generation,
                        });
                    }
                    for child_name in outcome.unretained_children.into_iter().rev() {
                        let mut child_path = provider_path.clone();
                        child_path.push(child_name);
                        next_items.push(WorkItem::Unretained {
                            owner_id: dir_id,
                            provider_path: child_path,
                            generation,
                        });
                    }
                }
                self.flusher.maybe_flush(false);
                self.complete_in_flight(next_items);
            }
            WorkItem::Unretained {
                owner_id,
                provider_path,
                generation,
            } => {
                if self.is_aborted_for(owner_id, generation) {
                    self.complete_in_flight(Vec::new());
                    return;
                }
                let root_dev = self.root_dev.get().copied().flatten();
                let Some((own_bytes, child_dirs, _excluded, read_error)) =
                    self.list_directory_once(owner_id, &provider_path, generation, root_dev)
                else {
                    self.complete_in_flight(Vec::new());
                    return;
                };

                let mut next_items = Vec::new();
                {
                    let mut tree = lock(&self.tree);
                    if self.is_cancelled() || !tree.is_valid_work(owner_id, generation) {
                        drop(tree);
                        self.complete_in_flight(Vec::new());
                        return;
                    }
                    if !child_dirs.is_empty() {
                        let count = u32::try_from(child_dirs.len()).unwrap_or(u32::MAX);
                        tree.add_unretained_children(owner_id, generation, count);
                        for child_name in child_dirs.into_iter().rev() {
                            let mut child_path = provider_path.clone();
                            child_path.push(child_name);
                            next_items.push(WorkItem::Unretained {
                                owner_id,
                                provider_path: child_path,
                                generation,
                            });
                        }
                    }
                    let completed =
                        tree.finish_unretained_dir(owner_id, generation, own_bytes, read_error);
                    self.record_completions_and_flush(&tree, completed);
                }
                self.flusher.maybe_flush(false);
                self.complete_in_flight(next_items);
            }
        }
    }

    fn complete_in_flight(&self, new_items: Vec<WorkItem>) {
        let mut q = lock(&self.queue);
        q.in_flight = q.in_flight.saturating_sub(1);
        if !self.cancel.load(Ordering::SeqCst) {
            q.stack.extend(new_items);
        }
        self.queue_cv.notify_all();
    }
}

fn to_api_usage_state(state: UsageState) -> quickthorn_api::UsageState {
    match state {
        UsageState::Queued => quickthorn_api::UsageState::Queued,
        UsageState::Scanning => quickthorn_api::UsageState::Scanning,
        UsageState::Done => quickthorn_api::UsageState::Done,
        UsageState::Incomplete => quickthorn_api::UsageState::Incomplete,
        UsageState::Excluded => quickthorn_api::UsageState::Excluded,
        UsageState::Stale => quickthorn_api::UsageState::Stale,
    }
}

fn to_api_run_state(state: UsageRunState) -> quickthorn_api::UsageRunState {
    match state {
        UsageRunState::Running => quickthorn_api::UsageRunState::Running,
        UsageRunState::Finished => quickthorn_api::UsageRunState::Finished,
        UsageRunState::Cancelled => quickthorn_api::UsageRunState::Cancelled,
    }
}

fn compute_share_bps(bytes: u64, folder_total: u64) -> u16 {
    if folder_total == 0 {
        return 0;
    }
    let bps = (u128::from(bytes) * 10_000u128) / u128::from(folder_total);
    u16::try_from(bps.min(10_000)).unwrap_or(10_000)
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use proptest::prelude::*;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{
        Capabilities, DirEntry, FileType, ListOptions, ListingStream, Metadata, ObjectIdentity,
        Result as VfsResult, TargetKind, VPath, VfsError, VfsName, VfsProvider,
    };

    use super::*;
    use crate::usage::tree::{UsageRunState, UsageState};

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid path")
    }

    #[test]
    fn bounded_scan_counts_files_without_folder_identity() {
        let provider = NoFolderIdentity(FakeVfs::builder().file("/data", 10).build());
        let mut budget = 10;
        assert_eq!(
            bounded_folder_bytes(&provider, &vp("/"), &mut budget, true, None),
            Ok(10)
        );
        assert_eq!(budget, 9);
    }

    #[test]
    fn bounded_scan_refuses_partial_total_if_child_volume_cannot_be_confirmed() {
        let provider = NoFolderIdentity(
            FakeVfs::builder()
                .file("/data", 10)
                .dir("/child")
                .file("/child/nested", 20)
                .build(),
        );
        let error = bounded_folder_bytes(&provider, &vp("/"), &mut 10, true, None).unwrap_err();
        assert_eq!(error, BoundedSizeError::UnconfirmedVolume);
        assert_eq!(
            error.reason(),
            "Size unavailable: could not confirm that subfolders are on the same volume"
        );
    }

    #[test]
    fn bounded_scan_names_a_confirmed_other_volume() {
        let provider = FakeVfs::builder()
            .file("/data", 10)
            .dir("/child")
            .file("/child/nested", 20)
            .build();
        let child = provider.metadata_no_follow(&vp("/child")).expect("child");
        let child_volume = child.object_identity.expect("fake identity").0[0];
        let error = bounded_folder_bytes(
            &provider,
            &vp("/"),
            &mut 10,
            true,
            Some(child_volume.wrapping_add(1)),
        )
        .unwrap_err();
        assert_eq!(error, BoundedSizeError::OtherVolume);
        assert_eq!(
            error.reason(),
            "Size unavailable: a subfolder is on a different volume"
        );
    }

    struct NoFolderIdentity(FakeVfs);

    impl VfsProvider for NoFolderIdentity {
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }

        fn list(&self, path: &VPath, options: ListOptions) -> VfsResult<ListingStream> {
            assert_eq!(
                path,
                &VPath::root(),
                "unknown child volume must not be walked"
            );
            let entries = self.0.list(path, options)?;
            Ok(ListingStream::from_iter(entries.map(|entry| {
                entry.map(|mut entry| {
                    entry.metadata.object_identity = None;
                    entry
                })
            })))
        }

        fn metadata_no_follow(&self, path: &VPath) -> VfsResult<Metadata> {
            let mut metadata = self.0.metadata_no_follow(path)?;
            metadata.object_identity = None;
            Ok(metadata)
        }
    }

    fn naive_recursive_sum(provider: &dyn VfsProvider, path: &VPath) -> u64 {
        let Ok(stream) = provider.list(path, ListOptions::default()) else {
            return 0;
        };
        let mut total = 0u64;
        for entry in stream.flatten() {
            if entry.metadata.is_symlink() {
                continue;
            }
            if entry.metadata.is_dir() {
                let mut child = path.clone();
                child.push(entry.name);
                total = total.saturating_add(naive_recursive_sum(provider, &child));
            } else {
                total = total.saturating_add(entry.metadata.size);
            }
        }
        total
    }

    // Task 2.2: every `done` directory total matches an independent naive
    // recursive sum over arbitrary generated `FakeVfs` trees.
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]
        #[test]
        fn proptest_done_totals_equal_independent_recursive_sum(
            dirs in prop::collection::vec(prop::collection::vec(0usize..4, 1..=3), 1..=12),
            files in prop::collection::vec((prop::collection::vec(0usize..4, 0..=3), 0u64..100_000), 0..=24),
        ) {
            let mut builder = FakeVfs::builder().dir("/r");
            let mut all_dirs: Vec<String> = vec!["/r".to_owned()];
            for segs in &dirs {
                let mut cur = String::from("/r");
                for &s in segs {
                    cur.push_str(&format!("/d{s}"));
                    builder = builder.dir(&cur);
                    if !all_dirs.contains(&cur) {
                        all_dirs.push(cur.clone());
                    }
                }
            }
            for (idx, (segs, size)) in files.iter().enumerate() {
                let mut cur = String::from("/r");
                for &s in segs {
                    cur.push_str(&format!("/d{s}"));
                    builder = builder.dir(&cur);
                    if !all_dirs.contains(&cur) {
                        all_dirs.push(cur.clone());
                    }
                }
                let file_path = format!("{cur}/f{idx}.bin");
                builder = builder.file(&file_path, *size);
            }
            let provider: Arc<dyn VfsProvider + Send + Sync> = Arc::new(builder.build());
            let scan = UsageScan::start(Arc::clone(&provider), vp("/r"), vp("/r"), false);
            prop_assert!(scan.wait_until_settled(Duration::from_secs(5)));
            prop_assert_eq!(scan.run_state(), UsageRunState::Finished);

            for dir_str in &all_dirs {
                let p = vp(dir_str);
                let expected = naive_recursive_sum(provider.as_ref(), &p);
                let snap = scan.snapshot_dir(&p).expect("every retained dir must exist");
                prop_assert_eq!(snap.state, UsageState::Done);
                prop_assert_eq!(snap.total_bytes, expected);
            }
        }
    }

    struct FailingDirProvider {
        inner: FakeVfs,
        fail_path: VPath,
        listed: Mutex<Vec<VPath>>,
    }

    impl VfsProvider for FailingDirProvider {
        fn capabilities(&self) -> Capabilities {
            self.inner.capabilities()
        }
        fn list(&self, path: &VPath, options: ListOptions) -> VfsResult<ListingStream> {
            assert_eq!(
                options.max_workers,
                Some(0),
                "scanner must pass ListOptions {{ max_workers: Some(0) }}"
            );
            self.listed.lock().expect("listed").push(path.clone());
            if *path == self.fail_path {
                return Err(VfsError::AccessDenied {
                    path: path.to_string(),
                });
            }
            self.inner.list(path, options)
        }
        fn metadata(&self, path: &VPath) -> VfsResult<Metadata> {
            self.inner.metadata(path)
        }
    }

    /// Task 2.2: an unreadable subtree marks its ancestors `incomplete` with
    /// readable bytes as a lower bound while keeping healthy siblings `done`.
    #[test]
    fn unreadable_subtree_marks_ancestors_incomplete() {
        let vfs = FakeVfs::builder()
            .dir("/r")
            .dir("/r/a")
            .dir("/r/a/secret")
            .file("/r/a/secret/hidden.bin", 9_999)
            .file("/r/a/ok.bin", 300)
            .dir("/r/b")
            .file("/r/b/data.bin", 500)
            .build();
        let provider = Arc::new(FailingDirProvider {
            inner: vfs,
            fail_path: vp("/r/a/secret"),
            listed: Mutex::new(Vec::new()),
        });
        let scan = UsageScan::start(provider, vp("/r"), vp("/r"), false);
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        assert_eq!(scan.run_state(), UsageRunState::Finished);

        let secret = scan.snapshot_dir(&vp("/r/a/secret")).expect("secret");
        assert_eq!(secret.state, UsageState::Incomplete);
        assert_eq!(secret.total_bytes, 0);

        let dir_a = scan.snapshot_dir(&vp("/r/a")).expect("a");
        assert_eq!(dir_a.state, UsageState::Incomplete);
        assert_eq!(dir_a.total_bytes, 300);

        let dir_b = scan.snapshot_dir(&vp("/r/b")).expect("b");
        assert_eq!(dir_b.state, UsageState::Done);
        assert_eq!(dir_b.total_bytes, 500);

        let root = scan.snapshot_dir(&vp("/r")).expect("root");
        assert_eq!(root.state, UsageState::Incomplete);
        assert_eq!(root.total_bytes, 800);
    }

    struct SymlinkAndCrossDevProvider {
        listed: Mutex<Vec<VPath>>,
    }

    impl VfsProvider for SymlinkAndCrossDevProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn list(&self, path: &VPath, options: ListOptions) -> VfsResult<ListingStream> {
            assert_eq!(options.max_workers, Some(0));
            self.listed.lock().expect("listed").push(path.clone());
            let entries = match path.to_string().as_str() {
                "/r" => vec![
                    DirEntry {
                        name: VfsName::from("real"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: Some(ObjectIdentity([1, 10, 0, 0])),
                            file_type: FileType::Dir,
                            is_hidden: false,
                            size: 0,
                            mtime: None,
                            extras: None,
                        },
                    },
                    DirEntry {
                        name: VfsName::from("link_dir"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: Some(ObjectIdentity([1, 11, 0, 0])),
                            file_type: FileType::Symlink {
                                target: Some(TargetKind::Dir),
                            },
                            is_hidden: false,
                            size: 0,
                            mtime: None,
                            extras: None,
                        },
                    },
                    DirEntry {
                        name: VfsName::from("other_vol"),
                        metadata: Metadata {
                            attributes: Default::default(),
                            object_identity: Some(ObjectIdentity([2, 20, 0, 0])),
                            file_type: FileType::Dir,
                            is_hidden: false,
                            size: 0,
                            mtime: None,
                            extras: None,
                        },
                    },
                ],
                "/r/real" => vec![DirEntry {
                    name: VfsName::from("f.bin"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: Some(ObjectIdentity([1, 12, 0, 0])),
                        file_type: FileType::File,
                        is_hidden: false,
                        size: 250,
                        mtime: None,
                        extras: None,
                    },
                }],
                other => panic!("excluded directory must never be listed: {other}"),
            };
            Ok(ListingStream::from_entries(entries))
        }
        fn metadata(&self, path: &VPath) -> VfsResult<Metadata> {
            if *path == vp("/r") {
                return Ok(Metadata {
                    attributes: Default::default(),
                    object_identity: Some(ObjectIdentity([1, 1, 0, 0])),
                    file_type: FileType::Dir,
                    is_hidden: false,
                    size: 0,
                    mtime: None,
                    extras: None,
                });
            }
            Err(VfsError::NotFound {
                path: path.to_string(),
            })
        }
    }

    /// Task 2.2: symlinked directory and other-volume directory are reported as
    /// `excluded`, never listed, and contribute zero bytes without marking
    /// ancestors `incomplete`.
    #[test]
    fn symlink_and_other_volume_are_excluded_and_never_listed() {
        let provider = Arc::new(SymlinkAndCrossDevProvider {
            listed: Mutex::new(Vec::new()),
        });
        let scan = UsageScan::start(Arc::clone(&provider) as _, vp("/r"), vp("/r"), true);
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        assert_eq!(scan.run_state(), UsageRunState::Finished);

        let root = scan.snapshot_dir(&vp("/r")).expect("root");
        assert_eq!(root.state, UsageState::Done);
        assert_eq!(root.total_bytes, 250);

        let link = scan.snapshot_dir(&vp("/r/link_dir")).expect("link_dir");
        assert_eq!(link.state, UsageState::Excluded);
        assert_eq!(link.total_bytes, 0);

        let other = scan.snapshot_dir(&vp("/r/other_vol")).expect("other_vol");
        assert_eq!(other.state, UsageState::Excluded);
        assert_eq!(other.total_bytes, 0);

        let listed = provider.listed.lock().expect("listed");
        assert!(!listed.contains(&vp("/r/link_dir")));
        assert!(!listed.contains(&vp("/r/other_vol")));
    }

    struct BlockingBranchProvider {
        inner: FakeVfs,
        block_path: VPath,
        entered_block: Arc<AtomicBool>,
        release_block: Arc<AtomicBool>,
    }

    impl VfsProvider for BlockingBranchProvider {
        fn capabilities(&self) -> Capabilities {
            self.inner.capabilities()
        }
        fn list(&self, path: &VPath, options: ListOptions) -> VfsResult<ListingStream> {
            if *path == self.block_path {
                self.entered_block.store(true, Ordering::SeqCst);
                while !self.release_block.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            self.inner.list(path, options)
        }
        fn metadata(&self, path: &VPath) -> VfsResult<Metadata> {
            self.inner.metadata(path)
        }
    }

    /// Task 2.2: cancelling after `/r/a` finished and while `/r/b` is still
    /// running keeps `/r/a` `done` and marks `/r/b` and `/r` `incomplete`.
    #[test]
    fn cancellation_keeps_finished_branches_done_and_marks_unfinished_incomplete() {
        let vfs = FakeVfs::builder()
            .dir("/r")
            .dir("/r/a")
            .file("/r/a/one.bin", 400)
            .dir("/r/b")
            .file("/r/b/two.bin", 800)
            .build();
        let entered_block = Arc::new(AtomicBool::new(false));
        let release_block = Arc::new(AtomicBool::new(false));
        let provider = Arc::new(BlockingBranchProvider {
            inner: vfs,
            block_path: vp("/r/b"),
            entered_block: Arc::clone(&entered_block),
            release_block: Arc::clone(&release_block),
        });
        let scan = UsageScan::start(provider, vp("/r"), vp("/r"), false);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let a_done = scan
                .snapshot_dir(&vp("/r/a"))
                .is_some_and(|d| d.state == UsageState::Done);
            if a_done && entered_block.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(entered_block.load(Ordering::SeqCst));
        assert_eq!(
            scan.snapshot_dir(&vp("/r/a")).expect("a").state,
            UsageState::Done
        );

        scan.cancel();
        release_block.store(true, Ordering::SeqCst);
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        assert_eq!(scan.run_state(), UsageRunState::Cancelled);

        let a = scan.snapshot_dir(&vp("/r/a")).expect("a");
        assert_eq!(a.state, UsageState::Done);
        assert_eq!(a.total_bytes, 400);

        let b = scan.snapshot_dir(&vp("/r/b")).expect("b");
        assert_eq!(b.state, UsageState::Incomplete);

        let root = scan.snapshot_dir(&vp("/r")).expect("root");
        assert_eq!(root.state, UsageState::Incomplete);
    }

    struct ConcurrencyCountingProvider {
        inner: FakeVfs,
        current: AtomicUsize,
        peak: AtomicUsize,
    }

    impl VfsProvider for ConcurrencyCountingProvider {
        fn capabilities(&self) -> Capabilities {
            self.inner.capabilities()
        }
        fn list(&self, path: &VPath, options: ListOptions) -> VfsResult<ListingStream> {
            assert_eq!(options.max_workers, Some(0));
            let active = self.current.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            if *path != vp("/r") {
                std::thread::sleep(Duration::from_millis(1));
            }
            let res = self.inner.list(path, options);
            self.current.fetch_sub(1, Ordering::SeqCst);
            res
        }
        fn metadata(&self, path: &VPath) -> VfsResult<Metadata> {
            self.inner.metadata(path)
        }
    }

    /// Task 2.2: across a wide folder with many direct subfolders, concurrent
    /// `list` calls never exceed `WORKERS` (2).
    #[test]
    fn worker_concurrency_never_exceeds_two() {
        let mut builder = FakeVfs::builder().dir("/r");
        for i in 0..40 {
            builder = builder
                .dir(&format!("/r/sub_{i:02}"))
                .file(&format!("/r/sub_{i:02}/f.bin"), 10);
        }
        let provider = Arc::new(ConcurrencyCountingProvider {
            inner: builder.build(),
            current: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        });
        let scan = UsageScan::start(Arc::clone(&provider) as _, vp("/r"), vp("/r"), false);
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        let peak = provider.peak.load(Ordering::SeqCst);
        assert!(
            (1..=WORKERS).contains(&peak),
            "peak concurrent list calls {peak} must be within 1..={WORKERS}"
        );
        assert_eq!(scan.snapshot_dir(&vp("/r")).expect("root").total_bytes, 400);
    }
}

#[cfg(test)]
mod flusher_tests {
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{VPath, VfsName};

    use super::*;
    use crate::session::ListingSession;
    use crate::workspace::TaggedEvent;

    struct SteppedClock {
        now: Mutex<Instant>,
    }

    impl SteppedClock {
        fn new() -> Self {
            Self {
                now: Mutex::new(Instant::now()),
            }
        }

        fn advance(&self, delta: Duration) {
            let mut guard = self.now.lock().expect("clock lock");
            *guard += delta;
        }
    }

    impl Clock for SteppedClock {
        fn now(&self) -> Instant {
            *self.now.lock().expect("clock lock")
        }
    }

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid path")
    }

    /// Task 2.3: 10 000 completions spread across 1 second under a stepped
    /// test clock produce at most 4 progress events plus the final one.
    #[test]
    fn flusher_coalesces_10000_completions_within_one_second_to_at_most_4_plus_final() {
        let clock = Arc::new(SteppedClock::new());
        let (tx, rx) = mpsc::channel::<TaggedEvent>();
        let flusher = CoalescedFlusher::new(Arc::clone(&clock) as Arc<dyn Clock>, Some(tx));

        for i in 0..10_000u64 {
            if i > 0 && i % 10 == 0 {
                clock.advance(Duration::from_millis(1));
            }
            flusher.record_completion(vp("/r"), VfsName::from(format!("d{i}")), i + 1);
            flusher.maybe_flush(false);
        }

        let periodic: Vec<u64> = rx
            .try_iter()
            .filter_map(|e| match e {
                TaggedEvent::SpaceUsageChanged { generation } => Some(generation),
                _ => None,
            })
            .collect();
        assert!(
            periodic.len() <= 4,
            "10 000 completions within 1s must emit at most 4 periodic events, got {}",
            periodic.len()
        );
        assert!(
            !periodic.is_empty(),
            "coalesced flusher must emit periodic progress once 250 ms elapses"
        );

        // Final completion flushes immediately without waiting for another 250 ms.
        flusher.maybe_flush(true);
        let final_events: Vec<u64> = rx
            .try_iter()
            .filter_map(|e| match e {
                TaggedEvent::SpaceUsageChanged { generation } => Some(generation),
                _ => None,
            })
            .collect();
        assert_eq!(
            final_events.len(),
            1,
            "final flush must emit exactly one immediate completion event"
        );

        let all: Vec<u64> = periodic.into_iter().chain(final_events).collect();
        assert!(all.len() <= 5);
        for pair in all.windows(2) {
            assert!(
                pair[1] > pair[0],
                "SpaceUsageChanged generations must be strictly monotonic"
            );
        }
    }

    /// Task 2.3: registered open listings receive batched `apply_many` totals
    /// and `global_sender` receives `SpaceUsageChanged`.
    #[test]
    fn flusher_applies_batched_sizes_to_registered_open_listings() {
        let mut builder = FakeVfs::builder().dir("/r");
        for i in 0..50u64 {
            builder = builder
                .dir(&format!("/r/sub_{i:02}"))
                .file(&format!("/r/sub_{i:02}/f.bin"), (i + 1) * 100);
        }
        let provider: Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync> =
            Arc::new(builder.build());
        let session = ListingSession::open(Arc::clone(&provider), vp("/r")).expect("open");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(session.is_complete());

        let (tx, rx) = mpsc::channel::<TaggedEvent>();
        let scan = UsageScan::start_with_events(
            Arc::clone(&provider),
            vp("/r"),
            vp("/r"),
            false,
            MAX_DIR_RECORDS,
            Arc::new(SystemClock),
            Some(tx),
        );
        let token = scan.register_listing(vp("/r"), session.directory_size_handle());
        assert!(scan.wait_until_settled(Duration::from_secs(5)));
        scan.unregister_listing(&vp("/r"), token);

        let win = session.query_window(0, 100);
        for i in 0..50u64 {
            let expected_name = format!("sub_{i:02}");
            let row = win
                .rows
                .iter()
                .find(|r| r.name == expected_name)
                .expect("dir row");
            assert_eq!(row.size, (i + 1) * 100);
            assert!(row.dir_size_computed);
        }

        let events: Vec<u64> = rx
            .try_iter()
            .filter_map(|e| match e {
                TaggedEvent::SpaceUsageChanged { generation } => Some(generation),
                _ => None,
            })
            .collect();
        assert!(
            !events.is_empty(),
            "completing a scan must emit at least one SpaceUsageChanged event"
        );
    }

    /// Regression for Group 2 round-3 review (Finding 1): clearing a directory
    /// while its earlier `Done` completion is still buffered in `pending_sizes`
    /// must drop it from the buffer so a subsequent forced flush cannot turn
    /// `dir_size_computed` back on.
    #[test]
    fn clear_many_drops_buffered_pending_completions_before_forced_flush() {
        let vfs = Arc::new(FakeVfs::builder().dir("/r").dir("/r/a").dir("/r/b").build());
        let session = ListingSession::open(Arc::clone(&vfs) as _, vp("/r")).expect("open");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(session.is_complete());

        let clock = Arc::new(SteppedClock::new());
        let flusher = CoalescedFlusher::new(clock, None);
        let _token = flusher.register_listing(vp("/r"), session.directory_size_handle());

        // Buffer completions for both `a` and `b` inside the 250 ms window.
        flusher.record_completion(vp("/r"), VfsName::from("a"), 1_000);
        flusher.record_completion(vp("/r"), VfsName::from("b"), 2_000);

        // Clear `a` (as rescan start, watch stale, or cancel does) before flush.
        let mut clears = HashMap::new();
        clears.insert(vp("/r"), vec![VfsName::from("a")]);
        flusher.apply_clear_many(clears);

        // Forced flush must apply `b` but MUST NOT re-apply cleared `a`.
        flusher.maybe_flush(true);

        let win = session.query_window(0, 10);
        let row_a = win.rows.iter().find(|r| r.name == "a").expect("row a");
        let row_b = win.rows.iter().find(|r| r.name == "b").expect("row b");
        assert!(
            !row_a.dir_size_computed,
            "buffered completion for cleared dir `a` must not turn dir_size_computed back on"
        );
        assert_eq!((row_b.size, row_b.dir_size_computed), (2_000, true));
    }

    /// Regression for Group 2 round-4 review (Finding 1): an in-flight worker
    /// `maybe_flush` that has already drained `pending_sizes` must be serialized
    /// against `apply_clear_many` so it cannot run `apply_many` after the clear
    /// and turn `dir_size_computed` back on.
    #[test]
    fn in_flight_flush_cannot_reapply_cleared_directory_after_drain() {
        let vfs = Arc::new(FakeVfs::builder().dir("/r").dir("/r/a").build());
        let session = ListingSession::open(Arc::clone(&vfs) as _, vp("/r")).expect("open");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(session.is_complete());

        let clock = Arc::new(SteppedClock::new());
        let flusher = Arc::new(CoalescedFlusher::new(Arc::clone(&clock) as _, None));
        let _token = flusher.register_listing(vp("/r"), session.directory_size_handle());

        flusher.record_completion(vp("/r"), VfsName::from("a"), 1_000);
        clock.advance(Duration::from_millis(300));

        let (drained_tx, drained_rx) = mpsc::channel::<()>();
        flusher.set_after_drain_hook(move || {
            let _ = drained_tx.send(());
            std::thread::sleep(Duration::from_millis(40));
        });

        let flush_flusher = Arc::clone(&flusher);
        let flush_thread = std::thread::spawn(move || {
            flush_flusher.maybe_flush(false);
        });

        drained_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("flush must reach after-drain hook");

        let clear_flusher = Arc::clone(&flusher);
        let clear_thread = std::thread::spawn(move || {
            let mut clears = HashMap::new();
            clears.insert(vp("/r"), vec![VfsName::from("a")]);
            clear_flusher.apply_clear_many(clears);
        });

        flush_thread.join().expect("flush thread");
        clear_thread.join().expect("clear thread");

        let win = session.query_window(0, 10);
        let row_a = win.rows.iter().find(|r| r.name == "a").expect("row a");
        assert!(
            !row_a.dir_size_computed,
            "in-flight flush must not turn dir_size_computed back on after concurrent clear"
        );
    }

    /// Companion regression for Group 2 round-4 review (Finding 1): an in-flight
    /// worker `maybe_flush` paused after draining `pending_sizes` must not
    /// overwrite a newer total applied by `apply_size_updates_now`.
    #[test]
    fn in_flight_flush_cannot_overwrite_newer_immediate_size_update_after_drain() {
        let vfs = Arc::new(FakeVfs::builder().dir("/r").dir("/r/a").build());
        let session = ListingSession::open(Arc::clone(&vfs) as _, vp("/r")).expect("open");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(session.is_complete());

        let clock = Arc::new(SteppedClock::new());
        let flusher = Arc::new(CoalescedFlusher::new(Arc::clone(&clock) as _, None));
        let _token = flusher.register_listing(vp("/r"), session.directory_size_handle());

        flusher.record_completion(vp("/r"), VfsName::from("a"), 1_000);
        clock.advance(Duration::from_millis(300));

        let (drained_tx, drained_rx) = mpsc::channel::<()>();
        flusher.set_after_drain_hook(move || {
            let _ = drained_tx.send(());
            std::thread::sleep(Duration::from_millis(40));
        });

        let flush_flusher = Arc::clone(&flusher);
        let flush_thread = std::thread::spawn(move || {
            flush_flusher.maybe_flush(false);
        });

        drained_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("flush must reach after-drain hook");

        let update_flusher = Arc::clone(&flusher);
        let update_thread = std::thread::spawn(move || {
            let mut updates = HashMap::new();
            updates.insert(vp("/r"), vec![(VfsName::from("a"), 300)]);
            update_flusher.apply_size_updates_now(updates);
        });

        flush_thread.join().expect("flush thread");
        update_thread.join().expect("update thread");

        let win = session.query_window(0, 10);
        let row_a = win.rows.iter().find(|r| r.name == "a").expect("row a");
        assert_eq!(
            (row_a.size, row_a.dir_size_computed),
            (300, true),
            "in-flight flush must not overwrite newer immediate size update"
        );
    }
}
