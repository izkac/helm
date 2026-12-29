//! Durable recent folders: a small core-owned file beside the folder-suggestions store.
//!
//! Each record is a local folder path and its order (`seq`), nothing else. The
//! workspace restores the records at attach and saves eligible visits through
//! [`RecentWriter`] under a cross-process lock, merging with what other Quickthorn
//! processes saved.

mod store;
mod writer;
#[cfg(test)]
mod writer_tests;

use std::path::{Path, PathBuf};

pub use store::{
    read_recent, write_recent, ReadRecent, RecentCorrupt, RecentRecord, RecentSnapshot,
};
pub use writer::{leftover_artifacts, RecentSave, RecentStatus, RecentStoreError, RecentWriter};

/// Schema version this build writes.
pub const SCHEMA_VERSION: u32 = 1;
/// Most records the file keeps; the same bound as in-memory recents.
pub const RECORD_CAP: usize = 200;
/// A recent-folders file larger than this is corrupt. 2 MiB.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// File name beside the folder-suggestions store.
pub const FILE_NAME: &str = "recent-folders.toml";
/// The one retained copy of a damaged file.
pub const CORRUPT_FILE_NAME: &str = "recent-folders.corrupt.toml";
/// Sibling lock file.
pub const LOCK_FILE_NAME: &str = "recent-folders.toml.lock";

/// The recent-folders file in the same directory as `suggestions`.
pub fn path_beside(suggestions: &Path) -> PathBuf {
    sibling(suggestions, FILE_NAME)
}

pub(crate) fn sibling(store: &Path, name: &str) -> PathBuf {
    match store.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}
