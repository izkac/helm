mod actions;
mod config;
mod describe;
mod exec;
#[cfg(test)]
mod exec_tests;
mod intake;
mod lease;
mod measurement;
pub mod plan;
mod plan_file;
#[cfg(test)]
mod plan_file_tests;
#[cfg(test)]
mod plan_tests;
mod profiles;
mod project_rules;
#[cfg(test)]
mod project_rules_tests;
mod protection;
mod quarantine;
mod quarantine_actions;
mod quarantine_purge;
mod quarantine_recovery;
mod quarantine_store;
mod report;
mod scheduled;
#[cfg(test)]
mod scheduled_tests;
mod sessions;
mod settings_view;
mod shell_hook;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod unified_root_tests;
mod view;
#[cfg(all(test, windows))]
mod view_queue_tests;
mod wiring;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use quickthorn_api::{ManagedConfigEdit, ManagedRecoveryEntry, ManagedReport, ManagedReportQuery};
use quickthorn_platform::folder_identity::{
    FolderIdentity, FolderIdentityPort, IdentityCancelToken, IdentityCapture, OsFolderIdentity,
};
use quickthorn_vfs::{LocalProvider, VPath};
use serde::Serialize;

use crate::store_lock::{acquire_store_lock, StoreLockError};

use self::config::{invalid, Config, Documents, LOCAL, PORTABLE};

pub use actions::ActionResult;
pub use config::{
    Config as EffectiveConfig, Documents as ConfigDocuments, EffectiveAutoPrune,
    EffectiveKindPolicy, EffectiveSessions,
};
pub use describe::{settings, SettingDescription};
pub use exec::{ExecOptions, ExecResult};
pub use quarantine::ManagedApplyCheckpoint;
pub(crate) use quarantine_actions::maps_to_local_path;
pub use quickthorn_api::{
    ManagedConfigChange as ConfigChange, ManagedConfigFileChange as FileChange,
};
pub use quickthorn_api::{ManagedPlan as CleanupPlan, ManagedPlannedFolder as PlannedFolder};
pub(crate) use view::{ManagedInventory, QuarantineInventory};
pub use wiring::{
    CurrentEnv, WiringStores, SANDBOX_ENV as WIRING_SANDBOX_ENV, STATE_FILE as WIRING_STATE_FILE,
};

#[derive(Debug, thiserror::Error)]
pub enum ManagedError {
    #[error("{} ({setting}): {problem}. Fix: {fix}.", file.display())]
    Setting {
        file: PathBuf,
        setting: String,
        problem: String,
        fix: String,
    },
    #[error("{} ({operation}): {source}. Fix: check folder permissions and try again.", path.display())]
    Io {
        path: PathBuf,
        operation: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("Could not locate managed.toml: {0}. Fix: pass --config-dir with an absolute configuration path.")]
    DataDirectory(quickthorn_platform::PlatformError),
    #[error("Could not list managed location {root:?}. {reason}")]
    PlanRoot { root: String, reason: String },
    #[error("The cleanup plan expiry is outside the supported date range.")]
    PlanExpiry,
    #[error("Could not encode the cleanup plan. {0}")]
    PlanEncoding(#[source] serde_json::Error),
    #[error("{}: {reason}. Prepare a new plan with quickthorn-cli managed plan --out.", path.display())]
    InvalidPlan { path: PathBuf, reason: String },
    #[error("{0}")]
    Quarantine(String),
    #[error("Another scheduled managed-folders check is already running.")]
    ScheduledRunInProgress,
    #[error("{0}")]
    Schedule(String),
    #[error("{source}")]
    AfterRecovery {
        #[source]
        source: Box<ManagedError>,
        recovery: Vec<ManagedRecoveryEntry>,
    },
}

impl ManagedError {
    fn io(path: &Path, operation: &'static str, source: io::Error) -> Self {
        Self::Io {
            path: path.into(),
            operation,
            source,
        }
    }

    fn after_recovery(self, recovery: Vec<ManagedRecoveryEntry>) -> Self {
        if recovery.is_empty() {
            self
        } else {
            Self::AfterRecovery {
                source: Box::new(self),
                recovery,
            }
        }
    }
}

impl From<ManagedError> for crate::CoreError {
    fn from(error: ManagedError) -> Self {
        match error {
            ManagedError::Setting {
                setting,
                problem,
                fix,
                ..
            } => Self::Managed {
                reason: problem,
                setting: Some(setting),
                fix: Some(fix),
            },
            ManagedError::InvalidPlan { reason, .. } => Self::Managed {
                reason,
                setting: None,
                fix: Some("Review a new cleanup plan.".into()),
            },
            other => Self::Managed {
                reason: other.to_string(),
                setting: None,
                fix: None,
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct ManagedStore {
    dir: PathBuf,
}

#[derive(Debug, Serialize)]
pub struct ConfigView {
    pub documents: Documents,
    pub effective: Config,
}

pub enum NeverTouchEdit {
    Add { pattern: String, local: bool },
    Remove { pattern: String, local: bool },
}

impl ManagedStore {
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn open_default() -> Result<Self, ManagedError> {
        quickthorn_platform::paths::data_dir()
            .map(Self::at)
            .map_err(ManagedError::DataDirectory)
    }

    pub fn config(&self) -> Result<ConfigView, ManagedError> {
        let documents = self.read_documents()?;
        let effective = documents.validate(&self.dir)?;
        Ok(ConfigView {
            documents,
            effective,
        })
    }

    pub fn report(&self, query: ManagedReportQuery) -> Result<ManagedReport, ManagedError> {
        let ConfigView {
            documents,
            effective,
        } = self.config()?;
        self.check_root(&effective, query.root.as_deref())?;
        let now = now();
        let mut budget = report::SIZE_BUDGET;
        let roots = effective
            .roots
            .iter()
            .filter(|root| query.root.as_ref().is_none_or(|id| id == &root.id))
            .map(|root| {
                let provider = LocalProvider::new(root.path.clone().unwrap_or_default());
                report::scan_root(
                    &provider,
                    &VPath::root(),
                    root,
                    &documents,
                    &effective,
                    now,
                    &mut budget,
                )
            })
            .collect();
        let config_dir = plan_file::canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
        let recovery =
            quarantine_recovery::inspect_pending(&effective, &config_dir, query.root.as_deref());
        Ok(ManagedReport { roots, recovery })
    }

    fn check_root(&self, config: &Config, id: Option<&str>) -> Result<(), ManagedError> {
        if let Some(id) = id.filter(|id| !config.roots.iter().any(|root| root.id == *id)) {
            return Err(invalid(
                &self.dir.join(PORTABLE),
                "root.id",
                format!("unknown managed location {id:?}"),
                "run quickthorn-cli managed config show to check the ids",
            ));
        }
        Ok(())
    }

    pub fn edit_config(
        &self,
        edit: ManagedConfigEdit,
        dry_run: bool,
    ) -> Result<ConfigChange, ManagedError> {
        let schedule_installed = if enables_automatic_cleanup(&edit) {
            self.schedule_state().installed
        } else {
            true
        };
        self.edit_config_with_schedule(edit, dry_run, schedule_installed)
    }

    pub fn edit_config_with_scheduler(
        &self,
        edit: ManagedConfigEdit,
        dry_run: bool,
        scheduler: &dyn quickthorn_platform::scheduler::TaskScheduler,
    ) -> Result<ConfigChange, ManagedError> {
        let schedule_installed = if enables_automatic_cleanup(&edit) {
            scheduler.status().is_ok_and(|status| status.installed)
        } else {
            true
        };
        self.edit_config_with_schedule(edit, dry_run, schedule_installed)
    }

    pub fn edit_config_with_schedule(
        &self,
        edit: ManagedConfigEdit,
        dry_run: bool,
        schedule_installed: bool,
    ) -> Result<ConfigChange, ManagedError> {
        if let Some(setting) = automatic_cleanup_enable_setting(&edit) {
            if !schedule_installed {
                return Err(invalid(
                    &self.dir.join(PORTABLE),
                    setting,
                    "automatic cleanup is unavailable until Check daily is installed",
                    "install Check daily first with quickthorn-cli managed schedule install or in Settings → Managed Folders",
                ));
            }
        }
        let remove_root = matches!(
            edit,
            ManagedConfigEdit::RemoveRoot { .. } | ManagedConfigEdit::RemoveMissing { .. }
        );
        let mut missing_locations = std::collections::BTreeMap::new();
        let mut consequence = None;
        let mut change = self.change_config(dry_run, remove_root, |documents, config| {
            let mut edit = edit;
            if let ManagedConfigEdit::RemoveMissing { reviewed } = &mut edit {
                missing_locations = documents.missing_locations(&self.dir, config);
                if !dry_run && *reviewed != missing_locations {
                    return Err(invalid(
                        &self.dir.join(LOCAL),
                        "paths",
                        "the list of missing locations has changed",
                        "check for missing locations again before removing them",
                    ));
                }
                reviewed.clone_from(&missing_locations);
            }
            let edit_for_note = edit.clone();
            documents.edit(&self.dir, config, edit)?;
            consequence = automatic_cleanup_consequence(documents, &edit_for_note);
            Ok(())
        })?;
        change.consequence = consequence;
        change.missing_locations = missing_locations;
        Ok(change)
    }

    pub fn edit_never_touch(
        &self,
        edit: NeverTouchEdit,
        dry_run: bool,
    ) -> Result<ConfigChange, ManagedError> {
        let (pattern, local, add) = match edit {
            NeverTouchEdit::Add { pattern, local } => (pattern, local, true),
            NeverTouchEdit::Remove { pattern, local } => (pattern, local, false),
        };
        let file = self.dir.join(if local { LOCAL } else { PORTABLE });
        config::validate_never_touch(&file, &pattern)?;
        self.change_config(dry_run, false, |documents, _| {
            let patterns = if local {
                &mut documents.local.policy.never_touch
            } else {
                &mut documents.portable.policy.never_touch
            };
            let lower = pattern.to_lowercase();
            let matches = |entry: &String| entry.to_lowercase() == lower;
            if add {
                if !patterns.iter().any(matches) {
                    patterns.push(pattern);
                }
            } else {
                patterns.retain(|entry| !matches(entry));
            }
            Ok(())
        })
    }

    fn change_config(
        &self,
        dry_run: bool,
        remove_root: bool,
        change: impl FnOnce(&mut Documents, &Config) -> Result<(), ManagedError>,
    ) -> Result<ConfigChange, ManagedError> {
        let _guard = if dry_run {
            None
        } else {
            Some(self.lock_writer()?)
        };
        let (before, raw_portable, raw_local) = if dry_run {
            self.read_snapshot()?
        } else {
            Documents::read(&self.dir)?
        };
        let config = before.validate(&self.dir)?;
        let mut after = before.clone();
        change(&mut after, &config)?;
        after.validate(&self.dir)?;
        let portable =
            self.prepare_file(PORTABLE, &before.portable, &after.portable, raw_portable)?;
        let local = self.prepare_file(LOCAL, &before.local, &after.local, raw_local)?;
        let order = if remove_root {
            [local, portable]
        } else {
            [portable, local]
        };
        let files: Vec<_> = order.into_iter().flatten().collect();
        if !dry_run {
            self.publish(&files)?;
        }
        Ok(ConfigChange {
            dry_run,
            files: files.into_iter().map(|file| file.change).collect(),
            consequence: None,
            missing_locations: Default::default(),
        })
    }

    fn prepare_file<T: PartialEq + Serialize>(
        &self,
        name: &'static str,
        before: &T,
        after: &T,
        original: Option<Vec<u8>>,
    ) -> Result<Option<PreparedFile>, ManagedError> {
        if before == after {
            return Ok(None);
        }
        let path = self.dir.join(name);
        let invalid_output = |problem| {
            invalid(
                &path,
                "configuration",
                problem,
                "remove unused configuration entries and try again",
            )
        };
        let body =
            toml::to_string_pretty(after).map_err(|error| invalid_output(error.to_string()))?;
        if body.len() > config::CONFIG_LIMIT {
            return Err(invalid_output("file would exceed 256 KiB".into()));
        }
        let to_json =
            |value| serde_json::to_value(value).map_err(|error| invalid_output(error.to_string()));
        let change = FileChange {
            file: name.into(),
            before: if original.is_some() {
                Some(to_json(before)?)
            } else {
                None
            },
            after: to_json(after)?,
        };
        Ok(Some(PreparedFile {
            path,
            original,
            body,
            change,
        }))
    }

    fn publish(&self, files: &[PreparedFile]) -> Result<(), ManagedError> {
        for (index, file) in files.iter().enumerate() {
            if let Err(error) = crate::atomic_file::write(&file.path, file.body.as_bytes()) {
                for previous in files[..index].iter().rev() {
                    let result = match &previous.original {
                        Some(bytes) => crate::atomic_file::write(&previous.path, bytes),
                        None => fs::remove_file(&previous.path),
                    };
                    result.map_err(|error| {
                        ManagedError::io(&previous.path, "restore after failed save", error)
                    })?;
                }
                return Err(ManagedError::io(&file.path, "save configuration", error));
            }
        }
        Ok(())
    }

    fn read_documents(&self) -> Result<Documents, ManagedError> {
        self.read_snapshot().map(|(documents, _, _)| documents)
    }

    fn read_snapshot(&self) -> Result<config::RawDocuments, ManagedError> {
        let lock = self.dir.join("managed.lock");
        let reader = || -> Result<Option<fs::File>, ManagedError> {
            match fs::File::open(&lock) {
                Ok(file) => {
                    file.lock_shared()
                        .map_err(|error| ManagedError::io(&lock, "read configuration", error))?;
                    Ok(Some(file))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(ManagedError::io(&lock, "open configuration lock", error)),
            }
        };
        if let Some(_guard) = reader()? {
            return Documents::read(&self.dir);
        }
        let first = Documents::read(&self.dir);
        // The first writer may have created the lock while we read the pair.
        if let Some(_guard) = reader()? {
            return Documents::read(&self.dir);
        }
        first
    }

    fn lock_writer(&self) -> Result<fs::File, ManagedError> {
        fs::create_dir_all(&self.dir).map_err(|error| {
            ManagedError::io(&self.dir, "create configuration directory", error)
        })?;
        let path = self.dir.join("managed.lock");
        acquire_store_lock(
            &path,
            Duration::from_secs(2),
            Instant::now,
            std::thread::sleep,
        )
        .map_err(|error| match error {
            StoreLockError::Busy => invalid(
                &path,
                "configuration",
                "another Quickthorn process is writing",
                "retry once the current write finishes",
            ),
            StoreLockError::Io { message, .. } => invalid(
                &path,
                "configuration",
                message,
                "check folder permissions and try again",
            ),
        })
    }
}

struct PreparedFile {
    path: PathBuf,
    original: Option<Vec<u8>>,
    body: String,
    change: FileChange,
}

fn automatic_cleanup_enable_setting(edit: &ManagedConfigEdit) -> Option<&str> {
    let ManagedConfigEdit::Set { setting, value } = edit else {
        return None;
    };
    let enabling = matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "true" | "on" | "yes"
    );
    if !enabling {
        return None;
    }
    let parts: Vec<_> = setting.split('.').collect();
    if matches!(
        parts.as_slice(),
        ["root", _, "auto_quarantine" | "auto_purge"]
    ) {
        Some(setting.as_str())
    } else {
        None
    }
}

fn enables_automatic_cleanup(edit: &ManagedConfigEdit) -> bool {
    automatic_cleanup_enable_setting(edit).is_some()
}

fn automatic_cleanup_consequence(
    documents: &Documents,
    edit: &ManagedConfigEdit,
) -> Option<String> {
    let setting = automatic_cleanup_enable_setting(edit)?;
    let parts: Vec<_> = setting.split('.').collect();
    let ["root", root_id, field] = parts.as_slice() else {
        return None;
    };
    let desc_id = match *field {
        "auto_quarantine" => "root.<id>.auto_quarantine",
        "auto_purge" => "root.<id>.auto_purge",
        _ => return None,
    };
    let base = describe::settings()
        .into_iter()
        .find(|item| item.id == desc_id)
        .and_then(|item| item.risk_note)
        .unwrap_or("Enables automatic unattended cleanup during the daily check.");
    let days_note = if *field == "auto_purge" {
        documents
            .portable
            .root
            .iter()
            .find(|root| root.id == *root_id)
            .and_then(|root| root.quarantine_days)
            .map(|days| format!(" (quarantine keep period: {days} days)"))
            .unwrap_or_default()
    } else {
        String::new()
    };
    Some(format!("{root_id}{days_note}: {base}"))
}

fn now() -> DateTime<Utc> {
    SystemTime::now().into()
}

fn folder_identity(path: &Path) -> Option<String> {
    serde_json::to_string(&capture_folder_identity(path)?).ok()
}

fn capture_folder_identity(path: &Path) -> Option<FolderIdentity> {
    match OsFolderIdentity
        .capture(path, &IdentityCancelToken::default())
        .ok()?
    {
        IdentityCapture::Captured(identity) => Some(identity),
        IdentityCapture::Unsupported(_) => None,
    }
}

#[cfg(unix)]
fn is_volume_root(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    path.parent()
        .and_then(|parent| {
            Some((
                fs::metadata(path).ok()?.dev(),
                fs::metadata(parent).ok()?.dev(),
            ))
        })
        .is_none_or(|(child, parent)| child != parent)
}

#[cfg(not(unix))]
fn is_volume_root(_path: &Path) -> bool {
    // Drive roots have no parent and Windows volume mount points are reparse
    // points, already refused by the canonical folder check.
    false
}
