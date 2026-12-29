//! Folder handles owned by one bounded batch of sibling operations.
//! Dropping the batch releases every directory, including on an early exit.

#[cfg(windows)]
use crate::locked_file::Folder;
#[cfg(windows)]
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Verified output directories for exclusive creates. Existing files are
/// faster to open by full path, even with a separate final-name check.
#[derive(Default)]
pub struct FolderBatch {
    #[cfg(windows)]
    open: Mutex<HashMap<PathBuf, (u64, Arc<Folder>)>>,
}

#[cfg(windows)]
impl FolderBatch {
    fn parent(&self, path: &Path, volume: u64) -> Option<Arc<Folder>> {
        let parent = path.parent()?;
        let name = path.file_name()?.as_encoded_bytes();
        if name.contains(&b':') || name.last().is_some_and(|c| matches!(c, b' ' | b'.')) {
            return None;
        }
        if let Some((serial, folder)) = self.open.lock().ok()?.get(parent) {
            return (*serial == volume).then(|| Arc::clone(folder));
        }
        // Open outside the lock. The handle does not share delete, so the
        // directory cannot be moved or replaced during the batch.
        let folder = Arc::new(Folder::open(parent).ok()?);
        let (serial, _) = crate::fs_no_follow::file_id_only(folder.handle()).ok()?;
        if serial != volume || !crate::fs_no_follow::opened_in_place(folder.handle(), parent) {
            return None;
        }
        let mut open = self.open.lock().ok()?;
        // Cover several journal windows without retaining arbitrarily
        // many handles on a large tree.
        if open.len() < 256 {
            open.insert(parent.to_owned(), (serial, Arc::clone(&folder)));
        }
        Some(folder)
    }

    /// Create a new exclusive, self-deleting child on the accepted volume.
    pub fn create_unfinished(
        &self,
        path: &Path,
        volume: u64,
        size: u64,
    ) -> Option<crate::locked_file::Unfinished> {
        self.parent(path, volume)?
            .create_unfinished(path.file_name()?, size)
            .ok()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn siblings_reuse_a_pinned_parent_and_release_it_with_the_batch() {
        let root = tempfile::tempdir().expect("root");
        let parent = root.path().canonicalize().expect("path").join("files");
        let moved = root.path().join("renamed");
        std::fs::create_dir(&parent).expect("folder");
        let first = parent.join("a");
        std::fs::write(&first, b"original").expect("data");
        let volume = crate::fs_no_follow::file_id_only(&std::fs::File::open(&first).expect("open"))
            .expect("volume")
            .0;
        let batch = FolderBatch::default();
        let held = batch.parent(&first, volume).expect("parent");
        let second = parent.join("b");
        assert!(Arc::ptr_eq(
            &held,
            &batch.parent(&second, volume).expect("reuse")
        ));
        drop(held);
        assert!(batch.create_unfinished(&second, volume ^ 1, 1).is_none());
        assert!(batch.create_unfinished(&first, volume, 1).is_none());
        assert!(batch.create_unfinished(&second, volume, 1).is_some());
        assert!(!second.exists());
        assert!(std::fs::rename(&parent, &moved).is_err());
        drop(batch);
        std::fs::rename(&parent, &moved).expect("released on exit");
        assert_eq!(
            std::fs::read(moved.join("a")).expect("occupant"),
            b"original"
        );
    }
}
