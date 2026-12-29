//! Unattended daily check (`managed run-scheduled`) and `last-report.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

use chrono::SecondsFormat;
use quickthorn_api::{
    ManagedApplyCommand, ManagedApplyOutcome, ManagedLastReport, ManagedLowSpaceWarning,
    ManagedOpenSessionSkipped, ManagedPlan, ManagedPurgeCommand, ManagedPurgeMode,
    ManagedPurgeStatus, ManagedRootLayout, ManagedScheduleState, ManagedScheduledRootSummary,
    ManagedVerdict,
};
use quickthorn_ops::Engine;
use quickthorn_platform::scheduler::{OsTaskScheduler, ScheduleSpec, TaskScheduler};
use quickthorn_platform::trash::Trash;

use super::config::{Config, EffectiveRoot};
use super::lease::{self, Lease};
use super::plan_file::plan_digest;
use super::quarantine_actions::RecordedFolder;
use super::{now, ManagedError, ManagedStore};

pub(super) const LAST_REPORT_FILE: &str = "last-report.json";
pub(super) const LOCK_FILE: &str = "run-scheduled.lock";
pub(super) const LAST_REPORT_SCHEMA: &str = "quickthorn.managed-last-report/v1";

impl ManagedStore {
    /// Inspect whether Quickthorn's daily user-level scheduled check is installed.
    #[must_use]
    pub fn schedule_state(&self) -> ManagedScheduleState {
        let scheduler = match OsTaskScheduler::current() {
            Ok(scheduler) => scheduler,
            Err(error) => {
                return ManagedScheduleState {
                    installed: false,
                    backend: None,
                    task_name: None,
                    unavailable_reason: Some(error.to_string()),
                };
            }
        };
        match scheduler.status() {
            Ok(status) => ManagedScheduleState {
                installed: status.installed,
                backend: Some(status.backend.label().to_owned()),
                task_name: Some(status.task_name),
                unavailable_reason: None,
            },
            Err(error) => ManagedScheduleState {
                installed: false,
                backend: Some(scheduler.backend().label().to_owned()),
                task_name: None,
                unavailable_reason: Some(error.to_string()),
            },
        }
    }

    /// Explicitly install (`enabled = true`) or remove (`enabled = false`)
    /// Quickthorn's daily user-level scheduled check.
    pub fn set_schedule(&self, enabled: bool) -> Result<ManagedScheduleState, ManagedError> {
        let scheduler = OsTaskScheduler::current()
            .map_err(|error| ManagedError::Schedule(error.to_string()))?;
        if enabled {
            let exe = quickthorn_platform::scheduler::resolve_cli_executable()
                .map_err(|error| ManagedError::Schedule(error.to_string()))?;
            let default_dir = quickthorn_platform::paths::data_dir().ok();
            let config_dir = if default_dir.as_deref() == Some(self.dir.as_path()) {
                None
            } else {
                Some(self.dir.clone())
            };
            let outcome = scheduler
                .install(&ScheduleSpec::daily(exe, config_dir))
                .map_err(|error| ManagedError::Schedule(error.to_string()))?;
            Ok(ManagedScheduleState {
                installed: true,
                backend: Some(outcome.backend.label().to_owned()),
                task_name: Some(outcome.task_name),
                unavailable_reason: None,
            })
        } else {
            let outcome = scheduler
                .remove()
                .map_err(|error| ManagedError::Schedule(error.to_string()))?;
            Ok(ManagedScheduleState {
                installed: false,
                backend: Some(outcome.backend.label().to_owned()),
                task_name: Some(outcome.task_name),
                unavailable_reason: None,
            })
        }
    }

    /// Read the most recent `last-report.json` written by `managed run-scheduled`.
    ///
    /// Returns `Ok(None)` when no scheduled run has written a report yet.
    pub fn last_report(&self) -> Result<Option<ManagedLastReport>, ManagedError> {
        let path = self.dir.join(LAST_REPORT_FILE);
        let bytes = match quickthorn_platform::fs_no_follow::open_regular_file(&path) {
            Ok(mut file) => {
                let mut buf = Vec::new();
                file.read_to_end(&mut buf).map_err(|error| {
                    ManagedError::io(&path, "read last scheduled report", error)
                })?;
                buf
            }
            Err(quickthorn_platform::fs_no_follow::OpenError::Io(error))
                if error.kind() == io::ErrorKind::NotFound =>
            {
                return Ok(None);
            }
            Err(error) => {
                return Err(ManagedError::io(
                    &path,
                    "open last scheduled report",
                    io::Error::other(error.to_string()),
                ));
            }
        };
        let report: ManagedLastReport = serde_json::from_slice(&bytes).map_err(|error| {
            ManagedError::io(
                &path,
                "parse last scheduled report",
                io::Error::new(io::ErrorKind::InvalidData, error),
            )
        })?;
        Ok(Some(report))
    }

    /// Run the scheduled managed-folders check using platform defaults.
    pub fn run_scheduled<F>(
        &self,
        open_queue: F,
        trash: &dyn Trash,
    ) -> Result<ManagedLastReport, ManagedError>
    where
        F: Fn(&Path) -> Result<Arc<Engine>, ManagedError>,
    {
        self.run_scheduled_with(
            open_queue,
            trash,
            quickthorn_platform::drives::local_available_bytes,
        )
    }

    /// Run the scheduled managed-folders check with an injectable free-space probe.
    pub fn run_scheduled_with<F, S>(
        &self,
        open_queue: F,
        trash: &dyn Trash,
        free_space: S,
    ) -> Result<ManagedLastReport, ManagedError>
    where
        F: Fn(&Path) -> Result<Arc<Engine>, ManagedError>,
        S: Fn(&Path) -> Option<u64>,
    {
        let _lock = self.try_lock_scheduled_run()?;
        let config = self.config()?.effective;
        let plan = self.plan(None, None)?;

        let mut per_root: BTreeMap<String, ManagedScheduledRootSummary> = BTreeMap::new();
        let mut low_free_space = Vec::new();
        for root in &config.roots {
            let free_bytes = root.path.as_deref().and_then(&free_space);
            if let (Some(path), Some(free), Some(threshold)) =
                (root.path.as_deref(), free_bytes, root.low_free_space_bytes)
            {
                if free < threshold {
                    low_free_space.push(ManagedLowSpaceWarning {
                        root: root.id.clone(),
                        path: path.display().to_string(),
                        free_bytes: free,
                        threshold_bytes: threshold,
                    });
                }
            }
            per_root.insert(
                root.id.clone(),
                ManagedScheduledRootSummary {
                    id: root.id.clone(),
                    ready_to_quarantine_count: 0,
                    ready_to_quarantine_bytes: 0,
                    quarantined_count: 0,
                    quarantined_bytes: 0,
                    purged_count: 0,
                    purged_bytes: 0,
                    auto_quarantine: root.auto_quarantine.unwrap_or(false),
                    auto_purge: root.auto_purge.unwrap_or(false),
                    free_bytes,
                    low_free_space_bytes: root.low_free_space_bytes,
                },
            );
        }

        let mut open_sessions_skipped = Vec::new();
        let mut eligible_for_auto_apply = Vec::new();
        let mut issues = Vec::new();

        for folder in &plan.folders {
            if folder.verdict != ManagedVerdict::Quarantine {
                continue;
            }
            let root_cfg = config.roots.iter().find(|item| item.id == folder.root);
            let auto_enabled = folder
                .kind
                .as_deref()
                .map(|kind| config.auto_prune(root_cfg, kind).auto_quarantine)
                .unwrap_or_else(|| {
                    root_cfg.is_some_and(|item| item.auto_quarantine.unwrap_or(false))
                });
            if !auto_enabled {
                continue;
            }
            match read_lease_for_scheduled(Path::new(&folder.path)) {
                Ok(lease) if lease.ended.is_some() => {
                    eligible_for_auto_apply.push(folder.clone());
                }
                Ok(lease) => {
                    open_sessions_skipped.push(ManagedOpenSessionSkipped {
                        root: folder.root.clone(),
                        path: folder.path.clone(),
                        session: lease.session,
                        reason: "Session is still open (no end time recorded in folder note); skipped by automatic quarantine.".to_owned(),
                    });
                }
                Err(reason) => {
                    issues.push(format!("{}: {reason}", folder.path));
                }
            }
        }

        let mut quarantined_paths: BTreeSet<String> = BTreeSet::new();
        let mut total_quarantined_count = 0usize;
        let mut total_quarantined_bytes = 0u64;

        if !eligible_for_auto_apply.is_empty() {
            let mut auto_plan = ManagedPlan {
                schema: plan.schema.clone(),
                created: plan.created.clone(),
                expires: plan.expires.clone(),
                platform: plan.platform.clone(),
                config_revision: plan.config_revision.clone(),
                folders: eligible_for_auto_apply,
                integrity: None,
            };
            auto_plan.integrity = Some(plan_digest(&auto_plan)?);
            let temp_plan_path = self
                .dir
                .join(format!(".scheduled-plan-{}.json", std::process::id()));
            let plan_bytes =
                serde_json::to_vec_pretty(&auto_plan).map_err(ManagedError::PlanEncoding)?;
            crate::atomic_file::write(&temp_plan_path, &plan_bytes).map_err(|error| {
                ManagedError::io(&temp_plan_path, "write scheduled apply plan", error)
            })?;
            let apply_result = self.apply(
                &ManagedApplyCommand {
                    plan: temp_plan_path.clone(),
                },
                &open_queue,
            );
            let _ = fs::remove_file(&temp_plan_path);

            let path_to_root: BTreeMap<&str, &str> = auto_plan
                .folders
                .iter()
                .map(|folder| (folder.path.as_str(), folder.root.as_str()))
                .collect();

            match apply_result {
                Ok(applied) => {
                    for folder in applied.folders {
                        match folder.outcome {
                            ManagedApplyOutcome::Quarantined { bytes, .. } => {
                                total_quarantined_count += 1;
                                total_quarantined_bytes =
                                    total_quarantined_bytes.saturating_add(bytes);
                                if let Some(root_id) = path_to_root.get(folder.path.as_str()) {
                                    if let Some(summary) = per_root.get_mut(*root_id) {
                                        summary.quarantined_count += 1;
                                        summary.quarantined_bytes =
                                            summary.quarantined_bytes.saturating_add(bytes);
                                    }
                                }
                                quarantined_paths.insert(folder.path);
                            }
                            ManagedApplyOutcome::Skipped { reasons } => {
                                issues.push(format!("{}: {}", folder.path, reasons.join(" ")));
                            }
                            ManagedApplyOutcome::Failed { failure } => {
                                issues.push(format!("{}: {}", folder.path, failure.reason));
                            }
                        }
                    }
                    if let Some(stop_reason) = applied.stop_reason {
                        issues.push(stop_reason);
                    }
                }
                Err(error) => {
                    issues.push(format!("Automatic quarantine failed: {error}"));
                }
            }
        }

        let mut total_purged_count = 0usize;
        let mut total_purged_bytes = 0u64;
        for root in &config.roots {
            if root.path.is_none()
                || root.quarantine_days.is_none()
                || !root_has_auto_purge(&config, root)
            {
                continue;
            }
            match self.purge_matching(
                &ManagedPurgeCommand {
                    root: Some(root.id.clone()),
                    mode: ManagedPurgeMode::Delete,
                },
                trash,
                |_, _| true,
                check_auto_purge_policy,
            ) {
                Ok(purged) => {
                    let deleted = purged
                        .folders
                        .iter()
                        .filter(|row| row.status == ManagedPurgeStatus::Deleted)
                        .count();
                    total_purged_count += deleted;
                    total_purged_bytes = total_purged_bytes.saturating_add(purged.freed_bytes);
                    if let Some(summary) = per_root.get_mut(&root.id) {
                        summary.purged_count += deleted;
                        summary.purged_bytes =
                            summary.purged_bytes.saturating_add(purged.freed_bytes);
                    }
                    issues.extend(purged.issues);
                    for row in purged.folders {
                        if row.status == ManagedPurgeStatus::Failed {
                            if let Some(reason) = row.reason {
                                issues.push(format!("{}: {reason}", row.receipt.display()));
                            }
                        }
                    }
                }
                Err(error) => {
                    issues.push(format!("Automatic purge for {} failed: {error}", root.id));
                }
            }
        }

        let mut ready_count = 0usize;
        let mut ready_bytes = 0u64;
        for folder in &plan.folders {
            if folder.verdict == ManagedVerdict::Quarantine
                && !quarantined_paths.contains(&folder.path)
            {
                let bytes = folder.bytes.unwrap_or_default();
                ready_count += 1;
                ready_bytes = ready_bytes.saturating_add(bytes);
                if let Some(summary) = per_root.get_mut(&folder.root) {
                    summary.ready_to_quarantine_count += 1;
                    summary.ready_to_quarantine_bytes =
                        summary.ready_to_quarantine_bytes.saturating_add(bytes);
                }
            }
        }

        let report = ManagedLastReport {
            schema: LAST_REPORT_SCHEMA.to_owned(),
            generated_at: now().to_rfc3339_opts(SecondsFormat::AutoSi, true),
            ready_to_quarantine_count: ready_count,
            ready_to_quarantine_bytes: ready_bytes,
            quarantined_count: total_quarantined_count,
            quarantined_bytes: total_quarantined_bytes,
            purged_count: total_purged_count,
            purged_bytes: total_purged_bytes,
            open_sessions_skipped,
            low_free_space,
            roots: per_root.into_values().collect(),
            issues,
        };

        self.write_last_report(&report)?;
        Ok(report)
    }

    fn try_lock_scheduled_run(&self) -> Result<File, ManagedError> {
        fs::create_dir_all(&self.dir).map_err(|error| {
            ManagedError::io(&self.dir, "create configuration directory", error)
        })?;
        let lock_path = self.dir.join(LOCK_FILE);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|error| ManagedError::io(&lock_path, "open scheduled-run lock", error))?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(TryLockError::WouldBlock) => Err(ManagedError::ScheduledRunInProgress),
            Err(TryLockError::Error(error)) => {
                Err(ManagedError::io(&lock_path, "lock scheduled run", error))
            }
        }
    }

    fn write_last_report(&self, report: &ManagedLastReport) -> Result<(), ManagedError> {
        fs::create_dir_all(&self.dir).map_err(|error| {
            ManagedError::io(&self.dir, "create configuration directory", error)
        })?;
        let path = self.dir.join(LAST_REPORT_FILE);
        let bytes = serde_json::to_vec_pretty(report).map_err(ManagedError::PlanEncoding)?;
        crate::atomic_file::write(&path, &bytes)
            .map_err(|error| ManagedError::io(&path, "save last scheduled report", error))
    }
}

fn root_has_auto_purge(config: &Config, root: &EffectiveRoot) -> bool {
    config
        .kinds
        .keys()
        .any(|kind| root.accepts_kind(kind) && config.auto_prune(Some(root), kind).auto_purge)
}

fn check_auto_purge_policy(
    config: &Config,
    root: &EffectiveRoot,
    recorded: &RecordedFolder,
) -> Result<(), String> {
    let Some(kind) = recorded_folder_kind(config, root, recorded) else {
        if root.auto_purge == Some(true) {
            return Ok(());
        }
        return Err(
            "Could not determine this quarantined folder's type for automatic purge.".into(),
        );
    };
    if config.auto_prune(Some(root), &kind).auto_purge {
        Ok(())
    } else {
        Err(format!(
            "Automatic purge is off for folder type {kind:?} at location {:?}.",
            root.id
        ))
    }
}

fn recorded_folder_kind(
    config: &Config,
    root: &EffectiveRoot,
    recorded: &RecordedFolder,
) -> Option<String> {
    if let Ok(lease) = read_lease_for_scheduled(&recorded.folder) {
        return Some(lease.kind);
    }
    if root.layout == ManagedRootLayout::ByKind {
        if let Some(bucket) = recorded
            .receipt
            .original
            .parent()
            .and_then(Path::file_name)
            .and_then(OsStr::to_str)
        {
            if root.is_bucket_name(bucket, &config.kinds) {
                return Some(bucket.to_owned());
            }
        }
    }
    if let Some(kinds) = &root.kinds {
        if kinds.len() == 1 {
            return Some(kinds[0].clone());
        }
    }
    None
}

fn read_lease_for_scheduled(folder: &Path) -> Result<Lease, String> {
    let lease_path = lease::path_in(&folder);
    let file = quickthorn_platform::fs_no_follow::open_regular_file(&lease_path)
        .map_err(|error| format!("Could not read folder note: {error}"))?;
    let mut bytes = Vec::new();
    file.take((lease::MAX_BYTES as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read folder note: {error}"))?;
    if bytes.len() > lease::MAX_BYTES {
        return Err("Folder note exceeds maximum supported size.".to_owned());
    }
    Lease::parse(&bytes).map_err(|error| format!("Invalid folder note: {error}"))
}
