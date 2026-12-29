//! Exact trash receipts and identity-checked restore logic.

#[cfg(target_os = "linux")]
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

#[cfg(target_os = "linux")]
use super::NativeTrashUndoPolicy;

pub(super) const TRASH_RECEIPT_VERSION: u16 = 1;

/// An opaque, portable handle for restoring one exact trash item.
///
/// Callers may serialize this value and inspect its safe metadata. Backend
/// identity remains private to this module, and receipts can only be created
/// by a successful [`super::Trash::move_to_trash`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashReceipt {
    pub(super) version: u16,
    pub(super) original_path: PathBuf,
    pub(super) original_path_wire: OsStringWire,
    pub(super) backend: ReceiptBackend,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ReceiptBackend {
    Fake {
        backend_id: u64,
        item_id: u64,
        deleted_at_secs: Option<i64>,
    },
    #[cfg(target_os = "linux")]
    Native(NativeTrashReceipt),
    #[cfg(windows)]
    Windows(WindowsTrashReceipt),
    Unsupported {
        backend: String,
        identity: String,
    },
}

#[derive(Serialize, Deserialize)]
struct TrashReceiptWire {
    version: u16,
    original_path: OsStringWire,
    backend: String,
    identity: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "encoding", content = "units")]
pub enum OsStringWire {
    #[serde(rename = "unix-bytes")]
    UnixBytes(Vec<u8>),
    #[serde(rename = "windows-wide")]
    WindowsWide(Vec<u16>),
    #[serde(rename = "utf8")]
    Utf8(String),
}

impl OsStringWire {
    pub fn from_current(value: &std::ffi::OsStr) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;

            Self::UnixBytes(value.as_bytes().to_vec())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;

            Self::WindowsWide(value.encode_wide().collect())
        }
        #[cfg(not(any(unix, windows)))]
        {
            Self::Utf8(value.to_string_lossy().into_owned())
        }
    }

    pub fn to_current(&self) -> Option<std::ffi::OsString> {
        match self {
            #[cfg(unix)]
            Self::UnixBytes(bytes) => {
                use std::os::unix::ffi::OsStringExt;

                Some(std::ffi::OsString::from_vec(bytes.clone()))
            }
            #[cfg(not(unix))]
            Self::UnixBytes(_) => None,
            #[cfg(windows)]
            Self::WindowsWide(units) => {
                use std::os::windows::ffi::OsStringExt;

                Some(std::ffi::OsString::from_wide(units))
            }
            #[cfg(not(windows))]
            Self::WindowsWide(_) => None,
            Self::Utf8(value) => Some(value.into()),
        }
    }

    pub fn display_lossy(&self) -> String {
        match self {
            Self::UnixBytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            Self::WindowsWide(units) => String::from_utf16_lossy(units),
            Self::Utf8(value) => value.clone(),
        }
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum NativeTrashPlatform {
    Freedesktop,
}

#[cfg(target_os = "linux")]
impl NativeTrashPlatform {
    pub(super) fn current() -> Self {
        Self::Freedesktop
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NativeTrashReceipt {
    pub(super) platform: NativeTrashPlatform,
    pub(super) id: std::ffi::OsString,
    pub(super) name: std::ffi::OsString,
    pub(super) original_parent: PathBuf,
    pub(super) time_deleted: i64,
    pub(super) raw_deleted_at: Option<String>,
}

#[cfg(target_os = "linux")]
impl NativeTrashReceipt {
    pub(super) fn from_item(platform: NativeTrashPlatform, item: &trash::TrashItem) -> Self {
        let raw_deleted_at = fs::read(Path::new(&item.id))
            .ok()
            .and_then(|bytes| super::linux::extract_raw_deletion_date(&bytes));
        Self {
            platform,
            id: item.id.clone(),
            name: item.name.clone(),
            original_parent: item.original_parent.clone(),
            time_deleted: item.time_deleted,
            raw_deleted_at,
        }
    }

    pub(super) fn original_path(&self) -> PathBuf {
        self.original_parent.join(&self.name)
    }

    #[cfg(test)]
    pub(super) fn matches_item(&self, item: &trash::TrashItem) -> bool {
        self.id == item.id
            && self.name == item.name
            && self.original_parent == item.original_parent
            && self.time_deleted == item.time_deleted
    }
}

#[cfg(target_os = "linux")]
#[derive(Serialize, Deserialize)]
struct NativeTrashReceiptWire {
    platform: NativeTrashPlatform,
    id: OsStringWire,
    name: OsStringWire,
    original_parent: OsStringWire,
    time_deleted: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    raw_deleted_at: Option<String>,
}

#[cfg(target_os = "linux")]
impl NativeTrashReceiptWire {
    fn from_receipt(receipt: &NativeTrashReceipt) -> Self {
        Self {
            platform: receipt.platform,
            id: OsStringWire::from_current(&receipt.id),
            name: OsStringWire::from_current(&receipt.name),
            original_parent: OsStringWire::from_current(receipt.original_parent.as_os_str()),
            time_deleted: receipt.time_deleted,
            raw_deleted_at: receipt.raw_deleted_at.clone(),
        }
    }

    fn into_receipt(self) -> Option<NativeTrashReceipt> {
        if self.platform != NativeTrashPlatform::current() {
            return None;
        }
        Some(NativeTrashReceipt {
            platform: self.platform,
            id: self.id.to_current()?,
            name: self.name.to_current()?,
            original_parent: PathBuf::from(self.original_parent.to_current()?),
            time_deleted: self.time_deleted,
            raw_deleted_at: self.raw_deleted_at,
        })
    }
}

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum WindowsTrashPlatform {
    WindowsRecycleBin,
}

#[cfg(windows)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WindowsTrashReceipt {
    pub(super) parsing_name: std::ffi::OsString,
    pub(super) native_name: std::ffi::OsString,
    pub(super) recycle_original_path: PathBuf,
    pub(super) deleted_at_secs: Option<i64>,
    pub(super) raw_deleted_at: Option<String>,
}

#[cfg(windows)]
#[derive(Serialize, Deserialize)]
struct WindowsTrashReceiptWire {
    platform: WindowsTrashPlatform,
    parsing_name: OsStringWire,
    native_name: OsStringWire,
    recycle_original_path: OsStringWire,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deleted_at_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    raw_deleted_at: Option<String>,
}

#[cfg(windows)]
impl WindowsTrashReceiptWire {
    fn from_receipt(receipt: &WindowsTrashReceipt) -> Self {
        Self {
            platform: WindowsTrashPlatform::WindowsRecycleBin,
            parsing_name: OsStringWire::from_current(&receipt.parsing_name),
            native_name: OsStringWire::from_current(&receipt.native_name),
            recycle_original_path: OsStringWire::from_current(
                receipt.recycle_original_path.as_os_str(),
            ),
            deleted_at_secs: receipt.deleted_at_secs,
            raw_deleted_at: receipt.raw_deleted_at.clone(),
        }
    }

    fn into_receipt(self) -> Option<WindowsTrashReceipt> {
        let WindowsTrashPlatform::WindowsRecycleBin = self.platform;
        let parsing_name = self.parsing_name.to_current()?;
        let native_name = self.native_name.to_current()?;
        let recycle_original_path = PathBuf::from(self.recycle_original_path.to_current()?);
        if parsing_name.is_empty()
            || native_name.is_empty()
            || recycle_original_path.as_os_str().is_empty()
        {
            return None;
        }
        Some(WindowsTrashReceipt {
            parsing_name,
            native_name,
            recycle_original_path,
            deleted_at_secs: self.deleted_at_secs,
            raw_deleted_at: self.raw_deleted_at,
        })
    }
}

impl TrashReceipt {
    pub(super) fn fake(
        original_path: PathBuf,
        backend_id: u64,
        item_id: u64,
        deleted_at_secs: Option<i64>,
    ) -> Self {
        Self {
            version: TRASH_RECEIPT_VERSION,
            original_path_wire: OsStringWire::from_current(original_path.as_os_str()),
            original_path,
            backend: ReceiptBackend::Fake {
                backend_id,
                item_id,
                deleted_at_secs,
            },
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn native(original_path: PathBuf, receipt: NativeTrashReceipt) -> Self {
        Self {
            version: TRASH_RECEIPT_VERSION,
            original_path_wire: OsStringWire::from_current(original_path.as_os_str()),
            original_path,
            backend: ReceiptBackend::Native(receipt),
        }
    }

    #[cfg(windows)]
    pub(super) fn windows(original_path: PathBuf, receipt: WindowsTrashReceipt) -> Self {
        Self {
            version: TRASH_RECEIPT_VERSION,
            original_path_wire: OsStringWire::from_current(original_path.as_os_str()),
            original_path,
            backend: ReceiptBackend::Windows(receipt),
        }
    }

    /// Receipt schema version.
    pub fn version(&self) -> u16 {
        self.version
    }

    /// Exact original location recorded when the item moved to trash.
    pub fn original_path(&self) -> &Path {
        &self.original_path
    }
}

impl Serialize for TrashReceipt {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let (backend, identity) = match &self.backend {
            ReceiptBackend::Fake {
                backend_id,
                item_id,
                deleted_at_secs,
            } => {
                let id = match deleted_at_secs {
                    Some(ts) => format!("{backend_id}:{item_id}:{ts}"),
                    None => format!("{backend_id}:{item_id}"),
                };
                ("fake".to_string(), id)
            }
            #[cfg(target_os = "linux")]
            ReceiptBackend::Native(receipt) => {
                let wire = NativeTrashReceiptWire::from_receipt(receipt);
                let identity = serde_json::to_string(&wire).map_err(serde::ser::Error::custom)?;
                ("os-trash".to_string(), identity)
            }
            #[cfg(windows)]
            ReceiptBackend::Windows(receipt) => {
                let wire = WindowsTrashReceiptWire::from_receipt(receipt);
                let identity = serde_json::to_string(&wire).map_err(serde::ser::Error::custom)?;
                ("os-trash".to_string(), identity)
            }
            ReceiptBackend::Unsupported { backend, identity } => {
                (backend.clone(), identity.clone())
            }
        };
        TrashReceiptWire {
            version: self.version,
            original_path: self.original_path_wire.clone(),
            backend,
            identity,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TrashReceipt {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = TrashReceiptWire::deserialize(deserializer)?;
        if wire.version != TRASH_RECEIPT_VERSION {
            return Err(serde::de::Error::custom(format!(
                "unsupported trash receipt version {}; expected {}",
                wire.version, TRASH_RECEIPT_VERSION
            )));
        }
        let backend = if wire.backend == "fake" {
            let mut parts = wire.identity.splitn(3, ':');
            let Some(backend_id_str) = parts.next() else {
                return Err(serde::de::Error::custom(
                    "invalid fake trash receipt identity",
                ));
            };
            let Some(item_id_str) = parts.next() else {
                return Err(serde::de::Error::custom(
                    "invalid fake trash receipt identity",
                ));
            };
            let backend_id = backend_id_str
                .parse()
                .map_err(|_| serde::de::Error::custom("invalid fake trash backend identity"))?;
            let item_id = item_id_str
                .parse()
                .map_err(|_| serde::de::Error::custom("invalid fake trash item identity"))?;
            let deleted_at_secs = match parts.next() {
                Some(ts) => Some(
                    ts.parse()
                        .map_err(|_| serde::de::Error::custom("invalid fake trash timestamp"))?,
                ),
                None => None,
            };
            ReceiptBackend::Fake {
                backend_id,
                item_id,
                deleted_at_secs,
            }
        } else if wire.backend == "os-trash" {
            #[cfg(target_os = "linux")]
            {
                match serde_json::from_str::<NativeTrashReceiptWire>(&wire.identity)
                    .ok()
                    .and_then(NativeTrashReceiptWire::into_receipt)
                {
                    Some(receipt) => ReceiptBackend::Native(receipt),
                    None => ReceiptBackend::Unsupported {
                        backend: wire.backend.clone(),
                        identity: wire.identity.clone(),
                    },
                }
            }
            #[cfg(windows)]
            {
                match serde_json::from_str::<WindowsTrashReceiptWire>(&wire.identity)
                    .ok()
                    .and_then(WindowsTrashReceiptWire::into_receipt)
                {
                    Some(receipt) => ReceiptBackend::Windows(receipt),
                    None => ReceiptBackend::Unsupported {
                        backend: wire.backend.clone(),
                        identity: wire.identity.clone(),
                    },
                }
            }
            #[cfg(not(any(target_os = "linux", windows)))]
            {
                ReceiptBackend::Unsupported {
                    backend: wire.backend.clone(),
                    identity: wire.identity.clone(),
                }
            }
        } else {
            ReceiptBackend::Unsupported {
                backend: wire.backend.clone(),
                identity: wire.identity.clone(),
            }
        };
        let original_path_wire = wire.original_path;
        let original_path = original_path_wire
            .to_current()
            .map(PathBuf::from)
            .unwrap_or_default();
        Ok(Self {
            version: wire.version,
            original_path,
            original_path_wire,
            backend,
        })
    }
}

/// Failures from restoring an exact trash receipt or trash item.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TrashRestoreError {
    /// Something already occupies the destination path.
    #[error("cannot restore `{path}`: destination path is occupied")]
    Collision {
        /// Occupied destination path.
        path: String,
    },
    /// The receipt or inventory key does not name a current item, or was already spent / replaced.
    #[error("cannot restore `{path}`: item is missing or already spent")]
    MissingOrSpent {
        /// Path recorded by the receipt or item proof.
        path: String,
    },
    /// A path-only lookup found more than one possible trash item.
    #[error("cannot restore `{path}`: multiple trash items share this original path")]
    Ambiguous {
        /// Shared original path.
        path: String,
    },
    /// This backend cannot understand or restore the receipt.
    #[error("cannot restore trash receipt: unsupported ({reason})")]
    UnsupportedReceipt {
        /// Short reason naming the unsupported backend or identity.
        reason: String,
    },
    /// Restoring to the chosen destination would cross file systems where the
    /// platform cannot move atomically without copying.
    #[error("cannot restore `{path}` across volumes: {reason}")]
    CrossVolume {
        /// Destination path that could not be reached without copying.
        path: String,
        /// Actionable explanation (e.g. restore to original location first).
        reason: String,
    },
    /// The original volume or root is unavailable, or the item has no recorded original location.
    #[error("cannot restore `{path}`: original volume or location is unavailable ({reason})")]
    OriginalVolumeUnavailable {
        /// Original path or item name.
        path: String,
        /// Human-readable reason.
        reason: String,
    },
    /// Trash browsing / restore is unsupported on this platform.
    #[error("cannot restore from trash: unsupported ({reason})")]
    Unsupported {
        /// Platform reason (for example macOS requires Finder).
        reason: String,
    },
    /// The backend or operating system refused restoration.
    #[error("cannot restore `{path}`: refused ({reason})")]
    Refused {
        /// Path that could not be restored.
        path: String,
        /// Human-readable refusal reason.
        reason: String,
    },
    /// An IO-class restore failure.
    #[error("cannot restore `{path}`: {reason}")]
    Io {
        /// Path that could not be restored.
        path: String,
        /// Human-readable IO reason.
        reason: String,
    },
}

/// Failures from permanently purging an item from the OS trash.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TrashPurgeError {
    /// The item is already gone, or its identity proof no longer matches.
    #[error("cannot permanently delete `{path}` from trash: item is missing or already spent")]
    MissingOrSpent {
        /// Original path or item name.
        path: String,
    },
    /// Purging from trash is unsupported on this platform.
    #[error("cannot permanently delete from trash: unsupported ({reason})")]
    Unsupported {
        /// Platform reason.
        reason: String,
    },
    /// The backend or operating system refused permanent deletion.
    #[error("cannot permanently delete `{path}` from trash: refused ({reason})")]
    Refused {
        /// Original path or item name.
        path: String,
        /// Human-readable refusal reason.
        reason: String,
    },
    /// An IO-class purge failure.
    #[error("cannot permanently delete `{path}` from trash: {reason}")]
    Io {
        /// Original path or item name.
        path: String,
        /// Human-readable IO reason.
        reason: String,
    },
}

/// Recreate missing parent directories under an existing ancestor on an available volume.
///
/// Returns the list of newly created parent directories (outermost to innermost).
/// RAII rollback guard for missing parent directories created during a restore.
///
/// Automatically removes every newly created empty directory from leaf upward
/// on drop unless [`Self::commit`] is called after the restore settles.
#[derive(Debug, Default)]
pub(super) struct RecreatedParentsGuard(Vec<PathBuf>);

impl RecreatedParentsGuard {
    pub(super) fn empty() -> Self {
        Self(Vec::new())
    }

    pub(super) fn push(&mut self, dir: PathBuf) {
        self.0.push(dir);
    }

    /// Disarm rollback and return the created parent list for [`TrashRestoreOutcome`].
    pub(super) fn commit(mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.0)
    }
}

impl Drop for RecreatedParentsGuard {
    fn drop(&mut self) {
        for dir in self.0.iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Fails with [`TrashRestoreError::OriginalVolumeUnavailable`] when no existing
/// ancestor exists (for example an unmounted volume or missing drive letter).
pub(super) fn create_missing_parents_under_existing_ancestor(
    parent: &Path,
    path_display: &str,
) -> Result<RecreatedParentsGuard, TrashRestoreError> {
    if parent.as_os_str().is_empty() || parent.is_dir() {
        return Ok(RecreatedParentsGuard::empty());
    }
    let mut missing = Vec::new();
    let mut cursor = Some(parent);
    let mut found_existing_ancestor = false;
    while let Some(dir) = cursor {
        match std::fs::symlink_metadata(dir) {
            Ok(meta) => {
                if !meta.is_dir() {
                    return Err(TrashRestoreError::Refused {
                        path: path_display.to_string(),
                        reason: format!(
                            "parent ancestor `{}` exists and is not a directory",
                            dir.display()
                        ),
                    });
                }
                found_existing_ancestor = true;
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                missing.push(dir.to_path_buf());
                cursor = dir.parent();
            }
            Err(err) => {
                return Err(TrashRestoreError::OriginalVolumeUnavailable {
                    path: path_display.to_string(),
                    reason: format!("could not reach `{}`: {err}", dir.display()),
                });
            }
        }
    }
    if !found_existing_ancestor {
        return Err(TrashRestoreError::OriginalVolumeUnavailable {
            path: path_display.to_string(),
            reason: format!("volume or root for `{}` is not available", parent.display()),
        });
    }
    missing.reverse();
    let mut guard = RecreatedParentsGuard::empty();
    for dir in missing {
        match std::fs::create_dir(&dir) {
            Ok(()) => guard.push(dir),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => {}
            Err(err) => {
                // Dropping `guard` automatically cleans up earlier directories created in this loop.
                return Err(TrashRestoreError::Io {
                    path: path_display.to_string(),
                    reason: format!("could not recreate parent `{}`: {err}", dir.display()),
                });
            }
        }
    }
    Ok(guard)
}

pub(super) fn no_replace_destination_occupied(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::AlreadyExists {
        return true;
    }
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(libc::ENOTEMPTY)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

#[cfg(target_os = "linux")]
pub(super) struct FreedesktopTrashPaths {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) info: PathBuf,
    pub(super) data: PathBuf,
}

#[cfg(target_os = "linux")]
pub(super) fn freedesktop_trash_paths(
    item: &trash::TrashItem,
) -> Result<FreedesktopTrashPaths, TrashRestoreError> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::Component;

    let info = PathBuf::from(&item.id);
    let has_only_absolute_normal_components = info
        .components()
        .all(|component| matches!(component, Component::RootDir | Component::Normal(_)));
    let Some(info_dir) = info.parent() else {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason: "native trash receipt ID is not an absolute Freedesktop trashinfo path"
                .to_string(),
        });
    };
    let Some(trash_root) = info_dir.parent() else {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason: "native trash receipt ID has no Freedesktop trash root".to_string(),
        });
    };
    let Some(info_name) = info.file_name() else {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason: "native trash receipt ID has no trashinfo filename".to_string(),
        });
    };
    let suffix = b".trashinfo";
    let Some(data_name) = info_name.as_bytes().strip_suffix(suffix) else {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason: "native trash receipt ID does not end in .trashinfo".to_string(),
        });
    };
    if !info.is_absolute()
        || !has_only_absolute_normal_components
        || info_dir.file_name() != Some(OsStr::new("info"))
        || data_name.is_empty()
    {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason:
                "native trash receipt ID does not have the expected .../info/<name>.trashinfo shape"
                    .to_string(),
        });
    }

    let data = trash_root
        .join("files")
        .join(std::ffi::OsString::from_vec(data_name.to_vec()));
    Ok(FreedesktopTrashPaths { info, data })
}

#[cfg(target_os = "linux")]
pub(super) fn restore_native_receipt_with_policy(
    receipt: &TrashReceipt,
    policy: NativeTrashUndoPolicy,
) -> Result<(), TrashRestoreError> {
    match policy {
        NativeTrashUndoPolicy::ExactReceipt => restore_native_receipt(receipt),
        NativeTrashUndoPolicy::ManualRecovery(reason) => {
            Err(TrashRestoreError::UnsupportedReceipt {
                reason: reason.to_string(),
            })
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn validate_native_receipt_with_policy(
    receipt: &TrashReceipt,
    policy: NativeTrashUndoPolicy,
) -> Result<(), TrashRestoreError> {
    match policy {
        NativeTrashUndoPolicy::ExactReceipt => validate_native_receipt(receipt),
        NativeTrashUndoPolicy::ManualRecovery(reason) => {
            Err(TrashRestoreError::UnsupportedReceipt {
                reason: reason.to_string(),
            })
        }
    }
}

#[cfg(all(target_os = "linux", test))]
pub(super) fn select_native_restore_item(
    receipt: &NativeTrashReceipt,
    inventory: &[trash::TrashItem],
) -> Result<trash::TrashItem, TrashRestoreError> {
    let mut exact_ids = inventory.iter().filter(|item| item.id == receipt.id);
    let Some(item) = exact_ids.next() else {
        return Err(TrashRestoreError::MissingOrSpent {
            path: receipt.original_path().display().to_string(),
        });
    };
    if exact_ids.next().is_some() {
        return Err(TrashRestoreError::Ambiguous {
            path: receipt.original_path().display().to_string(),
        });
    }
    if !receipt.matches_item(item) {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason: "native trash item ID no longer matches the receipt metadata".to_string(),
        });
    }
    Ok(item.clone())
}

#[cfg(all(target_os = "linux", test))]
pub(super) fn restore_selected_native_item_with<BeforePublish, RemoveInfo>(
    item: &trash::TrashItem,
    original_path: &Path,
    before_publish: BeforePublish,
    remove_info: RemoveInfo,
) -> Result<(), TrashRestoreError>
where
    BeforePublish: FnOnce() -> std::io::Result<()>,
    RemoveInfo: FnOnce(&Path) -> std::io::Result<()>,
{
    if item.original_path() != original_path {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason: "native trash item does not match the receipt original path".to_string(),
        });
    }
    let paths = freedesktop_trash_paths(item)?;
    match fs::symlink_metadata(&paths.data) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(TrashRestoreError::MissingOrSpent {
                path: original_path.display().to_string(),
            });
        }
        Err(err) => {
            return Err(TrashRestoreError::Io {
                path: original_path.display().to_string(),
                reason: format!("could not inspect exact trash data: {err}"),
            });
        }
    }
    if let Some(parent) = original_path.parent() {
        fs::create_dir_all(parent).map_err(|err| TrashRestoreError::Io {
            path: original_path.display().to_string(),
            reason: format!("could not create the original parent: {err}"),
        })?;
    }
    before_publish().map_err(|err| TrashRestoreError::Io {
        path: original_path.display().to_string(),
        reason: format!("restore publication hook failed: {err}"),
    })?;

    crate::rename_no_replace(&paths.data, original_path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AlreadyExists
            || err.raw_os_error() == Some(libc::ENOTEMPTY)
        {
            TrashRestoreError::Collision {
                path: original_path.display().to_string(),
            }
        } else {
            TrashRestoreError::Io {
                path: original_path.display().to_string(),
                reason: format!("could not atomically publish exact trash data: {err}"),
            }
        }
    })?;

    match remove_info(&paths.info) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(cleanup_error) => match crate::rename_no_replace(original_path, &paths.data) {
            Ok(()) => Err(TrashRestoreError::Io {
                path: original_path.display().to_string(),
                reason: format!(
                    "could not remove exact trash metadata ({cleanup_error}); restored data was returned to trash for a safe retry"
                ),
            }),
            Err(_) => {
                // Publication has settled at the requested path. Report success
                // so callers consume the receipt instead of retrying against
                // metadata whose data entry could no longer be rolled back.
                Ok(())
            }
        },
    }
}

#[cfg(target_os = "linux")]
fn restore_native_receipt(receipt: &TrashReceipt) -> Result<(), TrashRestoreError> {
    let native = match &receipt.backend {
        ReceiptBackend::Native(native) => native,
        ReceiptBackend::Fake { .. } => {
            return Err(TrashRestoreError::UnsupportedReceipt {
                reason: "receipt belongs to the fake trash backend".to_string(),
            });
        }
        ReceiptBackend::Unsupported { backend, .. } => {
            return Err(TrashRestoreError::UnsupportedReceipt {
                reason: format!("receipt belongs to unsupported `{backend}` backend or platform"),
            });
        }
    };
    if native.platform != NativeTrashPlatform::current() {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason: "native trash receipt belongs to another platform".to_string(),
        });
    }
    if receipt.original_path != native.original_path() {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason: "native trash identity does not match its original path".to_string(),
        });
    }
    super::linux::native::restore_linux_receipt(native).map(|_| ())
}

#[cfg(target_os = "linux")]
fn validate_native_receipt(receipt: &TrashReceipt) -> Result<(), TrashRestoreError> {
    let native = match &receipt.backend {
        ReceiptBackend::Native(native) => native,
        ReceiptBackend::Fake { .. } => {
            return Err(TrashRestoreError::UnsupportedReceipt {
                reason: "receipt belongs to the fake trash backend".to_string(),
            });
        }
        ReceiptBackend::Unsupported { backend, .. } => {
            return Err(TrashRestoreError::UnsupportedReceipt {
                reason: format!("receipt belongs to unsupported `{backend}` backend or platform"),
            });
        }
    };
    if native.platform != NativeTrashPlatform::current()
        || receipt.original_path != native.original_path()
    {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason: "native trash identity does not match its platform and original path"
                .to_string(),
        });
    }
    super::linux::native::validate_restore_linux_receipt(native).map(|_| ())
}

#[cfg(windows)]
pub(super) fn restore_windows_receipt(receipt: &TrashReceipt) -> Result<(), TrashRestoreError> {
    let win = extract_windows_receipt(receipt)?;
    super::windows_recycle::restore_windows_receipt(win, &receipt.original_path).map(|_| ())
}

#[cfg(windows)]
pub(super) fn validate_windows_receipt(receipt: &TrashReceipt) -> Result<(), TrashRestoreError> {
    let win = extract_windows_receipt(receipt)?;
    super::windows_recycle::validate_restore_windows_receipt(win, &receipt.original_path)
        .map(|_| ())
}

#[cfg(windows)]
fn extract_windows_receipt(
    receipt: &TrashReceipt,
) -> Result<&WindowsTrashReceipt, TrashRestoreError> {
    let win = match &receipt.backend {
        ReceiptBackend::Windows(win) => win,
        ReceiptBackend::Fake { .. } => {
            return Err(TrashRestoreError::UnsupportedReceipt {
                reason: "receipt belongs to the fake trash backend".to_string(),
            });
        }
        ReceiptBackend::Unsupported { backend, .. } => {
            return Err(TrashRestoreError::UnsupportedReceipt {
                reason: format!("receipt belongs to unsupported `{backend}` backend or platform"),
            });
        }
    };
    if !super::windows_recycle::same_windows_path(
        &receipt.original_path,
        &win.recycle_original_path,
    ) {
        return Err(TrashRestoreError::UnsupportedReceipt {
            reason: "Windows trash receipt identity does not match its original path".to_string(),
        });
    }
    Ok(win)
}

#[cfg(all(target_os = "linux", test))]
pub(super) fn map_native_restore_error(path: &Path, err: trash::Error) -> TrashRestoreError {
    let path_display = path.display().to_string();
    match err {
        trash::Error::RestoreCollision { path, .. } => TrashRestoreError::Collision {
            path: path.display().to_string(),
        },
        trash::Error::RestoreTwins { path, .. } => TrashRestoreError::Ambiguous {
            path: path.display().to_string(),
        },
        trash::Error::TargetedRoot => TrashRestoreError::Refused {
            path: path_display,
            reason: "native trash refused to restore a filesystem root".to_string(),
        },
        trash::Error::Os { code, description } => TrashRestoreError::Refused {
            path: path_display,
            reason: format!("OS error {code}: {description}"),
        },
        trash::Error::Unknown { description } => TrashRestoreError::Refused {
            path: path_display,
            reason: description,
        },
        trash::Error::CouldNotAccess { target } => TrashRestoreError::Io {
            path: path_display,
            reason: format!("could not access `{target}` while restoring"),
        },
        trash::Error::CanonicalizePath { original } => TrashRestoreError::Io {
            path: path_display,
            reason: format!(
                "could not canonicalize `{}` while restoring",
                original.display()
            ),
        },
        trash::Error::ConvertOsString { .. } => TrashRestoreError::Io {
            path: path_display,
            reason: "native trash could not represent a stored platform string".to_string(),
        },
        #[cfg(all(
            unix,
            not(target_os = "macos"),
            not(target_os = "ios"),
            not(target_os = "android")
        ))]
        trash::Error::FileSystem {
            path: fs_path,
            source,
        } => TrashRestoreError::Io {
            path: path_display,
            reason: format!("{}: {source}", fs_path.display()),
        },
    }
}

#[cfg(test)]
mod unified_restore_tests {
    use std::ffi::OsString;
    use std::fs;
    use std::sync::atomic::AtomicBool;

    use crate::trash::{
        FakeSeedItem, FakeTrash, Trash, TrashEnumerateOptions, TrashInventory,
        TrashInventoryOutcome, TrashMoveOutcome, TrashPurgeError, TrashRestoreError,
        TrashRestoreTarget,
    };

    #[test]
    fn exact_identity_restores_one_of_three_twins_and_second_collides() {
        let dir = tempfile::tempdir().expect("tempdir");
        let original = dir.path().join("twin.txt");
        let trash = FakeTrash::new();

        let key1 = trash.seed_item(
            FakeSeedItem::virtual_file("twin.txt", b"first".to_vec())
                .with_original_path(&original)
                .with_deleted_at(100),
        );
        let key2 = trash.seed_item(
            FakeSeedItem::virtual_file("twin.txt", b"second".to_vec())
                .with_original_path(&original)
                .with_deleted_at(200),
        );
        let key3 = trash.seed_item(
            FakeSeedItem::virtual_file("twin.txt", b"third".to_vec())
                .with_original_path(&original)
                .with_deleted_at(300),
        );

        let inv = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .unwrap()
        {
            TrashInventoryOutcome::Supported(inv) => inv,
            _ => panic!("expected supported"),
        };
        let ref1 = inv.items.iter().find(|i| i.key == key1).unwrap().to_ref();
        let ref2 = inv.items.iter().find(|i| i.key == key2).unwrap().to_ref();

        // Restore twin #2 while path is free.
        let outcome = trash
            .restore_item(&ref2, &TrashRestoreTarget::OriginalPath)
            .expect("restore second twin");
        assert_eq!(outcome.restored_path, original);
        assert_eq!(fs::read(&original).unwrap(), b"second");

        // Twin #1 and #3 remain in trash.
        let remaining = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .unwrap()
        {
            TrashInventoryOutcome::Supported(inv) => inv,
            _ => panic!("expected supported"),
        };
        assert_eq!(remaining.items.len(), 2);
        assert!(remaining.items.iter().any(|i| i.key == key1));
        assert!(remaining.items.iter().any(|i| i.key == key3));

        // Restoring twin #1 to the now-occupied original path collides without touching occupant.
        let err = trash
            .restore_item(&ref1, &TrashRestoreTarget::OriginalPath)
            .expect_err("occupied original path must collide");
        assert!(matches!(err, TrashRestoreError::Collision { .. }));
        assert_eq!(fs::read(&original).unwrap(), b"second");

        // Restoring twin #1 with another name into the same parent succeeds.
        let renamed = trash
            .restore_item(
                &ref1,
                &TrashRestoreTarget::Folder {
                    dir: dir.path().to_path_buf(),
                    file_name: Some(OsString::from("twin (restored).txt")),
                },
            )
            .expect("restore twin #1 with another name");
        assert_eq!(fs::read(&renamed.restored_path).unwrap(), b"first");
        assert_eq!(fs::read(&original).unwrap(), b"second");
    }

    #[test]
    fn changed_item_behind_key_refuses_restore_and_purge_with_missing_or_spent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let original = dir.path().join("doc.txt");
        let trash = FakeTrash::new();

        let key = trash.seed_item(
            FakeSeedItem::virtual_file("doc.txt", b"original-doc".to_vec())
                .with_original_path(&original)
                .with_deleted_at(500),
        );
        let inv = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .unwrap()
        {
            TrashInventoryOutcome::Supported(inv) => inv,
            _ => panic!("expected supported"),
        };
        let stale_ref = inv.items[0].to_ref();

        // Another app restores/replaces the slot behind the same key with a newer item of the same name.
        assert!(trash.replace_item_externally(
            &key,
            FakeSeedItem::virtual_file("doc.txt", b"different-doc".to_vec())
                .with_original_path(&original)
                .with_deleted_at(999),
        ));

        let restore_err = trash
            .restore_item(&stale_ref, &TrashRestoreTarget::OriginalPath)
            .expect_err("changed item behind key must refuse restore");
        assert!(matches!(
            restore_err,
            TrashRestoreError::MissingOrSpent { .. }
        ));
        assert!(!original.exists());

        let purge_err = trash
            .purge_item(&stale_ref)
            .expect_err("changed item behind key must refuse purge");
        assert!(matches!(purge_err, TrashPurgeError::MissingOrSpent { .. }));

        // The replacement item must still be present and untouched.
        let after = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .unwrap()
        {
            TrashInventoryOutcome::Supported(inv) => inv,
            _ => panic!("expected supported"),
        };
        assert_eq!(after.items.len(), 1);
        assert_eq!(after.items[0].deleted_at_secs, Some(999));
    }

    #[test]
    fn receipt_and_inventory_share_one_identity_checked_restore_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("shared-path.txt");
        fs::write(&path, b"shared-bytes").expect("write fixture");
        let trash = FakeTrash::new();

        let TrashMoveOutcome::Restorable(receipt) = trash.move_to_trash(&path).expect("trash file")
        else {
            panic!("expected restorable receipt");
        };
        let inv = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .unwrap()
        {
            TrashInventoryOutcome::Supported(inv) => inv,
            _ => panic!("expected supported"),
        };
        assert_eq!(inv.items.len(), 1);
        let item_key = inv.items[0].key.clone();

        // Replacing the item behind the same key with a different deleted_at invalidates the receipt too.
        assert!(trash.replace_item_externally(
            &item_key,
            FakeSeedItem::virtual_file("shared-path.txt", b"impostor".to_vec())
                .with_original_path(&path)
                .with_deleted_at(999_999),
        ));
        let receipt_err = trash
            .restore(&receipt)
            .expect_err("receipt must fail with MissingOrSpent when item proof changed");
        assert!(
            matches!(receipt_err, TrashRestoreError::MissingOrSpent { .. }),
            "expected MissingOrSpent, got {receipt_err:?}"
        );
        assert!(!path.exists(), "impostor must not be restored");

        // Fresh file: restoring via inventory spends the receipt.
        let path2 = dir.path().join("spent-by-view.txt");
        fs::write(&path2, b"view-restored").expect("write fixture");
        let TrashMoveOutcome::Restorable(receipt2) =
            trash.move_to_trash(&path2).expect("trash file 2")
        else {
            panic!("expected restorable receipt 2");
        };
        let inv2 = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .unwrap()
        {
            TrashInventoryOutcome::Supported(inv) => inv,
            _ => panic!("expected supported"),
        };
        let item2_ref = inv2
            .items
            .iter()
            .find(|i| i.original_path.as_deref() == Some(path2.as_path()))
            .unwrap()
            .to_ref();
        trash
            .restore_item(&item2_ref, &TrashRestoreTarget::OriginalPath)
            .expect("restore via inventory");
        assert_eq!(fs::read(&path2).unwrap(), b"view-restored");

        let spent = trash
            .restore(&receipt2)
            .expect_err("receipt must be spent after inventory restore");
        assert!(matches!(spent, TrashRestoreError::MissingOrSpent { .. }));
    }

    #[test]
    fn restore_recreates_missing_parents_and_reports_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested_parent = dir.path().join("a").join("b");
        let original = nested_parent.join("leaf.txt");
        let trash = FakeTrash::new();

        let key = trash.seed_item(
            FakeSeedItem::virtual_file("leaf.txt", b"deep".to_vec())
                .with_original_path(&original)
                .with_deleted_at(700),
        );
        let inv = match trash
            .list(&TrashEnumerateOptions::default(), &AtomicBool::new(false))
            .unwrap()
        {
            TrashInventoryOutcome::Supported(inv) => inv,
            _ => panic!("expected supported"),
        };
        let item_ref = inv.items.iter().find(|i| i.key == key).unwrap().to_ref();
        let outcome = trash
            .restore_item(&item_ref, &TrashRestoreTarget::OriginalPath)
            .expect("restore should recreate missing parents");
        assert_eq!(outcome.restored_path, original);
        assert_eq!(
            outcome.recreated_parents,
            vec![dir.path().join("a"), nested_parent]
        );
        assert_eq!(fs::read(&original).unwrap(), b"deep");
    }
}
