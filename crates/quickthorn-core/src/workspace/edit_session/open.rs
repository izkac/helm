use std::time::{SystemTime, UNIX_EPOCH};

use quickthorn_platform::edit_temp::MaterializedSession;

use super::*;

impl Workspace {
    pub(in crate::workspace) fn open_edit_session(
        &mut self,
        path: &VPath,
        meta: &Metadata,
        editor_override: Option<&str>,
        position: Option<(u64, Option<u64>)>,
    ) -> Result<()> {
        let provider = self.vfs_provider();
        let caps = provider.capabilities_at(path)?;
        if meta.file_type != FileType::File || !caps.write || !caps.atomic_publish {
            return Err(CoreError::EditorPathUnsupported {
                path: path.display(),
            });
        }
        if self.edit_sessions.base_dir.is_none() {
            let dir = quickthorn_platform::paths::default_edit_sessions_dir().map_err(|error| {
                EditSessionError::Storage {
                    reason: error.to_string(),
                }
            })?;
            self.set_edit_sessions_dir(dir)?;
        }
        if let Some(record) = self.existing_edit_copy(path)? {
            self.launch_editor_for_os_path_at(&record.temp_file, editor_override, position)?;
            self.notify_edit_sessions_changed();
            return Ok(());
        }
        let session = self.materialize_edit(path, meta, provider.as_ref())?;
        let id = session.record.id.clone();
        let file = session.record.temp_file.clone();
        self.edit_sessions.sessions.insert(id.clone(), session);
        if let Err(error) = self.launch_editor_for_os_path_at(&file, editor_override, position) {
            self.close_edit_session(&id, true)?;
            return Err(error);
        }
        self.notify_edit_sessions_changed();
        Ok(())
    }

    fn existing_edit_copy(&mut self, path: &VPath) -> Result<Option<EditSessionRecord>> {
        let Some(session) = self
            .edit_sessions
            .sessions
            .values()
            .find(|session| session.record.source_path.as_ref() == Some(path))
        else {
            return Ok(None);
        };
        let record = session.record.clone();
        if session.discarded {
            self.close_edit_session(&record.id, false)?;
            return Ok(None);
        }
        self.check_edit_route(session, path)?;
        Ok(Some(record))
    }

    fn materialize_edit(
        &self,
        path: &VPath,
        meta: &Metadata,
        provider: &dyn VfsProvider,
    ) -> Result<Session> {
        let limit = self.editor_tools().remote_edit_max_bytes;
        if meta.size > limit {
            return Err(EditSessionError::SizeLimit {
                limit,
                observed: meta.size,
            }
            .into());
        }
        let id = new_id();
        let dir = self.edit_sessions.base_dir.as_deref().ok_or_else(|| {
            EditSessionError::SourceUnavailable {
                id: id.clone(),
                reason: "private storage is not configured",
            }
        })?;
        let file_name = edit_file_name(path)?;
        let route = self.edit_route(path)?;
        let file = create_private_session_file(
            dir,
            &id,
            file_name,
            &path.display(),
            Some(&route),
            meta.size,
            mtime_nanos(meta),
            limit,
            sync::VfsReader(provider.read(path)?),
        )
        .map_err(EditSessionError::from)?;
        Ok(track_materialized(
            file,
            path,
            route,
            file_name,
            meta,
            self.edit_session_notifier(),
        ))
    }

    fn edit_route(&self, path: &VPath) -> Result<String> {
        let kind = self.mounts.provider_kind_at(path)?;
        let identity = self.remote_identity_at(path);
        // Include the endpoint when available, including for archives on a remote mount.
        Ok(format!("{kind:?}:{identity:?}"))
    }

    pub(super) fn check_edit_route(&self, session: &Session, path: &VPath) -> Result<()> {
        let actual = self.edit_route(path)?;
        if session.record.source_route.as_deref() != Some(actual.as_str()) {
            return Err(EditSessionError::SourceUnavailable {
                id: session.record.id.clone(),
                reason: "the original provider is not mounted",
            }
            .into());
        }
        Ok(())
    }
}

fn track_materialized(
    file: MaterializedSession,
    path: &VPath,
    route: String,
    file_name: &str,
    meta: &Metadata,
    notifier: ChangeNotifier,
) -> Session {
    let manifest = EditSessionManifest {
        session_id: file.session_id.clone(),
        source_path: path.display(),
        source_route: Some(route.clone()),
        file_name: file_name.into(),
        base_sha256: file.base_sha256.clone(),
        base_source_size: meta.size,
        base_source_mtime_nanos: mtime_nanos(meta),
        owner_pid: std::process::id(),
        created_at_unix_secs: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs()),
    };
    let record = EditSessionRecord {
        id: file.session_id,
        source_path: Some(path.clone()),
        source_route: Some(route),
        temp_file: file.file_path,
        state: EditSessionState::Clean,
        dirty: false,
        conflict: false,
        current_sha256: Some(file.base_sha256),
        last_error: None,
        active_job_id: None,
    };
    Session::new(record, Some(manifest), file.session_dir, notifier)
}

fn edit_file_name(path: &VPath) -> Result<&str> {
    // The manifest must round-trip to the original path after a restart.
    let display = path.display();
    if !VPath::parse(&display).is_ok_and(|parsed| parsed == *path) {
        return Err(CoreError::EditorPathUnsupported { path: display });
    }
    path.segments()
        .last()
        .and_then(|name| name.as_os_str().to_str())
        .ok_or(CoreError::EditorPathUnsupported { path: display })
}
