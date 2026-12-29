//! Queue, merge and clear for `recent-folders.toml`.
//!
//! Visits wait in memory until [`RecentWriter::save`] runs under the
//! cross-process lock: it reloads the file, drops this process's queue when
//! another process deleted or replaced the file since this one last read it,
//! otherwise merges the queued visits as newer than every stored record, keeps
//! the newest [`super::RECORD_CAP`] and publishes atomically.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use thiserror::Error;

use super::store::{
    read_recent, write_recent, ReadRecent, RecentCorrupt, RecentRecord, RecentSnapshot,
};
use super::{sibling, CORRUPT_FILE_NAME, LOCK_FILE_NAME, RECORD_CAP};
use crate::clock::Clock;
use crate::store_lock::{acquire_store_lock, StoreLockError};
use crate::suggestions::{SuggestionPath, SuggestionTimings, WriteSchedule, LOCK_WAIT};

/// Why a save or clear could not finish.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RecentStoreError {
    #[error("the recent-folders file is locked by another Quickthorn process")]
    LockBusy,
    #[error("recent folders are not saved in this process")]
    Inactive,
    #[error("recent-folders file {path}: {message}")]
    Io { path: String, message: String },
}

/// The file's condition as this process last saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecentStatus {
    Ready,
    /// A damaged file was moved aside to `backup`; recents started empty.
    RecoveredFromCorruption {
        backup: PathBuf,
        reason: RecentCorrupt,
    },
    /// A newer Quickthorn wrote the file; it is neither loaded nor overwritten.
    InactiveNewerVersion {
        version: u32,
    },
    /// A damaged file could not be moved aside; nothing is saved.
    InactiveBackupFailed {
        reason: RecentCorrupt,
    },
}

/// What a save did to the stored list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecentSave {
    /// Nothing was queued or forgotten; the file was not touched.
    Idle,
    /// The file now holds `stored`, newest first.
    Merged { stored: Vec<SuggestionPath> },
    /// Another process deleted or replaced the file. The queue was dropped and
    /// `stored` (newest first) is what the file holds now.
    Reset { stored: Vec<SuggestionPath> },
    /// The setting is off: the queue was dropped and nothing was written.
    Disabled,
}

/// Debounced, lock-protected recent-folders writes.
pub struct RecentWriter {
    path: PathBuf,
    clock: Arc<dyn Clock>,
    park: Arc<dyn Fn(Duration) + Send + Sync>,
    schedule: WriteSchedule,
    status: RecentStatus,
    /// Instance of the file this process last read or wrote; `None` when it
    /// has not seen a file.
    seen: Option<String>,
    /// Queued visits, oldest first, one entry per path.
    queued: Vec<SuggestionPath>,
    forgets: Vec<SuggestionPath>,
}

impl RecentWriter {
    /// Read the file under the lock. A damaged file is moved aside. Returns the
    /// writer and the stored paths, newest first.
    pub fn open(
        path: PathBuf,
        clock: Arc<dyn Clock>,
        park: Arc<dyn Fn(Duration) + Send + Sync>,
        timings: SuggestionTimings,
    ) -> Result<(Self, Vec<SuggestionPath>), RecentStoreError> {
        let schedule = WriteSchedule::starting_with(clock.now(), timings);
        let mut writer = Self {
            path,
            clock,
            park,
            schedule,
            status: RecentStatus::Ready,
            seen: None,
            queued: Vec::new(),
            forgets: Vec::new(),
        };
        let stored = {
            let _lock = writer.acquire_lock()?;
            match writer.read_locked() {
                Loaded::Missing => Vec::new(),
                Loaded::Ready(snapshot) => {
                    writer.seen = Some(snapshot.instance.clone());
                    paths(&snapshot.records)
                }
                Loaded::Inactive => Vec::new(),
            }
        };
        Ok((writer, stored))
    }

    pub fn status(&self) -> &RecentStatus {
        &self.status
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.status,
            RecentStatus::Ready | RecentStatus::RecoveredFromCorruption { .. }
        )
    }

    /// Queue one eligible visit. A repeat visit moves to the newest position.
    pub fn record(&mut self, path: SuggestionPath) {
        if !self.is_active() {
            return;
        }
        self.queued.retain(|queued| queued != &path);
        self.forgets.retain(|forgotten| forgotten != &path);
        self.queued.push(path);
        self.schedule.note_change(self.clock.now());
    }

    /// Remove `path` from the file at the next save, and from the queue now.
    pub fn forget(&mut self, path: &SuggestionPath) {
        if !self.is_active() {
            return;
        }
        self.queued.retain(|queued| queued != path);
        if !self.forgets.contains(path) {
            self.forgets.push(path.clone());
        }
        self.schedule.note_change(self.clock.now());
    }

    pub fn write_due(&self) -> bool {
        self.schedule.write_due(self.clock.now())
    }

    pub fn wake_at(&self) -> Instant {
        self.schedule.wake_at(self.clock.now())
    }

    /// Save when due. A failure is retried one debounce later.
    pub fn poll(&mut self, enabled: impl FnOnce() -> bool) -> Result<RecentSave, RecentStoreError> {
        if !self.write_due() {
            return Ok(RecentSave::Idle);
        }
        self.save(enabled)
    }

    /// Save now. `enabled` is read inside the lock.
    pub fn save(&mut self, enabled: impl FnOnce() -> bool) -> Result<RecentSave, RecentStoreError> {
        if self.queued.is_empty() && self.forgets.is_empty() {
            self.schedule.note_persisted();
            return Ok(RecentSave::Idle);
        }
        if !self.is_active() {
            self.drop_pending();
            return Ok(RecentSave::Idle);
        }
        let result = self.save_locked(enabled);
        if result.is_err() {
            self.schedule.note_retry(self.clock.now());
        }
        result
    }

    /// Delete the file and its siblings, and forget everything queued. Returns
    /// the paths that could not be deleted.
    pub fn clear(&mut self) -> Vec<String> {
        self.drop_pending();
        self.seen = None;
        let _lock = match self.acquire_lock() {
            Ok(lock) => lock,
            Err(_) => return leftover_artifacts(&self.path),
        };
        if let Loaded::Inactive = self.read_newer_only() {
            return vec![self.path.display().to_string()];
        }
        let mut remaining = Vec::new();
        for path in artifact_paths(&self.path) {
            delete_one(&path, &mut remaining);
        }
        if remaining.is_empty() {
            self.status = RecentStatus::Ready;
        }
        remaining
    }

    fn save_locked(
        &mut self,
        enabled: impl FnOnce() -> bool,
    ) -> Result<RecentSave, RecentStoreError> {
        let _lock = self.acquire_lock()?;
        if !enabled() {
            self.drop_pending();
            return Ok(RecentSave::Disabled);
        }
        let base = match self.read_locked() {
            Loaded::Inactive => {
                self.drop_pending();
                return Ok(RecentSave::Idle);
            }
            Loaded::Missing if self.seen.is_some() => {
                self.drop_pending();
                self.seen = None;
                return Ok(RecentSave::Reset { stored: Vec::new() });
            }
            Loaded::Missing => RecentSnapshot {
                instance: crate::suggestions::new_instance_id(),
                records: Vec::new(),
            },
            Loaded::Ready(snapshot) => match &self.seen {
                Some(seen) if *seen != snapshot.instance => {
                    self.drop_pending();
                    self.seen = Some(snapshot.instance.clone());
                    return Ok(RecentSave::Reset {
                        stored: paths(&snapshot.records),
                    });
                }
                _ => snapshot,
            },
        };
        let merged = merge(base, &self.queued, &self.forgets);
        write_recent(&self.path, &merged).map_err(|error| RecentStoreError::Io {
            path: self.path.display().to_string(),
            message: error.to_string(),
        })?;
        self.seen = Some(merged.instance.clone());
        self.drop_pending();
        Ok(RecentSave::Merged {
            stored: paths(&merged.records),
        })
    }

    fn drop_pending(&mut self) {
        self.queued.clear();
        self.forgets.clear();
        self.schedule.note_persisted();
    }

    fn read_locked(&mut self) -> Loaded {
        match read_recent(&self.path) {
            ReadRecent::Missing => Loaded::Missing,
            ReadRecent::Ready(snapshot) => Loaded::Ready(snapshot),
            ReadRecent::Newer { version } => {
                self.status = RecentStatus::InactiveNewerVersion { version };
                Loaded::Inactive
            }
            ReadRecent::Corrupt(reason) => {
                let backup = sibling(&self.path, CORRUPT_FILE_NAME);
                match std::fs::rename(&self.path, &backup) {
                    Ok(()) => {
                        self.status = RecentStatus::RecoveredFromCorruption { backup, reason };
                        self.seen = None;
                        Loaded::Missing
                    }
                    Err(_) => {
                        self.status = RecentStatus::InactiveBackupFailed { reason };
                        Loaded::Inactive
                    }
                }
            }
        }
    }

    /// Clear must not delete a newer version's file.
    fn read_newer_only(&mut self) -> Loaded {
        match read_recent(&self.path) {
            ReadRecent::Newer { version } => {
                self.status = RecentStatus::InactiveNewerVersion { version };
                Loaded::Inactive
            }
            _ => Loaded::Missing,
        }
    }

    fn acquire_lock(&self) -> Result<std::fs::File, RecentStoreError> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|error| RecentStoreError::Io {
                path: parent.display().to_string(),
                message: error.to_string(),
            })?;
        }
        let clock = Arc::clone(&self.clock);
        let park = Arc::clone(&self.park);
        acquire_store_lock(
            &sibling(&self.path, LOCK_FILE_NAME),
            LOCK_WAIT,
            move || clock.now(),
            move |slice| park(slice),
        )
        .map_err(|error| match error {
            StoreLockError::Busy => RecentStoreError::LockBusy,
            StoreLockError::Io { path, message } => RecentStoreError::Io { path, message },
        })
    }
}

enum Loaded {
    Missing,
    Ready(RecentSnapshot),
    Inactive,
}

fn paths(records: &[RecentRecord]) -> Vec<SuggestionPath> {
    records.iter().map(|record| record.path.clone()).collect()
}

/// Queued visits become newer than every stored record, in visit order.
fn merge(
    base: RecentSnapshot,
    queued: &[SuggestionPath],
    forgets: &[SuggestionPath],
) -> RecentSnapshot {
    let mut next = base
        .records
        .iter()
        .map(|record| record.seq)
        .max()
        .unwrap_or(0);
    let mut records: Vec<RecentRecord> = base
        .records
        .into_iter()
        .filter(|record| !forgets.contains(&record.path) && !queued.contains(&record.path))
        .collect();
    for path in queued {
        next = next.saturating_add(1);
        records.push(RecentRecord {
            path: path.clone(),
            seq: next,
        });
    }
    records.sort_by_key(|record| std::cmp::Reverse(record.seq));
    records.truncate(RECORD_CAP);
    RecentSnapshot {
        instance: base.instance,
        records,
    }
}

/// The file, its damaged-file copy and any atomic-write temp siblings.
/// The recent-folders file and its siblings (corrupt copy, temp files) that
/// exist now; what a delete that could not take the lock leaves behind.
pub fn leftover_artifacts(path: &Path) -> Vec<String> {
    artifact_paths(path)
        .into_iter()
        .filter(|path| path.exists())
        .map(|path| path.display().to_string())
        .collect()
}

fn artifact_paths(path: &Path) -> Vec<PathBuf> {
    let mut paths = vec![path.to_path_buf(), sibling(path, CORRUPT_FILE_NAME)];
    let Some(prefix) = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| format!("{name}."))
    else {
        return paths;
    };
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let Ok(entries) = std::fs::read_dir(parent) else {
        return paths;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with(&prefix) && name.ends_with(".tmp") {
            paths.push(entry.path());
        }
    }
    paths
}

fn delete_one(path: &Path, remaining: &mut Vec<String>) {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => remaining.push(path.display().to_string()),
        Ok(meta) if meta.is_dir() => remaining.push(path.display().to_string()),
        Ok(_) => {
            if std::fs::remove_file(path).is_err() {
                remaining.push(path.display().to_string());
            }
        }
    }
}
