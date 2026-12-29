use std::fs;
use std::io;

use quickthorn_platform::edit_temp::RecoverableOrphan;

use super::sync::{edit_io, Snapshot, VfsReader};
use super::*;

impl Workspace {
    pub(in crate::workspace) fn init_edit_sessions_from_settings(&mut self) {
        if let Some(path) = self.settings_store().map(|store| store.path().to_owned()) {
            self.init_edit_sessions_from_store_parent(&path);
        }
    }

    pub(in crate::workspace) fn init_edit_sessions_from_store_parent(&mut self, store: &Path) {
        if self.edit_sessions.base_dir.is_none() {
            if let Some(parent) = store.parent() {
                let _ = self.set_edit_sessions_dir(parent.join("edit-sessions"));
            }
        }
    }

    /// Select private edit storage and register any unsynced crash leftovers.
    pub fn set_edit_sessions_dir(&mut self, dir: PathBuf) -> Result<OrphanScanReport> {
        let dir = std::path::absolute(dir).map_err(edit_io)?;
        let notifier = self.edit_session_notifier();
        let manager = &mut self.edit_sessions;
        let ids = manager.sessions.keys().cloned().collect();
        let report = scan_and_sweep_orphans(&dir, &ids).map_err(EditSessionError::from)?;
        for orphan in &report.recoverable_dirty {
            manager.sessions.insert(
                orphan.session_id.clone(),
                recovered(orphan, notifier.clone()),
            );
        }
        manager.base_dir = Some(dir);
        if !report.recoverable_dirty.is_empty() {
            notifier.publish();
        }
        Ok(report)
    }

    /// Discard local edits; remove the copy if the source is missing or its
    /// original route is unavailable. Other read failures preserve the copy.
    pub fn discard_edit_session(&mut self, id: &str) -> Result<()> {
        self.update_edit_session(id, |ws| ws.discard_edit_session_inner(id))
    }

    fn discard_edit_session_inner(&mut self, id: &str) -> Result<()> {
        let session = self.edit_sessions.get(id)?;
        session.check_idle()?;
        let replacement = self.download_original(session)?;
        let session = self.edit_sessions.get_mut(id)?;
        session.replace_or_remove_copy(replacement)?;
        session.clean_or_modified(false);
        Ok(())
    }

    fn download_original(&self, session: &Session) -> Result<Option<(Snapshot, Metadata)>> {
        let Some(path) = session.record.source_path.as_ref() else {
            return Ok(None);
        };
        match self.check_edit_route(session, path) {
            Err(CoreError::EditSession(EditSessionError::SourceUnavailable { .. })) => {
                return Ok(None);
            }
            other => other?,
        }
        let provider = self.vfs_provider();
        let limit = self.editor_tools().remote_edit_max_bytes;
        let meta = match provider.metadata(path) {
            Err(VfsError::NotFound { .. }) => return Ok(None),
            other => other?,
        };
        if meta.file_type != FileType::File {
            return Err(VfsError::NotRegularFile {
                path: path.display(),
            }
            .into());
        }
        if meta.size > limit {
            return Err(EditSessionError::SizeLimit {
                limit,
                observed: meta.size,
            }
            .into());
        }
        let reader = match provider.read(path) {
            Err(VfsError::NotFound { .. }) => return Ok(None),
            other => other?,
        };
        match Snapshot::create(session, VfsReader(reader), limit) {
            Ok(snapshot) => Ok(Some((snapshot, meta))),
            Err(EditTempError::Io(error)) => match error
                .get_ref()
                .and_then(|source| source.downcast_ref::<VfsError>())
            {
                Some(VfsError::NotFound { .. }) => Ok(None),
                Some(error) => Err(error.clone().into()),
                None => Err(edit_io(error)),
            },
            Err(error) => Err(EditSessionError::from(error).into()),
        }
    }

    /// Remove a private edit copy after checking unsaved bytes.
    pub fn close_edit_session(&mut self, id: &str, force: bool) -> Result<()> {
        self.update_edit_session(id, |ws| ws.close_edit_session_inner(id, force))
    }

    fn close_edit_session_inner(&mut self, id: &str, force: bool) -> Result<()> {
        if force {
            if let Some((job, engine)) = self
                .edit_sessions
                .get(id)?
                .record
                .active_job_id
                .zip(self.engine())
            {
                engine.cancel(job).map_err(crate::dispatch::from_ops)?;
            }
        }
        let notifier = self.edit_session_notifier();
        let session = self.edit_sessions.get_mut(id)?;
        if !force && session.dirty_now() {
            return Err(EditSessionError::Dirty { id: id.into() }.into());
        }
        let base = session
            .dir
            .parent()
            .ok_or_else(|| EditSessionError::SourceUnavailable {
                id: id.into(),
                reason: "invalid storage location",
            })?;
        session.watch.stop();
        if let Err(error) = remove_private_session_dir(base, id) {
            session.watch = Watch::start(&session.dir, &session.record.temp_file, notifier);
            return Err(EditSessionError::from(error).into());
        }
        self.edit_sessions.sessions.remove(id);
        self.prune_unused_archive_mounts();
        Ok(())
    }

    /// Check for local edits, including saves that have not yet been polled.
    pub fn has_dirty_edit_sessions(&self) -> bool {
        self.edit_sessions.sessions.values().any(Session::dirty_now)
    }
}

impl Session {
    fn replace_or_remove_copy(&mut self, replacement: Option<(Snapshot, Metadata)>) -> Result<()> {
        if let Some((snapshot, meta)) = replacement {
            fs::rename(snapshot.path(), &self.record.temp_file).map_err(edit_io)?;
            self.update_manifest(snapshot.hash(), snapshot.bytes(), mtime_nanos(&meta))?;
            self.record.current_sha256 = Some(snapshot.hash().to_owned());
            self.discarded = false;
        } else {
            match fs::remove_file(&self.record.temp_file) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(edit_io(error)),
            }
            self.discarded = true;
            self.record.current_sha256 = None;
        }
        Ok(())
    }

    pub(super) fn check_idle(&self) -> Result<()> {
        if self.pending.is_some() {
            return Err(EditSessionError::Busy {
                id: self.record.id.clone(),
            }
            .into());
        }
        Ok(())
    }

    pub(super) fn idle_source(&self) -> Result<&VPath> {
        self.check_idle()?;
        self.record
            .source_path
            .as_ref()
            .filter(|_| !self.discarded)
            .ok_or_else(|| {
                EditSessionError::SourceUnavailable {
                    id: self.record.id.clone(),
                    reason: "no source copy is available",
                }
                .into()
            })
    }

    pub(super) fn source_manifest(&self) -> Result<&EditSessionManifest> {
        self.manifest.as_ref().ok_or_else(|| {
            EditSessionError::SourceUnavailable {
                id: self.record.id.clone(),
                reason: "the source manifest is missing",
            }
            .into()
        })
    }

    fn dirty_now(&self) -> bool {
        if self.discarded {
            return !copy_is_absent(&self.record.temp_file);
        }
        if !matches!(
            self.record.state,
            EditSessionState::Clean | EditSessionState::ModifiedPendingSync
        ) {
            return true;
        }
        let Ok(hash) = hash_file_sha256(&self.record.temp_file) else {
            return true;
        };
        self.manifest
            .as_ref()
            .is_none_or(|manifest| hash != manifest.base_sha256)
    }
}

pub(super) fn copy_is_absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn recovered(orphan: &RecoverableOrphan, notifier: ChangeNotifier) -> Session {
    let record = EditSessionRecord {
        id: orphan.session_id.clone(),
        source_path: orphan
            .manifest
            .as_ref()
            .and_then(|manifest| VPath::parse(&manifest.source_path).ok()),
        source_route: orphan
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.source_route.clone()),
        temp_file: orphan.file_path.clone(),
        state: EditSessionState::RecoveredDirty,
        dirty: true,
        conflict: false,
        current_sha256: orphan.current_sha256.clone(),
        last_error: Some(orphan.reason.clone()),
        active_job_id: None,
    };
    Session::new(
        record,
        orphan.manifest.clone(),
        orphan.session_dir.clone(),
        notifier,
    )
}
