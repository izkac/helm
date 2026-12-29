use std::io::{self, Read};

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec};
use quickthorn_platform::edit_temp::{write_private_manifest, MaterializedSession, StagedEditFile};
use quickthorn_vfs::ReadHandle;
use sha2::{Digest, Sha256};

use super::*;

pub(super) struct VfsReader(pub ReadHandle);

impl Read for VfsReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf).map_err(io::Error::other)
    }
}

/// A private, immutable copy of the exact bytes queued for publication. An
/// editor can replace or truncate its own file while the job waits or runs.
pub(super) struct Snapshot {
    base: PathBuf,
    file: MaterializedSession,
}

impl Snapshot {
    pub(super) fn create(
        session: &Session,
        reader: impl Read,
        limit: u64,
    ) -> std::result::Result<Self, EditTempError> {
        let file = create_private_session_file(
            &session.dir,
            &new_id(),
            "content",
            "",
            None,
            0,
            None,
            limit,
            reader,
        )?;
        Ok(Self {
            base: session.dir.clone(),
            file,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.file.file_path
    }

    pub(super) fn hash(&self) -> &str {
        &self.file.base_sha256
    }

    pub(super) fn bytes(&self) -> u64 {
        self.file.bytes_written
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = remove_private_session_dir(&self.base, &self.file.session_id);
    }
}

pub(super) struct Pending {
    job: JobId,
    snapshot: Snapshot,
}

impl Workspace {
    /// Queue a write-back, after checking the original source unless forced.
    pub fn sync_edit_session(&mut self, id: &str, force: bool) -> Result<JobId> {
        self.update_edit_session(id, |ws| ws.sync_edit_session_inner(id, force))
    }

    pub(super) fn sync_edit_session_inner(&mut self, id: &str, force: bool) -> Result<JobId> {
        let session = self.edit_sessions.get_mut(id)?;
        session.refresh(true);
        let source = session.idle_source()?.clone();
        let submission = self.prepare_edit_write(id, source, force);
        let session = self.edit_sessions.get_mut(id)?;
        match submission {
            Ok(pending) => {
                session.record.conflict = false;
                session.record.last_error = None;
                session.record.dirty = true;
                session.record.state = EditSessionState::Syncing;
                session.record.active_job_id = Some(pending.job);
                let job = pending.job;
                session.pending = Some(pending);
                Ok(job)
            }
            Err(error) => {
                let conflict = matches!(
                    error,
                    CoreError::EditSession(EditSessionError::Conflict { .. })
                );
                session.fail(error.to_string(), conflict);
                Err(error)
            }
        }
    }

    fn prepare_edit_write(&mut self, id: &str, source: VPath, force: bool) -> Result<Pending> {
        self.refuse_git_revision_write(&source, "file.edit")?;
        self.mount_original_edit_archive(id, &source)?;
        let session = self.edit_sessions.get(id)?;
        self.check_edit_route(session, &source)?;
        let limit = self.editor_tools().remote_edit_max_bytes;
        let reader =
            quickthorn_platform::fs_no_follow::open_regular_file(&session.record.temp_file)
                .map_err(|error| edit_io(io::Error::other(error)))?;
        let snapshot = Snapshot::create(session, reader, limit).map_err(EditSessionError::from)?;
        let expected_source_sha256 = if force {
            None
        } else {
            Some(check_source(
                self.vfs_provider().as_ref(),
                session,
                &source,
                limit,
            )?)
        };
        let staged = StagedEditFile::from_absolute(snapshot.path().to_owned())
            .map_err(EditSessionError::from)?;
        let job = self
            .engine()
            .ok_or(CoreError::NoEngine)?
            .submit(JobSpec::new(
                JobRequest::PublishLocalFile {
                    source: Some(staged),
                    target: source,
                    expected_source_sha256,
                    max_source_bytes: Some(limit),
                },
                ConflictPolicy::Overwrite,
            ))
            .map_err(crate::dispatch::from_ops)?;
        Ok(Pending { job, snapshot })
    }

    fn mount_original_edit_archive(&mut self, id: &str, source: &VPath) -> Result<()> {
        let session = self.edit_sessions.get(id)?;
        let archived = session
            .source_manifest()?
            .source_route
            .as_deref()
            .is_some_and(|route| route.starts_with("Archive:"));
        if archived
            && !self
                .mounts
                .provider_kind_at(source)
                .is_ok_and(|kind| kind == quickthorn_vfs::ProviderKind::Archive)
        {
            self.ensure_archive_chain_mounted(source)?;
        }
        Ok(())
    }

    pub(super) fn settle_edit_job(&mut self, id: &str) {
        let Some(engine) = self.engine().cloned() else {
            return;
        };
        let provider = self.vfs_provider();
        let Some(session) = self.edit_sessions.sessions.get_mut(id) else {
            return;
        };
        let Some(pending) = session.pending.as_ref() else {
            return;
        };
        let summary = engine.job(pending.job);
        if summary.as_ref().is_some_and(|job| !job.state.is_terminal()) {
            return;
        }
        let Some(pending) = session.pending.take() else {
            return;
        };
        session.record.active_job_id = None;
        if summary.is_some_and(|job| job.state.is_clean_success()) {
            finish_write(provider.as_ref(), session, pending);
        } else {
            let (message, conflict) = job_failure(&engine, pending.job);
            session.fail(message, conflict);
        }
    }
}

fn check_source(
    provider: &dyn VfsProvider,
    session: &Session,
    source: &VPath,
    limit: u64,
) -> Result<String> {
    let conflict = || EditSessionError::Conflict {
        id: session.record.id.clone(),
        path: source.display(),
    };
    let manifest = session.source_manifest()?;
    let meta = match provider.metadata(source) {
        Err(VfsError::NotFound { .. }) => return Err(conflict().into()),
        other => other?,
    };
    if meta.file_type != FileType::File
        || meta.size != manifest.base_source_size
        || meta.size > limit
    {
        return Err(conflict().into());
    }
    let reader = match provider.read(source) {
        Err(VfsError::NotFound { .. }) => return Err(conflict().into()),
        other => other?,
    };
    let mut sha = Sha256::new();
    let bytes = io::copy(
        &mut VfsReader(reader).take(limit.saturating_add(1)),
        &mut sha,
    )
    .map_err(edit_io)?;
    if bytes != meta.size || format!("{:x}", sha.finalize()) != manifest.base_sha256 {
        return Err(conflict().into());
    }
    Ok(manifest.base_sha256.clone())
}

fn finish_write(provider: &dyn VfsProvider, session: &mut Session, pending: Pending) {
    let meta = session
        .record
        .source_path
        .as_ref()
        .and_then(|path| provider.metadata(path).ok());
    let snapshot = pending.snapshot;
    let hash = snapshot.hash().to_owned();
    if let Err(error) = session.update_manifest(
        &hash,
        snapshot.file.bytes_written,
        meta.as_ref().and_then(mtime_nanos),
    ) {
        session.fail(error.to_string(), false);
        return;
    }
    drop(snapshot);
    session.clean_or_modified(false);
    session.refresh(true);
}

fn job_failure(engine: &Engine, job: JobId) -> (String, bool) {
    engine
        .failures(job, 0, 1)
        .and_then(|window| window.failures.into_iter().next())
        .map_or_else(
            || {
                let message = engine.job(job).map_or_else(
                    || "write-back job is no longer available".into(),
                    |summary| format!("write-back ended as {:?}", summary.state),
                );
                (message, false)
            },
            |failure| {
                let conflict = matches!(failure.error, VfsError::SourceChanged { .. });
                (failure.error.to_string(), conflict)
            },
        )
}

impl Session {
    pub(super) fn update_manifest(
        &mut self,
        hash: &str,
        size: u64,
        mtime: Option<i128>,
    ) -> Result<()> {
        let mut manifest = self.source_manifest()?.clone();
        manifest.base_sha256 = hash.into();
        manifest.base_source_size = size;
        manifest.base_source_mtime_nanos = mtime;
        // Keep the new base in memory even if persisting it fails: the remote
        // may already contain the write we just published.
        let result = write_private_manifest(&self.dir, &manifest).map_err(EditSessionError::from);
        self.manifest = Some(manifest);
        Ok(result?)
    }
}

pub(super) fn edit_io(error: io::Error) -> CoreError {
    EditSessionError::from(EditTempError::Io(error)).into()
}
