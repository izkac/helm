//! One cancellable Add offer. Provider inspection is owned, read-only, and off-lock.
use super::Workspace;
use crate::favorites::invalid;
use crate::{CoreError, Result};
use quickthorn_api::{
    DroppedFavoriteDraft, FavoriteRecord, FavoriteTarget, RecordedTransferSource,
};
use quickthorn_vfs::{FileType, MountedProvider, VPath, VfsProvider};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

static NEXT_DROPPED: AtomicU64 = AtomicU64::new(1);

pub(super) struct PendingDroppedFavorite {
    intent: String,
    token: u64,
    path: VPath,
    routing: u64,
    revision: String,
    draft: Option<DroppedFavoriteDraft>,
}

pub struct PreparedDroppedFavorite {
    token: u64,
    path: VPath,
    mounts: MountedProvider,
    inspect: bool,
    _permit: Option<InspectionPermit>,
}
struct InspectionPermit(Arc<AtomicBool>);
impl Drop for InspectionPermit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
pub struct DroppedFavoriteOutcome {
    token: u64,
    result: Result<()>,
}

impl PreparedDroppedFavorite {
    pub fn token(&self) -> u64 {
        self.token
    }
    pub fn requires_provider_work(&self) -> bool {
        self.inspect
    }
    pub fn perform(self) -> DroppedFavoriteOutcome {
        let result = if self.inspect {
            self.mounts
                .metadata(&self.path)
                .map_err(CoreError::from)
                .and_then(|metadata| {
                    if metadata.file_type == FileType::Dir {
                        Ok(())
                    } else {
                        Err(invalid(
                            "source",
                            "Drop a single folder to save it, or drop on a favorite to copy",
                        )
                        .into())
                    }
                })
        } else {
            Ok(())
        };
        DroppedFavoriteOutcome {
            token: self.token,
            result,
        }
    }
}

impl Workspace {
    pub fn prepare_dropped_favorite(
        &mut self,
        source: RecordedTransferSource,
        intent: String,
    ) -> Result<PreparedDroppedFavorite> {
        validate_intent(&intent)?;
        let routing = self.mounts.routing_revision();
        let (path, inspect) = match source {
            RecordedTransferSource::Pane { source } => {
                let (_, rows) = self.capture_file_export(
                    source.source_id,
                    source.pane,
                    source.tab,
                    source.generation,
                    source.fallback_index,
                    false,
                )?;
                if rows.len() != 1 || !rows[0].directory || rows[0].symlink {
                    return Err(invalid(
                        "source",
                        "Drop a single folder to save it, or drop on a favorite to copy",
                    )
                    .into());
                }
                (rows[0].path.clone(), false)
            }
            RecordedTransferSource::Retained { capture } => {
                (self.retained_favorite_folder(capture)?, false)
            }
            RecordedTransferSource::External { paths } => {
                super::interchange::capture_count(paths.len())?;
                let mut bytes = 256;
                for path in &paths {
                    super::interchange::capture_bytes(
                        &mut bytes,
                        super::interchange::text_bytes(path).saturating_add(1),
                    )?;
                }
                if paths.len() != 1 {
                    return Err(invalid(
                        "source",
                        "Drop a single folder to save it, or drop on a favorite to copy",
                    )
                    .into());
                }
                let path = self.native_import_path(&paths[0]).map_err(|reason| {
                    CoreError::TransferSourceInvalid {
                        reason: reason.into(),
                    }
                })?;
                (path, true)
            }
        };
        // Refuse routes without durable identity before provider work or an offer.
        self.path_favorite_draft(&path)?;
        let permit = if inspect {
            self.dropped_inspection
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| CoreError::TransferCaptureBusy)?;
            Some(InspectionPermit(self.dropped_inspection.clone()))
        } else {
            None
        };
        let token = NEXT_DROPPED.fetch_add(1, Ordering::Relaxed);
        self.dropped_favorite = Some(PendingDroppedFavorite {
            intent,
            token,
            path: path.clone(),
            routing,
            revision: self.hotlist.revision(),
            draft: None,
        });
        Ok(PreparedDroppedFavorite {
            token,
            path,
            mounts: self.mounts.clone(),
            inspect,
            _permit: permit,
        })
    }

    pub fn finish_dropped_favorite(
        &mut self,
        outcome: DroppedFavoriteOutcome,
    ) -> Result<DroppedFavoriteDraft> {
        let pending = self
            .dropped_favorite
            .as_ref()
            .filter(|pending| {
                pending.token == outcome.token && pending.routing == self.mounts.routing_revision()
            })
            .ok_or(CoreError::FolderTargetStale)?;
        if let Err(error) = outcome.result {
            self.release_dropped_favorite(outcome.token);
            return Err(error);
        }
        let mut draft = self.path_favorite_draft(&pending.path)?;
        draft.token = pending.token;
        if let Some(pending) = self.dropped_favorite.as_mut() {
            pending.draft = Some(draft.clone());
        }
        Ok(draft)
    }

    pub fn release_dropped_favorite(&mut self, token: u64) {
        if self
            .dropped_favorite
            .as_ref()
            .is_some_and(|pending| pending.token == token)
        {
            self.dropped_favorite = None;
        }
    }

    pub fn cancel_dropped_favorite(&mut self, intent: &str) -> Result<()> {
        validate_intent(intent)?;
        if self
            .dropped_favorite
            .as_ref()
            .is_some_and(|pending| pending.intent == intent)
        {
            self.dropped_favorite = None;
        }
        Ok(())
    }

    pub(super) fn dropped_favorite_record(
        &self,
        token: u64,
        connection: Option<&str>,
    ) -> Result<(FavoriteRecord, String)> {
        let pending = self
            .dropped_favorite
            .as_ref()
            .filter(|pending| {
                pending.token == token && pending.routing == self.mounts.routing_revision()
            })
            .ok_or(CoreError::FolderTargetStale)?;
        let draft = pending.draft.as_ref().ok_or(CoreError::FolderTargetStale)?;
        let current = self.path_favorite_draft(&pending.path)?;
        let target = match (&draft.target, &draft.connection, connection) {
            (Some(target), _, None) if current.target.as_ref() == Some(target) => target.clone(),
            (None, Some(remote), Some(id)) => {
                let saved = self.cached_saved_folder_connection(id)?;
                let identity =
                    super::folder_remotes::saved_identity(&saved, remote.relative_path.clone());
                let captured_matches = saved.host == remote.host
                    && match saved.kind {
                        crate::ConnectionKind::Sftp | crate::ConnectionKind::Transfer(_) => {
                            remote.kind.as_str() == saved.kind.as_str()
                                && remote.transport
                                    == saved.kind.fields(saved.remote_root.as_deref())
                                && remote.port == Some(saved.port)
                                && remote.username.as_deref() == Some(saved.username.as_str())
                                && remote.remote_root.as_deref()
                                    == Some(saved.remote_root.as_deref().unwrap_or("/"))
                        }
                        crate::ConnectionKind::Smb => {
                            remote.kind == quickthorn_api::ConnectionKind::Smb
                                && remote.share.as_deref()
                                    == Some(saved.share.as_deref().unwrap_or_default())
                        }
                    };
                if !captured_matches
                    || self.remote_identity_at(&pending.path).as_ref() != Some(&identity)
                {
                    return Err(invalid(
                        "saved_connection_id",
                        "Choose the saved connection matching the dropped folder",
                    )
                    .into());
                }
                FavoriteTarget::SavedConnection {
                    connection_id: id.into(),
                    relative_path: remote.relative_path.clone(),
                }
            }
            _ => {
                return Err(invalid(
                    "target",
                    "Save or choose the remote connection before adding this folder",
                )
                .into())
            }
        };
        Ok((
            FavoriteRecord::folder(String::new(), draft.name.clone(), target),
            pending.revision.clone(),
        ))
    }
}

fn validate_intent(intent: &str) -> Result<()> {
    if intent.is_empty() || intent.len() > 128 || intent.chars().any(char::is_control) {
        return Err(invalid(
            "intent",
            "Use a fresh dropped-folder intent of 1–128 bytes without control characters",
        )
        .into());
    }
    Ok(())
}
