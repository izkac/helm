//! Compact retained directory tree for space-usage scans.
//!
//! Stores directory records only (never per-file records) in a flat `Vec` with
//! names packed into a single byte arena. Memory is bounded by
//! [`MAX_DIR_RECORDS`]; past that limit, child directories are walked without
//! retaining records and their parent is flagged `detail_not_retained` while
//! still accumulating exact byte totals.

use std::cmp::Ordering;
use std::collections::{HashMap, VecDeque};

use quickthorn_vfs::{VPath, VfsName, WatchEvent, WatchEventKind};

/// Hard ceiling on retained directory records (~72 B/record + name bytes ≈
/// 72–100 MiB worst case).
#[allow(dead_code)] // Used by UsageScan in task 2.2 / 3.1.
pub(crate) const MAX_DIR_RECORDS: usize = 1_000_000;

/// Compact index into [`UsageTree::dirs`].
pub(crate) type DirId = u32;

/// Root directory index in every [`UsageTree`].
pub(crate) const ROOT_DIR: DirId = 0;

const NO_PARENT: u32 = u32::MAX;

const FLAG_INCOMPLETE: u8 = 1 << 0;
const FLAG_DETAIL_NOT_RETAINED: u8 = 1 << 1;
const FLAG_DELETED: u8 = 1 << 2;
const FLAG_WIDE_NAME: u8 = 1 << 3;
const FLAG_LISTED: u8 = 1 << 4;

/// Lifecycle state of one directory record in a space-usage scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UsageState {
    Queued,
    Scanning,
    Done,
    Incomplete,
    Excluded,
    Stale,
}

/// Overall lifecycle state of a space-usage scan.
#[allow(dead_code)] // Used by UsageScan in task 2.2 / 3.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UsageRunState {
    Running,
    Finished,
    Cancelled,
}

/// One retained directory record in [`UsageTree`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct DirRecord {
    pub(crate) parent: u32,
    name_offset: u32,
    name_len: u32,
    children_start: u32,
    children_len: u32,
    pub(crate) pending_children: u32,
    pub(crate) subfolders_total: u32,
    pub(crate) subfolders_done: u32,
    pub(crate) own_bytes: u64,
    pub(crate) total_bytes: u64,
    pub(crate) generation: u64,
    pub(crate) stale_at_gen: u64,
    pub(crate) state: UsageState,
    flags: u8,
}

impl DirRecord {
    fn new_root(generation: u64) -> Self {
        Self {
            parent: NO_PARENT,
            name_offset: 0,
            name_len: 0,
            children_start: 0,
            children_len: 0,
            pending_children: 0,
            subfolders_total: 0,
            subfolders_done: 0,
            own_bytes: 0,
            total_bytes: 0,
            generation,
            stale_at_gen: 0,
            state: UsageState::Queued,
            flags: 0,
        }
    }

    pub(crate) fn is_incomplete(&self) -> bool {
        self.flags & FLAG_INCOMPLETE != 0
    }

    pub(crate) fn detail_retained(&self) -> bool {
        self.flags & FLAG_DETAIL_NOT_RETAINED == 0
    }

    pub(crate) fn is_deleted(&self) -> bool {
        self.flags & FLAG_DELETED != 0
    }

    fn is_wide_name(&self) -> bool {
        self.flags & FLAG_WIDE_NAME != 0
    }

    fn is_listed(&self) -> bool {
        self.flags & FLAG_LISTED != 0
    }

    fn set_flag(&mut self, bit: u8, value: bool) {
        if value {
            self.flags |= bit;
        } else {
            self.flags &= !bit;
        }
    }
}

/// Result of registering a freshly listed directory's children in [`UsageTree`].
#[derive(Debug)]
pub(crate) struct BeginDirOutcome {
    /// Retained child `DirId`s that must be walked by scanner workers.
    pub(crate) retained_children: Vec<(DirId, VfsName)>,
    /// Unretained child directory names (past `max_dir_records`) that must
    /// still be walked and accounted into the owning retained directory.
    pub(crate) unretained_children: Vec<VfsName>,
    /// Fresh `Done` completions ready to apply to open listings.
    pub(crate) completed_for_listings: Vec<CompletedDir>,
}

/// A directory that reached a finished or approximate total (`Done`, `Stale`,
/// or `Incomplete`), ready for batched `DirectorySizeHandle::apply_many_with_precision`
/// on its parent's open listing(s). `exact == true` only for fresh `Done`.
#[derive(Debug, Clone)]
pub(crate) struct CompletedDir {
    pub(crate) parent: DirId,
    pub(crate) name: VfsName,
    pub(crate) bytes: u64,
    pub(crate) exact: bool,
}

/// Effects of applying a folder-watch batch to [`UsageTree`].
#[derive(Debug, Default)]
pub(crate) struct WatchMutation {
    pub(crate) changed: bool,
    pub(crate) updated_totals: Vec<CompletedDir>,
    pub(crate) cleared_computed: Vec<(DirId, VfsName)>,
}

/// Active subtree rescan state, so byte deltas apply cleanly to ancestors once
/// the rescanned root finishes.
#[derive(Debug, Clone, Copy)]
struct ActiveRescan {
    root: DirId,
    generation: u64,
    old_total: u64,
}

/// Compact retained directory tree for a single workspace space-usage scan.
#[derive(Debug)]
pub(crate) struct UsageTree {
    root_path: VPath,
    max_dir_records: usize,
    dirs: Vec<DirRecord>,
    name_arena: Vec<u8>,
    current_generation: u64,
    active_rescans: HashMap<DirId, ActiveRescan>,
}

impl UsageTree {
    /// Create a new tree rooted at `root_path` with a hard ceiling of
    /// `max_dir_records` directory records (clamped to at least 1 for root).
    pub(crate) fn new(root_path: VPath, max_dir_records: usize) -> Self {
        let limit = max_dir_records.max(1);
        let dirs = vec![DirRecord::new_root(1)];
        Self {
            root_path,
            max_dir_records: limit,
            dirs,
            name_arena: Vec::new(),
            current_generation: 1,
            active_rescans: HashMap::new(),
        }
    }

    #[allow(dead_code)] // Used by UsageScan in tasks 2.2–3.3.
    pub(crate) fn root_path(&self) -> &VPath {
        &self.root_path
    }

    pub(crate) fn max_dir_records(&self) -> usize {
        self.max_dir_records
    }

    #[allow(dead_code)] // Used by UsageScan in tasks 2.4–2.5.
    pub(crate) fn current_generation(&self) -> u64 {
        self.current_generation
    }

    pub(crate) fn record_count(&self) -> usize {
        self.dirs.len()
    }

    pub(crate) fn is_valid_work(&self, id: DirId, generation: u64) -> bool {
        self.record(id)
            .is_some_and(|rec| !rec.is_deleted() && rec.generation == generation)
    }

    pub(crate) fn record(&self, id: DirId) -> Option<&DirRecord> {
        self.dirs.get(id as usize)
    }

    /// Return all non-deleted direct child names of `parent` (used to clear
    /// `dir_size_computed` on open listings when a scan is cleared/replaced).
    pub(crate) fn child_names_of(&self, parent: DirId) -> Vec<VfsName> {
        let Some(rec) = self.record(parent) else {
            return Vec::new();
        };
        let start = rec.children_start as usize;
        let end = start.saturating_add(rec.children_len as usize);
        let mut out = Vec::new();
        for child_id in start..end {
            let Some(child) = self.dirs.get(child_id) else {
                break;
            };
            if !child.is_deleted() {
                if let Some(name) = self.name_of(child_id as DirId) {
                    out.push(name);
                }
            }
        }
        out
    }

    #[allow(dead_code)] // Used by UsageScan in task 3.3.
    pub(crate) fn detail_retained(&self, id: DirId) -> bool {
        self.record(id).is_some_and(DirRecord::detail_retained)
    }

    /// `(subfolders_done, subfolders_total)` for `id`.
    #[allow(dead_code)] // Used by UsageScan in task 3.3.
    pub(crate) fn subfolders_progress(&self, id: DirId) -> (u32, u32) {
        self.record(id)
            .map(|r| (r.subfolders_done, r.subfolders_total))
            .unwrap_or((0, 0))
    }

    /// Mark `id` as `Scanning` if it is currently `Queued` at `generation`.
    #[allow(dead_code)] // Used by scanner workers in task 2.2.
    pub(crate) fn mark_scanning(&mut self, id: DirId, generation: u64) -> bool {
        let Some(rec) = self.dirs.get_mut(id as usize) else {
            return false;
        };
        if rec.is_deleted() || rec.generation != generation {
            return false;
        }
        if rec.state == UsageState::Queued {
            rec.state = UsageState::Scanning;
        }
        true
    }

    /// Record the result of listing directory `id` at `generation`.
    ///
    /// - `own_bytes`: sum of direct regular file sizes in `id`.
    /// - `child_dirs`: direct walkable child directory names.
    /// - `excluded_children`: direct symlink/junction/cross-volume entries to
    ///   record as `Excluded` without walking.
    /// - `read_error`: true if listing `id` itself failed or hit an entry error.
    pub(crate) fn begin_directory_with_retention(
        &mut self,
        id: DirId,
        generation: u64,
        own_bytes: u64,
        mut child_dirs: Vec<VfsName>,
        mut excluded_children: Vec<VfsName>,
        read_error: bool,
    ) -> BeginDirOutcome {
        let mut outcome = BeginDirOutcome {
            retained_children: Vec::new(),
            unretained_children: Vec::new(),
            completed_for_listings: Vec::new(),
        };

        let Some(rec) = self.dirs.get(id as usize).copied() else {
            return outcome;
        };
        if rec.is_deleted() || rec.generation != generation {
            return outcome;
        }

        // Deduplicate & sort children by encoded name key so `find_child` can
        // binary-search the contiguous child slice in O(log deg).
        child_dirs.sort_by(cmp_vfs_names);
        child_dirs.dedup();
        excluded_children.sort_by(cmp_vfs_names);
        excluded_children.dedup();
        // Ensure no name appears in both lists.
        if !excluded_children.is_empty() && !child_dirs.is_empty() {
            excluded_children.retain(|ex| {
                child_dirs
                    .binary_search_by(|c| cmp_vfs_names(c, ex))
                    .is_err()
            });
        }

        let total_direct_children = child_dirs.len() + excluded_children.len();
        let can_retain_children = total_direct_children == 0
            || self.dirs.len().saturating_add(total_direct_children) <= self.max_dir_records;

        if let Some(slot) = self.dirs.get_mut(id as usize) {
            slot.own_bytes = slot.own_bytes.saturating_add(own_bytes);
            slot.set_flag(FLAG_LISTED, true);
            if read_error {
                slot.set_flag(FLAG_INCOMPLETE, true);
            }
            if slot.state == UsageState::Queued {
                slot.state = UsageState::Scanning;
            }
            if !can_retain_children {
                slot.set_flag(FLAG_DETAIL_NOT_RETAINED, true);
            }
        }

        // Propagate direct file bytes upward immediately so `Scanning` rows
        // report monotonically non-decreasing bytes found so far.
        if own_bytes > 0 {
            self.propagate_bytes_up(id, own_bytes);
        }

        if total_direct_children == 0 {
            self.try_complete_upward(id, generation, &mut outcome.completed_for_listings);
            return outcome;
        }

        if !can_retain_children {
            // Do not allocate child records; keep total exact by walking child
            // dirs as unretained work attached to `id`.
            let pending = u32::try_from(child_dirs.len()).unwrap_or(u32::MAX);
            if let Some(slot) = self.dirs.get_mut(id as usize) {
                slot.children_start = 0;
                slot.children_len = 0;
                slot.pending_children = slot.pending_children.saturating_add(pending);
            }
            outcome.unretained_children = child_dirs;
            if pending == 0 {
                self.try_complete_upward(id, generation, &mut outcome.completed_for_listings);
            }
            return outcome;
        }

        // Merge walkable + excluded children into one sorted contiguous slice.
        let mut combined: Vec<(VfsName, bool)> = Vec::with_capacity(total_direct_children);
        for name in child_dirs {
            combined.push((name, false));
        }
        for name in excluded_children {
            combined.push((name, true));
        }
        combined.sort_by(|(a, _), (b, _)| cmp_vfs_names(a, b));

        let children_start = u32::try_from(self.dirs.len()).unwrap_or(u32::MAX);
        let children_len = u32::try_from(combined.len()).unwrap_or(u32::MAX);
        let mut walkable_count = 0u32;
        let mut excluded_count = 0u32;

        for (child_name, is_excluded) in combined {
            let (name_offset, name_len, wide) = self.push_name(&child_name);
            let child_id = u32::try_from(self.dirs.len()).unwrap_or(u32::MAX);
            let mut flags = 0u8;
            if wide {
                flags |= FLAG_WIDE_NAME;
            }
            let state = if is_excluded {
                excluded_count = excluded_count.saturating_add(1);
                flags |= FLAG_LISTED;
                UsageState::Excluded
            } else {
                walkable_count = walkable_count.saturating_add(1);
                UsageState::Queued
            };
            self.dirs.push(DirRecord {
                parent: id,
                name_offset,
                name_len,
                children_start: 0,
                children_len: 0,
                pending_children: 0,
                subfolders_total: 0,
                subfolders_done: 0,
                own_bytes: 0,
                total_bytes: 0,
                generation,
                stale_at_gen: 0,
                state,
                flags,
            });
            if !is_excluded {
                outcome.retained_children.push((child_id, child_name));
            }
        }

        if let Some(slot) = self.dirs.get_mut(id as usize) {
            slot.children_start = children_start;
            slot.children_len = children_len;
            slot.pending_children = slot.pending_children.saturating_add(walkable_count);
            slot.subfolders_total = children_len;
            slot.subfolders_done = excluded_count;
        }

        if walkable_count == 0 {
            self.try_complete_upward(id, generation, &mut outcome.completed_for_listings);
        }

        outcome
    }

    /// Account for `count` newly discovered nested unretained subdirectories
    /// beneath retained ancestor `owner`.
    #[allow(dead_code)] // Used by scanner workers in task 2.2.
    pub(crate) fn add_unretained_children(&mut self, owner: DirId, generation: u64, count: u32) {
        let Some(slot) = self.dirs.get_mut(owner as usize) else {
            return;
        };
        if slot.is_deleted() || slot.generation != generation {
            return;
        }
        slot.pending_children = slot.pending_children.saturating_add(count);
    }

    /// Finish walking one unretained directory beneath retained ancestor `owner`.
    /// Adds its direct file bytes into `owner` (and ancestors) and decrements
    /// `owner.pending_children`, rolling up completion if `owner` is now done.
    #[allow(dead_code)] // Used by scanner workers in task 2.2.
    pub(crate) fn finish_unretained_dir(
        &mut self,
        owner: DirId,
        generation: u64,
        bytes: u64,
        read_error: bool,
    ) -> Vec<CompletedDir> {
        let mut completed = Vec::new();
        let Some(rec) = self.dirs.get_mut(owner as usize) else {
            return completed;
        };
        if rec.is_deleted() || rec.generation != generation {
            return completed;
        }
        rec.own_bytes = rec.own_bytes.saturating_add(bytes);
        if read_error {
            rec.set_flag(FLAG_INCOMPLETE, true);
        }
        rec.pending_children = rec.pending_children.saturating_sub(1);
        if bytes > 0 {
            self.propagate_bytes_up(owner, bytes);
        }
        self.try_complete_upward(owner, generation, &mut completed);
        completed
    }

    /// Find a direct, non-deleted child of `parent` by raw [`VfsName`] via
    /// binary search over `parent`'s sorted contiguous child range.
    pub(crate) fn find_child(&self, parent: DirId, name: &VfsName) -> Option<DirId> {
        let rec = self.record(parent)?;
        if !rec.detail_retained() || rec.children_len == 0 {
            return None;
        }
        let start = rec.children_start as usize;
        let end = start.saturating_add(rec.children_len as usize);
        let slice = self.dirs.get(start..end)?;
        let (target_wide, target_bytes) = encode_name_buf(name);
        let idx = slice
            .binary_search_by(|child| {
                let child_bytes = self.raw_name_bytes(child);
                cmp_encoded(
                    child.is_wide_name(),
                    child_bytes,
                    target_wide,
                    &target_bytes,
                )
            })
            .ok()?;
        let child_id = u32::try_from(start + idx).ok()?;
        let child = self.record(child_id)?;
        (!child.is_deleted()).then_some(child_id)
    }

    /// Resolve a logical workspace `path` to its retained [`DirId`], if `path`
    /// is at or under `root_path` and every step along the way was retained.
    #[allow(dead_code)] // Used by UsageScan in tasks 2.4–3.3.
    pub(crate) fn resolve_path(&self, path: &VPath) -> Option<DirId> {
        let root_segs = self.root_path.segments();
        let path_segs = path.segments();
        if !path_segs.starts_with(root_segs) {
            return None;
        }
        let mut cur = ROOT_DIR;
        for seg in &path_segs[root_segs.len()..] {
            cur = self.find_child(cur, seg)?;
        }
        Some(cur)
    }

    /// Reconstruct the logical [`VPath`] of retained directory `id`.
    #[allow(dead_code)] // Used by UsageScan in tasks 2.3–3.3.
    pub(crate) fn path_of(&self, id: DirId) -> Option<VPath> {
        if id as usize >= self.dirs.len() {
            return None;
        }
        let mut names = Vec::new();
        let mut cur = id;
        while cur != ROOT_DIR {
            let rec = self.record(cur)?;
            names.push(self.name_of(cur)?);
            if rec.parent == NO_PARENT {
                break;
            }
            cur = rec.parent;
        }
        let mut path = self.root_path.clone();
        for seg in names.into_iter().rev() {
            path.push(seg);
        }
        Some(path)
    }

    /// Return `(name, total_bytes, precision)` for every direct non-deleted child
    /// of `id` that has a finished or approximate total (`Done` -> `Exact`;
    /// `Stale` or `Incomplete` -> `Approximate`).
    pub(crate) fn sized_children_of(
        &self,
        id: DirId,
    ) -> Vec<(VfsName, u64, crate::listing::DirSizePrecision)> {
        let Some(rec) = self.record(id) else {
            return Vec::new();
        };
        if !rec.detail_retained() || rec.children_len == 0 {
            return Vec::new();
        }
        let start = rec.children_start as usize;
        let end = start.saturating_add(rec.children_len as usize);
        let Some(slice) = self.dirs.get(start..end) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for child in slice {
            if child.is_deleted() {
                continue;
            }
            let precision = match child.state {
                UsageState::Done => crate::listing::DirSizePrecision::Exact,
                UsageState::Stale | UsageState::Incomplete => {
                    crate::listing::DirSizePrecision::Approximate
                }
                UsageState::Queued | UsageState::Scanning | UsageState::Excluded => continue,
            };
            let bytes = self.raw_name_bytes(child);
            out.push((
                decode_name(child.is_wide_name(), bytes),
                child.total_bytes,
                precision,
            ));
        }
        out
    }

    /// Reconstruct the lossless [`VfsName`] of directory `id`.
    pub(crate) fn name_of(&self, id: DirId) -> Option<VfsName> {
        let rec = self.record(id)?;
        let bytes = self.raw_name_bytes(rec);
        Some(decode_name(rec.is_wide_name(), bytes))
    }

    /// Cancel any unfinished directories (`Queued` / `Scanning`), marking them
    /// `Incomplete` while leaving unaffected `Done` / `Excluded` / `Stale`
    /// branches untouched.
    ///
    /// For any in-place subtree rescans that were in flight when cancel ran,
    /// ancestors are adjusted to reflect the subtree's partial bytes and marked
    /// `Incomplete` (not left falsely `Done` with pre-rescan totals). Returns
    /// `(parent_id, child_name)` pairs for every ancestor that lost `Done`
    /// status so open parent listings can clear `dir_size_computed`.
    pub(crate) fn cancel_unfinished(&mut self) -> Vec<(DirId, VfsName)> {
        let mut invalidated = Vec::new();
        let rescans: Vec<ActiveRescan> = self.active_rescans.drain().map(|(_, r)| r).collect();
        // Process deeper rescans before shallower ancestors so each delta
        // folds cleanly upward.
        let mut rescans_with_depth: Vec<(usize, ActiveRescan)> = rescans
            .into_iter()
            .map(|r| (self.depth_of(r.root), r))
            .collect();
        rescans_with_depth.sort_by(|(da, _), (db, _)| db.cmp(da));
        for (_, rescan) in rescans_with_depth {
            let Some(root_rec) = self.record(rescan.root).copied() else {
                continue;
            };
            if root_rec.is_deleted() {
                continue;
            }
            let partial = root_rec.total_bytes;
            if root_rec.parent != NO_PARENT {
                if let Some(root_name) = self.name_of(rescan.root) {
                    invalidated.push((root_rec.parent, root_name));
                }
            }
            let mut anc = root_rec.parent;
            while anc != NO_PARENT {
                let (next_parent, became_not_done) = {
                    let Some(anc_slot) = self.dirs.get_mut(anc as usize) else {
                        break;
                    };
                    if partial >= rescan.old_total {
                        anc_slot.total_bytes = anc_slot
                            .total_bytes
                            .saturating_add(partial - rescan.old_total);
                    } else {
                        anc_slot.total_bytes = anc_slot
                            .total_bytes
                            .saturating_sub(rescan.old_total - partial);
                    }
                    anc_slot.set_flag(FLAG_INCOMPLETE, true);
                    let was_done = anc_slot.state == UsageState::Done;
                    if anc_slot.state != UsageState::Stale {
                        anc_slot.state = UsageState::Incomplete;
                    }
                    (anc_slot.parent, was_done)
                };
                if became_not_done && next_parent != NO_PARENT {
                    if let Some(anc_name) = self.name_of(anc) {
                        invalidated.push((next_parent, anc_name));
                    }
                }
                anc = next_parent;
            }
        }

        for rec in &mut self.dirs {
            if rec.is_deleted() {
                continue;
            }
            if matches!(rec.state, UsageState::Queued | UsageState::Scanning) {
                rec.state = UsageState::Incomplete;
                rec.set_flag(FLAG_INCOMPLETE, true);
                rec.pending_children = 0;
            }
        }
        invalidated
    }

    fn depth_of(&self, mut id: DirId) -> usize {
        let mut depth = 0usize;
        while id != ROOT_DIR {
            let Some(rec) = self.record(id) else {
                break;
            };
            if rec.parent == NO_PARENT {
                break;
            }
            depth += 1;
            id = rec.parent;
        }
        depth
    }

    fn is_strict_descendant(&self, candidate: DirId, ancestor: DirId) -> bool {
        let mut cur = candidate;
        while cur != ROOT_DIR {
            let Some(rec) = self.record(cur) else {
                return false;
            };
            if rec.parent == ancestor {
                return true;
            }
            if rec.parent == NO_PARENT {
                return false;
            }
            cur = rec.parent;
        }
        false
    }

    /// Compact all tombstoned (`FLAG_DELETED`) directory records and dead
    /// arena bytes into a dense BFS-ordered tree. Call ONLY when no worker
    /// threads hold live `DirId`s (i.e. scan is idle).
    pub(crate) fn compact_deleted(&mut self) {
        if !self.dirs.iter().any(DirRecord::is_deleted) {
            return;
        }
        let mut new_dirs: Vec<DirRecord> = Vec::new();
        let mut new_arena: Vec<u8> = Vec::new();
        let mut remap: HashMap<DirId, DirId> = HashMap::new();

        let Some(root_old) = self.dirs.get(ROOT_DIR as usize).copied() else {
            return;
        };
        let mut root_new = root_old;
        root_new.parent = NO_PARENT;
        root_new.children_start = 0;
        root_new.children_len = 0;
        new_dirs.push(root_new);
        remap.insert(ROOT_DIR, ROOT_DIR);

        let mut queue: VecDeque<(DirId, DirId)> = VecDeque::new();
        queue.push_back((ROOT_DIR, ROOT_DIR));

        while let Some((old_id, new_id)) = queue.pop_front() {
            let Some(old_rec) = self.dirs.get(old_id as usize).copied() else {
                continue;
            };
            if old_rec.children_len == 0 {
                continue;
            }
            let start = old_rec.children_start as usize;
            let end = start.saturating_add(old_rec.children_len as usize);
            let child_start_new = u32::try_from(new_dirs.len()).unwrap_or(u32::MAX);
            let mut kept = 0u32;

            for old_child_idx in start..end {
                let Some(old_child) = self.dirs.get(old_child_idx).copied() else {
                    continue;
                };
                if old_child.is_deleted() {
                    continue;
                }
                let raw_bytes = self.raw_name_bytes(&old_child);
                let new_offset = u32::try_from(new_arena.len()).unwrap_or(u32::MAX);
                let new_len = u32::try_from(raw_bytes.len()).unwrap_or(u32::MAX);
                new_arena.extend_from_slice(raw_bytes);

                let new_child_id = u32::try_from(new_dirs.len()).unwrap_or(u32::MAX);
                let mut child_new = old_child;
                child_new.parent = new_id;
                child_new.name_offset = new_offset;
                child_new.name_len = new_len;
                child_new.children_start = 0;
                child_new.children_len = 0;
                new_dirs.push(child_new);
                if let Ok(old_child_id) = u32::try_from(old_child_idx) {
                    remap.insert(old_child_id, new_child_id);
                    queue.push_back((old_child_id, new_child_id));
                }
                kept = kept.saturating_add(1);
            }

            if let Some(parent_new) = new_dirs.get_mut(new_id as usize) {
                if kept > 0 {
                    parent_new.children_start = child_start_new;
                    parent_new.children_len = kept;
                }
            }
        }

        let mut new_rescans = HashMap::new();
        for (old_root, mut r) in self.active_rescans.drain() {
            if let Some(&new_root) = remap.get(&old_root) {
                r.root = new_root;
                new_rescans.insert(new_root, r);
            }
        }

        self.dirs = new_dirs;
        self.name_arena = new_arena;
        self.active_rescans = new_rescans;
    }

    /// Compact tombstoned records (when idle) and begin a subtree rescan for
    /// `logical_subtree`. Returns the (possibly remapped) `(target_id, new_gen)`.
    #[cfg(test)]
    pub(crate) fn begin_subtree_rescan_compacted(
        &mut self,
        logical_subtree: &VPath,
    ) -> Option<(DirId, u64)> {
        self.compact_deleted();
        let target_id = self.resolve_path(logical_subtree)?;
        let new_gen = self.begin_subtree_rescan(target_id)?;
        Some((target_id, new_gen))
    }

    /// Mark `start` and every ancestor up to `ROOT_DIR` as [`UsageState::Stale`]
    /// at `self.current_generation`.
    ///
    /// Returns `(demoted_totals, cleared_computed)`:
    /// - Nodes that already carried a scanned total (`Done`, `Stale`, `Incomplete`)
    ///   are returned in `demoted_totals` with `exact: false`, so open parent
    ///   listings flip `dir_size_computed` to `false` while keeping their
    ///   approximate byte count for `SortKey::Size`.
    /// - Nodes without a scanned total (`Queued`, `Scanning`, `Excluded`) are
    ///   returned in `cleared_computed`.
    pub(crate) fn mark_stale_branch(
        &mut self,
        start: DirId,
    ) -> (Vec<CompletedDir>, Vec<(DirId, VfsName)>) {
        let gen = self.current_generation;
        let mut demoted = Vec::new();
        let mut invalidated = Vec::new();
        let mut cur = start;
        loop {
            let (parent, old_state, total_bytes) = {
                let Some(rec) = self.dirs.get_mut(cur as usize) else {
                    break;
                };
                if rec.is_deleted() {
                    break;
                }
                let old_state = rec.state;
                rec.stale_at_gen = rec.stale_at_gen.max(gen);
                rec.state = UsageState::Stale;
                (rec.parent, old_state, rec.total_bytes)
            };
            if parent != NO_PARENT {
                if let Some(name) = self.name_of(cur) {
                    if matches!(
                        old_state,
                        UsageState::Done | UsageState::Stale | UsageState::Incomplete
                    ) {
                        demoted.push(CompletedDir {
                            parent,
                            name,
                            bytes: total_bytes,
                            exact: false,
                        });
                    } else {
                        invalidated.push((parent, name));
                    }
                }
                cur = parent;
            } else {
                break;
            }
        }
        (demoted, invalidated)
    }

    /// Resolve `path` to its retained [`DirId`], or if `path` lies inside an
    /// unretained subtree under `root_path`, return the deepest retained
    /// ancestor. Returns `None` if `path` is outside `root_path`.
    fn resolve_or_deepest_retained(&self, path: &VPath) -> Option<(DirId, bool)> {
        let root_segs = self.root_path.segments();
        let path_segs = path.segments();
        if !path_segs.starts_with(root_segs) {
            return None;
        }
        let mut cur = ROOT_DIR;
        for seg in &path_segs[root_segs.len()..] {
            match self.find_child(cur, seg) {
                Some(next) => cur = next,
                None => return Some((cur, false)),
            }
        }
        Some((cur, true))
    }

    /// Apply a raw debounced watch batch for open logical folder `folder`
    /// (`design.md` §5):
    /// - `Deleted` of a `done`, fresh child directory subtracts its exact total
    ///   from every ancestor and drops the record (ancestors stay fresh).
    /// - `Modified` of a known directory record (or `folder` itself) is ignored
    ///   (Windows scan echo).
    /// - Any other `Deleted`, any `Created`, any file `Modified`, or `Rescan`
    ///   marks `folder` and all its ancestors `stale`.
    pub(crate) fn apply_watch_events(
        &mut self,
        folder: &VPath,
        events: &[WatchEvent],
    ) -> WatchMutation {
        let mut mutation = WatchMutation::default();
        if events.is_empty() {
            return mutation;
        }
        let Some((dir_id, exact)) = self.resolve_or_deepest_retained(folder) else {
            return mutation;
        };

        if !exact {
            // Watched folder is beneath an unretained (or post-scan) branch:
            // mark the deepest retained ancestor stale unless every event is
            // a folder-self Modified echo.
            let any_non_echo = events
                .iter()
                .any(|e| !(e.kind == WatchEventKind::Modified && e.path == *folder));
            if any_non_echo {
                let (demoted, cleared) = self.mark_stale_branch(dir_id);
                mutation.updated_totals = demoted;
                mutation.cleared_computed = cleared;
                mutation.changed = true;
            }
            return mutation;
        }

        let mut mark_stale = false;
        for event in events {
            match event.kind {
                WatchEventKind::Rescan | WatchEventKind::Created => {
                    mark_stale = true;
                    break;
                }
                WatchEventKind::Modified => {
                    if event.path == *folder {
                        continue;
                    }
                    let detail_retained = self.detail_retained(dir_id);
                    let is_known_dir = detail_retained
                        && event
                            .path
                            .segments()
                            .last()
                            .and_then(|seg| self.find_child(dir_id, seg))
                            .is_some();
                    if is_known_dir {
                        // Windows scan echo on a child directory: ignore.
                        continue;
                    }
                    mark_stale = true;
                    break;
                }
                WatchEventKind::Deleted => {
                    if event.path == *folder {
                        mark_stale = true;
                        break;
                    }
                    let child_id = if self.detail_retained(dir_id) {
                        event
                            .path
                            .segments()
                            .last()
                            .and_then(|seg| self.find_child(dir_id, seg))
                    } else {
                        None
                    };
                    let Some(child_id) = child_id else {
                        // Deleted a file or an unretained entry -> mark branch stale.
                        mark_stale = true;
                        break;
                    };
                    let Some(child_rec) = self.record(child_id).copied() else {
                        mark_stale = true;
                        break;
                    };
                    if child_rec.state == UsageState::Done && child_rec.stale_at_gen == 0 {
                        // Exact subtraction: drop child and subtract from all ancestors.
                        self.mark_subtree_children_deleted(child_id);
                        if let Some(slot) = self.dirs.get_mut(child_id as usize) {
                            slot.set_flag(FLAG_DELETED, true);
                        }
                        if let Some(parent_slot) = self.dirs.get_mut(dir_id as usize) {
                            parent_slot.subfolders_total =
                                parent_slot.subfolders_total.saturating_sub(1);
                            parent_slot.subfolders_done =
                                parent_slot.subfolders_done.saturating_sub(1);
                        }
                        let mut anc = dir_id;
                        loop {
                            let (next_parent, updated_done, stop_here) = {
                                let Some(anc_slot) = self.dirs.get_mut(anc as usize) else {
                                    break;
                                };
                                anc_slot.total_bytes =
                                    anc_slot.total_bytes.saturating_sub(child_rec.total_bytes);
                                let updated = match anc_slot.state {
                                    UsageState::Done if anc_slot.stale_at_gen == 0 => {
                                        Some((anc_slot.total_bytes, true))
                                    }
                                    UsageState::Done
                                    | UsageState::Stale
                                    | UsageState::Incomplete => Some((anc_slot.total_bytes, false)),
                                    UsageState::Queued
                                    | UsageState::Scanning
                                    | UsageState::Excluded => None,
                                };
                                (
                                    anc_slot.parent,
                                    updated,
                                    self.active_rescans.contains_key(&anc),
                                )
                            };
                            if let (Some((bytes, exact)), true) =
                                (updated_done, next_parent != NO_PARENT)
                            {
                                if let Some(anc_name) = self.name_of(anc) {
                                    mutation.updated_totals.push(CompletedDir {
                                        parent: next_parent,
                                        name: anc_name,
                                        bytes,
                                        exact,
                                    });
                                }
                            }
                            if stop_here || next_parent == NO_PARENT {
                                break;
                            }
                            anc = next_parent;
                        }
                        mutation.changed = true;
                    } else {
                        // Deleting a non-done or already-stale directory marks branch stale.
                        let was_terminal = matches!(
                            child_rec.state,
                            UsageState::Done
                                | UsageState::Incomplete
                                | UsageState::Excluded
                                | UsageState::Stale
                        );
                        self.mark_subtree_children_deleted(child_id);
                        if let Some(slot) = self.dirs.get_mut(child_id as usize) {
                            slot.set_flag(FLAG_DELETED, true);
                        }
                        if let Some(parent_slot) = self.dirs.get_mut(dir_id as usize) {
                            parent_slot.subfolders_total =
                                parent_slot.subfolders_total.saturating_sub(1);
                            if was_terminal {
                                parent_slot.subfolders_done =
                                    parent_slot.subfolders_done.saturating_sub(1);
                            }
                        }
                        mark_stale = true;
                        break;
                    }
                }
            }
        }

        if mark_stale {
            let (demoted, cleared) = self.mark_stale_branch(dir_id);
            mutation.cleared_computed = cleared;
            mutation.updated_totals = demoted;
            mutation.changed = true;
        }
        mutation
    }

    /// Start a subtree rescan rooted at `root`: increments the scan generation,
    /// preserves any original `old_total` if `root` is already rescanning
    /// (avoiding double-counting on overlapping rescans), tombstones `root`'s
    /// old child records, and resets `root` to `Queued`.
    pub(crate) fn begin_subtree_rescan(&mut self, root: DirId) -> Option<u64> {
        let old = *self.record(root)?;
        if old.is_deleted() {
            return None;
        }
        self.current_generation = self.current_generation.saturating_add(1);
        let new_gen = self.current_generation;
        if root == ROOT_DIR {
            self.active_rescans.clear();
            self.dirs.truncate(1);
            self.name_arena.clear();
        } else {
            // Drop any nested active rescans inside `root` that this rescan supersedes.
            let superseded: Vec<DirId> = self
                .active_rescans
                .keys()
                .copied()
                .filter(|&id| id != root && self.is_strict_descendant(id, root))
                .collect();
            for id in superseded {
                self.active_rescans.remove(&id);
            }

            if let Some(existing) = self.active_rescans.get_mut(&root) {
                // Overlapping second rescan of `root`: keep the original
                // `old_total` that ancestors still hold, and advance generation.
                existing.generation = new_gen;
            } else if matches!(old.state, UsageState::Queued | UsageState::Scanning) {
                // `root` was mid-walk inside an enclosing walk: undo any
                // partial bytes already propagated upward so re-walking `root`
                // does not double-count, and let `root` still satisfy its
                // parent's `pending_children` when it completes.
                if old.total_bytes > 0 && old.parent != NO_PARENT {
                    let mut anc = old.parent;
                    while let Some(anc_slot) = self.dirs.get_mut(anc as usize) {
                        anc_slot.total_bytes = anc_slot.total_bytes.saturating_sub(old.total_bytes);
                        if self.active_rescans.contains_key(&anc) || anc_slot.parent == NO_PARENT {
                            break;
                        }
                        anc = anc_slot.parent;
                    }
                }
            } else {
                // Terminal record: ancestors hold `old.total_bytes` and parent
                // is no longer waiting on `root`.
                self.active_rescans.insert(
                    root,
                    ActiveRescan {
                        root,
                        generation: new_gen,
                        old_total: old.total_bytes,
                    },
                );
            }
            self.mark_subtree_children_deleted(root);
        }

        if let Some(slot) = self.dirs.get_mut(root as usize) {
            slot.children_start = 0;
            slot.children_len = 0;
            slot.pending_children = 0;
            slot.subfolders_total = 0;
            slot.subfolders_done = 0;
            slot.own_bytes = 0;
            slot.total_bytes = 0;
            slot.generation = new_gen;
            slot.state = UsageState::Queued;
            slot.set_flag(FLAG_INCOMPLETE, false);
            slot.set_flag(FLAG_DETAIL_NOT_RETAINED, false);
            slot.set_flag(FLAG_LISTED, false);
        }

        Some(new_gen)
    }

    fn mark_subtree_children_deleted(&mut self, root: DirId) {
        let mut stack = Vec::new();
        if let Some(rec) = self.record(root) {
            let start = rec.children_start as usize;
            let end = start.saturating_add(rec.children_len as usize);
            for idx in start..end {
                if let Ok(cid) = u32::try_from(idx) {
                    stack.push(cid);
                }
            }
        }
        while let Some(id) = stack.pop() {
            let (start, end) = match self.dirs.get_mut(id as usize) {
                Some(rec) if !rec.is_deleted() => {
                    rec.set_flag(FLAG_DELETED, true);
                    let s = rec.children_start as usize;
                    (s, s.saturating_add(rec.children_len as usize))
                }
                _ => continue,
            };
            for idx in start..end {
                if let Ok(cid) = u32::try_from(idx) {
                    stack.push(cid);
                }
            }
        }
    }

    fn propagate_bytes_up(&mut self, start: DirId, delta: u64) {
        let mut cur = start;
        while let Some(rec) = self.dirs.get_mut(cur as usize) {
            rec.total_bytes = rec.total_bytes.saturating_add(delta);
            if self.active_rescans.contains_key(&cur) || rec.parent == NO_PARENT {
                break;
            }
            cur = rec.parent;
        }
    }

    fn try_complete_upward(
        &mut self,
        start: DirId,
        generation: u64,
        completed: &mut Vec<CompletedDir>,
    ) {
        let mut cur = start;
        let mut cur_gen = generation;
        while let Some(rec) = self.dirs.get(cur as usize).copied() {
            if rec.is_deleted()
                || rec.generation != cur_gen
                || !rec.is_listed()
                || rec.pending_children > 0
            {
                break;
            }

            // A stale mark written at generation `g` is cleared ONLY by a
            // result written at a generation strictly newer than `g`.
            let final_state = if rec.stale_at_gen >= cur_gen {
                UsageState::Stale
            } else if rec.is_incomplete() {
                UsageState::Incomplete
            } else {
                UsageState::Done
            };

            if let Some(slot) = self.dirs.get_mut(cur as usize) {
                slot.state = final_state;
                if final_state == UsageState::Done {
                    slot.stale_at_gen = 0;
                }
            }

            if matches!(
                final_state,
                UsageState::Done | UsageState::Stale | UsageState::Incomplete
            ) && rec.parent != NO_PARENT
            {
                if let Some(name) = self.name_of(cur) {
                    completed.push(CompletedDir {
                        parent: rec.parent,
                        name,
                        bytes: rec.total_bytes,
                        exact: final_state == UsageState::Done,
                    });
                }
            }

            // If this node is the root of an in-place subtree rescan, apply
            // the signed byte difference to ancestors (stopping at any outer
            // active rescan) and stop the `pending_children` upward walk.
            if let Some(rescan) = self.active_rescans.get(&cur).copied() {
                if rescan.generation == cur_gen {
                    self.active_rescans.remove(&cur);
                    let new_total = rec.total_bytes;
                    let mut anc = rec.parent;
                    while anc != NO_PARENT {
                        let stop_here = self.active_rescans.contains_key(&anc);
                        let (parent_of_anc, updated_anc) = {
                            let Some(anc_rec) = self.dirs.get_mut(anc as usize) else {
                                break;
                            };
                            if new_total >= rescan.old_total {
                                anc_rec.total_bytes = anc_rec
                                    .total_bytes
                                    .saturating_add(new_total - rescan.old_total);
                            } else {
                                anc_rec.total_bytes = anc_rec
                                    .total_bytes
                                    .saturating_sub(rescan.old_total - new_total);
                            }
                            if final_state == UsageState::Incomplete {
                                anc_rec.set_flag(FLAG_INCOMPLETE, true);
                                if anc_rec.state == UsageState::Done {
                                    anc_rec.state = UsageState::Incomplete;
                                }
                            }
                            let updated = match anc_rec.state {
                                UsageState::Done if anc_rec.stale_at_gen == 0 => {
                                    Some((anc_rec.total_bytes, true))
                                }
                                UsageState::Done | UsageState::Stale | UsageState::Incomplete => {
                                    Some((anc_rec.total_bytes, false))
                                }
                                UsageState::Queued
                                | UsageState::Scanning
                                | UsageState::Excluded => None,
                            };
                            (anc_rec.parent, updated)
                        };
                        if let (Some((updated_bytes, exact)), true) =
                            (updated_anc, parent_of_anc != NO_PARENT)
                        {
                            if let Some(anc_name) = self.name_of(anc) {
                                completed.push(CompletedDir {
                                    parent: parent_of_anc,
                                    name: anc_name,
                                    bytes: updated_bytes,
                                    exact,
                                });
                            }
                        }
                        if stop_here {
                            break;
                        }
                        anc = parent_of_anc;
                    }
                    break;
                }
            }

            if rec.parent == NO_PARENT {
                break;
            }
            let parent_id = rec.parent;
            let child_incomplete = final_state == UsageState::Incomplete || rec.is_incomplete();
            let next_gen = {
                let Some(parent_rec) = self.dirs.get_mut(parent_id as usize) else {
                    break;
                };
                if parent_rec.is_deleted() || parent_rec.pending_children == 0 {
                    break;
                }
                parent_rec.pending_children = parent_rec.pending_children.saturating_sub(1);
                parent_rec.subfolders_done = parent_rec.subfolders_done.saturating_add(1);
                if child_incomplete {
                    parent_rec.set_flag(FLAG_INCOMPLETE, true);
                }
                parent_rec.generation
            };
            cur = parent_id;
            cur_gen = next_gen;
        }
    }

    fn push_name(&mut self, name: &VfsName) -> (u32, u32, bool) {
        let (wide, bytes) = encode_name_buf(name);
        let offset = u32::try_from(self.name_arena.len()).unwrap_or(u32::MAX);
        let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        self.name_arena.extend_from_slice(&bytes);
        (offset, len, wide)
    }

    fn raw_name_bytes(&self, rec: &DirRecord) -> &[u8] {
        let start = rec.name_offset as usize;
        let end = start.saturating_add(rec.name_len as usize);
        self.name_arena.get(start..end).unwrap_or(&[])
    }
}

fn encode_name_buf(name: &VfsName) -> (bool, Vec<u8>) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        (false, name.as_os_str().as_bytes().to_vec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        if let Some(s) = name.as_os_str().to_str() {
            (false, s.as_bytes().to_vec())
        } else {
            let mut out = Vec::new();
            for unit in name.as_os_str().encode_wide() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            (true, out)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        (false, name.display().into_bytes())
    }
}

fn decode_name(wide: bool, bytes: &[u8]) -> VfsName {
    #[cfg(unix)]
    {
        let _ = wide;
        use std::os::unix::ffi::OsStrExt;
        VfsName::from(std::ffi::OsStr::from_bytes(bytes))
    }
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        if !wide {
            if let Ok(s) = std::str::from_utf8(bytes) {
                return VfsName::from(s);
            }
        }
        let units: Vec<u16> = bytes
            .as_chunks()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        VfsName::from(OsString::from_wide(&units))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = wide;
        VfsName::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn cmp_encoded(a_wide: bool, a_bytes: &[u8], b_wide: bool, b_bytes: &[u8]) -> Ordering {
    a_wide.cmp(&b_wide).then_with(|| a_bytes.cmp(b_bytes))
}

fn cmp_vfs_names(a: &VfsName, b: &VfsName) -> Ordering {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        a.as_os_str().as_bytes().cmp(b.as_os_str().as_bytes())
    }
    #[cfg(windows)]
    {
        if let (Some(sa), Some(sb)) = (a.as_os_str().to_str(), b.as_os_str().to_str()) {
            return sa.as_bytes().cmp(sb.as_bytes());
        }
        let (aw, ab) = encode_name_buf(a);
        let (bw, bb) = encode_name_buf(b);
        cmp_encoded(aw, &ab, bw, &bb)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let (aw, ab) = encode_name_buf(a);
        let (bw, bb) = encode_name_buf(b);
        cmp_encoded(aw, &ab, bw, &bb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str) -> VfsName {
        VfsName::from(s)
    }

    fn path(s: &str) -> VPath {
        VPath::parse(s).expect("valid path")
    }

    fn begin_dir(
        tree: &mut UsageTree,
        id: DirId,
        gen: u64,
        own_bytes: u64,
        children: Vec<VfsName>,
        excluded: Vec<VfsName>,
        read_error: bool,
    ) -> Vec<DirId> {
        tree.begin_directory_with_retention(id, gen, own_bytes, children, excluded, read_error)
            .retained_children
            .into_iter()
            .map(|(cid, _)| cid)
            .collect()
    }

    /// Task 2.1: roll-up on completion sums own bytes and completed child totals
    /// up to ancestors, keeps running totals monotonically non-decreasing, and
    /// propagates `incomplete` upward while keeping sibling `done` branches exact.
    #[test]
    fn tree_rollup_and_incomplete_propagation() {
        let mut tree = UsageTree::new(path("/r"), 100);
        assert_eq!(tree.record_count(), 1);
        assert_eq!(
            tree.record(ROOT_DIR).expect("root").state,
            UsageState::Queued
        );

        // Root lists two subdirs `a` and `b` plus 100 bytes of direct files.
        let root_children = begin_dir(
            &mut tree,
            ROOT_DIR,
            1,
            100,
            vec![name("a"), name("b")],
            Vec::new(),
            false,
        );
        assert_eq!(root_children.len(), 2);
        let dir_a = root_children[0];
        let dir_b = root_children[1];
        assert_eq!(
            tree.record(ROOT_DIR).expect("root").state,
            UsageState::Scanning
        );
        assert_eq!(tree.record(ROOT_DIR).expect("root").total_bytes, 100);
        assert_eq!(tree.record(dir_a).expect("a").state, UsageState::Queued);
        assert_eq!(tree.record(dir_b).expect("b").state, UsageState::Queued);

        // `a` has child `a1` and 50 direct bytes.
        let a_children = begin_dir(&mut tree, dir_a, 1, 50, vec![name("a1")], Vec::new(), false);
        assert_eq!(a_children.len(), 1);
        let dir_a1 = a_children[0];
        assert_eq!(tree.record(dir_a).expect("a").total_bytes, 50);
        assert_eq!(tree.record(ROOT_DIR).expect("root").total_bytes, 150);

        // `a1` completes with 200 bytes -> rolls up to `a` (250, Done) and `root` (350, still Scanning).
        let completed = begin_dir(&mut tree, dir_a1, 1, 200, Vec::new(), Vec::new(), false);
        assert!(completed.is_empty());
        assert_eq!(tree.record(dir_a1).expect("a1").state, UsageState::Done);
        assert_eq!(tree.record(dir_a1).expect("a1").total_bytes, 200);
        assert_eq!(tree.record(dir_a).expect("a").state, UsageState::Done);
        assert_eq!(tree.record(dir_a).expect("a").total_bytes, 250);
        assert_eq!(
            tree.record(ROOT_DIR).expect("root").state,
            UsageState::Scanning
        );
        assert_eq!(tree.record(ROOT_DIR).expect("root").total_bytes, 350);
        assert_eq!(tree.subfolders_progress(ROOT_DIR), (1, 2));

        // `b` fails to list (read_error = true) with 30 partial bytes -> `b` Incomplete, `root` Incomplete.
        let b_children = begin_dir(&mut tree, dir_b, 1, 30, Vec::new(), Vec::new(), true);
        assert!(b_children.is_empty());
        assert_eq!(tree.record(dir_b).expect("b").state, UsageState::Incomplete);
        assert_eq!(tree.record(dir_b).expect("b").total_bytes, 30);
        assert_eq!(
            tree.record(ROOT_DIR).expect("root").state,
            UsageState::Incomplete
        );
        assert_eq!(tree.record(ROOT_DIR).expect("root").total_bytes, 380);
        assert_eq!(tree.subfolders_progress(ROOT_DIR), (2, 2));
        // Sibling `a` remains `Done` and exact.
        assert_eq!(tree.record(dir_a).expect("a").state, UsageState::Done);
        assert_eq!(tree.record(dir_a).expect("a").total_bytes, 250);
    }

    /// Task 2.1: hitting `max_dir_records` stops retaining child records,
    /// flags `detail_not_retained` on the parent, never exceeds the limit, and
    /// still produces an exact total when unretained descendants finish.
    #[test]
    fn tree_record_limit_caps_records_and_keeps_exact_totals() {
        // Limit of 3 records total: root (1) + `a` + `b` = 3.
        let mut tree = UsageTree::new(path("/r"), 3);
        let root_children = begin_dir(
            &mut tree,
            ROOT_DIR,
            1,
            10,
            vec![name("a"), name("b")],
            Vec::new(),
            false,
        );
        assert_eq!(root_children.len(), 2);
        assert_eq!(tree.record_count(), 3);
        let dir_a = root_children[0];
        let dir_b = root_children[1];

        // `a` discovers two child dirs `x` and `y` — no room left in the limit.
        let outcome_a = tree.begin_directory_with_retention(
            dir_a,
            1,
            100,
            vec![name("x"), name("y")],
            Vec::new(),
            false,
        );
        assert_eq!(
            tree.record_count(),
            3,
            "record count must never exceed limit"
        );
        assert!(
            !tree.detail_retained(dir_a),
            "parent whose children exceeded limit must report detail_retained = false"
        );
        assert!(outcome_a.retained_children.is_empty());
        assert_eq!(outcome_a.unretained_children, vec![name("x"), name("y")]);
        assert!(tree.find_child(dir_a, &name("x")).is_none());
        assert_eq!(tree.record(dir_a).expect("a").state, UsageState::Scanning);

        // Unretained child `x` finishes with 400 bytes, spawning a deeper
        // unretained child `x1` (+1) that finishes with 600 bytes.
        tree.add_unretained_children(dir_a, 1, 1);
        tree.finish_unretained_dir(dir_a, 1, 400, false);
        assert_eq!(tree.record(dir_a).expect("a").state, UsageState::Scanning);
        tree.finish_unretained_dir(dir_a, 1, 600, false);
        assert_eq!(tree.record(dir_a).expect("a").state, UsageState::Scanning);
        // Unretained child `y` finishes with 50 bytes.
        tree.finish_unretained_dir(dir_a, 1, 50, false);

        assert_eq!(tree.record(dir_a).expect("a").state, UsageState::Done);
        assert_eq!(
            tree.record(dir_a).expect("a").total_bytes,
            100 + 400 + 600 + 50
        );

        // `b` finishes empty with 25 bytes.
        let _ = begin_dir(&mut tree, dir_b, 1, 25, Vec::new(), Vec::new(), false);
        assert_eq!(tree.record(ROOT_DIR).expect("root").state, UsageState::Done);
        assert_eq!(
            tree.record(ROOT_DIR).expect("root").total_bytes,
            10 + 1150 + 25
        );
        assert_eq!(tree.record_count(), 3);
    }
}
