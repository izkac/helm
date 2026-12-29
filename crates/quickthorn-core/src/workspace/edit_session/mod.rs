//! External editor copies. The workspace owns the records and watcher handles.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::JobId;
use quickthorn_platform::edit_temp::{
    create_private_session_file, hash_file_sha256, remove_private_session_dir,
    scan_and_sweep_orphans, EditSessionManifest, EditTempError, OrphanScanReport,
};
use quickthorn_vfs::{FileType, Metadata, VPath, VfsError, VfsProvider};

use crate::{CoreError, RemoteEditSyncMode, ToolsSettings};

use super::Workspace;

mod lifecycle;
mod open;
mod sync;
#[cfg(test)]
mod tests;
mod watch;

use watch::{ChangeNotifier, Watch};

type Result<T> = crate::error::Result<T>;

/// State of an external editor copy, independent of the editor process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditSessionState {
    Clean,
    ModifiedPendingSync,
    Syncing,
    Conflict,
    SyncFailed,
    RecoveredDirty,
}

/// Read-only view of a tracked edit copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditSessionRecord {
    pub id: String,
    pub source_path: Option<VPath>,
    pub source_route: Option<String>,
    pub temp_file: PathBuf,
    pub state: EditSessionState,
    pub dirty: bool,
    pub conflict: bool,
    pub current_sha256: Option<String>,
    pub last_error: Option<String>,
    pub active_job_id: Option<JobId>,
}

/// Errors that require an edit-specific recovery action.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditSessionError {
    #[error("edit session exceeds the {limit}-byte limit (observed {observed} bytes)")]
    SizeLimit { limit: u64, observed: u64 },
    #[error("cannot use private edit session storage: {reason}")]
    Storage { reason: String },
    #[error("unknown edit session `{id}`")]
    Unknown { id: String },
    #[error("edit session `{id}` has unsaved changes; sync, discard, or force close it")]
    Dirty { id: String },
    #[error("edit session `{id}` is still syncing")]
    Busy { id: String },
    #[error("cannot use the original source for edit session `{id}`: {reason}")]
    SourceUnavailable { id: String, reason: &'static str },
    #[error("cannot sync edit session `{id}`: the source `{path}` changed or was removed")]
    Conflict { id: String, path: String },
}

impl From<EditTempError> for EditSessionError {
    fn from(error: EditTempError) -> Self {
        match error {
            EditTempError::SizeLimitExceeded { limit, observed } => {
                Self::SizeLimit { limit, observed }
            }
            other => Self::Storage {
                reason: other.to_string(),
            },
        }
    }
}

#[derive(Default)]
pub(super) struct EditSessionManager {
    base_dir: Option<PathBuf>,
    sessions: BTreeMap<String, Session>,
    generation: Arc<AtomicU64>,
    publication_lock: Arc<Mutex<()>>,
}

struct Session {
    record: EditSessionRecord,
    manifest: Option<EditSessionManifest>,
    dir: PathBuf,
    watch: Watch,
    next_check: Instant,
    pending: Option<sync::Pending>,
    discarded: bool,
}

impl EditSessionManager {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn get(&self, id: &str) -> Result<&Session> {
        self.sessions
            .get(id)
            .ok_or_else(|| EditSessionError::Unknown { id: id.into() }.into())
    }

    fn get_mut(&mut self, id: &str) -> Result<&mut Session> {
        self.sessions
            .get_mut(id)
            .ok_or_else(|| EditSessionError::Unknown { id: id.into() }.into())
    }

    pub(super) fn uses_archive(&self, archive: &VPath) -> bool {
        self.sessions.values().any(|session| {
            session
                .record
                .source_path
                .as_ref()
                .is_some_and(|path| path.segments().starts_with(archive.segments()))
        })
    }
}

impl Session {
    fn new(
        record: EditSessionRecord,
        manifest: Option<EditSessionManifest>,
        dir: PathBuf,
        notifier: ChangeNotifier,
    ) -> Self {
        let watch = Watch::start(&dir, &record.temp_file, notifier);
        Self {
            record,
            manifest,
            watch,
            dir,
            next_check: Instant::now(),
            pending: None,
            discarded: false,
        }
    }

    fn refresh(&mut self, force: bool) {
        if !self.needs_check(force) {
            return;
        }
        if self.discarded && lifecycle::copy_is_absent(&self.record.temp_file) {
            return;
        }
        self.discarded = false;
        match hash_file_sha256(&self.record.temp_file) {
            Ok(hash) => self.observe_hash(hash),
            Err(error) => {
                self.record.current_sha256 = None;
                self.record.dirty = true;
                if matches!(
                    self.record.state,
                    EditSessionState::Clean | EditSessionState::ModifiedPendingSync
                ) {
                    self.record.last_error = Some(error.to_string());
                }
            }
        }
    }

    fn needs_check(&mut self, force: bool) -> bool {
        let flagged = self.watch.take_activity();
        let now = Instant::now();
        if force || flagged || now >= self.next_check {
            self.next_check = now + Duration::from_secs(2);
            return true;
        }
        false
    }

    fn observe_hash(&mut self, hash: String) {
        let changed = self
            .manifest
            .as_ref()
            .is_none_or(|manifest| hash != manifest.base_sha256);
        self.record.current_sha256 = Some(hash);
        if matches!(
            self.record.state,
            EditSessionState::Clean | EditSessionState::ModifiedPendingSync
        ) {
            self.clean_or_modified(changed);
        } else {
            self.record.dirty = true;
        }
    }

    fn clean_or_modified(&mut self, changed: bool) {
        self.record.dirty = changed;
        self.record.conflict = false;
        self.record.last_error = None;
        self.record.state = if changed {
            EditSessionState::ModifiedPendingSync
        } else {
            EditSessionState::Clean
        };
    }

    fn fail(&mut self, message: String, conflict: bool) {
        self.record.dirty = true;
        self.record.conflict = conflict;
        self.record.state = if conflict {
            EditSessionState::Conflict
        } else {
            EditSessionState::SyncFailed
        };
        self.record.last_error = Some(message);
    }
}

impl Workspace {
    fn edit_session_notifier(&self) -> ChangeNotifier {
        ChangeNotifier {
            sender: self.global_event_sender(),
            generation: self.edit_sessions.generation.clone(),
            publication_lock: self.edit_sessions.publication_lock.clone(),
        }
    }

    fn notify_edit_sessions_changed(&self) {
        self.edit_session_notifier().publish();
    }

    fn update_edit_session<T>(
        &mut self,
        id: &str,
        update: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let before = self.edit_sessions.get(id)?.record.clone();
        self.settle_edit_job(id);
        let result = update(self);
        if !self
            .edit_sessions
            .get(id)
            .is_ok_and(|session| session.record == before)
        {
            self.notify_edit_sessions_changed();
        }
        result
    }

    /// Return the current records without doing I/O.
    pub fn edit_sessions(&self) -> Vec<EditSessionRecord> {
        self.edit_sessions
            .sessions
            .values()
            .map(|session| session.record.clone())
            .collect()
    }

    /// Poll jobs and check temp files whose watcher fired or fallback is due.
    /// Returns only records that changed.
    pub fn poll_edit_sessions(&mut self) -> Vec<EditSessionRecord> {
        self.poll_edit_sessions_inner(false)
    }

    /// Like [`Self::poll_edit_sessions`] but always check the current temp bytes.
    pub fn poll_edit_sessions_now(&mut self) -> Vec<EditSessionRecord> {
        self.poll_edit_sessions_inner(true)
    }

    fn poll_edit_sessions_inner(&mut self, force: bool) -> Vec<EditSessionRecord> {
        if self.edit_sessions.sessions.is_empty() {
            return Vec::new();
        }
        let auto = self.editor_tools().remote_edit_sync_mode == RemoteEditSyncMode::Auto;
        let mut changed = Vec::new();
        for before in self.edit_sessions() {
            let Some(after) = self.poll_one_edit_session(&before.id, force, auto) else {
                continue;
            };
            if after != before {
                changed.push(after);
            }
        }
        if !changed.is_empty() {
            self.notify_edit_sessions_changed();
        }
        changed
    }

    fn poll_one_edit_session(
        &mut self,
        id: &str,
        force: bool,
        auto: bool,
    ) -> Option<EditSessionRecord> {
        self.settle_edit_job(id);
        let session = self.edit_sessions.sessions.get_mut(id)?;
        session.refresh(force);
        if auto
            && session.record.state == EditSessionState::ModifiedPendingSync
            && session.record.current_sha256.is_some()
        {
            // Sync records its own failures; polling other sessions must continue.
            let _ = self.sync_edit_session_inner(id, false);
        }
        self.edit_sessions
            .sessions
            .get(id)
            .map(|session| session.record.clone())
    }

    fn editor_tools(&self) -> ToolsSettings {
        self.settings_store()
            .and_then(|store| store.load().ok())
            .map(|settings| settings.tools)
            .unwrap_or_default()
    }
}

fn new_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

fn mtime_nanos(meta: &Metadata) -> Option<i128> {
    meta.mtime.map(|secs| i128::from(secs) * 1_000_000_000)
}
