//! Session-scoped Trash inventory state for a [`quickthorn_api::PaneRoute::Trash`] tab.
//!
//! Runs platform enumeration off the workspace lock, bounds retained rows to
//! [`MAX_TRASH_RETAINED_ROWS`] keeping the most recently deleted items, tracks
//! cursor and selection strictly by opaque [`TrashItemKey`], and reconciles
//! asynchronous completions by both run id and tab route-generation liveness so
//! a late result can never hijack a tab after navigation.

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_api::{
    PaneSide, TabId, TrashCapture, TrashItemKind as ApiTrashItemKind, TrashPlatformSupport,
    TrashRow, TrashSort, TrashSortField, TrashSourceState as ApiTrashSourceState,
    TrashSourceStatus as ApiTrashSourceStatus, TrashWindow, DEFAULT_TRASH_WINDOW_LEN,
    MAX_TRASH_RETAINED_ROWS, MAX_TRASH_WINDOW_LEN,
};
use quickthorn_platform::drives::DriveEntry;
use quickthorn_platform::trash::{
    Trash, TrashEnumerateOptions, TrashEnumerationOutcome, TrashInventoryItem, TrashItemKey,
    TrashItemKind, TrashItemRef, TrashSourceState, TrashSourceStatus,
    DEFAULT_TRASH_SOURCE_DEADLINE,
};

use crate::error::{CoreError, Result};
use crate::workspace::TaggedEvent;

/// Snapshot of a chosen set of items validated against a [`TrashCapture`].
#[derive(Debug, Clone)]
pub(crate) struct CapturedTrashSelection {
    pub items: Vec<TrashItemRef>,
    pub display_names: Vec<String>,
    pub all_missing_original_path: bool,
}

/// Rows a first load collects before it shows them and reads on.
const FIRST_ROWS: u64 = 2048;

#[derive(Debug)]
struct RetentionEntry {
    item: TrashInventoryItem,
}

impl RetentionEntry {
    fn recency_key(&self) -> (u8, i64, &str) {
        match self.item.deleted_at_secs {
            Some(ts) => (1, ts, self.item.key.as_str()),
            None => (0, i64::MIN, self.item.key.as_str()),
        }
    }
}

impl PartialEq for RetentionEntry {
    fn eq(&self, other: &Self) -> bool {
        self.recency_key() == other.recency_key()
    }
}

impl Eq for RetentionEntry {}

impl PartialOrd for RetentionEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RetentionEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.recency_key().cmp(&other.recency_key())
    }
}

/// Bounded streaming collector that keeps at most [`MAX_TRASH_RETAINED_ROWS`]
/// most recently deleted items while counting every item seen.
struct BoundedTrashRetention {
    cap: usize,
    heap: BinaryHeap<Reverse<RetentionEntry>>,
    total_seen: u64,
    truncated: bool,
}

impl BoundedTrashRetention {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            heap: BinaryHeap::new(),
            total_seen: 0,
            truncated: false,
        }
    }

    fn push_batch(&mut self, batch: Vec<TrashInventoryItem>) {
        for item in batch {
            self.total_seen = self.total_seen.saturating_add(1);
            let entry = RetentionEntry { item };
            if self.heap.len() < self.cap {
                self.heap.push(Reverse(entry));
            } else {
                self.truncated = true;
                if let Some(mut oldest) = self.heap.peek_mut() {
                    if entry > oldest.0 {
                        *oldest = Reverse(entry);
                    }
                }
            }
        }
    }

    fn snapshot(&self) -> Vec<TrashInventoryItem> {
        self.heap
            .iter()
            .map(|Reverse(entry)| entry.item.clone())
            .collect()
    }

    fn finish(self) -> (Vec<TrashInventoryItem>, u64, bool) {
        let items: Vec<TrashInventoryItem> = self
            .heap
            .into_iter()
            .map(|Reverse(entry)| entry.item)
            .collect();
        (items, self.total_seen, self.truncated)
    }
}

struct CachedTrashText {
    name: String,
    name_lower: String,
    original_path: Option<String>,
    original_path_lower: Option<String>,
}

impl CachedTrashText {
    fn from_item(item: &TrashInventoryItem) -> Self {
        let name = item.display_name();
        let name_lower = name.to_lowercase();
        let original_path = item.display_original_path();
        let original_path_lower = original_path.as_deref().map(str::to_lowercase);
        Self {
            name,
            name_lower,
            original_path,
            original_path_lower,
        }
    }
}

struct TrashSessionInner {
    inventory_generation: u64,
    selection_revision: u64,
    active_run_id: u64,
    loading: bool,
    truncated: bool,
    total_seen: u64,
    items: Vec<TrashInventoryItem>,
    /// Pre-formatted display and case-folded strings parallel to `items` so
    /// re-sorting and filtering 100k rows allocate zero strings per comparison.
    cached_text: Vec<CachedTrashText>,
    index_by_key: HashMap<TrashItemKey, usize>,
    /// Indices into `items`, filtered by `filter` and sorted by `sort`.
    view: Vec<usize>,
    sources: Vec<ApiTrashSourceStatus>,
    support: TrashPlatformSupport,
    sort: TrashSort,
    filter: String,
    cursor: Option<TrashItemKey>,
    selected: HashSet<TrashItemKey>,
}

impl TrashSessionInner {
    fn new(filter: String, cursor: Option<TrashItemKey>) -> Self {
        Self {
            inventory_generation: 1,
            selection_revision: 1,
            active_run_id: 0,
            loading: true,
            truncated: false,
            total_seen: 0,
            items: Vec::new(),
            cached_text: Vec::new(),
            index_by_key: HashMap::new(),
            view: Vec::new(),
            sources: Vec::new(),
            support: TrashPlatformSupport::Supported,
            sort: TrashSort::default(),
            filter,
            cursor,
            selected: HashSet::new(),
        }
    }

    fn set_items(&mut self, items: Vec<TrashInventoryItem>) {
        self.items = items;
        self.rebuild_index_and_view();
    }

    fn rebuild_index_and_view(&mut self) {
        self.index_by_key.clear();
        self.index_by_key.reserve(self.items.len());
        self.cached_text.clear();
        self.cached_text.reserve(self.items.len());
        for (idx, item) in self.items.iter().enumerate() {
            self.index_by_key.insert(item.key.clone(), idx);
            self.cached_text.push(CachedTrashText::from_item(item));
        }
        self.rebuild_view();
    }

    fn rebuild_view(&mut self) {
        let needle = self.filter.to_lowercase();
        let mut indices: Vec<usize> = if needle.is_empty() {
            (0..self.items.len()).collect()
        } else {
            self.cached_text
                .iter()
                .enumerate()
                .filter_map(|(idx, text)| matches_trash_filter(text, &needle).then_some(idx))
                .collect()
        };
        let items = &self.items;
        let texts = &self.cached_text;
        let sort = self.sort;
        indices.sort_by(|&a, &b| {
            compare_trash_items(&items[a], &texts[a], &items[b], &texts[b], sort)
        });
        self.view = indices;
    }

    fn prune_missing_keys(&mut self) {
        let before_sel = self.selected.len();
        self.selected
            .retain(|key| self.index_by_key.contains_key(key));
        let mut changed = self.selected.len() != before_sel;
        if let Some(cursor) = &self.cursor {
            if !self.index_by_key.contains_key(cursor) {
                self.cursor = None;
                changed = true;
            }
        }
        if changed {
            self.selection_revision = self.selection_revision.wrapping_add(1);
        }
    }
}

/// Context required to launch one off-lock Trash enumeration run.
pub(crate) struct TrashEnumContext {
    pub side: PaneSide,
    pub tab: TabId,
    pub route_liveness: Weak<AtomicU64>,
    pub expected_route_gen: u64,
    pub trash: Arc<dyn Trash>,
    pub drives: Vec<DriveEntry>,
    pub event_tx: Sender<TaggedEvent>,
}

/// Live Trash inventory session owned by a `TabState::Trash` tab.
pub struct TrashSession {
    shared: Arc<(Mutex<TrashSessionInner>, Condvar)>,
    cancel: Mutex<Arc<AtomicBool>>,
}

impl TrashSession {
    /// Create a fresh Trash session and start its initial off-lock enumeration.
    pub(crate) fn open(
        ctx: TrashEnumContext,
        filter: String,
        cursor: Option<TrashItemKey>,
    ) -> Self {
        let session = Self {
            shared: Arc::new((
                Mutex::new(TrashSessionInner::new(filter, cursor)),
                Condvar::new(),
            )),
            cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
        };
        session.spawn_enumeration(ctx);
        session
    }

    /// Cancel any in-flight enumeration and start a fresh off-lock refresh.
    pub(crate) fn refresh(&self, ctx: TrashEnumContext) {
        self.spawn_enumeration(ctx);
    }

    fn spawn_enumeration(&self, ctx: TrashEnumContext) {
        let TrashEnumContext {
            side,
            tab,
            route_liveness,
            expected_route_gen,
            trash,
            drives,
            event_tx,
        } = ctx;
        let next_cancel = Arc::new(AtomicBool::new(false));
        {
            let mut cancel_guard = self.cancel.lock().unwrap_or_else(PoisonError::into_inner);
            cancel_guard.store(true, AtomicOrdering::Release);
            *cancel_guard = Arc::clone(&next_cancel);
        }

        let run_id = {
            let (lock, _) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(PoisonError::into_inner);
            inner.active_run_id = inner.active_run_id.wrapping_add(1);
            inner.loading = true;
            inner.active_run_id
        };

        let shared = Arc::clone(&self.shared);
        let worker_cancel = Arc::clone(&next_cancel);
        let options = TrashEnumerateOptions {
            drives,
            source_deadline: DEFAULT_TRASH_SOURCE_DEADLINE,
        };

        let spawned = thread::Builder::new()
            .name(format!("quickthorn-trash-enum-{}", tab.get()))
            .spawn(move || {
                let mut retention = BoundedTrashRetention::new(MAX_TRASH_RETAINED_ROWS);
                let mut first_rows_due = true;
                let mut on_batch = |batch: Vec<TrashInventoryItem>| {
                    retention.push_batch(batch);
                    if !first_rows_due || retention.total_seen < FIRST_ROWS {
                        return;
                    }
                    first_rows_due = false;
                    let generation = {
                        let mut inner = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
                        // A refresh keeps its complete old rows until the end.
                        if inner.active_run_id != run_id
                            || !inner.items.is_empty()
                            || worker_cancel.load(AtomicOrdering::Acquire)
                            || !route_still_live(&route_liveness, expected_route_gen)
                        {
                            return;
                        }
                        // `loading` stays set, and a restored cursor stays put
                        // until the full inventory says whether it still exists.
                        inner.total_seen = retention.total_seen;
                        inner.set_items(retention.snapshot());
                        inner.inventory_generation = inner.inventory_generation.wrapping_add(1);
                        inner.inventory_generation
                    };
                    let _ = event_tx.send(TaggedEvent::TrashUpdated {
                        side,
                        tab,
                        generation,
                    });
                };
                let result = match trash.inventory() {
                    Some(inventory) => inventory.enumerate(&options, &worker_cancel, &mut on_batch),
                    None => Ok(TrashEnumerationOutcome::Unsupported {
                        reason: "trash browsing is not supported by this trash backend".to_owned(),
                    }),
                };

                // Reconcile route liveness before touching session state or
                // emitting events: if the user navigated away from the Trash
                // route, drop the late result completely.
                if worker_cancel.load(AtomicOrdering::Acquire)
                    || !route_still_live(&route_liveness, expected_route_gen)
                {
                    let (lock, cvar) = &*shared;
                    let mut inner = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    if inner.active_run_id == run_id {
                        inner.loading = false;
                        cvar.notify_all();
                    }
                    return;
                }

                let (items, total_seen, truncated) = retention.finish();

                let published_generation = {
                    let (lock, cvar) = &*shared;
                    let mut inner = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    if inner.active_run_id != run_id
                        || worker_cancel.load(AtomicOrdering::Acquire)
                        || !route_still_live(&route_liveness, expected_route_gen)
                    {
                        cvar.notify_all();
                        return;
                    }
                    match result {
                        Ok(TrashEnumerationOutcome::Supported {
                            sources,
                            cancelled: false,
                        }) => {
                            inner.support = TrashPlatformSupport::Supported;
                            inner.sources = sources.into_iter().map(to_api_source_status).collect();
                            inner.total_seen = total_seen;
                            inner.truncated = truncated;
                            inner.set_items(items);
                            inner.prune_missing_keys();
                        }
                        Ok(TrashEnumerationOutcome::Supported {
                            cancelled: true, ..
                        }) => {
                            inner.loading = false;
                            cvar.notify_all();
                            return;
                        }
                        Ok(TrashEnumerationOutcome::Unsupported { reason }) => {
                            inner.support = TrashPlatformSupport::Unsupported {
                                reason,
                                can_open_os_trash:
                                    quickthorn_platform::trash::os_trash_open_target().is_some(),
                            };
                            inner.sources.clear();
                            inner.total_seen = 0;
                            inner.truncated = false;
                            inner.set_items(Vec::new());
                            inner.prune_missing_keys();
                        }
                        Err(err) => {
                            inner.support = TrashPlatformSupport::Supported;
                            inner.sources = vec![ApiTrashSourceStatus {
                                id: "trash".to_owned(),
                                label: "Trash".to_owned(),
                                state: ApiTrashSourceState::Unreadable,
                                detail: Some(crate::error::sanitize_display_text(&err.to_string())),
                                orphan_info_count: 0,
                                malformed_count: 0,
                            }];
                            inner.total_seen = total_seen;
                            inner.truncated = truncated;
                            inner.set_items(items);
                            inner.prune_missing_keys();
                        }
                    }
                    inner.loading = false;
                    inner.inventory_generation = inner.inventory_generation.wrapping_add(1);
                    let generation = inner.inventory_generation;
                    cvar.notify_all();
                    generation
                };

                if route_still_live(&route_liveness, expected_route_gen) {
                    let _ = event_tx.send(TaggedEvent::TrashUpdated {
                        side,
                        tab,
                        generation: published_generation,
                    });
                }
            });

        if let Err(err) = spawned {
            let (lock, cvar) = &*self.shared;
            let mut inner = lock.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.active_run_id == run_id {
                inner.loading = false;
                inner.sources = vec![ApiTrashSourceStatus {
                    id: "trash".to_owned(),
                    label: "Trash".to_owned(),
                    state: ApiTrashSourceState::Unreadable,
                    detail: Some(format!("failed to start trash enumeration worker: {err}")),
                    orphan_info_count: 0,
                    malformed_count: 0,
                }];
                inner.inventory_generation = inner.inventory_generation.wrapping_add(1);
                cvar.notify_all();
            }
        }
    }

    /// Block until the active enumeration finishes or `timeout` elapses.
    pub fn wait_ready(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.shared;
        let mut inner = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while inner.loading {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, _) = cvar
                .wait_timeout(inner, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            inner = next;
        }
        true
    }

    /// Whether enumeration is currently in flight.
    pub fn is_loading(&self) -> bool {
        self.shared
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .loading
    }

    /// Route snapshot `(filter, cursor)` for `PaneRoute::Trash`.
    pub(crate) fn route_state(&self) -> (String, Option<String>) {
        let inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        (
            inner.filter.clone(),
            inner.cursor.as_ref().map(|k| k.as_str().to_owned()),
        )
    }

    /// Current capture token for route-dispatched commands (`Shift+Delete`, `F6`).
    pub(crate) fn capture(&self, pane: PaneSide, tab: TabId) -> TrashCapture {
        let inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        TrashCapture {
            pane,
            tab,
            inventory_generation: inner.inventory_generation,
            selection_revision: inner.selection_revision,
        }
    }

    /// Query a bounded window of rows from the retained inventory.
    pub(crate) fn query_window(
        &self,
        pane: PaneSide,
        tab: TabId,
        offset: u64,
        len: Option<u32>,
        sort_override: Option<TrashSort>,
        filter_override: Option<&str>,
    ) -> Result<TrashWindow> {
        let len = len.unwrap_or(DEFAULT_TRASH_WINDOW_LEN);
        if len > MAX_TRASH_WINDOW_LEN {
            return Err(CoreError::WindowLenExceeded {
                requested: len,
                max: MAX_TRASH_WINDOW_LEN,
            });
        }
        let inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        let effective_sort = sort_override.unwrap_or(inner.sort);
        let effective_filter = filter_override.unwrap_or(inner.filter.as_str());
        let custom_projection = sort_override.is_some_and(|s| s != inner.sort)
            || filter_override.is_some_and(|f| f != inner.filter.as_str());
        let scratch_view;
        let view_slice: &[usize] = if custom_projection {
            let needle = effective_filter.to_lowercase();
            let mut indices: Vec<usize> = if needle.is_empty() {
                (0..inner.items.len()).collect()
            } else {
                inner
                    .cached_text
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, text)| matches_trash_filter(text, &needle).then_some(idx))
                    .collect()
            };
            indices.sort_by(|&a, &b| {
                compare_trash_items(
                    &inner.items[a],
                    &inner.cached_text[a],
                    &inner.items[b],
                    &inner.cached_text[b],
                    effective_sort,
                )
            });
            scratch_view = indices;
            &scratch_view
        } else {
            &inner.view
        };
        let rows = if len == 0 {
            Vec::new()
        } else {
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            view_slice
                .iter()
                .skip(start)
                .take(len as usize)
                .map(|&idx| {
                    let item = &inner.items[idx];
                    let selected = inner.selected.contains(&item.key);
                    to_api_trash_row(item, selected)
                })
                .collect()
        };
        Ok(TrashWindow {
            pane,
            tab,
            generation: inner.inventory_generation,
            selection_revision: inner.selection_revision,
            total: inner.items.len() as u64,
            filtered_total: view_slice.len() as u64,
            truncated: inner.truncated,
            total_seen: inner.total_seen,
            loading: inner.loading,
            sort: effective_sort,
            filter: effective_filter.to_owned(),
            cursor: inner.cursor.as_ref().map(|k| k.as_str().to_owned()),
            selected_count: inner.selected.len() as u64,
            sources: inner.sources.clone(),
            support: inner.support.clone(),
            rows,
        })
    }

    pub(crate) fn set_cursor(&self, key: Option<String>) {
        let mut inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        let next = key.and_then(|raw| {
            let candidate = TrashItemKey::from_raw(raw);
            inner
                .index_by_key
                .contains_key(&candidate)
                .then_some(candidate)
        });
        if inner.cursor != next {
            inner.cursor = next;
            inner.selection_revision = inner.selection_revision.wrapping_add(1);
        }
    }

    pub(crate) fn toggle_select(&self, key: String) {
        let mut inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        let candidate = TrashItemKey::from_raw(key);
        if !inner.index_by_key.contains_key(&candidate) {
            return;
        }
        if !inner.selected.remove(&candidate) {
            inner.selected.insert(candidate);
        }
        inner.selection_revision = inner.selection_revision.wrapping_add(1);
    }

    pub(crate) fn select_all(&self) {
        let mut inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        let before = inner.selected.len();
        let keys: Vec<TrashItemKey> = inner
            .view
            .iter()
            .map(|&idx| inner.items[idx].key.clone())
            .collect();
        for key in keys {
            inner.selected.insert(key);
        }
        if inner.selected.len() != before {
            inner.selection_revision = inner.selection_revision.wrapping_add(1);
        }
    }

    pub(crate) fn clear_selection(&self) {
        let mut inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !inner.selected.is_empty() {
            inner.selected.clear();
            inner.selection_revision = inner.selection_revision.wrapping_add(1);
        }
    }

    pub(crate) fn set_filter(&self, filter: String) {
        let mut inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.filter == filter {
            return;
        }
        inner.filter = filter;
        inner.rebuild_view();
    }

    pub(crate) fn set_sort(&self, sort: TrashSort) {
        let mut inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.sort == sort {
            return;
        }
        inner.sort = sort;
        inner.rebuild_view();
    }

    pub(crate) fn move_cursor_delta(&self, delta: isize) {
        let mut inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.view.is_empty() {
            return;
        }
        let current_pos = inner.cursor.as_ref().and_then(|cur| {
            inner
                .view
                .iter()
                .position(|&idx| &inner.items[idx].key == cur)
        });
        let last = inner.view.len() - 1;
        let next_pos = match current_pos {
            Some(pos) => {
                if delta < 0 {
                    pos.saturating_sub(delta.unsigned_abs())
                } else {
                    pos.saturating_add(delta as usize).min(last)
                }
            }
            None => {
                if delta < 0 {
                    last
                } else {
                    0
                }
            }
        };
        let next_key = Some(inner.items[inner.view[next_pos]].key.clone());
        if inner.cursor != next_key {
            inner.cursor = next_key;
            inner.selection_revision = inner.selection_revision.wrapping_add(1);
        }
    }

    pub(crate) fn move_cursor_edge(&self, to_end: bool) {
        let mut inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        let idx = if to_end {
            inner.view.last().copied()
        } else {
            inner.view.first().copied()
        };
        let Some(idx) = idx else {
            return;
        };
        let next_key = Some(inner.items[idx].key.clone());
        if inner.cursor != next_key {
            inner.cursor = next_key;
            inner.selection_revision = inner.selection_revision.wrapping_add(1);
        }
    }

    pub(crate) fn move_cursor_to_index(&self, index: usize) -> Result<()> {
        let mut inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(&item_idx) = inner.view.get(index) else {
            return Err(CoreError::InvalidArguments {
                id: "cursor.to".into(),
                message: format!(
                    "row index {index} is out of range ({} rows)",
                    inner.view.len()
                ),
            });
        };
        let next_key = Some(inner.items[item_idx].key.clone());
        if inner.cursor != next_key {
            inner.cursor = next_key;
            inner.selection_revision = inner.selection_revision.wrapping_add(1);
        }
        Ok(())
    }

    pub(crate) fn toggle_cursor_and_advance(&self) {
        let mut inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.view.is_empty() {
            return;
        }
        let pos = match &inner.cursor {
            Some(cur) => inner
                .view
                .iter()
                .position(|&idx| &inner.items[idx].key == cur),
            None => Some(0),
        };
        let Some(pos) = pos else {
            return;
        };
        let key = inner.items[inner.view[pos]].key.clone();
        if !inner.selected.remove(&key) {
            inner.selected.insert(key);
        }
        let next_pos = (pos + 1).min(inner.view.len() - 1);
        inner.cursor = Some(inner.items[inner.view[next_pos]].key.clone());
        inner.selection_revision = inner.selection_revision.wrapping_add(1);
    }

    /// Resolve chosen items (selection if non-empty, else cursor) validated
    /// against `capture`.
    pub(crate) fn resolve_chosen(
        &self,
        pane: PaneSide,
        tab: TabId,
        capture: &TrashCapture,
    ) -> Result<CapturedTrashSelection> {
        let inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        ensure_supported(&inner.support)?;
        ensure_capture_matches(&inner, pane, tab, capture)?;

        let chosen_indices: Vec<usize> = if !inner.selected.is_empty() {
            // Preserve visible view order first, then any selected rows hidden
            // by a quick filter in deterministic key order.
            let mut seen = HashSet::with_capacity(inner.selected.len());
            let mut ordered = Vec::with_capacity(inner.selected.len());
            for &idx in &inner.view {
                let key = &inner.items[idx].key;
                if inner.selected.contains(key) && seen.insert(idx) {
                    ordered.push(idx);
                }
            }
            let mut remaining: Vec<usize> = inner
                .selected
                .iter()
                .filter_map(|key| inner.index_by_key.get(key).copied())
                .filter(|idx| !seen.contains(idx))
                .collect();
            remaining.sort_by(|&a, &b| inner.items[a].key.cmp(&inner.items[b].key));
            ordered.extend(remaining);
            ordered
        } else if let Some(cursor) = &inner.cursor {
            inner
                .index_by_key
                .get(cursor)
                .copied()
                .into_iter()
                .collect()
        } else {
            Vec::new()
        };

        if chosen_indices.is_empty() {
            return Err(CoreError::NothingChosen);
        }

        let mut items = Vec::with_capacity(chosen_indices.len());
        let mut display_names = Vec::with_capacity(chosen_indices.len());
        let mut all_missing_original_path = true;
        for idx in chosen_indices {
            let item = &inner.items[idx];
            if item.original_path.is_some() {
                all_missing_original_path = false;
            }
            display_names.push(item.display_name());
            items.push(item.to_ref());
        }
        Ok(CapturedTrashSelection {
            items,
            display_names,
            all_missing_original_path,
        })
    }

    /// Resolve every retained item for `trash.empty`, refusing if the inventory
    /// is unsupported, still loading, stale, truncated, or empty.
    pub(crate) fn resolve_all_for_empty(
        &self,
        pane: PaneSide,
        tab: TabId,
        capture: &TrashCapture,
    ) -> Result<CapturedTrashSelection> {
        let inner = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        ensure_supported(&inner.support)?;
        ensure_capture_matches(&inner, pane, tab, capture)?;
        // Rows shown during a load are not the whole Trash yet.
        if inner.loading {
            return Err(CoreError::StaleInventory);
        }
        if inner.truncated {
            return Err(CoreError::InventoryTruncated {
                retained: inner.items.len(),
                total_seen: inner.total_seen,
            });
        }
        if inner.items.is_empty() {
            return Err(CoreError::NothingChosen);
        }
        let mut ordered: Vec<usize> = (0..inner.items.len()).collect();
        ordered.sort_by(|&a, &b| {
            compare_trash_items(
                &inner.items[a],
                &inner.cached_text[a],
                &inner.items[b],
                &inner.cached_text[b],
                inner.sort,
            )
        });
        let mut items = Vec::with_capacity(ordered.len());
        let mut display_names = Vec::with_capacity(ordered.len());
        let mut all_missing_original_path = true;
        for idx in ordered {
            let item = &inner.items[idx];
            if item.original_path.is_some() {
                all_missing_original_path = false;
            }
            display_names.push(item.display_name());
            items.push(item.to_ref());
        }
        Ok(CapturedTrashSelection {
            items,
            display_names,
            all_missing_original_path,
        })
    }
}

impl Drop for TrashSession {
    fn drop(&mut self) {
        let cancel = self.cancel.lock().unwrap_or_else(PoisonError::into_inner);
        cancel.store(true, AtomicOrdering::Release);
    }
}

fn route_still_live(liveness: &Weak<AtomicU64>, expected_route_gen: u64) -> bool {
    liveness
        .upgrade()
        .is_some_and(|gen| gen.load(AtomicOrdering::Acquire) == expected_route_gen)
}

fn ensure_supported(support: &TrashPlatformSupport) -> Result<()> {
    match support {
        TrashPlatformSupport::Supported => Ok(()),
        TrashPlatformSupport::Unsupported { reason, .. } => Err(CoreError::TrashUnsupported {
            reason: reason.clone(),
        }),
    }
}

fn ensure_capture_matches(
    inner: &TrashSessionInner,
    pane: PaneSide,
    tab: TabId,
    capture: &TrashCapture,
) -> Result<()> {
    if capture.pane != pane
        || capture.tab != tab
        || capture.inventory_generation != inner.inventory_generation
        || capture.selection_revision != inner.selection_revision
    {
        return Err(CoreError::StaleInventory);
    }
    Ok(())
}

fn matches_trash_filter(text: &CachedTrashText, needle_lower: &str) -> bool {
    if text.name_lower.contains(needle_lower) {
        return true;
    }
    text.original_path_lower
        .as_deref()
        .is_some_and(|path| path.contains(needle_lower))
}

fn compare_optional<T: ?Sized>(
    a: Option<&T>,
    b: Option<&T>,
    descending: bool,
    cmp: impl Fn(&T, &T) -> Ordering,
) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => {
            let ord = cmp(va, vb);
            if descending {
                ord.reverse()
            } else {
                ord
            }
        }
        // Unknown values always sort last regardless of direction.
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn compare_trash_items(
    a: &TrashInventoryItem,
    ta: &CachedTrashText,
    b: &TrashInventoryItem,
    tb: &CachedTrashText,
    sort: TrashSort,
) -> Ordering {
    let primary = match sort.field {
        TrashSortField::DeletedAt => compare_optional(
            a.deleted_at_secs.as_ref(),
            b.deleted_at_secs.as_ref(),
            sort.descending,
            Ord::cmp,
        ),
        TrashSortField::Size => compare_optional(
            a.size_bytes.as_ref(),
            b.size_bytes.as_ref(),
            sort.descending,
            Ord::cmp,
        ),
        TrashSortField::OriginalLocation => {
            let oa = ta
                .original_path_lower
                .as_deref()
                .zip(ta.original_path.as_deref());
            let ob = tb
                .original_path_lower
                .as_deref()
                .zip(tb.original_path.as_deref());
            compare_optional(oa.as_ref(), ob.as_ref(), sort.descending, |la, lb| {
                la.0.cmp(lb.0).then_with(|| la.1.cmp(lb.1))
            })
        }
        TrashSortField::Name => {
            let ord = ta
                .name_lower
                .cmp(&tb.name_lower)
                .then_with(|| ta.name.cmp(&tb.name));
            if sort.descending {
                ord.reverse()
            } else {
                ord
            }
        }
    };
    primary.then_with(|| a.key.as_str().cmp(b.key.as_str()))
}

fn to_api_item_kind(kind: TrashItemKind) -> ApiTrashItemKind {
    match kind {
        TrashItemKind::File => ApiTrashItemKind::File,
        TrashItemKind::Directory => ApiTrashItemKind::Directory,
        TrashItemKind::Symlink => ApiTrashItemKind::Symlink,
        TrashItemKind::Other => ApiTrashItemKind::Other,
    }
}

fn to_api_source_state(state: TrashSourceState) -> ApiTrashSourceState {
    match state {
        TrashSourceState::Complete => ApiTrashSourceState::Complete,
        TrashSourceState::Partial => ApiTrashSourceState::Partial,
        TrashSourceState::TimedOut => ApiTrashSourceState::TimedOut,
        TrashSourceState::Unreadable => ApiTrashSourceState::Unreadable,
        TrashSourceState::NotChecked => ApiTrashSourceState::NotChecked,
    }
}

fn to_api_source_status(status: TrashSourceStatus) -> ApiTrashSourceStatus {
    ApiTrashSourceStatus {
        id: status.id,
        label: status.label,
        state: to_api_source_state(status.state),
        detail: status
            .detail
            .map(|d| crate::error::sanitize_display_text(&d)),
        orphan_info_count: status.orphan_info_count,
        malformed_count: status.malformed_count,
    }
}

fn to_api_trash_row(item: &TrashInventoryItem, selected: bool) -> TrashRow {
    TrashRow {
        key: item.key.as_str().to_owned(),
        name: crate::error::sanitize_display_text(&item.display_name()),
        original_location: item
            .display_original_path()
            .map(|path| crate::error::sanitize_display_text(&path)),
        deleted_at_secs: item.deleted_at_secs,
        size_bytes: item.size_bytes,
        kind: to_api_item_kind(item.kind),
        source_id: item.source_id.clone(),
        source_label: item.source_label.clone(),
        can_restore_original: item.original_path.is_some(),
        selected,
    }
}
