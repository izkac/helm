use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Days, Utc};
use quickthorn_api::{
    ManagedPurgeCommand, ManagedPurgeFolder, ManagedPurgeMode, ManagedPurgeReport,
    ManagedPurgeStatus, ManagedRecoveryStatus,
};
use quickthorn_platform::folder_identity::FolderIdentity;
use quickthorn_platform::trash::Trash;

use super::config::{Config, Documents, EffectiveRoot};
use super::plan_file::{canonicalize, WALK_ENTRY_BUDGET};
use super::quarantine_actions::{
    exists, move_verified_folder, valid_date, RecordedFolder, RECEIPT_EXTENSION,
};
use super::quarantine_store::{plain_identity, sync_directory, Location};
use super::{now, ManagedError, ManagedStore};

#[cfg(test)]
#[path = "quarantine_purge_tests.rs"]
mod tests;

impl ManagedStore {
    /// Preview or explicitly purge finished quarantine moves under current retention policy.
    pub fn purge(
        &self,
        command: &ManagedPurgeCommand,
        trash: &dyn Trash,
    ) -> Result<ManagedPurgeReport, ManagedError> {
        self.purge_matching(command, trash, |_, _| true, |_, _, _| Ok(()))
    }

    pub(super) fn purge_matching(
        &self,
        command: &ManagedPurgeCommand,
        trash: &dyn Trash,
        allow_root: impl Fn(&Config, &EffectiveRoot) -> bool,
        allow_folder: impl Fn(&Config, &EffectiveRoot, &RecordedFolder) -> Result<(), String>,
    ) -> Result<ManagedPurgeReport, ManagedError> {
        let _settings = (command.mode != ManagedPurgeMode::Preview)
            .then(|| self.lock_writer())
            .transpose()?;
        let (documents, _, _) = Documents::read(&self.dir)?;
        let config = documents.validate(&self.dir)?;
        self.check_root(&config, command.root.as_deref())?;
        let config_dir = if config.roots.iter().any(|root| root.path.is_some()) {
            canonicalize(&self.dir).map_err(|error| {
                ManagedError::io(&self.dir, "resolve configuration directory", error)
            })?
        } else {
            self.dir.clone()
        };
        let mut report = ManagedPurgeReport {
            mode: command.mode,
            eligible_bytes: 0,
            freed_bytes: 0,
            trashed_bytes: 0,
            folders: Vec::new(),
            issues: Vec::new(),
            recovery: if command.mode == ManagedPurgeMode::Preview {
                Vec::new()
            } else {
                super::quarantine_recovery::reconcile(&config, &config_dir, command.root.as_deref())
            },
        };
        let mut budget = WALK_ENTRY_BUDGET;
        let time = now();
        for root in config
            .roots
            .iter()
            .filter(|root| command.root.as_ref().is_none_or(|id| id == &root.id))
            .filter(|root| allow_root(&config, root))
        {
            let Some(path) = root.path.as_deref() else {
                report
                    .issues
                    .push(format!("{} is inactive on this machine.", root.id));
                continue;
            };
            let Some(days) = root.quarantine_days else {
                report.issues.push(format!(
                    "Purge is disabled for {} because quarantine_days is unset.",
                    root.id
                ));
                continue;
            };
            let receipts = match list_receipts(path, &mut budget, RECEIPT_EXTENSION) {
                Ok(receipts) => receipts,
                Err(error) => {
                    report.issues.push(format!(
                        "Could not list quarantine for {}. {error}",
                        root.id
                    ));
                    continue;
                }
            };
            for path in receipts {
                let mut row = ManagedPurgeFolder {
                    receipt: path.clone(),
                    status: ManagedPurgeStatus::Skipped,
                    folder: None,
                    bytes: 0,
                    reason: None,
                    recovery: None,
                };
                if report.recovery.iter().any(|entry| {
                    entry.status == ManagedRecoveryStatus::Quarantined
                        && entry.receipt.as_deref() == Some(path.as_path())
                }) {
                    row.reason =
                        Some("This folder was just recovered. Review it before purging.".into());
                    report.folders.push(row);
                    continue;
                }
                let candidate = RecordedFolder::open(&path, &config, &config_dir)
                    .map_err(|error| error.to_string());
                match candidate.and_then(|folder| {
                    row.folder = Some(folder.folder.clone());
                    allow_folder(&config, root, &folder)?;
                    let source = check_eligibility(&folder, days, time)?;
                    row.folder = Some(source.clone());
                    let (identity, bytes) = folder.check_folder(&source)?;
                    Ok((folder, source, identity, bytes))
                }) {
                    Ok((folder, source, identity, bytes)) => {
                        row.status = ManagedPurgeStatus::Eligible;
                        row.bytes = bytes;
                        report.eligible_bytes = report.eligible_bytes.saturating_add(bytes);
                        if command.mode != ManagedPurgeMode::Preview {
                            process_purge(
                                &folder,
                                &source,
                                &identity,
                                trash,
                                &mut report,
                                &mut row,
                            );
                        }
                    }
                    Err(reason) => row.reason = Some(reason),
                }
                report.folders.push(row);
            }
        }
        Ok(report)
    }
}

fn check_eligibility(
    folder: &RecordedFolder,
    days: u32,
    now: DateTime<Utc>,
) -> Result<PathBuf, String> {
    let expires = DateTime::parse_from_rfc3339(&folder.receipt.quarantined_at)
        .ok()
        .map(|date| date.with_timezone(&Utc))
        .and_then(|date| date.checked_add_days(Days::new(u64::from(days))));
    if expires.is_none_or(|date| date > now) {
        return Err(format!(
            "This folder has yet to spend {days} days in quarantine."
        ));
    }
    folder
        .actionable_path()
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "No quarantined folder remains for this receipt.".into())
}

fn spend_entry(budget: &mut usize) -> io::Result<()> {
    *budget = budget
        .checked_sub(1)
        .ok_or_else(|| io::Error::other("Quarantine has too many entries to check fully."))?;
    Ok(())
}

pub(super) fn list_receipts(
    root: &Path,
    budget: &mut usize,
    extension: &str,
) -> io::Result<Vec<PathBuf>> {
    let Some(base) = Location::existing_base(root)? else {
        return Ok(Vec::new());
    };
    let mut receipts = Vec::new();
    for day in fs::read_dir(base)? {
        spend_entry(budget)?;
        let day = day?;
        let name = day.file_name();
        let Some(date) = name.to_str().filter(|date| valid_date(date)) else {
            continue;
        };
        let location = Location::existing(root, date)?;
        for entry in fs::read_dir(&location.date)? {
            spend_entry(budget)?;
            let entry = entry?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(extension))
            {
                receipts.push(entry.path());
            }
        }
    }
    receipts.sort_unstable();
    Ok(receipts)
}

fn process_purge(
    folder: &RecordedFolder,
    source: &Path,
    identity: &FolderIdentity,
    trash: &dyn Trash,
    report: &mut ManagedPurgeReport,
    row: &mut ManagedPurgeFolder,
) {
    let stage = folder.purge_staging();
    let tag = format!("purge-{}", folder.id);
    let prepare = || -> Result<(FolderIdentity, u64), String> {
        folder
            .location
            .revalidate()
            .map_err(|error| error.to_string())?;
        if source != stage {
            move_verified_folder(
                source,
                &stage,
                identity,
                &folder.location.date_identity,
                &tag,
            )
            .map_err(|error| error.to_string())?;
            sync_directory(&folder.location.date).map_err(|error| error.to_string())?;
        }
        folder.check_folder(&stage)
    };
    let (identity, bytes) = match prepare() {
        Ok(verified) => verified,
        Err(reason) => {
            let parked = folder
                .location
                .date
                .join(format!(".quickthorn-staging.relocation.{tag}"));
            fail(row, reason, recovery_path([&stage, &parked, source]));
            return;
        }
    };
    match report.mode {
        ManagedPurgeMode::Delete => {
            let mut freed = 0;
            let result = quickthorn_platform::quarantine_fs::remove_tree(
                &stage,
                &folder.location.date_identity,
                &identity,
                WALK_ENTRY_BUDGET,
                &mut freed,
            );
            report.freed_bytes = report.freed_bytes.saturating_add(freed);
            if let Err(error) = result {
                fail(row, error.to_string(), Some(stage));
                return;
            }
            row.status = ManagedPurgeStatus::Deleted;
        }
        ManagedPurgeMode::Trash => {
            let check = || -> io::Result<()> {
                folder.location.revalidate()?;
                if plain_identity(&stage)? != identity
                    || !quickthorn_platform::cleanup_walk::same_mount(
                        &folder.location.date,
                        &stage,
                    )?
                {
                    return Err(io::Error::other(
                        "The staged folder changed before it could be sent to trash.",
                    ));
                }
                Ok(())
            };
            if let Err(error) = check() {
                fail(row, error.to_string(), Some(stage));
                return;
            }
            if let Err(error) = trash.move_to_trash(&stage) {
                let tag = format!("return-{}", folder.id);
                let rollback = move_verified_folder(
                    &stage,
                    &folder.folder,
                    &identity,
                    &folder.location.date_identity,
                    &tag,
                )
                .and_then(|()| sync_directory(&folder.location.date));
                let parked = folder
                    .location
                    .date
                    .join(format!(".quickthorn-staging.relocation.{tag}"));
                let reason = match rollback {
                    Ok(()) => format!("{error} The folder was returned to quarantine."),
                    Err(rollback) => {
                        format!("{error} Could not return the folder to quarantine. {rollback}")
                    }
                };
                fail(
                    row,
                    reason,
                    recovery_path([&parked, &stage, &folder.folder]),
                );
                return;
            }
            report.trashed_bytes = report.trashed_bytes.saturating_add(bytes);
            row.status = ManagedPurgeStatus::Trashed;
            row.folder = Some(stage);
        }
        ManagedPurgeMode::Preview => return,
    }
    if let Err(error) = folder.remove_receipt() {
        row.reason = Some(format!(
            "The operation finished. Could not clean up the receipt. {error}"
        ));
    }
}

fn fail(row: &mut ManagedPurgeFolder, reason: String, recovery: Option<PathBuf>) {
    row.status = ManagedPurgeStatus::Failed;
    row.reason = Some(reason);
    row.recovery = recovery;
}

fn recovery_path<const N: usize>(paths: [&Path; N]) -> Option<PathBuf> {
    paths
        .into_iter()
        .find(|path| exists(path).unwrap_or(true))
        .map(Path::to_path_buf)
}
