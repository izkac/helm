//! Moving paths into the OS trash / recycle facility.

#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

use thiserror::Error;

use super::restore::TrashReceipt;
#[cfg(target_os = "linux")]
use super::restore::{freedesktop_trash_paths, NativeTrashPlatform, NativeTrashReceipt};
#[cfg(target_os = "linux")]
use super::{LINUX_TRASH_UNDO_RECOVERY_HINT, MAX_UNAVAILABLE_REASON_BYTES};

/// Successful result of moving one item to trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashMoveOutcome {
    /// Quickthorn can restore this exact item by passing the receipt back.
    Restorable(TrashReceipt),
    /// The move succeeded, but exact programmatic restore is unavailable.
    MovedWithoutReceipt {
        /// Short reason suitable for showing to a user or recording in a log.
        reason: String,
    },
}

/// Failures from moving a path into the OS trash / recycle facility.
///
/// Fail-closed: every variant means the path was **not** permanently deleted
/// and should still be present at its original location (callers that need
/// permanent removal use `VfsProvider::delete`).
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TrashError {
    /// The volume or platform cannot trash this path (unsupported API,
    /// network mount without trash, …).
    #[error("cannot trash `{path}`: unsupported ({reason})")]
    Unsupported {
        /// Display form of the path that could not be trashed.
        path: String,
        /// Human-readable reason naming what was unsupported.
        reason: String,
    },

    /// The platform refused the trash (permission denied, policy, …).
    #[error("cannot trash `{path}`: refused ({reason})")]
    Refused {
        /// Display form of the path that was refused.
        path: String,
        /// Human-readable reason for the refusal.
        reason: String,
    },

    /// An IO-class failure while attempting to trash the path.
    #[error("cannot trash `{path}`: {reason}")]
    Io {
        /// Display form of the path that failed.
        path: String,
        /// Human-readable reason (e.g. an `io::Error` message).
        reason: String,
    },
}

#[cfg(target_os = "linux")]
pub(super) fn bounded_unavailable_reason(mut reason: String) -> String {
    while reason.len() > MAX_UNAVAILABLE_REASON_BYTES {
        reason.pop();
    }
    reason
}

/// Trash `paths` with ONE inventory of the trash before and ONE after the
/// whole group. Listing per item made a large trash job quadratic in the
/// trash's size; receipts are still matched per item by original path and
/// held kernel identity ([`discover_native_receipt`]), so sharing the two
/// inventories changes nothing about which candidate each item claims.
#[cfg(target_os = "linux")]
pub(super) fn linux_trash_many(paths: &[PathBuf]) -> Vec<Result<TrashMoveOutcome, TrashError>> {
    type Prepared = (PathBuf, Result<HeldLinuxEntry, String>);
    let prepared: Vec<Result<Prepared, TrashError>> = paths
        .iter()
        .map(|path| {
            let original_path = resolve_native_original_path(path)?;
            if original_path
                .parent()
                .is_some_and(crate::drives::is_on_gvfs_share)
            {
                return Err(TrashError::Unsupported {
                    path: path.display().to_string(),
                    reason: "this network share has no trash".to_string(),
                });
            }
            let held_entry = hold_linux_entry(&original_path);
            Ok((original_path, held_entry))
        })
        .collect();
    let list = || trash::os_limited::list().map_err(|err| err.to_string());
    let before = if prepared.iter().any(Result::is_ok) {
        list()
    } else {
        Ok(Vec::new())
    };
    let moved: Vec<Result<Prepared, TrashError>> = prepared
        .into_iter()
        .zip(paths)
        .map(|(prepared, path)| {
            let prepared = prepared?;
            trash::delete(path).map_err(|err| map_trash_crate_error(path, err))?;
            Ok(prepared)
        })
        .collect();
    let after = if moved.iter().any(Result::is_ok) {
        list()
    } else {
        Ok(Vec::new())
    };

    let after_index = match (&before, &after) {
        (Ok(before_items), Ok(after_items)) => {
            let before_ids: std::collections::HashSet<&std::ffi::OsStr> = before_items
                .iter()
                .map(|item| item.id.as_os_str())
                .collect();
            let mut by_original: std::collections::HashMap<PathBuf, Vec<&trash::TrashItem>> =
                std::collections::HashMap::new();
            for item in after_items {
                if !before_ids.contains(item.id.as_os_str()) {
                    by_original
                        .entry(item.original_path())
                        .or_default()
                        .push(item);
                }
            }
            Some(by_original)
        }
        _ => None,
    };

    moved
        .into_iter()
        .map(|moved| {
            let (original_path, held_entry) = moved?;
            if let Err(err) = &before {
                return Ok(TrashMoveOutcome::MovedWithoutReceipt {
                    reason: bounded_unavailable_reason(format!(
                        "Undo is unavailable here ({err}); {LINUX_TRASH_UNDO_RECOVERY_HINT}"
                    )),
                });
            }
            if let Err(err) = &after {
                return Ok(TrashMoveOutcome::MovedWithoutReceipt {
                    reason: bounded_unavailable_reason(format!(
                        "Undo is unavailable here ({err}); {LINUX_TRASH_UNDO_RECOVERY_HINT}"
                    )),
                });
            }
            let candidates = after_index
                .as_ref()
                .and_then(|map| map.get(&original_path))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            Ok(
                match discover_native_receipt_from_candidates(
                    NativeTrashPlatform::current(),
                    held_entry.as_ref().map_err(String::as_str),
                    candidates,
                ) {
                    Ok(native) => {
                        TrashMoveOutcome::Restorable(TrashReceipt::native(original_path, native))
                    }
                    Err(reason) => TrashMoveOutcome::MovedWithoutReceipt { reason },
                },
            )
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn resolve_native_original_path(path: &Path) -> Result<PathBuf, TrashError> {
    if path.as_os_str().is_empty() {
        return Err(map_trash_crate_error(
            path,
            trash::Error::CanonicalizePath {
                original: path.to_path_buf(),
            },
        ));
    }
    let target = if path.is_relative() {
        std::env::current_dir()
            .map_err(|err| TrashError::Io {
                path: path.display().to_string(),
                reason: format!("could not resolve current directory: {err}"),
            })?
            .join(path)
    } else {
        path.to_path_buf()
    };
    let parent = target
        .parent()
        .ok_or_else(|| map_trash_crate_error(path, trash::Error::TargetedRoot))?;
    let canonical_parent = parent.canonicalize().map_err(|_| {
        map_trash_crate_error(
            path,
            trash::Error::CanonicalizePath {
                original: parent.to_path_buf(),
            },
        )
    })?;
    Ok(match target.file_name() {
        Some(file_name) => canonical_parent.join(file_name),
        None => canonical_parent,
    })
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LinuxEntryIdentity {
    device: u64,
    inode: u64,
    kind: u32,
}

#[cfg(target_os = "linux")]
pub(super) struct HeldLinuxEntry {
    _handle: std::os::fd::OwnedFd,
    identity: LinuxEntryIdentity,
}

#[cfg(target_os = "linux")]
pub(super) fn hold_linux_entry(path: &Path) -> Result<HeldLinuxEntry, String> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;

    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| "source path contains an interior NUL byte".to_string())?;
    // SAFETY: `path` is a live NUL-terminated buffer. O_PATH obtains a stable
    // reference to the directory entry without reading it, while O_NOFOLLOW
    // makes a symlink descriptor refer to the link itself.
    let raw_fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        return Err(format!(
            "could not hold exact source identity: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `open` returned a fresh owned descriptor above.
    let handle = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw_fd) };
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `stat` points to writable storage and `handle` remains live.
    if unsafe { libc::fstat(handle.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(format!(
            "could not inspect held source identity: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: successful `fstat` initialized the full structure.
    let stat = unsafe { stat.assume_init() };
    Ok(HeldLinuxEntry {
        _handle: handle,
        identity: LinuxEntryIdentity {
            device: stat.st_dev,
            inode: stat.st_ino,
            kind: stat.st_mode & libc::S_IFMT,
        },
    })
}

#[cfg(target_os = "linux")]
fn linux_entry_identity(path: &Path) -> Result<LinuxEntryIdentity, String> {
    use std::os::unix::fs::MetadataExt;

    let metadata = std::fs::symlink_metadata(path)
        .map_err(|err| format!("could not inspect candidate trash data: {err}"))?;
    Ok(LinuxEntryIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
        kind: metadata.mode() & libc::S_IFMT,
    })
}

#[cfg(target_os = "linux")]
fn discover_native_receipt_from_candidates(
    platform: NativeTrashPlatform,
    held_entry: Result<&HeldLinuxEntry, &str>,
    candidates: &[&trash::TrashItem],
) -> Result<NativeTrashReceipt, String> {
    let held_entry = held_entry.map_err(|err| {
        bounded_unavailable_reason(format!(
            "Undo is unavailable here ({err}); {LINUX_TRASH_UNDO_RECOVERY_HINT}"
        ))
    })?;
    let mut matched = candidates.iter().copied().filter(|item| {
        let Ok(paths) = freedesktop_trash_paths(item) else {
            return false;
        };
        matches!(
            linux_entry_identity(&paths.data),
            Ok(identity) if identity == held_entry.identity
        )
    });
    let Some(candidate) = matched.next() else {
        return Err(bounded_unavailable_reason(format!(
            "Undo is unavailable here; {LINUX_TRASH_UNDO_RECOVERY_HINT}"
        )));
    };
    if matched.next().is_some() {
        return Err(bounded_unavailable_reason(format!(
            "Undo is unavailable here; {LINUX_TRASH_UNDO_RECOVERY_HINT}"
        )));
    }
    Ok(NativeTrashReceipt::from_item(platform, candidate))
}

#[cfg(all(target_os = "linux", test))]
pub(super) fn discover_native_receipt(
    original_path: &Path,
    platform: NativeTrashPlatform,
    held_entry: Result<&HeldLinuxEntry, &str>,
    before: Result<&[trash::TrashItem], &str>,
    after: Result<&[trash::TrashItem], &str>,
) -> Result<NativeTrashReceipt, String> {
    let before = before.map_err(|err| {
        bounded_unavailable_reason(format!(
            "Undo is unavailable here ({err}); {LINUX_TRASH_UNDO_RECOVERY_HINT}"
        ))
    })?;
    let after = after.map_err(|err| {
        bounded_unavailable_reason(format!(
            "Undo is unavailable here ({err}); {LINUX_TRASH_UNDO_RECOVERY_HINT}"
        ))
    })?;
    let before_ids: std::collections::HashSet<&std::ffi::OsStr> =
        before.iter().map(|item| item.id.as_os_str()).collect();
    let candidates: Vec<&trash::TrashItem> = after
        .iter()
        .filter(|item| {
            item.original_path() == original_path && !before_ids.contains(item.id.as_os_str())
        })
        .collect();
    discover_native_receipt_from_candidates(platform, held_entry, &candidates)
}

/// Map `trash` crate errors into Quickthorn's fail-closed [`TrashError`] variants.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn map_trash_crate_error(path: &Path, err: trash::Error) -> TrashError {
    let path_display = path.display().to_string();
    match err {
        trash::Error::TargetedRoot => TrashError::Refused {
            path: path_display,
            reason: "refusing to trash filesystem root".to_string(),
        },
        trash::Error::CouldNotAccess { target } => TrashError::Io {
            path: path_display,
            reason: format!("could not access `{target}`"),
        },
        trash::Error::CanonicalizePath { original } => TrashError::Io {
            path: path_display,
            reason: format!("could not canonicalize `{}`", original.display()),
        },
        trash::Error::ConvertOsString { .. } => TrashError::Io {
            path: path_display,
            reason: "path contains invalid Unicode for the trash API".to_string(),
        },
        trash::Error::Os { code, description } => TrashError::Refused {
            path: path_display,
            reason: format!("OS error {code}: {description}"),
        },
        trash::Error::Unknown { description } => {
            // Freedesktop often reports missing home/XDG trash or mount
            // discovery failures this way — treat as unsupported volume/API.
            TrashError::Unsupported {
                path: path_display,
                reason: description,
            }
        }
        #[cfg(all(
            unix,
            not(target_os = "macos"),
            not(target_os = "ios"),
            not(target_os = "android")
        ))]
        trash::Error::FileSystem {
            path: fs_path,
            source,
        } => TrashError::Io {
            path: path_display,
            reason: format!("{}: {source}", fs_path.display()),
        },
        // Restore-only variants — should not appear on `delete`, but map
        // closed so we never panic or swallow.
        trash::Error::RestoreCollision { path: collide, .. } => TrashError::Io {
            path: path_display,
            reason: format!("unexpected restore collision at `{}`", collide.display()),
        },
        trash::Error::RestoreTwins { path: twin, .. } => TrashError::Io {
            path: path_display,
            reason: format!("unexpected restore twins at `{}`", twin.display()),
        },
    }
}
