use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{fs, io};

#[derive(Debug, Default)]
pub struct CleanupWalk {
    pub bytes: u64,
    pub newest_modified: Option<SystemTime>,
    pub confinement_issues: Vec<String>,
    pub git_trees: Vec<PathBuf>,
    pub git_repository_without_worktree: bool,
    /// Order-independent snapshot of entry names, identities and change metadata.
    /// Filled only by the move-time scan.
    pub change_fingerprint: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum WalkError {
    #[error("The folder is too large to check fully.")]
    Limit,
    #[error("Could not inspect {path}: {source}")]
    Inspect { path: PathBuf, source: io::Error },
    #[error("{path} is in use ({source}).")]
    InUse { path: PathBuf, source: io::Error },
}

type Volume = (u64, Option<u64>);
type Node = (fs::Metadata, Option<Volume>, (u128, i64, i64));

/// Inspect only the candidate and descendants on its original volume and mount.
pub fn walk(folder: &Path, entries: usize, bytes: u64) -> Result<CleanupWalk, WalkError> {
    scan(folder, entries, bytes, false)
}

/// Recheck the tree before a rename, including Windows data-sharing checks.
pub fn walk_for_move(folder: &Path, entries: usize, bytes: u64) -> Result<CleanupWalk, WalkError> {
    scan(folder, entries, bytes, true)
}

/// Check that both entries are plain and on the same volume and mount.
pub fn same_mount(first: &Path, second: &Path) -> io::Result<bool> {
    let (_, first, _) = metadata(first)?;
    let (_, second, _) = metadata(second)?;
    Ok(first.is_some() && first == second)
}

fn scan(
    folder: &Path,
    mut entries: usize,
    bytes: u64,
    for_move: bool,
) -> Result<CleanupWalk, WalkError> {
    let parent = folder
        .parent()
        .ok_or_else(|| inspect_error(folder, io::ErrorKind::InvalidInput.into()))?;
    let (_, volume, _) = metadata(parent).map_err(|error| inspect_error(parent, error))?;
    let Some(volume) = volume else {
        return Err(inspect_error(
            parent,
            io::Error::other("The managed location is a link or reparse point."),
        ));
    };
    let mut pending = vec![folder.to_path_buf()];
    let mut result = CleanupWalk::default();
    while let Some(path) = pending.pop() {
        let relative = path.strip_prefix(folder).unwrap_or(&path);
        let name = if relative.as_os_str().is_empty() {
            Path::new(".")
        } else {
            relative
        };
        let (info, actual, key) = metadata(&path).map_err(|error| inspect_error(name, error))?;
        let Some(actual) = actual else {
            result
                .confinement_issues
                .push(format!("{} is a link or reparse point.", name.display()));
            continue;
        };
        if actual != volume {
            let reason = if actual.0 == volume.0 {
                "a mount point"
            } else {
                "on a different volume"
            };
            result
                .confinement_issues
                .push(format!("{} is {reason}.", name.display()));
            continue;
        }
        let modified = info
            .modified()
            .map_err(|error| inspect_error(name, error))?;
        if for_move {
            let mut entry = DefaultHasher::new();
            (relative, info.file_type(), info.len(), modified, key.0).hash(&mut entry);
            if !relative.as_os_str().is_empty() {
                // Linux's relocation proof can add an xattr to the folder itself.
                (key.1, key.2).hash(&mut entry);
            }
            result.change_fingerprint ^= entry.finish();
            #[cfg(windows)]
            ensure_not_open(&path, name, key.0)?;
        }
        result.newest_modified = result.newest_modified.max(Some(modified));
        if relative.as_os_str().is_empty() && !info.is_dir() {
            return Err(inspect_error(name, io::ErrorKind::NotADirectory.into()));
        }
        let dot_git = path.file_name().is_some_and(is_git_marker);
        if dot_git {
            if !info.is_file() && !info.is_dir() {
                return Err(inspect_error(
                    name,
                    io::Error::other("The Git entry is not a file or directory."),
                ));
            }
            if relative.as_os_str().is_empty() {
                // The working tree is outside this candidate.
                result.git_repository_without_worktree = true;
            } else if let Some(tree) = path.parent() {
                result.git_trees.push(tree.to_path_buf());
            }
        }
        if info.is_dir() {
            // Git data inside a .git directory, such as submodules under
            // .git/modules, belongs to the surrounding working tree.
            let inside_git = relative
                .components()
                .any(|part| is_git_marker(part.as_os_str()));
            let (mut git_head, mut git_objects, mut git_refs) = (false, false, false);
            // Replacement can race read_dir's path reopen. The apply-time checks and rename are authoritative.
            for entry in fs::read_dir(&path).map_err(|error| inspect_error(name, error))? {
                let entry = entry.map_err(|error| inspect_error(name, error))?;
                entries = entries.checked_sub(1).ok_or(WalkError::Limit)?;
                let child = entry.path();
                if !dot_git && !inside_git && !result.git_repository_without_worktree {
                    let file_type = || {
                        entry
                            .file_type()
                            .map_err(|error| inspect_error(&child, error))
                    };
                    match child.file_name().and_then(std::ffi::OsStr::to_str) {
                        Some("HEAD") => git_head = file_type()?.is_file(),
                        Some("objects") => git_objects = file_type()?.is_dir(),
                        Some("refs") => git_refs = file_type()?.is_dir(),
                        _ => {}
                    }
                }
                pending.push(child);
            }
            result.git_repository_without_worktree |= git_head && git_objects && git_refs;
        } else if info.is_file() {
            result.bytes = result
                .bytes
                .checked_add(info.len())
                .filter(|sum| *sum <= bytes)
                .ok_or(WalkError::Limit)?;
        }
    }
    result.git_trees.sort_unstable();
    result.git_trees.dedup();
    result.confinement_issues.sort_unstable();
    Ok(result)
}

fn inspect_error(path: &Path, source: io::Error) -> WalkError {
    WalkError::Inspect {
        path: path.to_path_buf(),
        source,
    }
}

fn is_git_marker(name: &std::ffi::OsStr) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        name.eq_ignore_ascii_case(".git")
    } else {
        name == ".git"
    }
}

// None denotes a link or reparse point. Metadata and volume come from the
// same no-follow handle on Windows.
#[cfg(windows)]
fn metadata(path: &Path) -> io::Result<Node> {
    use crate::fs_no_follow::{node_info, open_node};
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    let handle = open_node(path, false)?;
    let info = handle.metadata()?;
    if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Ok((info, None, (0, 0, 0)));
    }
    let node = node_info(&handle)?;
    Ok((
        info,
        Some((node.volume_serial, None)),
        (node.file_id, node.change_time, 0),
    ))
}

#[cfg(unix)]
fn metadata(path: &Path) -> io::Result<Node> {
    use std::os::unix::fs::MetadataExt;

    let (info, link) = crate::fs_no_follow::metadata(path)?;
    let volume = if link {
        None
    } else {
        Some((info.dev(), mount_id(path)?))
    };
    let key = (u128::from(info.ino()), info.ctime(), info.ctime_nsec());
    Ok((info, volume, key))
}

#[cfg(windows)]
fn ensure_not_open(path: &Path, relative: &Path, expected_id: u128) -> Result<(), WalkError> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_READ_DATA,
    };

    // Attribute-only opens do not participate in Windows read/write sharing.
    // Open for data access without sharing, then close before the folder rename.
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(32 | 33) => WalkError::InUse {
                path: relative.into(),
                source: error,
            },
            _ => inspect_error(relative, error),
        })?;
    let found =
        crate::fs_no_follow::node_info(&file).map_err(|error| inspect_error(relative, error))?;
    if found.file_id != expected_id || found.attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(inspect_error(
            relative,
            io::Error::other("The entry changed during the check."),
        ));
    }
    Ok(())
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn mount_id(path: &Path) -> io::Result<Option<u64>> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the C statx output buffer is valid when initialized to zero.
    let mut stat: libc::statx = unsafe { std::mem::zeroed() };
    // SAFETY: path is NUL-terminated and stat matches the requested output.
    let status = unsafe {
        libc::statx(
            libc::AT_FDCWD,
            path.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
            libc::STATX_MNT_ID,
            &mut stat,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    if stat.stx_mask & libc::STATX_MNT_ID == 0 {
        return Err(io::Error::other(
            "Could not confirm the mount containing this entry.",
        ));
    }
    Ok(Some(stat.stx_mnt_id))
}

#[cfg(all(unix, not(all(target_os = "linux", target_env = "gnu"))))]
fn mount_id(_path: &Path) -> io::Result<Option<u64>> {
    Ok(None)
}

#[cfg(not(any(windows, unix)))]
fn metadata(_path: &Path) -> io::Result<Node> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, any(windows, unix)))]
mod tests;
use std::hash::{DefaultHasher, Hash, Hasher};
