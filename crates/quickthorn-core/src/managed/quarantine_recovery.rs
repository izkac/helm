use std::io;
use std::path::{Path, PathBuf};

use quickthorn_api::{ManagedRecoveryEntry, ManagedRecoveryReport, ManagedRecoveryStatus};
use quickthorn_platform::folder_identity::FolderIdentity;

use super::config::{Config, Documents};
use super::plan_file::{canonicalize, plan_identity, WALK_ENTRY_BUDGET};
use super::quarantine_actions::{exists, RecordedFolder, PENDING_EXTENSION};
use super::quarantine_purge::list_receipts;
use super::quarantine_store::{plain_identity, sync_directory, QUARANTINE_DIRECTORY};
use super::{ManagedError, ManagedStore};

impl ManagedStore {
    /// Reconcile interrupted apply jobs without applying a new plan or purging.
    pub fn recover(&self, root: Option<&str>) -> Result<ManagedRecoveryReport, ManagedError> {
        let _settings = self.lock_writer()?;
        let (documents, _, _) = Documents::read(&self.dir)?;
        let config = documents.validate(&self.dir)?;
        self.check_root(&config, root)?;
        let config_dir = canonicalize(&self.dir).map_err(|error| {
            ManagedError::io(&self.dir, "resolve configuration directory", error)
        })?;
        Ok(ManagedRecoveryReport {
            entries: reconcile(&config, &config_dir, root),
        })
    }
}

/// Call only while holding the managed writer lock.
pub(super) fn reconcile(
    config: &Config,
    config_dir: &Path,
    root: Option<&str>,
) -> Vec<ManagedRecoveryEntry> {
    scan_pending(config, config_dir, root, |row, pending| {
        let (place, path, identity) = match current_location(pending) {
            Ok(value) => value,
            Err(error) => {
                needs_attention(row, error);
                return;
            }
        };
        row.location = Some(path.to_path_buf());
        match recover_one(pending, place, path, &identity) {
            Ok(()) if place != Place::Quarantine => {
                row.status = ManagedRecoveryStatus::Returned;
                row.location = Some(pending.receipt.original.clone());
            }
            Ok(()) => {
                row.status = ManagedRecoveryStatus::Quarantined;
                row.receipt = Some(pending.final_receipt());
            }
            Err(error) => {
                row.location = verified_location(pending)
                    .ok()
                    .map(|(_, path, _)| path.to_path_buf());
                if let Some(receipt) = pending.published_receipt() {
                    row.receipt = Some(receipt);
                }
                needs_attention(row, error);
            }
        }
    })
}

pub(super) fn inspect_pending(
    config: &Config,
    config_dir: &Path,
    root: Option<&str>,
) -> Vec<ManagedRecoveryEntry> {
    scan_pending(
        config,
        config_dir,
        root,
        |row, pending| match current_location(pending) {
            Ok((_, path, _)) => row.location = Some(path.to_path_buf()),
            Err(error) => needs_attention(row, error),
        },
    )
}

fn scan_pending(
    config: &Config,
    config_dir: &Path,
    selected: Option<&str>,
    visit: impl Fn(&mut ManagedRecoveryEntry, &RecordedFolder),
) -> Vec<ManagedRecoveryEntry> {
    let mut entries = Vec::new();
    let mut budget = WALK_ENTRY_BUDGET;
    for root in config
        .roots
        .iter()
        .filter(|root| selected.is_none_or(|id| id == root.id))
    {
        let Some(path) = root.path.as_deref() else {
            continue;
        };
        let receipts = match list_receipts(path, &mut budget, PENDING_EXTENSION) {
            Ok(receipts) => receipts,
            Err(error) => {
                let mut row = pending_row(&root.id, None);
                let base = path.join(QUARANTINE_DIRECTORY);
                needs_attention(
                    &mut row,
                    format!("Could not inspect {}. {error}", base.display()),
                );
                entries.push(row);
                continue;
            }
        };
        for path in receipts {
            let mut row = pending_row(&root.id, Some(path.clone()));
            match RecordedFolder::open_pending(&path, config, config_dir) {
                Ok(pending) => {
                    row.original = Some(pending.receipt.original.clone());
                    row.destination = Some(pending.folder.clone());
                    row.staging = pending.receipt.staging.clone();
                    visit(&mut row, &pending);
                }
                Err(error) => needs_attention(&mut row, error),
            }
            entries.push(row);
        }
    }
    entries
}

fn pending_row(root: &str, receipt: Option<PathBuf>) -> ManagedRecoveryEntry {
    ManagedRecoveryEntry {
        root: root.into(),
        receipt,
        status: ManagedRecoveryStatus::Pending,
        location: None,
        original: None,
        destination: None,
        staging: None,
        reason: None,
    }
}

fn needs_attention(row: &mut ManagedRecoveryEntry, error: impl std::fmt::Display) {
    row.status = ManagedRecoveryStatus::NeedsAttention;
    row.reason = Some(error.to_string());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Original,
    Quarantine,
    Staging,
}

fn current_location(pending: &RecordedFolder) -> io::Result<(Place, &Path, FolderIdentity)> {
    pending.location.revalidate()?;
    if exists(&pending.final_receipt())? || exists(&pending.purge_staging())? {
        return Err(io::Error::other(
            "A final receipt or purge staging path is already occupied.",
        ));
    }
    verified_location(pending)
}

fn verified_location(pending: &RecordedFolder) -> io::Result<(Place, &Path, FolderIdentity)> {
    pending.location.revalidate()?;
    if pending.receipt.staging.is_some() != cfg!(unix) {
        return Err(io::Error::other(
            "The pending receipt has an unexpected staging path for this platform.",
        ));
    }
    let mut only = None;
    for (place, path) in [
        (Place::Original, Some(pending.receipt.original.as_path())),
        (Place::Quarantine, Some(pending.folder.as_path())),
        (Place::Staging, pending.receipt.staging.as_deref()),
    ] {
        let Some(path) = path else { continue };
        if !exists(path)? {
            continue;
        }
        if only.is_some() {
            return Err(io::Error::other(
                "More than one recovery path is occupied. Inspect each path before retrying.",
            ));
        }
        only = Some((place, path));
    }
    let (place, path) =
        only.ok_or_else(|| io::Error::other("The folder is absent from every recorded path."))?;
    let identity = plain_identity(path)?;
    if plan_identity(&identity) != pending.receipt.identity
        || !quickthorn_platform::cleanup_walk::same_mount(&pending.location.date, path)?
    {
        return Err(io::Error::other("The folder's identity or mount changed."));
    }
    pending.location.revalidate()?;
    Ok((place, path, identity))
}

fn recover_one(
    pending: &RecordedFolder,
    place: Place,
    path: &Path,
    identity: &FolderIdentity,
) -> io::Result<()> {
    pending.check_folder(path).map_err(io::Error::other)?;
    let (confirmed, _, current) = current_location(pending)?;
    if confirmed != place || &current != identity {
        return Err(io::Error::other(
            "The folder changed while Quickthorn was checking the interrupted move.",
        ));
    }
    match place {
        Place::Original => pending.remove_receipt(),
        Place::Quarantine => pending.publish_receipt(),
        Place::Staging => {
            let original = &pending.receipt.original;
            let parent = original.parent().ok_or_else(|| {
                io::Error::other("Could not determine the parent directory of the original folder.")
            })?;
            let parent_identity = if parent == pending.location.root {
                pending.location.root_identity.clone()
            } else {
                plain_identity(parent)?
            };
            quickthorn_platform::quarantine_fs::return_staged_folder(
                path,
                original,
                &parent_identity,
                identity,
            )?;
            sync_directory(parent)?;
            let (place, _, current) = current_location(pending)?;
            if place != Place::Original || &current != identity {
                return Err(io::Error::other(
                    "Could not verify the returned folder. The pending receipt remains.",
                ));
            }
            pending.remove_receipt()
        }
    }
}
