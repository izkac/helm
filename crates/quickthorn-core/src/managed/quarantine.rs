use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::{fs, io};

use quickthorn_api::{
    ConflictPolicy, ErrorPolicy, ManagedAppliedFolder, ManagedApplyCommand, ManagedApplyFailure,
    ManagedApplyOutcome, ManagedApplyReport, ManagedPlan, ManagedPlannedFolder,
    ManagedRecoveryStatus, ManagedVerdict,
};
use quickthorn_ops::{
    ControlState, Engine, Executed, ItemContext, ItemMutation, JobRequest, JobSpec, PlanItem,
    RelocationIdentity,
};
use quickthorn_platform::folder_identity::FolderIdentity;
use quickthorn_platform::process_probe::{OsProcessProbe, ProcessProbe};
use quickthorn_vfs::{LocalProvider, VPath, VfsError};
use rand::TryRng as _;

use super::config::{canonical_folder, Config, Documents, PORTABLE};
use super::plan::contains_path;
use super::plan_file::{
    assess_folder, canonicalize, check_git, check_plan_revision, current_platform, plan_identity,
    probe_facts, walk_before_move, walk_candidate,
};
use super::quarantine_store::{plain_identity, sync_directory, write_new_json, Location, Receipt};
use super::report::Inspection;
use super::{now, ManagedError, ManagedStore};

#[cfg(all(test, windows))]
#[path = "quarantine_tests.rs"]
mod tests;

/// Boundaries used by the CLI's subprocess crash fixture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManagedApplyCheckpoint {
    IntentSynced,
    BeforeRename,
    AfterRename,
}

impl ManagedStore {
    /// Validate the plan and move eligible folders with the operation queue.
    pub fn apply(
        &self,
        command: &ManagedApplyCommand,
        open_queue: impl FnOnce(&Path) -> Result<Arc<Engine>, ManagedError>,
    ) -> Result<ManagedApplyReport, ManagedError> {
        self.apply_with_checkpoints(command, open_queue, |_| {})
    }

    #[doc(hidden)]
    pub fn apply_with_checkpoints(
        &self,
        command: &ManagedApplyCommand,
        open_queue: impl FnOnce(&Path) -> Result<Arc<Engine>, ManagedError>,
        checkpoint: fn(ManagedApplyCheckpoint),
    ) -> Result<ManagedApplyReport, ManagedError> {
        let plan = self.load_apply_plan(command)?;
        self.apply_reviewed(
            plan,
            &command.plan,
            |config_dir| {
                open_apply_queue(config_dir, open_queue)
                    .map(|(directory, queue)| (Some(directory), queue))
            },
            checkpoint,
            false,
        )
    }

    pub(crate) fn apply_in_workspace(
        &self,
        plan: ManagedPlan,
        engine: Arc<Engine>,
    ) -> Result<ManagedApplyReport, ManagedError> {
        let path = self.dir.join(PORTABLE);
        self.validate_apply_plan(&plan, &path)?;
        self.apply_reviewed(plan, &path, |_| Ok((None, engine)), |_| {}, true)
    }

    pub(super) fn apply_reviewed(
        &self,
        plan: ManagedPlan,
        plan_path: &Path,
        open_queue: impl FnOnce(&Path) -> Result<(Option<PathBuf>, Arc<Engine>), ManagedError>,
        checkpoint: fn(ManagedApplyCheckpoint),
        check_queue_paths: bool,
    ) -> Result<ManagedApplyReport, ManagedError> {
        let _settings = self.lock_writer()?;
        let (documents, portable, local) = Documents::read(&self.dir)?;
        check_plan_revision(&plan, plan_path, portable.as_deref(), local.as_deref())?;
        let config = documents.validate(&self.dir)?;
        let config_dir = canonicalize(&self.dir).map_err(|error| {
            ManagedError::io(&self.dir, "resolve configuration directory", error)
        })?;
        let checks = Arc::new(ApplyChecks {
            config,
            documents,
            config_dir,
            plan_path: plan_path.into(),
            plan: Arc::new(plan),
            checkpoint,
            check_queue_paths,
        });
        let recovery =
            super::quarantine_recovery::reconcile(&checks.config, &checks.config_dir, None);
        let mut report = ManagedApplyReport {
            plan_id: checks.plan.integrity.clone().unwrap_or_default(),
            queue: None,
            quarantined_bytes: 0,
            freed_bytes: 0,
            folders: Vec::new(),
            stop_reason: None,
            not_attempted: 0,
            recovery,
        };
        let folders: Vec<_> = checks
            .plan
            .folders
            .iter()
            .filter(|folder| folder.verdict == ManagedVerdict::Quarantine)
            .map(|folder| {
                let blocked = report.recovery.iter().any(|entry| {
                    entry.root == folder.root
                        && entry.status == ManagedRecoveryStatus::NeedsAttention
                });
                let just_recovered = report
                    .recovery
                    .iter()
                    .any(|entry| entry.original.as_deref() == Some(Path::new(&folder.path)));
                let decision = if blocked {
                    Err(vec![
                        "An interrupted move in this location needs attention.".into(),
                    ])
                } else if just_recovered {
                    Err(vec![
                        "This folder was just recovered. Review it before applying another plan."
                            .into(),
                    ])
                } else {
                    checks.recheck(folder, false)
                };
                (folder, decision)
            })
            .collect();
        let queue = if folders.iter().any(|(_, decision)| decision.is_ok()) {
            match open_queue(&checks.config_dir) {
                Ok((directory, queue)) => {
                    report.queue = directory.map(|path| path.display().to_string());
                    Some(queue)
                }
                Err(error) => return Err(error.after_recovery(report.recovery)),
            }
        } else {
            None
        };
        if let Some(queue) = queue.as_deref().filter(|_| check_queue_paths) {
            return submit_batch(queue, &checks, folders, report);
        }
        let selected = folders.len();
        for (index, (folder, decision)) in folders.into_iter().enumerate() {
            let outcome = match decision {
                Ok(checked) => {
                    let result = queue
                        .as_deref()
                        .ok_or_else(|| before_job("The managed queue is unavailable."))
                        .and_then(|queue| {
                            submit(queue, Arc::clone(&checks), folder.clone(), &checked)
                        });
                    match result {
                        Ok(outcome) => outcome,
                        Err(failure) => ManagedApplyOutcome::Failed { failure: *failure },
                    }
                }
                Err(reasons) => ManagedApplyOutcome::Skipped { reasons },
            };
            if let ManagedApplyOutcome::Quarantined { bytes, .. } = &outcome {
                report.quarantined_bytes = report.quarantined_bytes.saturating_add(*bytes);
            }
            if let ManagedApplyOutcome::Failed { failure } = &outcome {
                report.stop_reason = Some(failure.reason.clone());
                report.not_attempted = (selected - index - 1) as u64;
            }
            report.folders.push(ManagedAppliedFolder {
                path: folder.path.clone(),
                outcome,
            });
            if report.stop_reason.is_some() {
                break;
            }
        }
        Ok(report)
    }
}

pub(super) fn open_apply_queue(
    config_dir: &Path,
    open_queue: impl FnOnce(&Path) -> Result<Arc<Engine>, ManagedError>,
) -> Result<(PathBuf, Arc<Engine>), ManagedError> {
    let directory = config_dir.join("managed-queue");
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(ManagedError::io(&directory, "create managed queue", error)),
    }
    canonical_folder(&directory, &config_dir.join(PORTABLE), "managed queue")?;
    let queue = open_queue(&directory)?;
    Ok((directory, queue))
}

struct ApplyChecks {
    documents: Documents,
    config: Config,
    config_dir: PathBuf,
    plan_path: PathBuf,
    plan: Arc<ManagedPlan>,
    checkpoint: fn(ManagedApplyCheckpoint),
    check_queue_paths: bool,
}

struct CheckedFolder {
    path: PathBuf,
    root: PathBuf,
    identity: FolderIdentity,
    bytes: u64,
    fingerprint: Option<u64>,
    #[cfg(windows)]
    birth: u64,
}

impl ApplyChecks {
    fn recheck(
        &self,
        folder: &ManagedPlannedFolder,
        for_move: bool,
    ) -> Result<CheckedFolder, Vec<String>> {
        let path = Path::new(&folder.path);
        let Some(root_config) = self.config.roots.iter().find(|root| root.id == folder.root) else {
            return Err(vec!["The managed location is unavailable.".into()]);
        };
        let Some(root) = root_config.path.as_deref() else {
            return Err(vec!["The managed location is unavailable.".into()]);
        };
        let Some(relative) = root_config.relative_child(path, &self.config.kinds) else {
            return Err(vec![
                "The planned path is outside the managed folders in this location.".into(),
            ]);
        };
        let platform = current_platform();
        if contains_path(path, &self.config_dir, platform) {
            return Err(vec![
                "This folder contains Quickthorn's managed configuration or queue.".into(),
            ]);
        }
        if self
            .config
            .roots
            .iter()
            .filter_map(|root| root.path.as_deref())
            .any(|root| contains_path(path, root, platform))
        {
            return Err(vec![
                "This folder contains a configured managed location.".into()
            ]);
        }

        match quickthorn_platform::fs_no_follow::metadata(path) {
            Ok((_, true)) => return Err(vec!["The planned folder was replaced by a link.".into()]),
            Ok((metadata, false)) if metadata.is_dir() => {}
            Ok(_) => return Err(vec!["The planned path is no longer a folder.".into()]),
            Err(error) => return Err(vec![format!("Could not find the planned folder. {error}")]),
        }

        let local = LocalProvider::new(root.to_path_buf());
        let inspection = Inspection {
            provider: &local,
            documents: &self.documents,
            config: &self.config,
            root: Some(root_config),
            now: now(),
        };
        let mut fingerprint = None;
        let (observed, identity, decision) =
            assess_folder(&inspection, &relative, path, false, || {
                let processes = OsProcessProbe
                    .snapshot()
                    .map(Arc::new)
                    .map_err(|error| error.to_string());
                let walk = if for_move {
                    let walk = walk_before_move(path);
                    fingerprint = walk.as_ref().ok().map(|value| value.change_fingerprint);
                    walk
                } else {
                    walk_candidate(path)
                };
                let git = check_git(path, &walk);
                probe_facts(walk, processes, git)
            });
        if observed.state == quickthorn_api::ManagedLeaseState::Link {
            return Err(decision.reasons);
        }
        if identity.is_none() || identity.as_ref().map(plan_identity) != folder.identity {
            return Err(vec![
                "The folder identity changed or could not be confirmed.".into(),
            ]);
        }
        if decision.verdict != ManagedVerdict::Quarantine {
            return Err(decision.reasons);
        }
        if observed.kind != folder.kind {
            return Err(vec!["The folder's type changed after planning.".into()]);
        }
        let identity =
            identity.ok_or_else(|| vec!["The folder identity could not be confirmed.".into()])?;
        #[cfg(windows)]
        let birth = quickthorn_platform::fs_no_follow::entry_identity(path).map_err(|error| {
            vec![format!(
                "Could not confirm the folder creation time. {error}"
            )]
        })?[3];
        let bytes = decision.bytes.ok_or(decision.reasons)?;
        Ok(CheckedFolder {
            path: path.into(),
            root: root.into(),
            identity,
            bytes,
            fingerprint,
            #[cfg(windows)]
            birth,
        })
    }

    fn verify_plan_is_current(&self) -> Result<(), ManagedError> {
        let (_, portable, local) = Documents::read(&self.config_dir)?;
        check_plan_revision(
            &self.plan,
            &self.plan_path,
            portable.as_deref(),
            local.as_deref(),
        )?;
        if chrono::DateTime::parse_from_rfc3339(&self.plan.expires)
            .is_ok_and(|expires| expires > now())
        {
            Ok(())
        } else {
            Err(ManagedError::InvalidPlan {
                path: self.plan_path.clone(),
                reason: "The plan expired".into(),
            })
        }
    }
}

fn submit(
    engine: &Engine,
    checks: Arc<ApplyChecks>,
    folder: ManagedPlannedFolder,
    checked: &CheckedFolder,
) -> Result<ManagedApplyOutcome, Box<ManagedApplyFailure>> {
    let time = now();
    let location = match Location::open(&checked.root, time) {
        Ok(location) => location,
        Err(error) => {
            return Ok(ManagedApplyOutcome::Skipped {
                reasons: vec![error.to_string()],
            })
        }
    };
    let paths = Arc::new(prepare_move_paths(&location.date, checked)?);
    let spec = JobSpec::new(
        JobRequest::Rename {
            from: paths.from.clone(),
            to: paths.to.clone(),
        },
        ConflictPolicy::Fail,
    )
    .with_error_policy(ErrorPolicy::Stop);
    let item =
        PlanItem::move_entry(paths.from.clone(), paths.to.clone(), checked.bytes).as_directory();
    let worker_paths = Arc::clone(&paths);
    let (send, receive) = mpsc::sync_channel(1);
    let job = engine
        .submit_reviewed(spec, item, move |context| {
            let paths = &*worker_paths;
            match move_folder(context, &checks, &folder, &location, paths, time) {
                Ok((bytes, identity, _)) => {
                    let _ = send.send(Ok((
                        bytes,
                        paths.destination.clone(),
                        paths.receipt.clone(),
                    )));
                    Executed::Done {
                        bytes,
                        mutations: vec![ItemMutation::Relocated {
                            from: paths.from.clone(),
                            to: paths.to.clone(),
                            identity,
                        }],
                    }
                }
                Err(MoveFailure::Skipped(reasons)) => {
                    let _ = send.send(Err(reasons));
                    Executed::Skipped
                }
                Err(MoveFailure::Interrupted) => Executed::Interrupted,
                Err(MoveFailure::Pending(message)) => Executed::FailedWithMutations {
                    error: VfsError::Io {
                        message: message.clone(),
                    },
                    mutations: vec![ItemMutation::Irreversible { reason: message }],
                },
            }
        })
        .map_err(before_job)?;
    let state = engine.wait(job);
    match receive.try_recv() {
        Ok(Ok((bytes, destination, receipt)))
            if state.is_some_and(quickthorn_api::JobState::is_clean_success) =>
        {
            Ok(ManagedApplyOutcome::Quarantined {
                destination: destination.display().to_string(),
                receipt: receipt.display().to_string(),
                job,
                bytes,
            })
        }
        Ok(Err(reasons)) => Ok(ManagedApplyOutcome::Skipped { reasons }),
        _ => {
            let message = engine
                .failures(job, 0, 1)
                .and_then(|window| window.failures.into_iter().next())
                .map_or_else(
                    || format!("Quarantine job {job} did not complete. Check the managed queue."),
                    |failure| failure.error.to_string(),
                );
            Err(Box::new(paths.failure(job, message)))
        }
    }
}

type AssessedFolder<'a> = (&'a ManagedPlannedFolder, Result<CheckedFolder, Vec<String>>);

struct BatchMove {
    folder: ManagedPlannedFolder,
    location: Location,
    paths: MovePaths,
    time: chrono::DateTime<chrono::Utc>,
}

enum BatchOutcome {
    Moved(u64),
    Skipped(Vec<String>),
    Failed(String),
}

fn submit_batch(
    engine: &Engine,
    checks: &Arc<ApplyChecks>,
    folders: Vec<AssessedFolder<'_>>,
    mut report: ManagedApplyReport,
) -> Result<ManagedApplyReport, ManagedError> {
    let selected = folders.len();
    let provider = engine.provider().as_ref();
    let mut moves = HashMap::new();
    let mut items = Vec::new();
    for (folder, decision) in folders {
        let prepared = decision.and_then(|checked| {
            let time = now();
            let date = Location::date_path(&checked.root, time);
            let paths =
                prepare_move_paths(&date, &checked).map_err(|failure| vec![failure.reason])?;
            if !provider.shares_relocation_provider(&paths.from, &paths.to)
                || !super::maps_to_local_path(provider, &paths.from, &checked.path)
                || !super::maps_to_local_path(provider, &paths.to, &paths.destination)
            {
                return Err(vec![
                    "The operation queue sees a different location for this folder.".into(),
                ]);
            }
            let location =
                Location::open(&checked.root, time).map_err(|error| vec![error.to_string()])?;
            items.push(
                PlanItem::move_entry(paths.from.clone(), paths.to.clone(), checked.bytes)
                    .as_directory(),
            );
            Ok(BatchMove {
                folder: folder.clone(),
                location,
                paths,
                time,
            })
        });
        match prepared {
            Ok(item) => {
                moves.insert(item.paths.from.clone(), item);
            }
            Err(reasons) => report.folders.push(ManagedAppliedFolder {
                path: folder.path.clone(),
                outcome: ManagedApplyOutcome::Skipped { reasons },
            }),
        }
    }
    if items.is_empty() {
        return Ok(report);
    }
    let spec = JobSpec::new(
        JobRequest::MultiRename {
            pairs: items
                .iter()
                .filter_map(|item| Some((item.source()?.clone(), item.target().clone())))
                .collect(),
        },
        ConflictPolicy::Fail,
    )
    .with_error_policy(ErrorPolicy::Stop);
    let moves = Arc::new(moves);
    let worker_moves = Arc::clone(&moves);
    let checks = Arc::clone(checks);
    let (send, receive) = mpsc::channel();
    let completed = AtomicBool::new(false);
    let mut incarnation_seed = [0; 16];
    rand::rngs::SysRng
        .try_fill_bytes(&mut incarnation_seed)
        .map_err(|error| {
            ManagedError::Quarantine(format!("Could not identify the managed queue. {error}"))
        })?;
    let job = engine
        .submit_reviewed_batch(spec, items, incarnation_seed, move |context, item| {
            let Some(entry) = item.source().and_then(|path| worker_moves.get(path)) else {
                return Executed::Failed(VfsError::Io {
                    message: "The reviewed move is missing.".into(),
                });
            };
            let (executed, outcome) = match move_folder(
                context,
                &checks,
                &entry.folder,
                &entry.location,
                &entry.paths,
                entry.time,
            ) {
                Ok((bytes, identity, digest)) => {
                    completed.store(true, Ordering::Relaxed);
                    (
                        Executed::Done {
                            bytes,
                            mutations: vec![ItemMutation::ManagedRelocated {
                                from: entry.paths.from.clone(),
                                to: entry.paths.to.clone(),
                                identity,
                                receipt: quickthorn_ops::ManagedRelocation {
                                    digest,
                                    restore_generation: None,
                                },
                            }],
                        },
                        BatchOutcome::Moved(bytes),
                    )
                }
                Err(MoveFailure::Skipped(reasons)) => {
                    (Executed::Skipped, BatchOutcome::Skipped(reasons))
                }
                Err(MoveFailure::Interrupted) => return Executed::Interrupted,
                Err(MoveFailure::Pending(message)) => {
                    let error = VfsError::Io {
                        message: message.clone(),
                    };
                    // This batch has independent paths. The failed item's
                    // synced intent owns its recovery, and only the earlier
                    // items with complete receipts belong in this job's Undo.
                    let failure = if completed.load(Ordering::Relaxed) {
                        Executed::Failed(error)
                    } else {
                        Executed::FailedWithMutations {
                            error,
                            mutations: vec![ItemMutation::Irreversible {
                                reason: message.clone(),
                            }],
                        }
                    };
                    (failure, BatchOutcome::Failed(message))
                }
            };
            let _ = send.send((entry.paths.from.clone(), outcome));
            executed
        })
        .map_err(|error| ManagedError::Quarantine(error.to_string()))?;
    let state = engine.wait_terminal(job);
    for (path, result) in receive.try_iter() {
        let Some(entry) = moves.get(&path) else {
            continue;
        };
        let outcome = match result {
            BatchOutcome::Moved(bytes) => {
                report.quarantined_bytes = report.quarantined_bytes.saturating_add(bytes);
                ManagedApplyOutcome::Quarantined {
                    destination: entry.paths.destination.display().to_string(),
                    receipt: entry.paths.receipt.display().to_string(),
                    job,
                    bytes,
                }
            }
            BatchOutcome::Skipped(reasons) => ManagedApplyOutcome::Skipped { reasons },
            BatchOutcome::Failed(reason) => {
                report.stop_reason = Some(reason.clone());
                ManagedApplyOutcome::Failed {
                    failure: entry.paths.failure(job, reason),
                }
            }
        };
        report.folders.push(ManagedAppliedFolder {
            path: entry.folder.path.clone(),
            outcome,
        });
    }
    report.not_attempted = selected.saturating_sub(report.folders.len()) as u64;
    if report.not_attempted > 0 && report.stop_reason.is_none() {
        report.stop_reason = Some(format!(
            "Cleanup job {job} stopped before finishing. Check Operations."
        ));
    } else if state.is_none() && report.stop_reason.is_none() {
        report.stop_reason = Some(format!(
            "Cleanup job {job} could not be found in Operations."
        ));
    }
    Ok(report)
}

fn prepare_move_paths(
    date: &Path,
    checked: &CheckedFolder,
) -> Result<MovePaths, Box<ManagedApplyFailure>> {
    let (destination, pending, receipt, _id) =
        Location::candidate_paths(date, &checked.path).map_err(before_job)?;
    #[cfg(unix)]
    let guard =
        quickthorn_vfs::UndoBackupTag::new(format!("quarantine-{_id}")).map_err(before_job)?;
    Ok(MovePaths {
        from: VPath::from_os_path(&checked.path).map_err(before_job)?,
        to: VPath::from_os_path(&destination).map_err(before_job)?,
        destination,
        pending,
        receipt,
        #[cfg(unix)]
        staging: checked
            .path
            .parent()
            .unwrap_or(&checked.root)
            .join(format!(".quickthorn-staging.relocation.{}", guard.as_str())),
        #[cfg(unix)]
        guard,
    })
}

struct MovePaths {
    from: VPath,
    to: VPath,
    destination: PathBuf,
    pending: PathBuf,
    receipt: PathBuf,
    #[cfg(unix)]
    staging: PathBuf,
    #[cfg(unix)]
    guard: quickthorn_vfs::UndoBackupTag,
}

impl MovePaths {
    fn failure(&self, job: quickthorn_api::JobId, reason: String) -> ManagedApplyFailure {
        let present = |path: &Path| {
            quickthorn_platform::fs_no_follow::metadata(path)
                .is_ok_and(|(metadata, link)| !link && metadata.is_file())
                .then(|| path.display().to_string())
        };
        ManagedApplyFailure {
            reason,
            job: Some(job),
            destination: Some(self.destination.display().to_string()),
            #[cfg(unix)]
            staging: Some(self.staging.display().to_string()),
            #[cfg(not(unix))]
            staging: None,
            pending_receipt: present(&self.pending),
            receipt: present(&self.receipt),
        }
    }
}

enum MoveFailure {
    Skipped(Vec<String>),
    Interrupted,
    Pending(String),
}

impl From<io::Error> for MoveFailure {
    fn from(error: io::Error) -> Self {
        let reason = if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
            format!("The folder is in use or its permissions block the move. {error}")
        } else {
            error.to_string()
        };
        Self::Skipped(vec![reason])
    }
}

fn move_folder(
    context: &ItemContext<'_>,
    checks: &ApplyChecks,
    planned: &ManagedPlannedFolder,
    location: &Location,
    paths: &MovePaths,
    time: chrono::DateTime<chrono::Utc>,
) -> Result<(u64, RelocationIdentity, [u8; 32]), MoveFailure> {
    let checked = checks
        .recheck(planned, true)
        .map_err(MoveFailure::Skipped)?;
    if checks.check_queue_paths
        && (!super::maps_to_local_path(context.provider, &paths.from, &checked.path)
            || !super::maps_to_local_path(context.provider, &paths.to, &paths.destination))
    {
        return Err(MoveFailure::Skipped(vec![
            "The operation queue sees a different location for this folder.".into(),
        ]));
    }
    let identity = context
        .provider
        .capture_directory_relocation_identity(&paths.from)
        .and_then(|token| {
            RelocationIdentity::new(token).map_err(|error| VfsError::InvalidInput {
                message: error.to_string(),
            })
        })
        .map_err(|error| MoveFailure::Skipped(vec![format!("Could not prepare Undo. {error}")]))?;
    if !context
        .provider
        .supports_guarded_relocation(&paths.from, &paths.to)
    {
        return Err(MoveFailure::Skipped(vec![
            "Could not prepare Undo on this location.".into(),
        ]));
    }
    let receipt = Receipt {
        schema: "quickthorn.quarantine/v1".into(),
        root: planned.root.clone(),
        plan_id: checks.plan.integrity.clone().unwrap_or_default(),
        original: checked.path.clone(),
        destination: paths.destination.clone(),
        staging: {
            #[cfg(unix)]
            {
                Some(paths.staging.clone())
            }
            #[cfg(not(unix))]
            {
                None
            }
        },
        identity: plan_identity(&checked.identity),
        quarantined_at: time.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
        bytes: checked.bytes,
    };
    let mut receipt_bytes = serde_json::to_vec(&receipt).map_err(io::Error::other)?;
    receipt_bytes.push(b'\n');
    let digest = *blake3::hash(&receipt_bytes).as_bytes();
    location.revalidate()?;
    write_new_json(&paths.pending, &receipt)?;
    (checks.checkpoint)(ManagedApplyCheckpoint::IntentSynced);
    let publish = || -> Result<(), MoveFailure> {
        checks
            .verify_plan_is_current()
            .map_err(|error| MoveFailure::Skipped(vec![error.to_string()]))?;
        let last =
            walk_before_move(&checked.path).map_err(|reason| MoveFailure::Skipped(vec![reason]))?;
        if Some(last.change_fingerprint) != checked.fingerprint
            || !last.confinement_issues.is_empty()
            || plain_identity(&checked.path)? != checked.identity
        {
            return Err(MoveFailure::Skipped(vec![
                "The folder changed while Quickthorn was checking it.".into(),
            ]));
        }
        location.revalidate()?;
        if context.control.state() != ControlState::Run {
            return Err(MoveFailure::Interrupted);
        }
        (checks.checkpoint)(ManagedApplyCheckpoint::BeforeRename);
        #[cfg(windows)]
        if let Err(error) = quickthorn_platform::rename_checked_directory(
            &checked.path,
            &paths.destination,
            &checked.identity,
            &location.date_identity,
            checked.birth,
        ) {
            if plain_identity(&checked.path).is_ok_and(|current| current == checked.identity) {
                return Err(error.into());
            }
            return Err(recovery_needed(paths, error));
        }
        #[cfg(unix)]
        match context.provider.relocate_checked_directory(
            &paths.from,
            &paths.to,
            identity.as_str(),
            &location.date_identity,
            &paths.guard,
        ) {
            Ok(quickthorn_vfs::GuardedRelocationOutcome::Relocated) => {}
            Ok(quickthorn_vfs::GuardedRelocationOutcome::Stale) => {
                return Err(MoveFailure::Skipped(vec![
                    "The folder changed before Quickthorn could move it.".into(),
                ]));
            }
            Err(error)
                if !matches!(error, VfsError::Other { .. })
                    && matches!(fs::symlink_metadata(&paths.staging), Err(stat) if stat.kind() == io::ErrorKind::NotFound)
                    && plain_identity(&checked.path)
                        .is_ok_and(|current| current == checked.identity) =>
            {
                return Err(MoveFailure::Skipped(vec![error.to_string()]));
            }
            Err(error) => return Err(recovery_needed(paths, error)),
        }
        #[cfg(not(any(windows, unix)))]
        return Err(MoveFailure::Skipped(vec![
            "This platform cannot move folders with Undo.".into(),
        ]));
        #[cfg(any(windows, unix))]
        Ok(())
    };
    if let Err(failure) = publish() {
        if !matches!(failure, MoveFailure::Pending(_)) {
            let _ = fs::remove_file(&paths.pending);
        }
        return Err(failure);
    }
    (checks.checkpoint)(ManagedApplyCheckpoint::AfterRename);
    let finish = || -> io::Result<()> {
        if plain_identity(&paths.destination)? != checked.identity {
            return Err(io::Error::other(
                "The folder identity changed during the rename.",
            ));
        }
        sync_directory(checked.path.parent().unwrap_or(&checked.root))?;
        sync_directory(&location.date)?;
        quickthorn_platform::rename_no_replace(&paths.pending, &paths.receipt)?;
        sync_directory(&location.date)
    };
    finish().map_err(|error| recovery_needed(paths, error))?;
    Ok((checked.bytes, identity, digest))
}

fn before_job(error: impl std::fmt::Display) -> Box<ManagedApplyFailure> {
    Box::new(ManagedApplyFailure {
        reason: error.to_string(),
        ..Default::default()
    })
}

fn recovery_needed(paths: &MovePaths, error: impl std::fmt::Display) -> MoveFailure {
    MoveFailure::Pending(format!(
        "Quarantine needs recovery. Check {} and {}. {error}",
        paths.destination.display(),
        paths.pending.display()
    ))
}
