//! Filesystem mutations confined to an identified quarantine directory.

use std::io;
use std::path::Path;

use crate::folder_identity::FolderIdentity;

/// Bind permission to a particular regular file and its last reviewed contents.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FileProof {
    pub id: u128,
    pub length: u64,
    pub modified: std::time::SystemTime,
    pub change: i128,
}

/// Reuse verified, non-renamable ancestor handles for one flat batch on Windows.
/// Unix binds each entry relative to an open directory descriptor.
pub struct DisposableDirectory<'a> {
    path: &'a Path,
    identity: &'a FolderIdentity,
    #[cfg(windows)]
    _parents: Vec<std::fs::File>,
    #[cfg(windows)]
    bound: std::path::PathBuf,
}

impl<'a> DisposableDirectory<'a> {
    pub fn open(path: &'a Path, identity: &'a FolderIdentity) -> io::Result<Self> {
        #[cfg(windows)]
        let (parents, bound) = native::bind_disposable_directory(path, identity)?;
        Ok(Self {
            path,
            identity,
            #[cfg(windows)]
            _parents: parents,
            #[cfg(windows)]
            bound,
        })
    }

    pub fn file(&self, path: &Path, expected: Option<FileProof>) -> io::Result<FileProof> {
        if path.parent() != Some(self.path) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        #[cfg(windows)]
        return native::disposable_file(
            &self
                .bound
                .join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?),
            self.identity,
            expected,
        );
        #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
        return native::disposable_file(path, self.identity, expected);
        #[cfg(not(any(
            windows,
            all(target_os = "linux", target_env = "gnu"),
            target_os = "macos"
        )))]
        {
            let _ = (self.identity, expected);
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}

#[cfg(all(
    test,
    any(
        windows,
        all(target_os = "linux", target_env = "gnu"),
        target_os = "macos"
    )
))]
#[path = "quarantine_fs_tests.rs"]
mod tests;

#[cfg(windows)]
#[path = "quarantine_fs_windows.rs"]
mod native;
#[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
#[path = "quarantine_fs_unix.rs"]
mod native;

/// Remove a completed receipt only while it still has the reviewed contents.
pub fn remove_receipt(path: &Path, parent: &FolderIdentity, contents: &[u8]) -> io::Result<()> {
    #[cfg(any(
        windows,
        all(target_os = "linux", target_env = "gnu"),
        target_os = "macos"
    ))]
    return native::remove_receipt(path, parent, contents);
    #[cfg(not(any(
        windows,
        all(target_os = "linux", target_env = "gnu"),
        target_os = "macos"
    )))]
    {
        let _ = (path, parent, contents);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Publish a reviewed pending receipt under its final sibling name without replacement.
pub fn finish_receipt(
    pending: &Path,
    destination: &Path,
    parent: &FolderIdentity,
    contents: &[u8],
) -> io::Result<()> {
    let name = sibling_name(pending, destination)?;
    #[cfg(any(
        windows,
        all(target_os = "linux", target_env = "gnu"),
        target_os = "macos"
    ))]
    return native::finish_receipt(pending, name, parent, contents);
    #[cfg(not(any(
        windows,
        all(target_os = "linux", target_env = "gnu"),
        target_os = "macos"
    )))]
    {
        let _ = (name, parent, contents);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Return an interrupted Unix apply's private staging folder to its original sibling name.
pub fn return_staged_folder(
    staging: &Path,
    original: &Path,
    parent: &FolderIdentity,
    folder: &FolderIdentity,
) -> io::Result<()> {
    let name = sibling_name(staging, original)?;
    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
    return native::return_staged_folder(staging, name, parent, folder);
    #[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos")))]
    {
        let _ = (name, parent, folder);
        Err(io::ErrorKind::Unsupported.into())
    }
}

fn sibling_name<'a>(source: &Path, target: &'a Path) -> io::Result<&'a std::ffi::OsStr> {
    if source.parent() != target.parent() || source == target {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    target
        .file_name()
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// Permanently remove a staged quarantine tree without traversing links or mounts.
///
/// The byte count describes regular files actually unlinked, including when a
/// later error stops removal. The remaining tree and receipt stay recoverable.
pub fn remove_tree(
    path: &Path,
    parent: &FolderIdentity,
    folder: &FolderIdentity,
    entries: usize,
    removed_bytes: &mut u64,
) -> io::Result<()> {
    #[cfg(any(
        windows,
        all(target_os = "linux", target_env = "gnu"),
        target_os = "macos"
    ))]
    return native::remove_tree(path, parent, folder, entries, removed_bytes);
    #[cfg(not(any(
        windows,
        all(target_os = "linux", target_env = "gnu"),
        target_os = "macos"
    )))]
    {
        let _ = (path, parent, folder, entries, removed_bytes);
        Err(io::ErrorKind::Unsupported.into())
    }
}
