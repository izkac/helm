//! Trash inventory port types and enumeration contracts.
//!
//! `quickthorn-platform` owns OS-specific trash identity. Callers above this crate
//! address trash items only by opaque [`TrashItemKey`] plus their
//! [`TrashIdentityProof`].

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::move_ops::TrashError;
use super::restore::OsStringWire;
use crate::drives::DriveEntry;

/// Default per-source deadline for enumerating a trash source (2 seconds).
pub const DEFAULT_TRASH_SOURCE_DEADLINE: Duration = Duration::from_secs(2);

/// Version prefix for opaque [`TrashItemKey`] strings.
pub const TRASH_ITEM_KEY_VERSION_PREFIX: &str = "v1:";

/// An opaque, versioned key minted by `quickthorn-platform` identifying one trash item.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TrashItemKey(String);

impl TrashItemKey {
    /// Wrap an already versioned key string minted by a platform backend.
    pub fn from_raw(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// Mint a v1 opaque key from a backend tag and backend-private payload.
    pub(super) fn v1(backend: &str, payload: &str) -> Self {
        Self(format!(
            "{TRASH_ITEM_KEY_VERSION_PREFIX}{backend}:{payload}"
        ))
    }

    /// Opaque key string suitable for wire APIs and CLI arguments.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns `true` if this key carries the current v1 prefix.
    pub fn is_valid_v1(&self) -> bool {
        self.0.starts_with(TRASH_ITEM_KEY_VERSION_PREFIX)
            && self.0.len() > TRASH_ITEM_KEY_VERSION_PREFIX.len()
    }

    /// Split a v1 key into `(backend, payload)`.
    pub(super) fn parse_v1(&self) -> Option<(&str, &str)> {
        let rest = self.0.strip_prefix(TRASH_ITEM_KEY_VERSION_PREFIX)?;
        rest.split_once(':')
    }
}

impl std::fmt::Display for TrashItemKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Coarse filesystem kind of a trashed item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrashItemKind {
    File,
    Directory,
    Symlink,
    Other,
}

/// Enumeration status of one trash source (for example home trash or a mount).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrashSourceState {
    Complete,
    Partial,
    TimedOut,
    Unreadable,
    NotChecked,
}

/// Diagnostic summary for one trash source observed during enumeration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashSourceStatus {
    /// Stable source identifier (e.g. `"home"`, mount path, `"windows-recycle-bin"`).
    pub id: String,
    /// Human-facing label for the source.
    pub label: String,
    /// Completion state of reading this source.
    pub state: TrashSourceState,
    /// Optional human-readable detail (e.g. timeout, insecure `.Trash`, network mount).
    pub detail: Option<String>,
    /// Number of `.trashinfo` files without a payload that were skipped.
    pub orphan_info_count: u64,
    /// Number of malformed trash records that were skipped.
    pub malformed_count: u64,
}

/// Identity proof captured when an item is listed or trashed.
///
/// Restore and purge re-read the item behind its key and verify this proof
/// before mutating anything, so a replaced or already-spent item fails closed
/// with `MissingOrSpent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashIdentityProof {
    name: OsStringWire,
    original_path: Option<OsStringWire>,
    /// UTC unix seconds when known, or `None` when unknown/unparsable.
    pub deleted_at_secs: Option<i64>,
    /// Raw platform deletion-date token when present (e.g. freedesktop
    /// `DeletionDate=` or Windows FILETIME ticks) so identity verification
    /// remains immune to local time-zone / DST shifts.
    pub raw_deleted_at: Option<String>,
}

impl TrashIdentityProof {
    /// Build an identity proof from native OS values.
    pub fn from_native(
        name: &OsStr,
        original_path: Option<&Path>,
        deleted_at_secs: Option<i64>,
        raw_deleted_at: Option<String>,
    ) -> Self {
        Self {
            name: OsStringWire::from_current(name),
            original_path: original_path.map(|p| OsStringWire::from_current(p.as_os_str())),
            deleted_at_secs,
            raw_deleted_at,
        }
    }

    /// Native item name on the current OS, if representable.
    pub fn native_name(&self) -> Option<OsString> {
        self.name.to_current()
    }

    /// Lossy display form of the item name.
    pub fn display_name(&self) -> String {
        self.name
            .to_current()
            .map(|os| os.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.name.display_lossy())
    }

    /// Native original path on the current OS, if known and representable.
    pub fn original_path(&self) -> Option<PathBuf> {
        self.original_path
            .as_ref()
            .and_then(OsStringWire::to_current)
            .map(PathBuf::from)
    }

    /// Lossy display form of the original path, if known.
    pub fn display_original_path(&self) -> Option<String> {
        self.original_path.as_ref().map(|wire| {
            wire.to_current()
                .map(|os| {
                    crate::native_names::display_path_text(&os.to_string_lossy()).into_owned()
                })
                .unwrap_or_else(|| wire.display_lossy())
        })
    }

    /// Exact proof comparison used when re-verifying a trash item.
    ///
    /// When either side carries a raw platform deletion-date token, both sides
    /// must carry the exact same raw token — never silently falling back to
    /// converted clock seconds when one side lacks the raw token.
    pub fn matches(&self, other: &Self) -> bool {
        if self.name != other.name || self.original_path != other.original_path {
            return false;
        }
        match (&self.raw_deleted_at, &other.raw_deleted_at) {
            (Some(a), Some(b)) => a == b,
            (None, None) => self.deleted_at_secs == other.deleted_at_secs,
            (Some(_), None) | (None, Some(_)) => false,
        }
    }
}

/// Complete reference to one trash item: opaque platform key plus identity proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashItemRef {
    pub key: TrashItemKey,
    pub proof: TrashIdentityProof,
}

/// One row returned by the platform trash inventory port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashInventoryItem {
    pub key: TrashItemKey,
    pub native_name: OsString,
    pub original_path: Option<PathBuf>,
    pub deleted_at_secs: Option<i64>,
    pub raw_deleted_at: Option<String>,
    pub size_bytes: Option<u64>,
    pub kind: TrashItemKind,
    pub source_id: String,
    pub source_label: String,
}

impl TrashInventoryItem {
    /// Lossy display name suitable for UI presentation (never for addressing).
    pub fn display_name(&self) -> String {
        self.native_name.to_string_lossy().into_owned()
    }

    /// Lossy display form of the original path, if known.
    pub fn display_original_path(&self) -> Option<String> {
        self.original_path
            .as_ref()
            .map(|p| crate::native_names::display_path_text(&p.to_string_lossy()).into_owned())
    }

    /// Build the identity-checked [`TrashItemRef`] for restore or purge.
    pub fn to_ref(&self) -> TrashItemRef {
        TrashItemRef {
            key: self.key.clone(),
            proof: TrashIdentityProof::from_native(
                &self.native_name,
                self.original_path.as_deref(),
                self.deleted_at_secs,
                self.raw_deleted_at.clone(),
            ),
        }
    }
}

/// Where to place a restored trash item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashRestoreTarget {
    /// Restore to the item's recorded original path.
    OriginalPath,
    /// Restore into a captured local destination folder, optionally under a
    /// new filename (used for both `trash.restore_to` and "Restore with another name").
    Folder {
        dir: PathBuf,
        file_name: Option<OsString>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum TrashRestoreTargetWire {
    OriginalPath,
    Folder {
        dir: OsStringWire,
        #[serde(default)]
        file_name: Option<OsStringWire>,
    },
}

impl Serialize for TrashRestoreTarget {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::OriginalPath => TrashRestoreTargetWire::OriginalPath.serialize(serializer),
            Self::Folder { dir, file_name } => TrashRestoreTargetWire::Folder {
                dir: OsStringWire::from_current(dir.as_os_str()),
                file_name: file_name.as_deref().map(OsStringWire::from_current),
            }
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for TrashRestoreTarget {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match TrashRestoreTargetWire::deserialize(deserializer)? {
            TrashRestoreTargetWire::OriginalPath => Ok(Self::OriginalPath),
            TrashRestoreTargetWire::Folder { dir, file_name } => {
                let dir = dir.to_current().map(PathBuf::from).ok_or_else(|| {
                    serde::de::Error::custom(
                        "restore destination directory is not representable on this OS",
                    )
                })?;
                let file_name = match file_name {
                    Some(wire) => Some(wire.to_current().ok_or_else(|| {
                        serde::de::Error::custom(
                            "restore file name is not representable on this OS",
                        )
                    })?),
                    None => None,
                };
                Ok(Self::Folder { dir, file_name })
            }
        }
    }
}

impl TrashRestoreTarget {
    /// Convenience constructor for restoring into a local folder with an optional native filename.
    pub fn folder(dir: impl Into<PathBuf>, file_name: Option<OsString>) -> Self {
        Self::Folder {
            dir: dir.into(),
            file_name,
        }
    }

    /// Extract the native override filename if one was supplied.
    pub fn file_name_native(&self) -> Option<&OsStr> {
        match self {
            Self::OriginalPath => None,
            Self::Folder { file_name, .. } => file_name.as_deref(),
        }
    }
}

/// Successful outcome of restoring one trash item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashRestoreOutcome {
    /// Final OS path where the item now resides.
    pub restored_path: PathBuf,
    /// Missing parent directories created under an existing ancestor on an available volume.
    pub recreated_parents: Vec<PathBuf>,
}

/// Inputs for enumerating the trash without triggering fresh drive probes.
#[derive(Debug, Clone)]
pub struct TrashEnumerateOptions {
    /// Cached drive/mount entries from `DriveCache` (used on Linux to locate
    /// mount topdirs and mark network mounts as `NotChecked`).
    pub drives: Vec<DriveEntry>,
    /// Maximum time budget per trash source.
    pub source_deadline: Duration,
}

impl Default for TrashEnumerateOptions {
    fn default() -> Self {
        Self {
            drives: Vec::new(),
            source_deadline: DEFAULT_TRASH_SOURCE_DEADLINE,
        }
    }
}

/// Summary returned after streaming batches through [`TrashInventory::enumerate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashEnumerationOutcome {
    Supported {
        sources: Vec<TrashSourceStatus>,
        cancelled: bool,
    },
    Unsupported {
        reason: String,
    },
}

/// Collected trash inventory snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrashInventorySnapshot {
    pub items: Vec<TrashInventoryItem>,
    pub sources: Vec<TrashSourceStatus>,
    pub cancelled: bool,
}

/// Outcome of [`TrashInventory::list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashInventoryOutcome {
    Supported(TrashInventorySnapshot),
    Unsupported { reason: String },
}

/// Injectable port for enumerating the current user's OS trash.
///
/// Production uses [`super::OsTrash`]; tests use [`super::FakeTrash`].
pub trait TrashInventory: Send + Sync {
    /// Enumerate trash items in batches, checking `cancel` between batches.
    /// Batches come roughly newest deletion first where that is cheap to know.
    fn enumerate(
        &self,
        options: &TrashEnumerateOptions,
        cancel: &AtomicBool,
        on_batch: &mut dyn FnMut(Vec<TrashInventoryItem>),
    ) -> Result<TrashEnumerationOutcome, TrashError>;

    /// Convenience helper collecting all batches into a [`TrashInventoryOutcome`].
    fn list(
        &self,
        options: &TrashEnumerateOptions,
        cancel: &AtomicBool,
    ) -> Result<TrashInventoryOutcome, TrashError> {
        let mut items = Vec::new();
        match self.enumerate(options, cancel, &mut |batch| items.extend(batch))? {
            TrashEnumerationOutcome::Supported { sources, cancelled } => {
                Ok(TrashInventoryOutcome::Supported(TrashInventorySnapshot {
                    items,
                    sources,
                    cancelled,
                }))
            }
            TrashEnumerationOutcome::Unsupported { reason } => {
                Ok(TrashInventoryOutcome::Unsupported { reason })
            }
        }
    }
}
