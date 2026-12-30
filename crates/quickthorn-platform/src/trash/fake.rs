//! In-process test double for the trash and trash-inventory ports.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::inventory::{
    TrashEnumerateOptions, TrashEnumerationOutcome, TrashIdentityProof, TrashInventory,
    TrashInventoryItem, TrashItemKey, TrashItemKind, TrashItemRef, TrashRestoreOutcome,
    TrashRestoreTarget, TrashSourceState, TrashSourceStatus,
};
use super::move_ops::{TrashError, TrashMoveOutcome};
use super::restore::{
    create_missing_parents_under_existing_ancestor, no_replace_destination_occupied,
    ReceiptBackend, RecreatedParentsGuard, TrashPurgeError, TrashReceipt, TrashRestoreError,
};
use super::{Trash, MAX_UNAVAILABLE_REASON_BYTES};

static NEXT_FAKE_BACKEND_ID: AtomicU64 = AtomicU64::new(1);

const DEFAULT_FAKE_SOURCE_ID: &str = "fake-home";
const DEFAULT_FAKE_SOURCE_LABEL: &str = "Trash";
const FAKE_ENUM_BATCH_SIZE: usize = 256;

/// Builder for seeding an item directly into [`FakeTrash`] (for foreign items
/// deleted outside Quickthorn, twins, orphans, hostile names, and stress fixtures).
#[derive(Debug, Clone)]
pub struct FakeSeedItem {
    pub native_name: OsString,
    pub original_path: Option<PathBuf>,
    pub deleted_at_secs: Option<i64>,
    pub raw_deleted_at: Option<String>,
    pub size_bytes: Option<u64>,
    pub kind: TrashItemKind,
    pub source_id: String,
    pub source_label: String,
    pub virtual_bytes: Option<Vec<u8>>,
}

impl FakeSeedItem {
    /// Seed a virtual file (no temp files created on disk until restored).
    pub fn virtual_file(name: impl Into<OsString>, bytes: Vec<u8>) -> Self {
        let len = bytes.len() as u64;
        Self {
            native_name: name.into(),
            original_path: None,
            deleted_at_secs: Some(1_700_000_000),
            raw_deleted_at: None,
            size_bytes: Some(len),
            kind: TrashItemKind::File,
            source_id: DEFAULT_FAKE_SOURCE_ID.to_string(),
            source_label: DEFAULT_FAKE_SOURCE_LABEL.to_string(),
            virtual_bytes: Some(bytes),
        }
    }

    /// Seed a virtual directory.
    pub fn virtual_dir(name: impl Into<OsString>, size_bytes: Option<u64>) -> Self {
        Self {
            native_name: name.into(),
            original_path: None,
            deleted_at_secs: Some(1_700_000_000),
            raw_deleted_at: None,
            size_bytes,
            kind: TrashItemKind::Directory,
            source_id: DEFAULT_FAKE_SOURCE_ID.to_string(),
            source_label: DEFAULT_FAKE_SOURCE_LABEL.to_string(),
            virtual_bytes: None,
        }
    }

    /// Set the item's recorded original path.
    pub fn with_original_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.original_path = Some(path.into());
        self
    }

    /// Mark the item as an orphan with no recorded original path.
    pub fn without_original_path(mut self) -> Self {
        self.original_path = None;
        self
    }

    /// Set the deletion timestamp in UTC unix seconds.
    pub fn with_deleted_at(mut self, secs: i64) -> Self {
        self.deleted_at_secs = Some(secs);
        self.raw_deleted_at = Some(format!("ts:{secs}"));
        self
    }

    /// Mark the deletion timestamp as unknown.
    pub fn with_deleted_at_unknown(mut self) -> Self {
        self.deleted_at_secs = None;
        self.raw_deleted_at = None;
        self
    }

    /// Override the raw platform deletion-date token.
    pub fn with_raw_deleted_at(mut self, raw: impl Into<String>) -> Self {
        self.raw_deleted_at = Some(raw.into());
        self
    }

    /// Override the reported size in bytes (`None` for unknown).
    pub fn with_size(mut self, size_bytes: Option<u64>) -> Self {
        self.size_bytes = size_bytes;
        self
    }

    /// Override the item kind.
    pub fn with_kind(mut self, kind: TrashItemKind) -> Self {
        self.kind = kind;
        self
    }

    /// Override the trash source id and label.
    pub fn with_source(mut self, id: impl Into<String>, label: impl Into<String>) -> Self {
        self.source_id = id.into();
        self.source_label = label.into();
        self
    }
}

/// Filesystem-backed and virtual-seedable trash double for tests: atomically
/// stages moved entries in a private sibling directory, serves a seedable
/// inventory, and executes identity-checked restore, restore-to, and purge.
#[derive(Debug)]
pub struct FakeTrash {
    pub(super) inner: Mutex<FakeTrashState>,
    backend_id: u64,
    receipt_mode: FakeReceiptMode,
    unsupported_reason: Option<String>,
    inventory_reads: AtomicU64,
    restore_calls: AtomicU64,
    purge_calls: AtomicU64,
}

#[derive(Debug)]
enum FakeReceiptMode {
    Exact,
    Unavailable(String),
}

struct EnumerateHook(Arc<dyn Fn() + Send + Sync>);

impl std::fmt::Debug for EnumerateHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<enumerate-hook>")
    }
}

#[derive(Debug)]
pub(super) struct FakeTrashState {
    next_item_id: u64,
    clock_secs: i64,
    /// Staged or seeded items, each with exact identity.
    pub(super) staged: Vec<FakeTrashItem>,
    /// Paths that return [`TrashError::Refused`] without deleting.
    refuse: Vec<PathBuf>,
    /// Folders reported by [`Trash::has_no_trash`].
    no_trash: Vec<PathBuf>,
    /// Configured source statuses returned by inventory enumeration.
    sources: Vec<TrashSourceStatus>,
    /// Injected restore errors keyed by item key.
    injected_restore_errors: HashMap<TrashItemKey, TrashRestoreError>,
    /// Injected purge errors keyed by item key.
    injected_purge_errors: HashMap<TrashItemKey, TrashPurgeError>,
    /// Optional synchronization hook called outside the lock during enumeration.
    enumerate_hook: Option<EnumerateHook>,
}

#[derive(Debug)]
pub(super) enum FakePayload {
    StagedDisk {
        storage_dir: PathBuf,
        storage_path: PathBuf,
    },
    Virtual {
        bytes: Option<Vec<u8>>,
    },
}

#[derive(Debug)]
pub(super) struct FakeTrashItem {
    pub(super) item_id: u64,
    pub(super) key: TrashItemKey,
    pub(super) native_name: OsString,
    pub(super) original_path: Option<PathBuf>,
    pub(super) deleted_at_secs: Option<i64>,
    pub(super) raw_deleted_at: Option<String>,
    pub(super) size_bytes: Option<u64>,
    pub(super) kind: TrashItemKind,
    pub(super) source_id: String,
    pub(super) source_label: String,
    pub(super) payload: FakePayload,
}

impl FakeTrashItem {
    #[cfg(test)]
    pub(super) fn storage_dir(&self) -> Option<&PathBuf> {
        match &self.payload {
            FakePayload::StagedDisk { storage_dir, .. } => Some(storage_dir),
            FakePayload::Virtual { .. } => None,
        }
    }

    fn proof(&self) -> TrashIdentityProof {
        TrashIdentityProof::from_native(
            &self.native_name,
            self.original_path.as_deref(),
            self.deleted_at_secs,
            self.raw_deleted_at.clone(),
        )
    }

    fn to_inventory_item(&self) -> TrashInventoryItem {
        TrashInventoryItem {
            key: self.key.clone(),
            native_name: self.native_name.clone(),
            original_path: self.original_path.clone(),
            deleted_at_secs: self.deleted_at_secs,
            raw_deleted_at: self.raw_deleted_at.clone(),
            size_bytes: self.size_bytes,
            kind: self.kind,
            source_id: self.source_id.clone(),
            source_label: self.source_label.clone(),
        }
    }
}

impl Default for FakeTrash {
    fn default() -> Self {
        Self {
            inner: Mutex::new(FakeTrashState::default()),
            backend_id: NEXT_FAKE_BACKEND_ID.fetch_add(1, Ordering::Relaxed),
            receipt_mode: FakeReceiptMode::Exact,
            unsupported_reason: None,
            inventory_reads: AtomicU64::new(0),
            restore_calls: AtomicU64::new(0),
            purge_calls: AtomicU64::new(0),
        }
    }
}

impl Default for FakeTrashState {
    fn default() -> Self {
        Self {
            next_item_id: 1,
            clock_secs: 1_700_000_000,
            staged: Vec::new(),
            refuse: Vec::new(),
            no_trash: Vec::new(),
            sources: Vec::new(),
            injected_restore_errors: HashMap::new(),
            injected_purge_errors: HashMap::new(),
            enumerate_hook: None,
        }
    }
}

impl FakeTrash {
    /// Empty fake with no refused paths and no recorded moves.
    pub fn new() -> Self {
        Self::default()
    }

    /// Empty fake with a caller-chosen backend id so deterministic fixtures
    /// produce identical opaque keys across runs.
    pub fn with_backend_id(backend_id: u64) -> Self {
        Self {
            inner: Mutex::new(FakeTrashState::default()),
            backend_id,
            receipt_mode: FakeReceiptMode::Exact,
            unsupported_reason: None,
            inventory_reads: AtomicU64::new(0),
            restore_calls: AtomicU64::new(0),
            purge_calls: AtomicU64::new(0),
        }
    }

    /// Install a synchronization hook invoked during [`TrashInventory::enumerate`]
    /// outside the fake's mutex (useful for testing cancellation and late results).
    pub fn set_enumerate_hook(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.enumerate_hook = hook.map(EnumerateHook);
    }

    /// Fake that moves items successfully but cannot return exact receipts.
    pub fn without_receipts(reason: impl Into<String>) -> Self {
        let mut reason = reason.into();
        while reason.len() > MAX_UNAVAILABLE_REASON_BYTES {
            reason.pop();
        }
        if reason.trim().is_empty() {
            reason = "exact trash item identity is unavailable; recover it from the OS trash"
                .to_string();
        }
        let mut fake = Self::default();
        fake.receipt_mode = FakeReceiptMode::Unavailable(reason);
        fake
    }

    /// Fake whose trash inventory, restore and purge report `Unsupported` with `reason`.
    pub fn unsupported(reason: impl Into<String>) -> Self {
        let mut fake = Self::default();
        fake.unsupported_reason = Some(reason.into());
        fake
    }

    /// Set the fake clock used to timestamp subsequent `move_to_trash` calls.
    pub fn set_clock_secs(&self, unix_secs: i64) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clock_secs = unix_secs;
    }

    /// Number of times [`TrashInventory::enumerate`] was invoked on this fake.
    pub fn inventory_read_count(&self) -> u64 {
        self.inventory_reads.load(Ordering::Relaxed)
    }

    /// Number of times identity-checked restore was invoked on this fake.
    pub fn restore_call_count(&self) -> u64 {
        self.restore_calls.load(Ordering::Relaxed)
    }

    /// Number of times identity-checked purge was invoked on this fake.
    pub fn purge_call_count(&self) -> u64 {
        self.purge_calls.load(Ordering::Relaxed)
    }

    fn key_for_item(&self, item_id: u64) -> TrashItemKey {
        TrashItemKey::v1("fake", &format!("{}:{item_id}", self.backend_id))
    }

    fn parse_key(&self, key: &TrashItemKey) -> Result<(u64, u64), ()> {
        let (backend, payload) = key.parse_v1().ok_or(())?;
        if backend != "fake" {
            return Err(());
        }
        let (bid, iid) = payload.split_once(':').ok_or(())?;
        let backend_id = bid.parse().map_err(|_| ())?;
        let item_id = iid.parse().map_err(|_| ())?;
        Ok((backend_id, item_id))
    }

    /// Seed one item directly into the fake inventory (for example a foreign
    /// item deleted by another app, a twin, or an orphan). Returns its opaque key.
    pub fn seed_item(&self, seed: FakeSeedItem) -> TrashItemKey {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let item_id = guard.next_item_id;
        guard.next_item_id = item_id.saturating_add(1);
        let key = self.key_for_item(item_id);
        let raw_deleted_at = seed
            .raw_deleted_at
            .or_else(|| seed.deleted_at_secs.map(|s| format!("ts:{s}")));
        guard.staged.push(FakeTrashItem {
            item_id,
            key: key.clone(),
            native_name: seed.native_name,
            original_path: seed.original_path,
            deleted_at_secs: seed.deleted_at_secs,
            raw_deleted_at,
            size_bytes: seed.size_bytes,
            kind: seed.kind,
            source_id: seed.source_id,
            source_label: seed.source_label,
            payload: FakePayload::Virtual {
                bytes: seed.virtual_bytes,
            },
        });
        key
    }

    /// Seed many items in a single lock acquisition (used by stress fixtures).
    pub fn seed_many(&self, seeds: impl IntoIterator<Item = FakeSeedItem>) -> Vec<TrashItemKey> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let iter = seeds.into_iter();
        let (lower, _) = iter.size_hint();
        guard.staged.reserve(lower);
        let mut keys = Vec::with_capacity(lower);
        for seed in iter {
            let item_id = guard.next_item_id;
            guard.next_item_id = item_id.saturating_add(1);
            let key = self.key_for_item(item_id);
            let raw_deleted_at = seed
                .raw_deleted_at
                .or_else(|| seed.deleted_at_secs.map(|s| format!("ts:{s}")));
            guard.staged.push(FakeTrashItem {
                item_id,
                key: key.clone(),
                native_name: seed.native_name,
                original_path: seed.original_path,
                deleted_at_secs: seed.deleted_at_secs,
                raw_deleted_at,
                size_bytes: seed.size_bytes,
                kind: seed.kind,
                source_id: seed.source_id,
                source_label: seed.source_label,
                payload: FakePayload::Virtual {
                    bytes: seed.virtual_bytes,
                },
            });
            keys.push(key);
        }
        keys
    }

    /// Add or replace a source status reported by [`TrashInventory::enumerate`].
    pub fn set_source_status(&self, status: TrashSourceStatus) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = guard.sources.iter_mut().find(|s| s.id == status.id) {
            *existing = status;
        } else {
            guard.sources.push(status);
        }
    }

    /// Clear custom source statuses so the default complete source is reported.
    pub fn clear_source_statuses(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.sources.clear();
    }

    /// Inject a one-shot or persistent restore error for `key`.
    pub fn inject_restore_error(&self, key: &TrashItemKey, error: TrashRestoreError) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.injected_restore_errors.insert(key.clone(), error);
    }

    /// Inject a purge error for `key`.
    pub fn inject_purge_error(&self, key: &TrashItemKey, error: TrashPurgeError) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.injected_purge_errors.insert(key.clone(), error);
    }

    /// Simulate another application removing or restoring an item behind `key`.
    pub fn remove_item_externally(&self, key: &TrashItemKey) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(idx) = guard.staged.iter().position(|item| &item.key == key) else {
            return false;
        };
        let removed = guard.staged.remove(idx);
        cleanup_fake_payload(&removed.payload);
        true
    }

    /// Simulate another application replacing the entry behind `key` with a
    /// different identity proof (for testing stale-key `MissingOrSpent`).
    pub fn replace_item_externally(&self, key: &TrashItemKey, replacement: FakeSeedItem) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(existing) = guard.staged.iter_mut().find(|item| &item.key == key) else {
            return false;
        };
        cleanup_fake_payload(&existing.payload);
        existing.native_name = replacement.native_name;
        existing.original_path = replacement.original_path;
        existing.deleted_at_secs = replacement.deleted_at_secs;
        existing.raw_deleted_at = replacement
            .raw_deleted_at
            .or_else(|| replacement.deleted_at_secs.map(|s| format!("ts:{s}")));
        existing.size_bytes = replacement.size_bytes;
        existing.kind = replacement.kind;
        existing.source_id = replacement.source_id;
        existing.source_label = replacement.source_label;
        existing.payload = FakePayload::Virtual {
            bytes: replacement.virtual_bytes,
        };
        true
    }

    /// Configure `path` to be refused on the next [`Trash::move_to_trash`].
    ///
    /// Refusal does not delete and does not record a successful move.
    pub fn refuse_path(&self, path: impl Into<PathBuf>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.refuse.push(path.into());
    }

    /// Make `folder` and everything below it a place without a trash, like a
    /// network share.
    pub fn set_no_trash_in(&self, folder: impl Into<PathBuf>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.no_trash.push(folder.into());
    }

    /// Original paths that were successfully moved, in call order.
    pub fn moved_paths(&self) -> Vec<PathBuf> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .staged
            .iter()
            .filter_map(|item| item.original_path.clone())
            .collect()
    }

    fn create_storage_dir(
        &self,
        original_path: &Path,
        item_id: u64,
    ) -> Result<PathBuf, TrashError> {
        let path_display = original_path.display().to_string();
        let Some(parent) = original_path.parent() else {
            return Err(TrashError::Refused {
                path: path_display,
                reason: "FakeTrash cannot create sibling storage for this path".to_string(),
            });
        };
        let mut attempt = 0_u64;
        loop {
            // Keep the fake's exact restore payload in Quickthorn's reserved staging
            // namespace. LocalProvider excludes this prefix from listings,
            // watches and VFS path resolution, just like a real trash backend
            // keeps its storage outside the browsed directory.
            let storage_dir = parent.join(format!(
                ".quickthorn-staging.fake-trash-{:016x}-{item_id:016x}-{attempt:016x}",
                self.backend_id
            ));
            match fs::create_dir(&storage_dir) {
                Ok(()) => return Ok(storage_dir),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    let Some(next_attempt) = attempt.checked_add(1) else {
                        return Err(TrashError::Refused {
                            path: path_display,
                            reason: "FakeTrash private storage identity space is exhausted"
                                .to_string(),
                        });
                    };
                    attempt = next_attempt;
                }
                Err(err) => {
                    return Err(TrashError::Io {
                        path: path_display,
                        reason: format!("could not create private sibling storage: {err}"),
                    });
                }
            }
        }
    }

    pub(super) fn move_to_trash_with_hook<BeforeMove>(
        &self,
        path: &Path,
        before_move: BeforeMove,
    ) -> Result<TrashMoveOutcome, TrashError>
    where
        BeforeMove: FnOnce() -> std::io::Result<()>,
    {
        let path_display = path.display().to_string();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if guard.refuse.iter().any(|p| p == path) {
            return Err(TrashError::Refused {
                path: path_display,
                reason: "FakeTrash configured to refuse this path".to_string(),
            });
        }

        let item_id = guard.next_item_id;
        let Some(next_item_id) = item_id.checked_add(1) else {
            return Err(TrashError::Refused {
                path: path_display,
                reason: "FakeTrash item identity space is exhausted".to_string(),
            });
        };
        let storage_dir = self.create_storage_dir(path, item_id)?;
        let storage_path = storage_dir.join("entry");
        if let Err(err) = before_move() {
            let _ = fs::remove_dir(&storage_dir);
            return Err(TrashError::Io {
                path: path_display,
                reason: format!("FakeTrash move hook failed: {err}"),
            });
        }
        if let Err(err) = crate::rename_no_replace(path, &storage_path) {
            let _ = fs::remove_dir(&storage_dir);
            return Err(TrashError::Io {
                path: path_display,
                reason: format!("could not atomically stage exact entry: {err}"),
            });
        }

        let (kind, size_bytes) = match fs::symlink_metadata(&storage_path) {
            Ok(meta) => {
                let ft = meta.file_type();
                if ft.is_symlink() {
                    (TrashItemKind::Symlink, Some(meta.len()))
                } else if ft.is_dir() {
                    (TrashItemKind::Directory, None)
                } else if ft.is_file() {
                    (TrashItemKind::File, Some(meta.len()))
                } else {
                    (TrashItemKind::Other, Some(meta.len()))
                }
            }
            Err(_) => (TrashItemKind::Other, None),
        };

        let original_path = path.to_path_buf();
        let native_name = original_path
            .file_name()
            .map(OsString::from)
            .unwrap_or_else(|| original_path.as_os_str().to_os_string());
        let deleted_at = guard.clock_secs;
        guard.clock_secs = deleted_at.saturating_add(1);
        let key = self.key_for_item(item_id);

        guard.next_item_id = next_item_id;
        guard.staged.push(FakeTrashItem {
            item_id,
            key,
            native_name,
            original_path: Some(original_path.clone()),
            deleted_at_secs: Some(deleted_at),
            raw_deleted_at: Some(format!("ts:{deleted_at}")),
            size_bytes,
            kind,
            source_id: DEFAULT_FAKE_SOURCE_ID.to_string(),
            source_label: DEFAULT_FAKE_SOURCE_LABEL.to_string(),
            payload: FakePayload::StagedDisk {
                storage_dir,
                storage_path,
            },
        });
        Ok(match &self.receipt_mode {
            FakeReceiptMode::Exact => TrashMoveOutcome::Restorable(TrashReceipt::fake(
                original_path,
                self.backend_id,
                item_id,
                Some(deleted_at),
            )),
            FakeReceiptMode::Unavailable(reason) => TrashMoveOutcome::MovedWithoutReceipt {
                reason: reason.clone(),
            },
        })
    }

    /// Put a uniquely matching trashed path back at its original location.
    ///
    /// This compatibility helper refuses when more than one staged item has
    /// the same original path. New code should keep the exact [`TrashReceipt`]
    /// or [`TrashItemRef`] and call [`Trash::restore`] / [`Trash::restore_item`].
    ///
    /// # Errors
    ///
    /// A typed [`TrashRestoreError`] if the path is absent, ambiguous,
    /// occupied, or cannot be written.
    pub fn restore_path(&self, path: &Path) -> Result<(), TrashRestoreError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut matches = guard
            .staged
            .iter()
            .enumerate()
            .filter(|(_, item)| item.original_path.as_deref() == Some(path))
            .map(|(index, _)| index);
        let Some(index) = matches.next() else {
            return Err(TrashRestoreError::MissingOrSpent {
                path: path.display().to_string(),
            });
        };
        if matches.next().is_some() {
            return Err(TrashRestoreError::Ambiguous {
                path: path.display().to_string(),
            });
        }
        Self::restore_index(&mut guard, index, &TrashRestoreTarget::OriginalPath).map(|_| ())
    }

    fn resolve_target_path(
        item: &FakeTrashItem,
        destination: &TrashRestoreTarget,
    ) -> Result<PathBuf, TrashRestoreError> {
        match destination {
            TrashRestoreTarget::OriginalPath => item.original_path.clone().ok_or_else(|| {
                TrashRestoreError::OriginalVolumeUnavailable {
                    path: item.native_name.to_string_lossy().into_owned(),
                    reason: "item has no recorded original location".to_string(),
                }
            }),
            TrashRestoreTarget::Folder { dir, file_name } => {
                let name = file_name.as_deref().unwrap_or(&item.native_name);
                Ok(dir.join(name))
            }
        }
    }

    fn restore_index(
        state: &mut FakeTrashState,
        index: usize,
        destination: &TrashRestoreTarget,
    ) -> Result<TrashRestoreOutcome, TrashRestoreError> {
        let key = state.staged[index].key.clone();
        if let Some(injected) = state.injected_restore_errors.get(&key).cloned() {
            return Err(injected);
        }
        let target_path = Self::resolve_target_path(&state.staged[index], destination)?;
        let path_display = target_path.display().to_string();

        // Check destination occupancy before creating parents or mutating.
        match fs::symlink_metadata(&target_path) {
            Ok(_) => {
                return Err(TrashRestoreError::Collision { path: path_display });
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(TrashRestoreError::Io {
                    path: path_display,
                    reason: format!("could not inspect restore destination: {err}"),
                });
            }
        }

        let recreated_parents = match target_path.parent() {
            Some(parent) => create_missing_parents_under_existing_ancestor(parent, &path_display)?,
            None => RecreatedParentsGuard::empty(),
        };

        let item = &state.staged[index];
        match &item.payload {
            FakePayload::StagedDisk { storage_path, .. } => {
                match crate::rename_no_replace(storage_path, &target_path) {
                    Ok(()) => {}
                    Err(err) if no_replace_destination_occupied(&err) => {
                        return Err(TrashRestoreError::Collision { path: path_display });
                    }
                    Err(err) => {
                        return Err(TrashRestoreError::Io {
                            path: path_display,
                            reason: format!("could not atomically restore exact entry: {err}"),
                        });
                    }
                }
            }
            FakePayload::Virtual { bytes } => match item.kind {
                TrashItemKind::Directory => match fs::create_dir(&target_path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                        return Err(TrashRestoreError::Collision { path: path_display });
                    }
                    Err(err) => {
                        return Err(TrashRestoreError::Io {
                            path: path_display,
                            reason: format!("could not recreate virtual trashed directory: {err}"),
                        });
                    }
                },
                _ => {
                    let mut file = match fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&target_path)
                    {
                        Ok(f) => f,
                        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                            return Err(TrashRestoreError::Collision { path: path_display });
                        }
                        Err(err) => {
                            return Err(TrashRestoreError::Io {
                                path: path_display,
                                reason: format!("could not restore virtual trashed entry: {err}"),
                            });
                        }
                    };
                    if let Some(data) = bytes {
                        file.write_all(data).map_err(|err| TrashRestoreError::Io {
                            path: path_display.clone(),
                            reason: format!("could not write virtual restored bytes: {err}"),
                        })?;
                    }
                }
            },
        }

        let removed = state.staged.remove(index);
        if let FakePayload::StagedDisk { storage_dir, .. } = removed.payload {
            // The entry has settled at its destination. Empty-directory cleanup
            // is best effort and never turns success into an unsafe retry.
            let _ = fs::remove_dir(&storage_dir);
        }
        Ok(TrashRestoreOutcome {
            restored_path: target_path,
            recreated_parents: recreated_parents.commit(),
        })
    }

    fn find_checked_index(
        &self,
        state: &FakeTrashState,
        item_ref: &TrashItemRef,
    ) -> Result<usize, TrashRestoreError> {
        let path_display = item_ref
            .proof
            .display_original_path()
            .unwrap_or_else(|| item_ref.proof.display_name());
        let Ok((backend_id, item_id)) = self.parse_key(&item_ref.key) else {
            return Err(TrashRestoreError::MissingOrSpent { path: path_display });
        };
        if backend_id != self.backend_id {
            return Err(TrashRestoreError::UnsupportedReceipt {
                reason: "trash item key belongs to a different FakeTrash backend".to_string(),
            });
        }
        let Some(index) = state.staged.iter().position(|item| item.item_id == item_id) else {
            return Err(TrashRestoreError::MissingOrSpent { path: path_display });
        };
        if !state.staged[index].proof().matches(&item_ref.proof) {
            return Err(TrashRestoreError::MissingOrSpent { path: path_display });
        }
        Ok(index)
    }

    fn receipt_to_item_ref(
        &self,
        receipt: &TrashReceipt,
    ) -> Result<TrashItemRef, TrashRestoreError> {
        let (backend_id, item_id, deleted_at_secs) = match receipt.backend {
            ReceiptBackend::Fake {
                backend_id,
                item_id,
                deleted_at_secs,
            } => (backend_id, item_id, deleted_at_secs),
            #[cfg(target_os = "linux")]
            ReceiptBackend::Native(_) => {
                return Err(TrashRestoreError::UnsupportedReceipt {
                    reason: "receipt belongs to the native OS trash backend".to_string(),
                });
            }
            #[cfg(windows)]
            ReceiptBackend::Windows(_) => {
                return Err(TrashRestoreError::UnsupportedReceipt {
                    reason: "receipt belongs to the native OS trash backend".to_string(),
                });
            }
            ReceiptBackend::Unsupported { ref backend, .. } => {
                return Err(TrashRestoreError::UnsupportedReceipt {
                    reason: format!("receipt belongs to `{backend}` backend"),
                });
            }
        };
        if backend_id != self.backend_id {
            return Err(TrashRestoreError::UnsupportedReceipt {
                reason: "receipt belongs to a different FakeTrash backend".to_string(),
            });
        }
        let native_name = receipt
            .original_path
            .file_name()
            .unwrap_or_else(|| receipt.original_path.as_os_str());
        Ok(TrashItemRef {
            key: self.key_for_item(item_id),
            proof: TrashIdentityProof::from_native(
                native_name,
                Some(receipt.original_path.as_path()),
                deleted_at_secs,
                deleted_at_secs.map(|s| format!("ts:{s}")),
            ),
        })
    }
}

fn remove_fake_staged_entry(path: &Path) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_dir() {
        let _ = fs::remove_dir_all(path);
    } else {
        let _ = fs::remove_file(path);
    }
}

fn cleanup_fake_payload(payload: &FakePayload) {
    if let FakePayload::StagedDisk {
        storage_dir,
        storage_path,
    } = payload
    {
        remove_fake_staged_entry(storage_path);
        let _ = fs::remove_dir(storage_dir);
    }
}

impl Drop for FakeTrash {
    fn drop(&mut self) {
        let state = self
            .inner
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for item in state.staged.drain(..) {
            cleanup_fake_payload(&item.payload);
        }
    }
}

impl TrashInventory for FakeTrash {
    fn enumerate(
        &self,
        _options: &TrashEnumerateOptions,
        cancel: &AtomicBool,
        on_batch: &mut dyn FnMut(Vec<TrashInventoryItem>),
    ) -> Result<TrashEnumerationOutcome, TrashError> {
        self.inventory_reads.fetch_add(1, Ordering::Relaxed);
        if let Some(reason) = &self.unsupported_reason {
            return Ok(TrashEnumerationOutcome::Unsupported {
                reason: reason.clone(),
            });
        }
        let (items, sources, hook) = {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let sources = if guard.sources.is_empty() {
                vec![TrashSourceStatus {
                    id: DEFAULT_FAKE_SOURCE_ID.to_string(),
                    label: DEFAULT_FAKE_SOURCE_LABEL.to_string(),
                    state: TrashSourceState::Complete,
                    detail: None,
                    orphan_info_count: 0,
                    malformed_count: 0,
                }]
            } else {
                guard.sources.clone()
            };
            let items: Vec<TrashInventoryItem> = guard
                .staged
                .iter()
                .map(FakeTrashItem::to_inventory_item)
                .collect();
            let hook = guard.enumerate_hook.as_ref().map(|h| Arc::clone(&h.0));
            (items, sources, hook)
        };

        if let Some(hook) = hook {
            hook();
        }

        if cancel.load(Ordering::Relaxed) {
            return Ok(TrashEnumerationOutcome::Supported {
                sources,
                cancelled: true,
            });
        }

        let mut iter = items.into_iter();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Ok(TrashEnumerationOutcome::Supported {
                    sources,
                    cancelled: true,
                });
            }
            let batch: Vec<TrashInventoryItem> = iter.by_ref().take(FAKE_ENUM_BATCH_SIZE).collect();
            if batch.is_empty() {
                break;
            }
            on_batch(batch);
        }

        Ok(TrashEnumerationOutcome::Supported {
            sources,
            cancelled: false,
        })
    }
}

impl Trash for FakeTrash {
    fn has_no_trash(&self, folder: &Path) -> bool {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.no_trash.iter().any(|place| folder.starts_with(place))
    }

    fn move_to_trash(&self, path: &Path) -> Result<TrashMoveOutcome, TrashError> {
        if path
            .parent()
            .is_some_and(|folder| self.has_no_trash(folder))
        {
            return Err(TrashError::Unsupported {
                path: path.display().to_string(),
                reason: "this place has no trash".to_string(),
            });
        }
        self.move_to_trash_with_hook(path, || Ok(()))
    }

    fn restore(&self, receipt: &TrashReceipt) -> Result<(), TrashRestoreError> {
        let item_ref = self.receipt_to_item_ref(receipt)?;
        self.restore_item(&item_ref, &TrashRestoreTarget::OriginalPath)
            .map(|_| ())
    }

    fn validate_restore(&self, receipt: &TrashReceipt) -> Result<(), TrashRestoreError> {
        let item_ref = self.receipt_to_item_ref(receipt)?;
        self.validate_restore_item(&item_ref, &TrashRestoreTarget::OriginalPath)
            .map(|_| ())
    }

    fn restore_item(
        &self,
        item: &TrashItemRef,
        destination: &TrashRestoreTarget,
    ) -> Result<TrashRestoreOutcome, TrashRestoreError> {
        self.restore_calls.fetch_add(1, Ordering::Relaxed);
        if let Some(reason) = &self.unsupported_reason {
            return Err(TrashRestoreError::Unsupported {
                reason: reason.clone(),
            });
        }
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let index = self.find_checked_index(&guard, item)?;
        Self::restore_index(&mut guard, index, destination)
    }

    fn validate_restore_item(
        &self,
        item: &TrashItemRef,
        destination: &TrashRestoreTarget,
    ) -> Result<PathBuf, TrashRestoreError> {
        if let Some(reason) = &self.unsupported_reason {
            return Err(TrashRestoreError::Unsupported {
                reason: reason.clone(),
            });
        }
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let index = self.find_checked_index(&guard, item)?;
        if let Some(injected) = guard.injected_restore_errors.get(&item.key).cloned() {
            return Err(injected);
        }
        let target_path = Self::resolve_target_path(&guard.staged[index], destination)?;
        match fs::symlink_metadata(&target_path) {
            Ok(_) => Err(TrashRestoreError::Collision {
                path: target_path.display().to_string(),
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(target_path),
            Err(error) => Err(TrashRestoreError::Io {
                path: target_path.display().to_string(),
                reason: format!("could not inspect restore destination: {error}"),
            }),
        }
    }

    fn purge_item(&self, item: &TrashItemRef) -> Result<(), TrashPurgeError> {
        self.purge_calls.fetch_add(1, Ordering::Relaxed);
        if let Some(reason) = &self.unsupported_reason {
            return Err(TrashPurgeError::Unsupported {
                reason: reason.clone(),
            });
        }
        let path_display = item
            .proof
            .display_original_path()
            .unwrap_or_else(|| item.proof.display_name());
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let index = match self.find_checked_index(&guard, item) {
            Ok(i) => i,
            Err(TrashRestoreError::UnsupportedReceipt { reason }) => {
                return Err(TrashPurgeError::Refused {
                    path: path_display,
                    reason,
                });
            }
            Err(_) => {
                return Err(TrashPurgeError::MissingOrSpent { path: path_display });
            }
        };
        if let Some(injected) = guard.injected_purge_errors.get(&item.key).cloned() {
            return Err(injected);
        }
        let removed = guard.staged.remove(index);
        cleanup_fake_payload(&removed.payload);
        Ok(())
    }

    fn inventory(&self) -> Option<&dyn TrashInventory> {
        Some(self)
    }
}

#[cfg(test)]
mod inventory_tests {
    use std::ffi::OsString;
    use std::fs;
    use std::sync::atomic::AtomicBool;

    use crate::trash::{
        FakeSeedItem, FakeTrash, Trash, TrashEnumerateOptions, TrashInventory,
        TrashInventoryOutcome, TrashItemKind, TrashPurgeError, TrashRestoreError,
        TrashRestoreTarget, TrashSourceState, TrashSourceStatus,
    };

    #[test]
    fn fake_trash_inventory_serves_seeded_foreign_twins_orphans_sources_and_cancellation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let trash = FakeTrash::new();

        // Seed foreign item (no receipt), twins, orphan (no original path), and custom source statuses.
        let original = dir.path().join("report.txt");
        let twin_a_key = trash.seed_item(
            FakeSeedItem::virtual_file("report.txt", b"twin-a".to_vec())
                .with_original_path(&original)
                .with_deleted_at(1_700_000_100)
                .with_source("home", "Home Trash"),
        );
        let twin_b_key = trash.seed_item(
            FakeSeedItem::virtual_file("report.txt", b"twin-b".to_vec())
                .with_original_path(&original)
                .with_deleted_at(1_700_000_200)
                .with_source("home", "Home Trash"),
        );
        let orphan_key = trash.seed_item(
            FakeSeedItem::virtual_file("orphan.bin", b"orphan-bytes".to_vec())
                .without_original_path()
                .with_deleted_at_unknown()
                .with_source("home", "Home Trash"),
        );
        trash.set_source_status(TrashSourceStatus {
            id: "home".to_string(),
            label: "Home Trash".to_string(),
            state: TrashSourceState::Complete,
            detail: None,
            orphan_info_count: 1,
            malformed_count: 2,
        });
        trash.set_source_status(TrashSourceStatus {
            id: "nfs-share".to_string(),
            label: "/mnt/nfs".to_string(),
            state: TrashSourceState::NotChecked,
            detail: Some("network mount".to_string()),
            orphan_info_count: 0,
            malformed_count: 0,
        });

        assert_ne!(twin_a_key, twin_b_key);
        assert!(twin_a_key.as_str().starts_with("v1:"));
        assert_eq!(trash.inventory_read_count(), 0);

        let cancel = AtomicBool::new(false);
        let outcome = trash
            .list(&TrashEnumerateOptions::default(), &cancel)
            .expect("list fake trash");
        assert_eq!(trash.inventory_read_count(), 1);
        let TrashInventoryOutcome::Supported(inv) = outcome else {
            panic!("expected supported inventory");
        };
        assert_eq!(inv.items.len(), 3);
        assert_eq!(inv.sources.len(), 2);
        assert_eq!(inv.sources[0].malformed_count, 2);
        assert_eq!(inv.sources[1].state, TrashSourceState::NotChecked);

        let orphan = inv
            .items
            .iter()
            .find(|i| i.key == orphan_key)
            .expect("orphan listed");
        assert!(orphan.original_path.is_none());
        assert!(orphan.deleted_at_secs.is_none());
        assert_eq!(orphan.kind, TrashItemKind::File);

        // Pre-cancelled enumeration stops cleanly.
        let cancelled = AtomicBool::new(true);
        let cancelled_out = trash
            .list(&TrashEnumerateOptions::default(), &cancelled)
            .expect("cancelled list");
        let TrashInventoryOutcome::Supported(cancelled_inv) = cancelled_out else {
            panic!("expected supported");
        };
        assert!(cancelled_inv.cancelled);
        assert!(cancelled_inv.items.is_empty());

        // Restore-to into alternate folder works for orphan too.
        let alt_dir = dir.path().join("recovered");
        fs::create_dir(&alt_dir).expect("create alt dir");
        let orphan_ref = orphan.to_ref();
        let restored = trash
            .restore_item(
                &orphan_ref,
                &TrashRestoreTarget::Folder {
                    dir: alt_dir.clone(),
                    file_name: None,
                },
            )
            .expect("restore orphan to alternate folder");
        assert_eq!(restored.restored_path, alt_dir.join("orphan.bin"));
        assert_eq!(fs::read(&restored.restored_path).unwrap(), b"orphan-bytes");

        // Purge one twin leaves the other twin intact.
        let twin_a_ref = inv
            .items
            .iter()
            .find(|i| i.key == twin_a_key)
            .unwrap()
            .to_ref();
        trash.purge_item(&twin_a_ref).expect("purge twin a");
        let after_purge = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .unwrap()
        {
            TrashInventoryOutcome::Supported(s) => s,
            _ => panic!("expected supported"),
        };
        assert_eq!(after_purge.items.len(), 1);
        assert_eq!(after_purge.items[0].key, twin_b_key);

        // Inject CrossVolume, Collision, and Refusal on twin_b.
        let twin_b_ref = after_purge.items[0].to_ref();
        trash.inject_restore_error(
            &twin_b_key,
            TrashRestoreError::CrossVolume {
                path: alt_dir.display().to_string(),
                reason: "cross-device link".to_string(),
            },
        );
        assert!(matches!(
            trash.restore_item(
                &twin_b_ref,
                &TrashRestoreTarget::Folder {
                    dir: alt_dir.clone(),
                    file_name: Some(OsString::from("renamed.txt")),
                },
            ),
            Err(TrashRestoreError::CrossVolume { .. })
        ));

        trash.inject_purge_error(
            &twin_b_key,
            TrashPurgeError::Refused {
                path: original.display().to_string(),
                reason: "injected purge refusal".to_string(),
            },
        );
        assert!(matches!(
            trash.purge_item(&twin_b_ref),
            Err(TrashPurgeError::Refused { .. })
        ));

        // Unsupported mode reports reason honestly.
        let unsupported = FakeTrash::unsupported("macOS Trash requires Finder");
        let u = unsupported
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .expect("unsupported list");
        assert!(matches!(
            u,
            TrashInventoryOutcome::Unsupported { ref reason } if reason.contains("Finder")
        ));
    }
}
