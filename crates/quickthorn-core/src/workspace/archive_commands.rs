use std::sync::Arc;

use quickthorn_api::{
    ArchiveIndexStatus, ArchivePasswordInput, ArchiveTestArgs, ArchiveUnlockArgs, ConflictPolicy,
    PackArgs, PackEncryption, PackEncryptionMethod, UnpackArgs, VPathRepr,
};
use quickthorn_ops::{Engine, JobRequest, JobSpec, OpsError};
use quickthorn_vfs::{
    open_archive_provider_with_password_source, pack_kind_from_name, sniff_archive,
    validate_pack_encryption, ArchiveEncryptionMethod, ArchiveKey, ArchiveKind, ArchivePassword,
    ArchivePasswordScope, ArchivePasswordSource, ProviderKind, SevenZArchiveProvider, VPath,
    VfsError, VfsName, VfsProvider, ZipArchiveProvider,
};

use super::{commands::parse_command_vpath, ArchivePasswordRetention, Workspace};
use crate::command::{CommandId, NoArgs, Registry};
use crate::error::{CoreError, Result};

const UNPACK: &str = "file.unpack";
pub(crate) const UNLOCK: &str = "archive.unlock";
pub(crate) const FORGET: &str = "archive.forget_passwords";

/// The supplied password is visible only to this verification, never to a
/// concurrent read of an existing mount.
struct UnlockCandidate(ArchiveKey, ArchivePassword);

impl ArchivePasswordSource for UnlockCandidate {
    fn password_for(&self, key: &ArchiveKey) -> Option<ArchivePassword> {
        (key == &self.0).then(|| ArchivePassword::new(self.1.expose_secret().to_owned()))
    }

    fn rejected(&self, _: &ArchiveKey) {}
}

pub(super) fn attach_handlers(registry: &mut Registry<Workspace>) -> Result<()> {
    registry.attach_handler(CommandId::new(UNLOCK), Workspace::unlock_archive)?;
    registry.attach_handler(CommandId::new(FORGET), |ws, NoArgs| {
        ws.archive_passwords.clear();
        Ok(())
    })?;
    registry.attach_handler(CommandId::new("file.pack"), pack)?;
    // A key binding supplies null. Explicit calls can supply an options object.
    registry.attach_handler(CommandId::new(UNPACK), |ws, args: Option<UnpackArgs>| {
        unpack(ws, args.unwrap_or_default())
    })?;
    registry.attach_handler(
        CommandId::new("file.archive_test"),
        |ws, ArchiveTestArgs| ws.test_archives().map(|_| ()),
    )
}

impl Workspace {
    /// Apply the session's archive password retention policy.
    pub fn set_archive_password_retention(&mut self, retention: ArchivePasswordRetention) {
        self.apply_archive_password_retention(retention, false);
    }

    pub(super) fn apply_archive_password_retention(
        &mut self,
        retention: ArchivePasswordRetention,
        tightened: bool,
    ) {
        if tightened
            || (retention == ArchivePasswordRetention::WhileOpen
                && self.archive_password_retention != retention)
        {
            self.archive_passwords.retain(|key| {
                self.is_archive_mounted(&key.path) || self.archive_used_by_job(&key.path)
            });
        }
        self.archive_password_retention = retention;
    }

    pub(crate) fn archive_index_status(&self, archive: VPathRepr) -> Result<ArchiveIndexStatus> {
        let path = parse_command_vpath("ArchiveIndexStatus", &archive)?;
        let Some(status) = self
            .mounts
            .resolve(&path)
            .ok()
            .and_then(|(provider, relative)| {
                if relative.segments().is_empty() && provider.kind() == ProviderKind::Archive {
                    provider.archive_index_status()
                } else {
                    None
                }
            })
        else {
            return Ok(ArchiveIndexStatus::NotIndexed);
        };
        Ok(if let Some(error) = status.failure {
            ArchiveIndexStatus::Failed {
                kind: crate::error::vfs_error_kind(&error),
            }
        } else if status.building {
            ArchiveIndexStatus::Building {
                compressed_read: status.compressed_bytes.min(status.archive_size),
                compressed_total: status.archive_size,
                members: status.members_found,
            }
        } else {
            ArchiveIndexStatus::Ready {
                members: status.members_found,
                udf_present: status.udf_present,
            }
        })
    }

    pub(super) fn is_archive_mounted(&self, path: &VPath) -> bool {
        self.mounts.resolve(path).is_ok_and(|(provider, relative)| {
            relative.segments().is_empty() && provider.kind() == ProviderKind::Archive
        })
    }

    fn archive_used_by_job(&self, path: &VPath) -> bool {
        self.engine()
            .is_some_and(|engine| engine.job_using_path(path).is_some())
    }

    pub(super) fn prune_unused_archive_mounts(&mut self) {
        self.archive_passwords.release_finished_jobs(
            |path| self.is_archive_mounted(path) || self.archive_used_by_job(path),
            self.archive_password_retention == ArchivePasswordRetention::WhileOpen,
        );
        // Explicit registrations belong to their callers. On-demand archives
        // are released once no tab, viewer, edit session or job needs them.
        let mut mounted = self.mounts.temporary_archive_mount_points();
        mounted.sort_by_key(|path| std::cmp::Reverse(path.segments().len()));
        for path in mounted {
            if !self.archive_mount_in_use(&path) {
                self.unmount_temporary_archive(&path);
            }
        }
    }

    fn archive_mount_in_use(&self, path: &VPath) -> bool {
        self.any_tab_under_prefix(path)
            || self.archive_used_by_job(path)
            || self.edit_sessions.uses_archive(path)
            || self
                .viewer_session()
                .is_some_and(|viewer| viewer.path().segments().starts_with(path.segments()))
    }

    pub(super) fn unmount_archive(&mut self, path: &VPath) {
        self.mounts.unmount_archive(path);
        self.finish_archive_unmount(path);
    }

    pub(super) fn unmount_temporary_archive(&mut self, path: &VPath) {
        self.mounts.unmount_temporary_archive(path);
        self.finish_archive_unmount(path);
    }

    fn finish_archive_unmount(&mut self, path: &VPath) {
        if self.is_archive_mounted(path) {
            return;
        }
        if self.archive_password_retention == ArchivePasswordRetention::WhileOpen
            && !self.archive_used_by_job(path)
        {
            self.archive_passwords.forget(path);
        }
        if let Some(tree) = self.folder_tree.as_mut() {
            tree.remove_mount(path);
        }
    }

    /// Resolve the backing file even if an archive provider overlays it.
    pub(super) fn archive_file(
        &self,
        archive: &VPath,
    ) -> Result<(Arc<dyn VfsProvider + Send + Sync>, VPath)> {
        let Some((leaf, ancestors)) = archive.segments().split_last() else {
            return Err(VfsError::IsADirectory {
                path: archive.display(),
            }
            .into());
        };
        let (parent, mut relative) = self
            .mounts
            .resolve(&VPath::from_segments(ancestors.to_vec()))?;
        relative.push(leaf.clone());
        Ok((parent, relative))
    }

    pub(super) fn archive_provider(
        &self,
        parent: Arc<dyn VfsProvider + Send + Sync>,
        relative: VPath,
        kind: ArchiveKind,
        archive: &VPath,
    ) -> Result<Arc<dyn VfsProvider + Send + Sync>> {
        let passwords = self.archive_passwords.clone();
        if kind == ArchiveKind::SevenZ {
            let provider = SevenZArchiveProvider::new(parent, relative)
                .with_password_source(archive.clone(), passwords);
            provider.check_headers()?;
            return Ok(Arc::new(provider));
        }
        Ok(open_archive_provider_with_password_source(
            parent,
            relative,
            kind,
            archive.clone(),
            passwords,
        )?)
    }

    pub(crate) fn test_archives(&mut self) -> Result<quickthorn_api::JobId> {
        let sources = archive_sources(self)?;
        self.submit_job_returning_id(JobRequest::TestArchive { sources }, ConflictPolicy::Ask)
    }

    /// Execute the registered pack operation for an in-process caller that
    /// already has typed arguments. Apply the same dispatch checks before
    /// resolving selections and submitting to the queue.
    pub fn execute_archive_pack(
        &mut self,
        args: PackArgs,
        binding_chord: Option<&str>,
    ) -> Result<()> {
        crate::normalize_binding_chord(binding_chord)?;
        if self.focused_folder_tree().is_some() {
            return Err(CoreError::FileCommandInFolderTree);
        }
        self.poll_cmdline_refresh();
        pack(self, args)
    }

    /// Verify and remember a password supplied through a typed input. Registered
    /// as archive.unlock and also available to in-process callers.
    pub fn unlock_archive(&mut self, args: ArchiveUnlockArgs) -> Result<()> {
        let archive = parse_command_vpath(UNLOCK, &args.archive)?;
        if args.password.expose_secret().is_empty() {
            return Err(CoreError::InvalidArguments {
                id: UNLOCK.into(),
                message: "enter an archive password".into(),
            });
        }
        let mounted = self.ensure_archive_chain_mounted(&archive)?;
        let result = verify_and_remember(self, &archive, into_vfs_password(args.password));
        // The target may be a nested archive opened by a job or viewer. Its
        // ancestors were only needed to verify this command. Preserve passwords
        // granted for their first real use and leave the mount table as found.
        self.rollback_archive_mounts(&mounted);
        result?;
        self.retry_quick_view_after_unlock(&archive);
        Ok(())
    }
}

fn verify_and_remember(ws: &Workspace, archive: &VPath, password: ArchivePassword) -> Result<()> {
    let (parent, relative) = ws.archive_file(archive)?;
    let metadata = parent.metadata(&relative)?;
    let key = ArchiveKey {
        path: archive.clone(),
        size: metadata.size,
        mtime: metadata.mtime,
    };
    let kind = sniff_archive(parent.as_ref(), &relative)?;
    let verified = match kind {
        ArchiveKind::Zip => ZipArchiveProvider::new(parent.clone(), relative.clone())
            .verify_password(archive, &password),
        ArchiveKind::SevenZ => {
            let candidate = Arc::new(UnlockCandidate(
                key.clone(),
                ArchivePassword::new(password.expose_secret().to_owned()),
            ));
            SevenZArchiveProvider::new(parent.clone(), relative.clone())
                .with_password_source(archive.clone(), candidate)
                .check_headers()
        }
        _ => return Err(VfsError::Unsupported { op: UNLOCK }.into()),
    };
    remember_if_verified(ws, parent.as_ref(), &relative, key, password, verified)
}

fn remember_if_verified(
    ws: &Workspace,
    parent: &dyn VfsProvider,
    relative: &VPath,
    key: ArchiveKey,
    password: ArchivePassword,
    verified: quickthorn_vfs::Result<()>,
) -> Result<()> {
    if matches!(verified, Err(VfsError::ArchivePasswordRejected { .. })) {
        ws.archive_passwords.reject_if_current(&key, &password);
    }
    verified?;
    let current = parent.metadata(relative)?;
    if (current.size, current.mtime) != (key.size, key.mtime) {
        ws.archive_passwords.forget(&key.path);
        return Err(VfsError::InvalidInput {
            message: format!("Archive changed while unlocking {}", key.path),
        }
        .into());
    }
    if ws.archive_used_by_job(&key.path) {
        ws.archive_passwords.hold_for_job(key.path.clone());
    }
    ws.archive_passwords.insert(key, password);
    Ok(())
}

fn archive_sources(ws: &mut Workspace) -> Result<Vec<VPath>> {
    let sources = ws.chosen_paths()?;
    if ws.active_tab_in_find_mode() {
        ws.ensure_archive_chains_mounted(&sources)?;
    }
    Ok(sources)
}

fn pack(ws: &mut Workspace, args: PackArgs) -> Result<()> {
    let sources = archive_sources(ws)?;
    let mut destination = ws.other_pane_path()?;
    destination.push(VfsName::from(args.name.as_str()));
    let request = JobRequest::Pack {
        sources,
        destination,
    };
    ws.refuse_git_revision_job(&request)?;
    let capture = ws.plan_operation_capture(&request);
    let engine = ws.engine().ok_or(CoreError::NoEngine)?;
    let mut spec = JobSpec::new(request, ConflictPolicy::Ask);
    spec.pack_no_compression = args.no_compression;
    let job = submit_pack(engine, spec, args.encryption, args.password)
        .map_err(crate::dispatch::from_ops)?;
    ws.record_operation_capture(job, capture);
    Ok(())
}

pub(crate) fn into_vfs_password(password: ArchivePasswordInput) -> ArchivePassword {
    ArchivePassword::new(password.expose_secret().to_owned())
}

pub(crate) fn submit_pack(
    engine: &Engine,
    spec: JobSpec,
    encryption: Option<PackEncryption>,
    password: Option<ArchivePasswordInput>,
) -> quickthorn_ops::Result<quickthorn_api::JobId> {
    match (encryption, password) {
        (None, None) => engine.submit(spec),
        (Some(encryption), Some(password)) => match encryption.method {
            PackEncryptionMethod::Aes256 => engine.submit_encrypted_pack(
                spec,
                encryption.encrypt_names,
                into_vfs_password(password),
            ),
        },
        (Some(encryption), None) => {
            let JobRequest::Pack { destination, .. } = &spec.request else {
                return Err(OpsError::InvalidRequest {
                    message: "encryption requires a pack job".into(),
                });
            };
            let kind = destination
                .segments()
                .last()
                .and_then(|name| pack_kind_from_name(&name.display()))
                .ok_or_else(|| OpsError::InvalidRequest {
                    message: "unsupported pack extension".into(),
                })?;
            validate_pack_encryption(kind, encryption.encrypt_names)?;
            Err(VfsError::ArchivePasswordRequired {
                archive: destination.clone(),
                scope: ArchivePasswordScope::Members,
                method: ArchiveEncryptionMethod::ZipAes,
            }
            .into())
        }
        (None, Some(_)) => Err(OpsError::InvalidRequest {
            message: "choose encryption to use a pack password".into(),
        }),
    }
}

fn unpack(ws: &mut Workspace, args: UnpackArgs) -> Result<()> {
    let sources = archive_sources(ws)?;
    let destination = match args.dest {
        Some(dest) => parse_command_vpath(UNPACK, &dest)?,
        None => ws.other_pane_path()?,
    };
    ws.submit_job_with_policy(
        JobRequest::Unpack {
            sources,
            destination,
            each_to_separate_subdir: args.each_to_separate_subdir,
            preserve_paths: args.preserve_paths,
            filter: args.filter,
        },
        args.conflict_policy.unwrap_or(ConflictPolicy::Ask),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn archive_api_errors_keep_their_structured_fields() {
        use quickthorn_api::{ApiError, ApiErrorKind as Kind, ArchivePasswordMethod as Method};
        use quickthorn_vfs::{ArchiveEncryptionMethod, ArchivePasswordScope, VPath, VfsError};

        let archive = VPath::parse("/locked.zip").unwrap();
        for (error, expected) in [
            (
                VfsError::ArchivePasswordRequired {
                    archive: archive.clone(),
                    method: ArchiveEncryptionMethod::ZipAes,
                    scope: ArchivePasswordScope::Members,
                },
                Kind::ArchivePasswordRequired {
                    archive: "/locked.zip".into(),
                    method: Method::ZipAes,
                    scope: quickthorn_api::ArchivePasswordScope::Members,
                },
            ),
            (
                VfsError::ArchivePasswordRejected {
                    archive,
                    method: ArchiveEncryptionMethod::ZipAes,
                },
                Kind::ArchivePasswordRejected {
                    archive: "/locked.zip".into(),
                },
            ),
            (
                VfsError::ArchiveEncryptionUnsupported {
                    method: "encryption fixture",
                },
                Kind::ArchiveEncryptionUnsupported {
                    method: "encryption fixture".into(),
                },
            ),
            (
                VfsError::ArchiveIndexLimit {
                    limit: "member count",
                    max: 40,
                },
                Kind::ArchiveIndexLimit {
                    limit: "member count".into(),
                },
            ),
            (
                VfsError::ArchiveNeedsLocalFile {
                    size: 400,
                    cap: 300,
                },
                Kind::ArchiveNeedsLocalFile {
                    size: 400,
                    cap: 300,
                },
            ),
        ] {
            let actual = ApiError::from(crate::CoreError::Vfs(error));
            assert_eq!(actual.kind, expected);
            let wire = serde_json::to_value(actual).unwrap();
            assert!(!wire.to_string().contains("\"password\""));
        }
    }

    #[test]
    fn archive_password_stays_out_of_debug_and_typed_serialization() {
        let password = "confidential-fixture-value";
        let wire = serde_json::json!({"archive": "/locked.zip", "password": password});
        let typed: super::ArchiveUnlockArgs = serde_json::from_value(wire.clone()).unwrap();
        let command = quickthorn_api::Command::Execute {
            id: super::UNLOCK.into(),
            args: wire,
            binding_chord: None,
        };
        for debug in [format!("{typed:?}"), format!("{command:?}")] {
            assert!(debug.contains("[REDACTED]"));
            assert!(!debug.contains(password));
        }
        assert!(serde_json::to_value(typed)
            .unwrap()
            .get("password")
            .is_none());
    }
}
