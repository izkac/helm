use std::fs;
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;

use chrono::{DateTime, NaiveDate, Utc};
use quickthorn_api::{
    ConflictPolicy, ErrorPolicy, JobId, ManagedRestoreCommand, ManagedRestoreReport,
};
use quickthorn_ops::{
    ControlState, Engine, Executed, ItemContext, ItemMutation, JobRequest, JobSpec, PlanItem,
    RelocationIdentity,
};
use quickthorn_platform::folder_identity::FolderIdentity;
use quickthorn_vfs::{VPath, VfsError, VfsProvider};
use rand::TryRng as _;
use serde::{Deserialize, Serialize};

use super::config::{Config, Documents};
use super::plan::contains_path;
use super::plan_file::{canonicalize, current_platform, plan_identity, walk_before_move};
use super::quarantine_store::{
    plain_identity, sync_directory, Location, Receipt, QUARANTINE_DIRECTORY,
};
use super::{ManagedError, ManagedStore};

pub(super) const RECEIPT_EXTENSION: &str = ".receipt.json";
pub(super) const PENDING_EXTENSION: &str = ".pending.json";
const RECEIPT_LIMIT: usize = 1024 * 1024;

impl ManagedStore {
    /// Return the exact quarantined folder to its original path without replacing an entry.
    pub fn restore(
        &self,
        command: &ManagedRestoreCommand,
    ) -> Result<ManagedRestoreReport, ManagedError> {
        self.restore_using(command, None).map(|(_, report)| report)
    }

    pub(crate) fn restore_in_workspace(
        &self,
        command: &ManagedRestoreCommand,
        engine: &Engine,
    ) -> Result<(Option<JobId>, ManagedRestoreReport), ManagedError> {
        self.restore_using(command, Some(engine))
    }

    fn restore_using(
        &self,
        command: &ManagedRestoreCommand,
        engine: Option<&Engine>,
    ) -> Result<(Option<JobId>, ManagedRestoreReport), ManagedError> {
        let _settings = self.lock_writer()?;
        let (documents, _, _) = Documents::read(&self.dir)?;
        let config = documents.validate(&self.dir)?;
        let config_dir = canonicalize(&self.dir).map_err(|error| {
            ManagedError::io(&self.dir, "resolve configuration directory", error)
        })?;
        let recovery = super::quarantine_recovery::reconcile(&config, &config_dir, None);
        match restore_folder(&command.receipt, &config, &config_dir, engine) {
            Ok((job, mut report)) => {
                report.recovery = recovery;
                Ok((job, report))
            }
            Err(error) => Err(error.after_recovery(recovery)),
        }
    }

    pub(super) fn retire_restored_receipt(
        &self,
        path: &Path,
        engine: &Engine,
    ) -> Result<(), ManagedError> {
        let _settings = self.lock_writer()?;
        let (documents, _, _) = Documents::read(&self.dir)?;
        let config = documents.validate(&self.dir)?;
        let config_dir = canonicalize(&self.dir).map_err(|error| {
            ManagedError::io(&self.dir, "resolve configuration directory", error)
        })?;
        let retire = || -> io::Result<()> {
            let folder = RecordedFolder::open(path, &config, &config_dir)?;
            if folder.actionable_path()?.is_none() && folder.restore_undo_is_obsolete(engine)? {
                folder.remove_receipt()?;
                let from =
                    VPath::from_os_path(&folder.receipt.original).map_err(io::Error::other)?;
                let to = VPath::from_os_path(&folder.folder).map_err(io::Error::other)?;
                engine.forget_managed_receipt(&from, &to, &folder.receipt_digest());
            }
            Ok(())
        };
        retire().map_err(|error| ManagedError::io(path, "retire restore receipt", error))
    }

    pub(super) fn retry_receipt_metadata_cleanup(
        &self,
        engine: &Engine,
    ) -> Result<(), ManagedError> {
        let obligations = engine.managed_receipt_obligations();
        if obligations.is_empty() {
            return Ok(());
        }
        let _settings = self.lock_writer()?;
        let (documents, _, _) = Documents::read(&self.dir)?;
        let config = documents.validate(&self.dir)?;
        let config_dir = canonicalize(&self.dir).map_err(|error| {
            ManagedError::io(&self.dir, "resolve configuration directory", error)
        })?;
        let mut failure = None;
        for obligation in obligations {
            if let Err(error) = retry_companion_cleanup(&config, &config_dir, engine, obligation) {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), |error| {
            Err(ManagedError::io(
                &self.dir,
                "retire managed receipt metadata",
                error,
            ))
        })
    }
}

pub(super) fn retry_companion_cleanup(
    config: &Config,
    config_dir: &Path,
    engine: &Engine,
    obligation: quickthorn_ops::ManagedReceiptObligation,
) -> io::Result<()> {
    let restored = obligation.receipt.restore_generation.is_some();
    let quarantined = if restored {
        &obligation.from
    } else {
        &obligation.to
    };
    let Ok(native) = engine.provider().to_os_path(quarantined) else {
        return Ok(());
    };
    let Some(name) = native.file_name().and_then(std::ffi::OsStr::to_str) else {
        return Ok(());
    };
    let Some((id, _)) = name
        .split_once('-')
        .filter(|(id, suffix)| lower_hex(id, 16) && !suffix.is_empty())
    else {
        return Ok(());
    };
    let Some(date) = native
        .parent()
        .and_then(Path::file_name)
        .and_then(std::ffi::OsStr::to_str)
        .filter(|date| valid_date(date))
    else {
        return Ok(());
    };
    let Some(root) = config
        .roots
        .iter()
        .filter_map(|root| root.path.as_deref())
        .find(|root| {
            let candidate = root.join(QUARANTINE_DIRECTORY).join(date).join(name);
            maps_to_local_path(engine.provider().as_ref(), quarantined, &candidate)
        })
    else {
        return Ok(());
    };
    let location = Location::existing(root, date)?;
    let receipt = location.date.join(format!("{name}{RECEIPT_EXTENSION}"));
    let original_vpath = if restored {
        &obligation.to
    } else {
        &obligation.from
    };
    let original_staging = engine
        .provider()
        .to_os_path(original_vpath)
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .filter(|parent| parent != root)
        .map(|parent| parent.join(format!(".quickthorn-staging.relocation.quarantine-{id}")));
    let mut reserves = vec![
        receipt.clone(),
        location.date.join(name),
        location.date.join(format!("{name}{PENDING_EXTENSION}")),
        location.date.join(format!(".quickthorn-purging-{name}")),
        location
            .date
            .join(format!(".quickthorn-staging.relocation.restore-{id}")),
        location
            .date
            .join(format!(".quickthorn-staging.relocation.purge-{id}")),
        location
            .date
            .join(format!(".quickthorn-staging.relocation.return-{id}")),
        root.join(format!(".quickthorn-staging.relocation.quarantine-{id}")),
    ];
    if let Some(staging) = original_staging {
        reserves.push(staging);
    }
    for path in reserves {
        if exists(&path)? {
            return Ok(());
        }
    }
    if engine.can_retire_relocation_receipt(
        &obligation.from,
        &obligation.to,
        &obligation.receipt,
        obligation.owner,
    ) {
        if let Some((_, owner)) =
            load_restore_owner(config_dir, &receipt, &obligation.receipt.digest)?
        {
            if Some(owner.generation) != obligation.receipt.restore_generation {
                // Both directions share this receipt. Leave their proofs
                // available until the owning Restore obligation is retried.
                return Ok(());
            }
            remove_restore_owner(
                config_dir,
                &receipt,
                &obligation.receipt.digest,
                Some(&owner),
            )?;
        }
        engine.forget_managed_receipt(&obligation.from, &obligation.to, &obligation.receipt.digest);
    }
    Ok(())
}

fn restore_folder(
    path: &Path,
    config: &Config,
    config_dir: &Path,
    engine: Option<&Engine>,
) -> Result<(Option<JobId>, ManagedRestoreReport), ManagedError> {
    let candidate = RecordedFolder::open(path, config, config_dir)
        .map_err(|error| ManagedError::io(path, "verify quarantine receipt", error))?;
    let original = &candidate.receipt.original;
    let source = candidate
        .actionable_path()
        .map_err(|error| ManagedError::io(&candidate.path, "locate quarantined folder", error))?;
    if source.is_none()
        && plain_identity(original)
            .is_ok_and(|identity| plan_identity(&identity) == candidate.receipt.identity)
    {
        // Another configuration can manage this root and still need the receipt
        // for its queue's Undo. Only the writer that moves the folder can clean
        // up here. Journal-proven retirement handles already-home receipts.
        return Ok((None, candidate.finish_restore(true)));
    }
    let source = source.ok_or_else(|| {
        ManagedError::Quarantine(format!(
            "There is no quarantined folder for receipt {}.",
            candidate.path.display()
        ))
    })?;
    if exists(original)
        .map_err(|error| ManagedError::io(original, "check restore destination", error))?
    {
        return Err(occupied(original));
    }
    let (identity, bytes) = candidate
        .check_folder(&source)
        .map_err(ManagedError::Quarantine)?;
    if let Some(engine) = engine {
        return restore_job(engine, candidate, source, bytes)
            .map(|(job, report)| (Some(job), report));
    }
    move_home(&candidate, &source, &identity)?;
    Ok((None, candidate.finish_restore(false)))
}

fn move_home(
    candidate: &RecordedFolder,
    source: &Path,
    identity: &FolderIdentity,
) -> Result<(), ManagedError> {
    let original = &candidate.receipt.original;
    candidate.verify_live_receipt().map_err(|error| {
        ManagedError::io(&candidate.path, "verify receipt before restore", error)
    })?;
    let destination_parent = match original.parent() {
        Some(parent) if parent == candidate.location.root => {
            candidate.location.root_identity.clone()
        }
        Some(parent) => {
            match fs::create_dir(parent) {
                Ok(()) => {
                    sync_directory(&candidate.location.root).map_err(|error| {
                        ManagedError::io(
                            &candidate.location.root,
                            "sync managed root after creating folder type directory",
                            error,
                        )
                    })?;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(ManagedError::io(
                        parent,
                        "prepare folder type directory",
                        error,
                    ));
                }
            }
            plain_identity(parent).map_err(|error| {
                ManagedError::io(parent, "verify folder type directory before restore", error)
            })?
        }
        None => {
            return Err(ManagedError::Quarantine(
                "Could not determine the restore parent directory.".into(),
            ))
        }
    };
    let tag = format!("restore-{}", candidate.id);
    if let Err(error) = move_verified_folder(source, original, identity, &destination_parent, &tag)
    {
        if error.kind() == io::ErrorKind::AlreadyExists {
            return Err(occupied(original));
        }
        return Err(ManagedError::Quarantine(format!(
                "Could not restore {}. Check the original path, {}, and recovery folder {}. The receipt remains at {}. {error}",
                original.display(),
                source.display(),
                candidate.location.date.join(format!(".quickthorn-staging.relocation.{tag}")).display(),
                candidate.path.display(),
            )));
    }

    Ok(())
}

fn restore_job(
    engine: &Engine,
    candidate: RecordedFolder,
    source: PathBuf,
    bytes: u64,
) -> Result<(JobId, ManagedRestoreReport), ManagedError> {
    let queue_error =
        |error: quickthorn_vfs::VPathError| ManagedError::Quarantine(error.to_string());
    let from = VPath::from_os_path(&source).map_err(queue_error)?;
    let to = VPath::from_os_path(&candidate.receipt.original).map_err(queue_error)?;
    let spec = JobSpec::new(
        JobRequest::Rename {
            from: from.clone(),
            to: to.clone(),
        },
        ConflictPolicy::Fail,
    )
    .with_error_policy(ErrorPolicy::Stop);
    let item = PlanItem::move_entry(from.clone(), to.clone(), bytes).as_directory();
    let mut incarnation_seed = [0; 16];
    rand::rngs::SysRng
        .try_fill_bytes(&mut incarnation_seed)
        .map_err(|error| {
            ManagedError::Quarantine(format!("Could not identify the restore queue. {error}"))
        })?;
    let generation = incarnation_seed;
    let (send, receive) = mpsc::sync_channel(1);
    let job = engine
        .submit_reviewed_restore(
            spec,
            item,
            incarnation_seed,
            move |context, job, incarnation| {
                if context.control.state() != ControlState::Run {
                    return Executed::Interrupted;
                }
                let owner = RestoreUndoRecord {
                    incarnation,
                    job,
                    generation,
                    receipt_digest: candidate.receipt_digest(),
                    receipt: candidate.path.clone(),
                };
                let result = restore_reviewed(context, &candidate, &source, &from, &to, &owner);
                match result {
                    Ok(Some((identity, bytes))) => {
                        let _ = send.send(Ok(candidate.finish_restore(true)));
                        Executed::Done {
                            bytes,
                            mutations: vec![ItemMutation::ManagedRelocated {
                                from: from.clone(),
                                to: to.clone(),
                                identity,
                                receipt: quickthorn_ops::ManagedRelocation {
                                    digest: owner.receipt_digest,
                                    restore_generation: Some(owner.generation),
                                },
                            }],
                        }
                    }
                    Ok(None) => Executed::Interrupted,
                    Err(RestoreStepError::Before(error)) => {
                        let message = error.to_string();
                        let _ = send.send(Err(error));
                        Executed::Failed(VfsError::Io { message })
                    }
                    Err(RestoreStepError::After(error)) => {
                        let message = error.to_string();
                        let _ = send.send(Err(error));
                        Executed::FailedWithMutations {
                            error: VfsError::Io {
                                message: message.clone(),
                            },
                            mutations: vec![ItemMutation::Irreversible { reason: message }],
                        }
                    }
                }
            },
        )
        .map_err(|error| ManagedError::Quarantine(error.to_string()))?;
    let state = engine.wait_terminal(job);
    match receive.try_recv() {
        Ok(Ok(report)) if state.is_some_and(quickthorn_api::JobState::is_clean_success) => {
            Ok((job, report))
        }
        Ok(Err(error)) => Err(error),
        _ => Err(ManagedError::Quarantine(format!(
            "Restore job {job} did not complete. Check Operations."
        ))),
    }
}

enum RestoreStepError {
    Before(ManagedError),
    After(ManagedError),
}

impl From<ManagedError> for RestoreStepError {
    fn from(error: ManagedError) -> Self {
        Self::Before(error)
    }
}

fn restore_reviewed(
    context: &ItemContext<'_>,
    candidate: &RecordedFolder,
    source: &Path,
    from: &VPath,
    to: &VPath,
    owner: &RestoreUndoRecord,
) -> Result<Option<(RelocationIdentity, u64)>, RestoreStepError> {
    let original = &candidate.receipt.original;
    if !maps_to_local_path(context.provider, from, source)
        || !maps_to_local_path(context.provider, to, original)
        || !context.provider.supports_guarded_relocation(from, to)
    {
        return Err(
            ManagedError::Quarantine("Could not prepare Undo on this location.".into()).into(),
        );
    }
    if source != candidate.folder {
        return Err(ManagedError::Quarantine(
            "This folder is staged for purge. Use quickthorn-cli managed restore to recover it."
                .into(),
        )
        .into());
    }
    let (native, bytes) = candidate
        .check_folder(source)
        .map_err(ManagedError::Quarantine)?;
    let token = context
        .provider
        .capture_directory_relocation_identity(from)
        .map_err(|error| ManagedError::Quarantine(error.to_string()))?;
    let identity = RelocationIdentity::new(token)
        .map_err(|error| ManagedError::Quarantine(error.to_string()))?;
    if context.control.state() != ControlState::Run {
        return Ok(None);
    }
    candidate
        .keep_for_undo(owner)
        .map_err(|error| ManagedError::io(&candidate.path, "save restore Undo record", error))?;
    if context.control.state() != ControlState::Run {
        let _ = candidate.remove_restore_owner(Some(owner));
        return Ok(None);
    }
    if let Err(error) = move_home(candidate, source, &native) {
        // A failed guard can leave the verified source in place. Keep the
        // record when the move's location needs checking.
        let staging = candidate.location.date.join(format!(
            ".quickthorn-staging.relocation.restore-{}",
            candidate.id
        ));
        if plain_identity(source).is_ok_and(|identity| identity == native)
            && exists(&staging).is_ok_and(|present| !present)
        {
            let _ = candidate.remove_restore_owner(Some(owner));
            return Err(error.into());
        }
        return Err(RestoreStepError::After(error));
    }
    if let Err(error) = candidate.verify_live_receipt() {
        return Err(RestoreStepError::After(ManagedError::Quarantine(format!(
            "The folder moved to {}, but its receipt changed at {}. The restore record remains at {}. {error}",
            original.display(), candidate.path.display(), candidate.restore_owner_path().display(),
        ))));
    }
    Ok(Some((identity, bytes)))
}

pub(crate) fn maps_to_local_path(provider: &dyn VfsProvider, vpath: &VPath, native: &Path) -> bool {
    provider.to_os_path(vpath).is_ok_and(|resolved| {
        resolved == native
            || VPath::from_os_path(&resolved)
                .ok()
                .zip(VPath::from_os_path(native).ok())
                .is_some_and(|(resolved, native)| resolved == native)
    })
}

fn occupied(path: &Path) -> ManagedError {
    ManagedError::Quarantine(format!(
        "The original path {} is occupied. The folder is still restorable from quarantine after that path is cleared.",
        path.display()
    ))
}

pub(super) struct RecordedFolder {
    pub path: PathBuf,
    pub location: Location,
    pub folder: PathBuf,
    pub id: String,
    pub receipt: Receipt,
    receipt_contents: Vec<u8>,
    config_dir: PathBuf,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct RestoreUndoRecord {
    incarnation: [u8; 16],
    job: JobId,
    generation: [u8; 16],
    receipt_digest: [u8; 32],
    receipt: PathBuf,
}

impl RecordedFolder {
    pub fn open(path: &Path, config: &Config, config_dir: &Path) -> io::Result<Self> {
        Self::open_receipt(path, config, config_dir, RECEIPT_EXTENSION)
    }

    pub fn open_pending(path: &Path, config: &Config, config_dir: &Path) -> io::Result<Self> {
        Self::open_receipt(path, config, config_dir, PENDING_EXTENSION)
    }

    fn open_receipt(
        path: &Path,
        config: &Config,
        config_dir: &Path,
        extension: &str,
    ) -> io::Result<Self> {
        if path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(invalid_receipt("The receipt path contains '..'."));
        }
        let absolute = std::path::absolute(path)?;
        #[cfg(windows)]
        let absolute = dunce::simplified(&absolute).to_path_buf();
        let path = absolute;
        let invalid_layout =
            || invalid_receipt("The receipt is outside the expected quarantine layout.");
        let day = path.parent().ok_or_else(invalid_layout)?;
        let date = day
            .file_name()
            .and_then(|p| p.to_str())
            .ok_or_else(invalid_layout)?;
        let name = path
            .file_name()
            .and_then(|p| p.to_str())
            .and_then(|p| p.strip_suffix(extension))
            .ok_or_else(invalid_layout)?;
        let (id, suffix) = name.split_once('-').ok_or_else(invalid_layout)?;
        if !lower_hex(id, 16) || suffix.is_empty() || !valid_date(date) {
            return Err(invalid_layout());
        }
        let configured_root = config
            .roots
            .iter()
            .find(|root| {
                root.path.as_ref().is_some_and(|root| {
                    path.as_os_str()
                        == root
                            .join(QUARANTINE_DIRECTORY)
                            .join(date)
                            .join(format!("{name}{extension}"))
                            .as_os_str()
                })
            })
            .ok_or_else(invalid_layout)?;
        let root = configured_root.path.as_deref().ok_or_else(invalid_layout)?;
        let location = Location::existing(root, date)?;
        let receipt_contents = read_receipt(&path, &location)?;
        let receipt: Receipt = serde_json::from_slice(&receipt_contents)?;
        let folder = day.join(name);
        let date_matches = DateTime::parse_from_rfc3339(&receipt.quarantined_at)
            .is_ok_and(|at| at.with_timezone(&Utc).format("%Y-%m-%d").to_string() == date);
        let original_name = receipt
            .original
            .file_name()
            .and_then(|p| p.to_str())
            .ok_or_else(invalid_layout)?;
        let staging_parent = receipt.original.parent().unwrap_or(root);
        if receipt.schema != "quickthorn.quarantine/v1"
            || receipt.root != configured_root.id
            || !lower_hex(&receipt.plan_id, 64)
            || !date_matches
            || receipt.destination.as_os_str() != folder.as_os_str()
            || !configured_root.matches_original_path(&receipt.original, &config.kinds)
            || original_name.eq_ignore_ascii_case(QUARANTINE_DIRECTORY)
            || suffix != original_name.chars().take(48).collect::<String>()
            || receipt.staging.as_ref().is_some_and(|staging| {
                staging.as_os_str()
                    != staging_parent
                        .join(format!(".quickthorn-staging.relocation.quarantine-{id}"))
                        .as_os_str()
            })
        {
            return Err(invalid_receipt(
                "The receipt fields disagree with the quarantine location.",
            ));
        }
        let platform = current_platform();
        if contains_path(&receipt.original, config_dir, platform)
            || contains_path(&location.date, config_dir, platform)
            || config
                .roots
                .iter()
                .filter_map(|root| root.path.as_deref())
                .any(|root| contains_path(&receipt.original, root, platform))
        {
            return Err(invalid_receipt(
                "The original path contains a configured managed location or Quickthorn's configuration.",
            ));
        }
        if extension == RECEIPT_EXTENSION
            && (exists(&day.join(format!("{name}{PENDING_EXTENSION}")))?
                || receipt
                    .staging
                    .as_ref()
                    .map(|path| exists(path))
                    .transpose()?
                    .unwrap_or(false))
        {
            return Err(invalid_receipt(
                "A quarantine move is still pending. Keep the receipt and recovery folder.",
            ));
        }
        Ok(Self {
            id: id.into(),
            path,
            location,
            folder,
            receipt,
            receipt_contents,
            config_dir: config_dir.into(),
        })
    }

    pub fn final_receipt(&self) -> PathBuf {
        let name = self
            .folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        self.location
            .date
            .join(format!("{name}{RECEIPT_EXTENSION}"))
    }

    pub fn publish_receipt(&self) -> io::Result<()> {
        self.location.revalidate()?;
        sync_directory(&self.location.date)?;
        quickthorn_platform::quarantine_fs::finish_receipt(
            &self.path,
            &self.final_receipt(),
            &self.location.date_identity,
            &self.receipt_contents,
        )?;
        sync_directory(&self.location.date)
    }

    pub fn published_receipt(&self) -> Option<PathBuf> {
        let destination = self.final_receipt();
        if exists(&self.path).is_ok_and(|present| !present)
            && read_receipt(&destination, &self.location)
                .is_ok_and(|data| data == self.receipt_contents)
        {
            Some(destination)
        } else {
            None
        }
    }

    pub fn check_folder(&self, path: &Path) -> Result<(FolderIdentity, u64), String> {
        let identity = plain_identity(path).map_err(|error| error.to_string())?;
        if plan_identity(&identity) != self.receipt.identity {
            return Err(format!(
                "The folder at {} has changed identity.",
                path.display()
            ));
        }
        let walk = walk_before_move(path)?;
        if !walk.confinement_issues.is_empty() {
            return Err(walk.confinement_issues.join(" "));
        }
        self.location
            .revalidate()
            .map_err(|error| error.to_string())?;
        Ok((identity, walk.bytes))
    }

    pub fn purge_staging(&self) -> PathBuf {
        let stem = self
            .folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        self.location
            .date
            .join(format!(".quickthorn-purging-{stem}"))
    }

    pub fn actionable_path(&self) -> io::Result<Option<PathBuf>> {
        self.location.revalidate()?;
        for action in ["restore", "purge", "return"] {
            let reserved = self.location.date.join(format!(
                ".quickthorn-staging.relocation.{action}-{}",
                self.id
            ));
            if exists(&reserved)? {
                return Err(invalid_receipt(&format!(
                    "A move is still pending. Check {} and keep its receipt.",
                    reserved.display()
                )));
            }
        }
        let staged = self.purge_staging();
        match (exists(&self.folder)?, exists(&staged)?) {
            (true, false) => Ok(Some(self.folder.clone())),
            (false, true) => Ok(Some(staged)),
            (false, false) => Ok(None),
            (true, true) => Err(invalid_receipt(&format!(
                "Both the quarantine folder and {} exist. Keep both until you can verify the folder.",
                staged.display()
            ))),
        }
    }

    fn finish_restore(&self, keep_receipt: bool) -> ManagedRestoreReport {
        let original = &self.receipt.original;
        let parent = original.parent().unwrap_or(&self.location.date);
        let cleanup = sync_directory(parent).and_then(|()| {
            if keep_receipt {
                sync_directory(&self.location.date)
            } else {
                self.remove_receipt()
            }
        });
        ManagedRestoreReport {
            restored: original.clone(),
            receipt_remaining: (keep_receipt
                || (cleanup.is_err() && exists(&self.path).unwrap_or(true)))
            .then(|| self.path.clone()),
            warning: cleanup.err().map(|error| {
                format!("The folder was restored. Could not finish receipt cleanup. {error}")
            }),
            recovery: Vec::new(),
        }
    }

    pub fn remove_receipt(&self) -> io::Result<()> {
        self.location.revalidate()?;
        sync_directory(&self.location.date)?;
        quickthorn_platform::quarantine_fs::remove_receipt(
            &self.path,
            &self.location.date_identity,
            &self.receipt_contents,
        )?;
        sync_directory(&self.location.date)?;
        self.remove_restore_owner(None)
    }

    fn receipt_digest(&self) -> [u8; 32] {
        *blake3::hash(&self.receipt_contents).as_bytes()
    }

    fn restore_owner_path(&self) -> PathBuf {
        restore_owner_path(&self.config_dir, &self.receipt_digest())
    }

    fn verify_live_receipt(&self) -> io::Result<()> {
        self.location.revalidate()?;
        if read_receipt(&self.path, &self.location)? != self.receipt_contents {
            return Err(invalid_receipt("The quarantine receipt changed."));
        }
        Ok(())
    }

    fn keep_for_undo(&self, owner: &RestoreUndoRecord) -> io::Result<()> {
        self.verify_live_receipt()?;
        restore_owner_directory(&self.config_dir, true)?;
        let bytes = serde_json::to_vec(owner)?;
        let path = self.restore_owner_path();
        crate::atomic_file::write(&path, &bytes)?;
        sync_directory(&self.config_dir.join(RESTORE_OWNER_DIRECTORY))?;
        if self.read_restore_owner()?.as_ref() != Some(owner) {
            return Err(invalid_receipt("Could not verify the restore owner."));
        }
        Ok(())
    }

    fn read_restore_owner(&self) -> io::Result<Option<RestoreUndoRecord>> {
        load_restore_owner(&self.config_dir, &self.path, &self.receipt_digest())
            .map(|record| record.map(|(_, owner)| owner))
    }

    fn remove_restore_owner(&self, expected: Option<&RestoreUndoRecord>) -> io::Result<()> {
        remove_restore_owner(
            &self.config_dir,
            &self.path,
            &self.receipt_digest(),
            expected,
        )
    }

    pub(super) fn restore_undo_is_obsolete(&self, engine: &Engine) -> io::Result<bool> {
        let owner = self.read_restore_owner()?;
        let original = &self.receipt.original;
        if !plain_identity(original)
            .is_ok_and(|identity| plan_identity(&identity) == self.receipt.identity)
        {
            return Ok(false);
        }
        let home = VPath::from_os_path(original).map_err(io::Error::other)?;
        let quarantined = VPath::from_os_path(&self.folder).map_err(io::Error::other)?;
        let digest = self.receipt_digest();
        Ok(match owner {
            Some(owner) => engine.can_retire_relocation_receipt(
                &quarantined,
                &home,
                &quickthorn_ops::ManagedRelocation {
                    digest,
                    restore_generation: Some(owner.generation),
                },
                Some((owner.incarnation, owner.job)),
            ),
            None => engine.can_retire_relocation_receipt(
                &home,
                &quarantined,
                &quickthorn_ops::ManagedRelocation {
                    digest,
                    restore_generation: None,
                },
                None,
            ),
        })
    }
}

const RESTORE_OWNER_DIRECTORY: &str = "managed-restore-owners";
const RESTORE_OWNER_LIMIT: u64 = 256 * 1024;

fn restore_owner_path(config_dir: &Path, digest: &[u8; 32]) -> PathBuf {
    config_dir.join(RESTORE_OWNER_DIRECTORY).join(format!(
        "{}.json",
        blake3::Hash::from_bytes(*digest).to_hex()
    ))
}

fn restore_owner_directory(config_dir: &Path, create: bool) -> io::Result<FolderIdentity> {
    let directory = config_dir.join(RESTORE_OWNER_DIRECTORY);
    plain_identity(config_dir)?;
    if create {
        match fs::create_dir(&directory) {
            Ok(()) => sync_directory(config_dir)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let identity = plain_identity(&directory)?;
    if !quickthorn_platform::cleanup_walk::same_mount(config_dir, &directory)? {
        return Err(invalid_receipt(
            "The restore owner folder is on another mount.",
        ));
    }
    Ok(identity)
}

fn load_restore_owner(
    config_dir: &Path,
    receipt: &Path,
    digest: &[u8; 32],
) -> io::Result<Option<(Vec<u8>, RestoreUndoRecord)>> {
    let path = restore_owner_path(config_dir, digest);
    if !exists(&path)? {
        return Ok(None);
    }
    restore_owner_directory(config_dir, false)?;
    let file =
        quickthorn_platform::fs_no_follow::open_regular_file(&path).map_err(io::Error::other)?;
    let mut bytes = Vec::new();
    file.take(RESTORE_OWNER_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > RESTORE_OWNER_LIMIT {
        return Err(invalid_receipt("The restore owner record is too large."));
    }
    let owner: RestoreUndoRecord = serde_json::from_slice(&bytes)?;
    if owner.receipt != receipt || &owner.receipt_digest != digest {
        return Err(invalid_receipt(
            "The restore owner does not match the receipt.",
        ));
    }
    Ok(Some((bytes, owner)))
}

fn remove_restore_owner(
    config_dir: &Path,
    receipt: &Path,
    digest: &[u8; 32],
    expected: Option<&RestoreUndoRecord>,
) -> io::Result<()> {
    if let Some((bytes, owner)) = load_restore_owner(config_dir, receipt, digest)? {
        if expected.is_none_or(|expected| *expected == owner) {
            let path = restore_owner_path(config_dir, digest);
            let identity = restore_owner_directory(config_dir, false)?;
            quickthorn_platform::quarantine_fs::remove_receipt(&path, &identity, &bytes)?;
            sync_directory(&config_dir.join(RESTORE_OWNER_DIRECTORY))?;
        }
    }
    Ok(())
}

fn read_receipt(path: &Path, location: &Location) -> io::Result<Vec<u8>> {
    if !quickthorn_platform::cleanup_walk::same_mount(&location.date, path)? {
        return Err(invalid_receipt(
            "The receipt is a link or is on another mount.",
        ));
    }
    let file =
        quickthorn_platform::fs_no_follow::open_regular_file(path).map_err(io::Error::other)?;
    let mut contents = Vec::new();
    file.take((RECEIPT_LIMIT + 1) as u64)
        .read_to_end(&mut contents)?;
    if contents.len() > RECEIPT_LIMIT {
        return Err(invalid_receipt("The receipt is too large."));
    }
    location.revalidate()?;
    Ok(contents)
}

pub(super) fn valid_date(date: &str) -> bool {
    date.len() == 10
        && NaiveDate::parse_from_str(date, "%Y-%m-%d")
            .is_ok_and(|value| value.format("%Y-%m-%d").to_string() == date)
}

fn lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn invalid_receipt(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

pub(super) fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn move_verified_folder(
    from: &Path,
    to: &Path,
    identity: &FolderIdentity,
    destination_parent: &FolderIdentity,
    _tag: &str,
) -> io::Result<()> {
    #[cfg(windows)]
    {
        let observed = quickthorn_platform::fs_no_follow::entry_identity(from)?;
        quickthorn_platform::rename_checked_directory(
            from,
            to,
            identity,
            destination_parent,
            observed[3],
        )
    }
    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
    {
        use quickthorn_vfs::{
            GuardedRelocationOutcome, LocalProvider, MountedProvider, UndoBackupTag,
        };
        let from = VPath::from_os_path(from).map_err(io::Error::other)?;
        let to = VPath::from_os_path(to).map_err(io::Error::other)?;
        let identity = LocalProvider::native_directory_relocation_identity(identity)?;
        let tag = UndoBackupTag::new(_tag).map_err(io::Error::other)?;
        match MountedProvider::platform_local().relocate_checked_directory(
            &from,
            &to,
            &identity,
            destination_parent,
            &tag,
        ) {
            Ok(GuardedRelocationOutcome::Relocated) => Ok(()),
            Ok(GuardedRelocationOutcome::Stale) => Err(invalid_receipt(
                "The folder changed before it could be moved.",
            )),
            Err(error @ VfsError::AlreadyExists { .. }) => {
                Err(io::Error::new(io::ErrorKind::AlreadyExists, error))
            }
            Err(error) => Err(io::Error::other(error)),
        }
    }
    #[cfg(not(any(
        windows,
        all(target_os = "linux", target_env = "gnu"),
        target_os = "macos"
    )))]
    {
        let _ = (from, to, identity, destination_parent);
        Err(io::ErrorKind::Unsupported.into())
    }
}
