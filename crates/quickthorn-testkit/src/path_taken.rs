//! Observation knob for which copy path the engine took per item.
//!
//! FakeVfs never implements provider fast-copy; negotiation tests still need
//! to assert whether the engine chose the fast path, the generic loop, or
//! fell back after a typed fast-path signal. This log is that assertion
//! surface — production code never depends on it.

use std::sync::Mutex;

/// Which copy path ran for one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyPathTaken {
    /// Provider fast-copy completed for the item.
    Fast,
    /// Generic streaming loop ran without attempting fast-copy.
    Generic,
    /// Fast-copy was attempted, then the typed fallback signal sent the item
    /// through the generic loop once.
    FallbackAfterFast,
}

/// Thread-safe record of path-taken observations, keyed by an opaque item id
/// the caller chooses (typically a source path display string).
#[derive(Debug, Default)]
pub struct PathTakenLog {
    entries: Mutex<Vec<(String, CopyPathTaken)>>,
}

impl PathTakenLog {
    /// Empty log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Append one observation. Order is chronological.
    pub fn record(&self, item: impl Into<String>, path: CopyPathTaken) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.push((item.into(), path));
    }

    /// Snapshot of every observation in order.
    #[must_use]
    pub fn snapshot(&self) -> Vec<(String, CopyPathTaken)> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_vfs::{FastCopyOptions, FastCopyProgress, VPath, VfsError, VfsProvider};

    use crate::FakeVfs;

    #[test]
    fn fake_vfs_never_advertises_or_performs_fast_copy() {
        let vfs = FakeVfs::default();
        assert!(
            !vfs.capabilities().fast_copy,
            "FakeVfs must stay generic-only so fault schedules keep meaning"
        );

        let src = VPath::parse("/a.bin").expect("valid");
        let dst = VPath::parse("/b.bin").expect("valid");
        let mut on_segment = |_p: FastCopyProgress| true;
        let err = vfs
            .fast_copy(&src, &dst, FastCopyOptions::default(), &mut on_segment)
            .expect_err("FakeVfs must not implement fast_copy");
        assert!(
            matches!(err, VfsError::Unsupported { op: "fast_copy" }),
            "expected Unsupported(fast_copy), got {err:?}"
        );
    }

    #[test]
    fn path_taken_log_records_discriminating_paths_per_item() {
        let log = PathTakenLog::new();
        log.record("item-a", CopyPathTaken::Fast);
        log.record("item-b", CopyPathTaken::Generic);
        log.record("item-c", CopyPathTaken::FallbackAfterFast);

        let snap = log.snapshot();
        // Discriminating fixture: each entry differs; a buggy log that
        // collapsed everything to Generic would fail here.
        assert_eq!(
            snap,
            vec![
                ("item-a".to_owned(), CopyPathTaken::Fast),
                ("item-b".to_owned(), CopyPathTaken::Generic),
                ("item-c".to_owned(), CopyPathTaken::FallbackAfterFast),
            ]
        );
    }
}
