//! Quick-view folder summary (UX-28): when quick view is on and the cursor
//! sits on a folder, a bounded background walk counts the files, subfolders
//! and bytes beneath it, readable by [`quickthorn_api::Query::QuickViewFolder`].
//!
//! The walk reuses the `select.toggle_size` discipline
//! ([`crate::selection::compute_dir_size`]): a cancel flag polled before and
//! after each listing and per entry, an unreadable subtree counted as empty
//! rather than aborting the answer. Unlike the size job it publishes running
//! totals as it goes (the pane shows progress) and stops at
//! [`FOLDER_SUMMARY_ENTRY_LIMIT`] entries, so a huge tree costs a bounded
//! walk instead of an unbounded one. Moving the cursor replaces the job; the
//! dropped job's flag stops its walk.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use quickthorn_api::FolderSummaryState;
use quickthorn_vfs::{ListOptions, VPath, VfsProvider};

/// Entries (files + folders) a summary walk visits before it stops and
/// reports [`FolderSummaryState::Truncated`].
pub(crate) const FOLDER_SUMMARY_ENTRY_LIMIT: u64 = 100_000;

/// Running or final totals of one folder summary walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FolderTotals {
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
    pub state: FolderSummaryState,
}

impl FolderTotals {
    const COUNTING: Self = Self {
        files: 0,
        folders: 0,
        bytes: 0,
        state: FolderSummaryState::Counting,
    };
}

/// A live summary walk; dropping it cancels the walk.
pub(crate) struct FolderSummaryJob {
    path: VPath,
    totals: Arc<Mutex<FolderTotals>>,
    cancel: Arc<AtomicBool>,
}

impl FolderSummaryJob {
    /// Start summarizing `path` on a background thread.
    pub(crate) fn spawn(provider: Arc<dyn VfsProvider + Send + Sync>, path: VPath) -> Self {
        let totals = Arc::new(Mutex::new(FolderTotals::COUNTING));
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Self {
            path: path.clone(),
            totals: Arc::clone(&totals),
            cancel: Arc::clone(&cancel),
        };
        let spawned = thread::Builder::new()
            .name("quickthorn-quick-view-folder".to_owned())
            .spawn(move || {
                summarize_folder(
                    provider.as_ref(),
                    &path,
                    &cancel,
                    &totals,
                    FOLDER_SUMMARY_ENTRY_LIMIT,
                );
            });
        if spawned.is_err() {
            lock(&job.totals).state = FolderSummaryState::Failed;
        }
        job
    }

    pub(crate) fn path(&self) -> &VPath {
        &self.path
    }

    pub(crate) fn totals(&self) -> FolderTotals {
        *lock(&self.totals)
    }
}

impl Drop for FolderSummaryJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

fn lock(totals: &Mutex<FolderTotals>) -> std::sync::MutexGuard<'_, FolderTotals> {
    totals.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Walk `root` breadth-first, publishing running totals into `out` after
/// every listed directory. Final state: `Complete`, `Truncated` once `limit`
/// entries were counted, or `Failed` when `root` itself cannot be listed. A
/// cancelled walk stops without touching the state (its job is gone).
pub(crate) fn summarize_folder(
    provider: &dyn VfsProvider,
    root: &VPath,
    cancel: &AtomicBool,
    out: &Mutex<FolderTotals>,
    limit: u64,
) {
    let mut totals = FolderTotals::COUNTING;
    let mut pending = vec![root.clone()];
    let mut first = true;
    while let Some(dir) = pending.pop() {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        let stream = match provider.list(&dir, ListOptions::default()) {
            Ok(stream) => stream,
            Err(_) if first => {
                lock(out).state = FolderSummaryState::Failed;
                return;
            }
            // An unreadable subtree counts as empty, like `compute_dir_size`.
            Err(_) => continue,
        };
        first = false;
        for entry in stream {
            if cancel.load(Ordering::SeqCst) {
                return;
            }
            let Ok(entry) = entry else { continue };
            if entry.metadata.is_dir() {
                totals.folders += 1;
                let mut child = dir.clone();
                child.push(entry.name);
                pending.push(child);
            } else {
                totals.files += 1;
                totals.bytes = totals.bytes.saturating_add(entry.metadata.size);
            }
            if totals.files + totals.folders >= limit {
                totals.state = FolderSummaryState::Truncated;
                *lock(out) = totals;
                return;
            }
        }
        *lock(out) = totals;
    }
    if cancel.load(Ordering::SeqCst) {
        return;
    }
    totals.state = FolderSummaryState::Complete;
    *lock(out) = totals;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;
    use quickthorn_testkit::FakeVfs;

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("path")
    }

    fn tree() -> FakeVfs {
        FakeVfs::builder()
            .dir("/root")
            .file_with_content("/root/a.txt", "12345")
            .dir("/root/sub")
            .file_with_content("/root/sub/b.txt", "123")
            .dir("/root/sub/deeper")
            .file_with_content("/root/sub/deeper/c.txt", "1")
            .dir("/root/empty")
            .build()
    }

    #[test]
    fn counts_files_folders_and_bytes_recursively() {
        let out = Mutex::new(FolderTotals::COUNTING);
        summarize_folder(&tree(), &vp("/root"), &AtomicBool::new(false), &out, 1_000);
        assert_eq!(
            *lock(&out),
            FolderTotals {
                files: 3,
                folders: 3,
                bytes: 9,
                state: FolderSummaryState::Complete,
            }
        );
    }

    #[test]
    fn stops_at_the_entry_limit_and_reports_truncated() {
        let out = Mutex::new(FolderTotals::COUNTING);
        summarize_folder(&tree(), &vp("/root"), &AtomicBool::new(false), &out, 2);
        let totals = *lock(&out);
        assert_eq!(totals.state, FolderSummaryState::Truncated);
        assert_eq!(totals.files + totals.folders, 2, "walk stopped at the cap");
    }

    #[test]
    fn a_cancelled_walk_leaves_the_state_counting() {
        let out = Mutex::new(FolderTotals::COUNTING);
        summarize_folder(&tree(), &vp("/root"), &AtomicBool::new(true), &out, 1_000);
        assert_eq!(*lock(&out), FolderTotals::COUNTING);
    }

    #[test]
    fn an_unlistable_root_fails() {
        let out = Mutex::new(FolderTotals::COUNTING);
        summarize_folder(
            &tree(),
            &vp("/missing"),
            &AtomicBool::new(false),
            &out,
            1_000,
        );
        assert_eq!(lock(&out).state, FolderSummaryState::Failed);
    }
}
