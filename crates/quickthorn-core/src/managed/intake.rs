//! Bounded, cancellable discovery scanning and undoable intake into managed roots.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use chrono::SecondsFormat;
use quickthorn_api::{
    ConflictPolicy, ErrorPolicy, ManagedConfigEdit, ManagedIntakeAction, ManagedIntakeChoice,
    ManagedIntakeItemOutcome, ManagedIntakeItemStatus, ManagedIntakePlan, ManagedIntakeReport,
    ManagedLocationDraft, ManagedRootLayout, ManagedRootMode, ManagedScanCandidate,
    ManagedScanReport, ManagedScanRequest, TransferOperation,
};
use quickthorn_ops::{
    Engine, Executed, ItemMutation, JobRequest, JobSpec, PlanItem, RelocationIdentity,
};
use quickthorn_platform::dir_link;
use quickthorn_platform::folder_identity::FolderIdentity;
use quickthorn_platform::fs_no_follow;
use quickthorn_vfs::{VPath, VfsError};
use rand::TryRng as _;

use super::actions::slug;
use super::config::{invalid, Config, EffectiveRoot, PORTABLE};
use super::lease::{self, Lease};
use super::plan::{contains_path, Platform};
use super::plan_file::{
    canonicalize, check_git, current_platform, walk_before_move, walk_candidate,
};
use super::profiles::Profile;
use super::quarantine::open_apply_queue;
use super::quarantine_store::sync_directory;
use super::{now, ManagedError, ManagedStore};
use crate::name_filter::glob_match;

const DEFAULT_MAX_DEPTH: u32 = 6;
const DEFAULT_MAX_ENTRIES: u64 = 100_000;
const MAX_MEASURE_ENTRIES_PER_CANDIDATE: u64 = 25_000;
const INTAKE_PLAN_VERSION: u32 = 1;
const SCAN_REPORT_VERSION: u32 = 1;
const MAX_INTAKE_PLAN_BYTES: usize = 2 * 1024 * 1024;
const SCRATCH_NAMES: [&str; 5] = ["tmp", "temp", "scratch", "_scratch", ".tmp"];
const SKIP_SYSTEM_DIRS: [&str; 4] = [
    ".git",
    ".quickthorn-quarantine",
    "$RECYCLE.BIN",
    "System Volume Information",
];

impl ManagedStore {
    /// Walk user-selected local roots with bounded depth and entry budget, finding
    /// tool-profile advisory folders and optional scratch folders without modifying disk.
    pub fn scan(
        &self,
        request: &ManagedScanRequest,
        cancel: &AtomicBool,
    ) -> Result<ManagedScanReport, ManagedError> {
        let config = self.config()?.effective;
        let file = self.dir.join(PORTABLE);
        if request.roots.is_empty() {
            return Err(invalid(
                &file,
                "scan.roots",
                "provide at least one local folder to scan",
                "pass one or more existing folder paths to scan",
            ));
        }

        let explicit_target = match request.target_root.as_deref() {
            Some(id) => {
                let Some(root) = config.roots.iter().find(|r| r.id == id) else {
                    return Err(invalid(
                        &file,
                        "scan.target_root",
                        format!("unknown managed location {id:?}"),
                        "choose an existing allocate location or omit target_root",
                    ));
                };
                if root.mode != ManagedRootMode::Allocate || root.path.is_none() {
                    return Err(invalid(
                        &file,
                        "scan.target_root",
                        format!("location {id:?} is not an active allocate location"),
                        "choose an active allocate location",
                    ));
                }
                Some(root)
            }
            None => None,
        };

        let mut canonical_roots = Vec::with_capacity(request.roots.len());
        for raw in &request.roots {
            let candidate = Path::new(raw);
            let (meta, is_link) = fs_no_follow::metadata(candidate).map_err(|error| {
                invalid(
                    &file,
                    "scan.roots",
                    format!("cannot inspect {raw:?}: {error}"),
                    "pass existing local directories to scan",
                )
            })?;
            if is_link || !meta.is_dir() {
                return Err(invalid(
                    &file,
                    "scan.roots",
                    format!("{raw:?} is not a real local directory"),
                    "pass real local directories, not files or links",
                ));
            }
            let canon = canonicalize(candidate)
                .map_err(|error| ManagedError::io(candidate, "resolve scan root", error))?;
            canonical_roots.push(canon);
        }

        let config_dir = canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
        let managed_root_paths: Vec<PathBuf> = config
            .roots
            .iter()
            .filter_map(|r| r.path.as_deref())
            .map(|p| canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
            .collect();

        let mut state = ScanState {
            config: &config,
            explicit_target,
            platform: current_platform(),
            config_dir,
            managed_root_paths,
            include_scratch: request.include_scratch,
            max_depth: request.max_depth.unwrap_or(DEFAULT_MAX_DEPTH),
            max_entries: request.max_entries.unwrap_or(DEFAULT_MAX_ENTRIES).max(1),
            measure_limit: request
                .max_entries
                .unwrap_or(MAX_MEASURE_ENTRIES_PER_CANDIDATE)
                .clamp(1, 500_000),
            cancel,
            visited_entries: 0,
            incomplete: false,
            incomplete_reason: None,
            skipped_managed_roots: 0,
            skipped_protected: 0,
            seen_candidates: BTreeSet::new(),
            candidates: Vec::new(),
            warnings: Vec::new(),
        };

        state.walk_roots(&canonical_roots);

        state.candidates.sort_by(|a, b| a.path.cmp(&b.path));
        let total_bytes = state
            .candidates
            .iter()
            .filter_map(|c| c.bytes)
            .fold(0u64, u64::saturating_add);

        let pending_count = state
            .candidates
            .iter()
            .filter(|c| c.bytes.is_none())
            .count();
        Ok(ManagedScanReport {
            pending_count,
            total_complete: pending_count == 0 && !state.incomplete && state.warnings.is_empty(),
            version: SCAN_REPORT_VERSION,
            roots: canonical_roots
                .into_iter()
                .map(|p| p.display().to_string())
                .collect(),
            candidates: state.candidates,
            total_bytes,
            visited_entries: state.visited_entries,
            incomplete: state.incomplete,
            incomplete_reason: state.incomplete_reason,
            skipped_managed_roots: state.skipped_managed_roots,
            skipped_protected: state.skipped_protected,
            warnings: state.warnings,
        })
    }

    /// Build a digest-bound intake plan from explicit user-confirmed choices.
    pub fn build_intake_plan(
        &self,
        items: Vec<ManagedIntakeChoice>,
    ) -> Result<ManagedIntakePlan, ManagedError> {
        let mut plan = ManagedIntakePlan {
            version: INTAKE_PLAN_VERSION,
            generated_at: now().to_rfc3339_opts(SecondsFormat::Secs, true),
            items,
            integrity: None,
        };
        plan.integrity = Some(intake_plan_digest(&plan)?);
        Ok(plan)
    }

    /// Build a digest-bound intake plan directly from a scan report's recommendations.
    pub fn plan_from_scan(
        &self,
        report: &ManagedScanReport,
    ) -> Result<ManagedIntakePlan, ManagedError> {
        let items = report
            .candidates
            .iter()
            .map(|cand| ManagedIntakeChoice {
                path: cand.path.clone(),
                kind: cand.kind.clone(),
                tool: cand.tool.clone(),
                target_root: cand.target_root.clone(),
                action: cand.recommended_action,
            })
            .collect();
        self.build_intake_plan(items)
    }

    /// Atomically write an intake plan file outside configured managed roots.
    pub fn save_intake_plan(
        &self,
        plan: &ManagedIntakePlan,
        out: &Path,
    ) -> Result<(), ManagedError> {
        let config = self.config()?.effective;
        let platform = current_platform();
        let parent_dir = resolve_plan_output_parent(out)?;
        let canon_parent = canonicalize(&parent_dir)
            .map_err(|error| ManagedError::io(&parent_dir, "resolve plan output folder", error))?;
        for root in &config.roots {
            if let Some(root_path) = root.path.as_deref() {
                if contains_path(root_path, &canon_parent, platform) {
                    return Err(invalid(
                        out,
                        "--out",
                        "intake plan file must be saved outside managed locations",
                        "choose an output path outside your managed folders",
                    ));
                }
            }
        }
        if let Ok((meta, is_link)) = fs_no_follow::metadata(out) {
            if is_link || meta.is_dir() {
                return Err(invalid(
                    out,
                    "--out",
                    "output path is a link or directory",
                    "choose a regular file path for --out",
                ));
            }
        }
        let bytes = serde_json::to_vec_pretty(plan).map_err(ManagedError::PlanEncoding)?;
        let temp = out.with_extension(format!("quickthorn-intake-{}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|error| ManagedError::io(&temp, "create temporary intake plan", error))?;
        let write_result = (|| -> io::Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, out)
        })();
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp);
            return Err(ManagedError::io(out, "write intake plan", error));
        }
        Ok(())
    }

    /// Read and verify a digest-bound intake plan file from disk.
    pub fn load_intake_plan(&self, path: &Path) -> Result<ManagedIntakePlan, ManagedError> {
        let mut file =
            fs_no_follow::open_regular_file(path).map_err(|error| ManagedError::InvalidPlan {
                path: path.into(),
                reason: format!("could not read intake plan ({error})"),
            })?;
        let mut bytes = Vec::new();
        io::Read::by_ref(&mut file)
            .take(MAX_INTAKE_PLAN_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| ManagedError::io(path, "read intake plan", error))?;
        if bytes.len() > MAX_INTAKE_PLAN_BYTES {
            return Err(ManagedError::InvalidPlan {
                path: path.into(),
                reason: "intake plan file is too large".into(),
            });
        }
        let plan: ManagedIntakePlan =
            serde_json::from_slice(&bytes).map_err(|error| ManagedError::InvalidPlan {
                path: path.into(),
                reason: format!("invalid intake plan JSON: {error}"),
            })?;
        verify_intake_plan(&plan, path)?;
        Ok(plan)
    }

    /// Execute a reviewed intake plan via a caller-supplied queue opener (`quickthorn-cli`).
    pub fn intake(
        &self,
        plan: ManagedIntakePlan,
        open_queue: impl FnOnce(&Path) -> Result<Arc<Engine>, ManagedError>,
        dry_run: bool,
    ) -> Result<ManagedIntakeReport, ManagedError> {
        let plan_path = self.dir.join(PORTABLE);
        verify_intake_plan(&plan, &plan_path)?;
        if dry_run {
            return self.execute_intake(plan, None, true);
        }
        let config_dir = canonicalize(&self.dir).map_err(|error| {
            ManagedError::io(&self.dir, "resolve configuration directory", error)
        })?;
        let needs_queue = plan.items.iter().any(|item| {
            matches!(
                item.action,
                ManagedIntakeAction::Move | ManagedIntakeAction::MoveAndLink
            )
        });
        let engine = if needs_queue {
            let (_, queue) = open_apply_queue(&config_dir, open_queue)?;
            Some(queue)
        } else {
            None
        };
        self.execute_intake(plan, engine, false)
    }

    /// Execute a reviewed intake plan inside an active workspace Operations queue.
    pub fn intake_in_workspace(
        &self,
        plan: ManagedIntakePlan,
        engine: Arc<Engine>,
        dry_run: bool,
    ) -> Result<ManagedIntakeReport, ManagedError> {
        let plan_path = self.dir.join(PORTABLE);
        verify_intake_plan(&plan, &plan_path)?;
        self.execute_intake(plan, if dry_run { None } else { Some(engine) }, dry_run)
    }

    fn execute_intake(
        &self,
        plan: ManagedIntakePlan,
        engine: Option<Arc<Engine>>,
        dry_run: bool,
    ) -> Result<ManagedIntakeReport, ManagedError> {
        let plan_id = plan.integrity.clone().unwrap_or_default();
        let config = self.config()?.effective;
        let platform = current_platform();
        let config_dir = canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
        let mut reserved_destinations: BTreeSet<PathBuf> = BTreeSet::new();
        let mut outcomes: Vec<Option<ManagedIntakeItemOutcome>> = vec![None; plan.items.len()];
        let mut planned_moves: Vec<PreparedIntakeMove> = Vec::new();
        let mut watch_indices: Vec<(usize, PathBuf, String)> = Vec::new();
        let mut planned_bytes = 0u64;

        for (index, item) in plan.items.iter().enumerate() {
            match item.action {
                ManagedIntakeAction::Skip => {
                    outcomes[index] = Some(ManagedIntakeItemOutcome {
                        path: item.path.clone(),
                        action: item.action,
                        status: ManagedIntakeItemStatus::Skipped,
                        destination: None,
                        link: None,
                        observed_root_id: None,
                        bytes: 0,
                        reason: Some("Skipped by user choice.".into()),
                    });
                }
                ManagedIntakeAction::WatchInPlace => {
                    match validate_source_dir(&item.path, &config, &config_dir, platform, false) {
                        Ok(canonical_source) => {
                            if dry_run {
                                outcomes[index] = Some(ManagedIntakeItemOutcome {
                                    path: item.path.clone(),
                                    action: item.action,
                                    status: ManagedIntakeItemStatus::WatchedInPlace,
                                    destination: None,
                                    link: None,
                                    observed_root_id: Some(planned_watch_id(
                                        &canonical_source,
                                        &config,
                                    )),
                                    bytes: 0,
                                    reason: Some(
                                        "Would record an observe-only managed location without moving files."
                                            .into(),
                                    ),
                                });
                            } else {
                                watch_indices.push((index, canonical_source, item.kind.clone()));
                            }
                        }
                        Err(reason) => {
                            outcomes[index] = Some(ManagedIntakeItemOutcome {
                                path: item.path.clone(),
                                action: item.action,
                                status: ManagedIntakeItemStatus::Failed,
                                destination: None,
                                link: None,
                                observed_root_id: None,
                                bytes: 0,
                                reason: Some(reason),
                            });
                        }
                    }
                }
                ManagedIntakeAction::Move | ManagedIntakeAction::MoveAndLink => {
                    match prepare_intake_move(
                        index,
                        item,
                        &config,
                        &config_dir,
                        platform,
                        &mut reserved_destinations,
                    ) {
                        Ok(prepared) => {
                            planned_bytes = planned_bytes.saturating_add(prepared.bytes);
                            if dry_run {
                                let status = if item.action == ManagedIntakeAction::MoveAndLink {
                                    ManagedIntakeItemStatus::MovedAndLinked
                                } else {
                                    ManagedIntakeItemStatus::Moved
                                };
                                outcomes[index] = Some(ManagedIntakeItemOutcome {
                                    path: item.path.clone(),
                                    action: item.action,
                                    status,
                                    destination: Some(prepared.destination.display().to_string()),
                                    link: (item.action == ManagedIntakeAction::MoveAndLink)
                                        .then(|| prepared.source.display().to_string()),
                                    observed_root_id: None,
                                    bytes: prepared.bytes,
                                    reason: None,
                                });
                            } else {
                                planned_moves.push(prepared);
                            }
                        }
                        Err(reason) => {
                            outcomes[index] = Some(ManagedIntakeItemOutcome {
                                path: item.path.clone(),
                                action: item.action,
                                status: ManagedIntakeItemStatus::Failed,
                                destination: None,
                                link: None,
                                observed_root_id: None,
                                bytes: 0,
                                reason: Some(reason),
                            });
                        }
                    }
                }
            }
        }

        if dry_run {
            let items = outcomes.into_iter().flatten().collect();
            return Ok(ManagedIntakeReport {
                plan_id,
                dry_run: true,
                job: None,
                moved_bytes: planned_bytes,
                items,
            });
        }

        // Apply WatchInPlace items first (adds observe-only roots without touching files).
        for (index, source_path, kind) in watch_indices {
            let item = &plan.items[index];
            match self.record_watch_in_place(&source_path, &kind, platform) {
                Ok(root_id) => {
                    outcomes[index] = Some(ManagedIntakeItemOutcome {
                        path: item.path.clone(),
                        action: item.action,
                        status: ManagedIntakeItemStatus::WatchedInPlace,
                        destination: None,
                        link: None,
                        observed_root_id: Some(root_id),
                        bytes: 0,
                        reason: None,
                    });
                }
                Err(error) => {
                    outcomes[index] = Some(ManagedIntakeItemOutcome {
                        path: item.path.clone(),
                        action: item.action,
                        status: ManagedIntakeItemStatus::Failed,
                        destination: None,
                        link: None,
                        observed_root_id: None,
                        bytes: 0,
                        reason: Some(error.to_string()),
                    });
                }
            }
        }

        let mut job_id = None;
        let mut moved_bytes = 0u64;

        if !planned_moves.is_empty() {
            let engine = engine.ok_or_else(|| {
                ManagedError::Quarantine("The operations queue is unavailable.".into())
            })?;
            let mut plan_items = Vec::with_capacity(planned_moves.len());
            let mut move_map: HashMap<VPath, PreparedIntakeMove> = HashMap::new();
            let mut pairs = Vec::with_capacity(planned_moves.len());

            for prepared in planned_moves {
                if let Err(reason) = ensure_bucket_dir(&prepared.root_path, &prepared.parent_dir) {
                    let idx = prepared.index;
                    outcomes[idx] = Some(ManagedIntakeItemOutcome {
                        path: plan.items[idx].path.clone(),
                        action: prepared.action,
                        status: ManagedIntakeItemStatus::Failed,
                        destination: None,
                        link: None,
                        observed_root_id: None,
                        bytes: 0,
                        reason: Some(reason),
                    });
                    continue;
                }
                plan_items.push(
                    PlanItem::move_entry(
                        prepared.from_vpath.clone(),
                        prepared.to_vpath.clone(),
                        prepared.bytes,
                    )
                    .as_directory(),
                );
                pairs.push((prepared.from_vpath.clone(), prepared.to_vpath.clone()));
                move_map.insert(prepared.from_vpath.clone(), prepared);
            }

            if !plan_items.is_empty() {
                let spec = JobSpec::new(
                    JobRequest::TransferPairs {
                        op: TransferOperation::Move,
                        pairs,
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Continue);

                let move_map = Arc::new(move_map);
                let worker_moves = Arc::clone(&move_map);
                let (send, receive) = mpsc::channel();
                let mut incarnation_seed = [0u8; 16];
                rand::rngs::SysRng
                    .try_fill_bytes(&mut incarnation_seed)
                    .map_err(|error| {
                        ManagedError::Quarantine(format!(
                            "Could not identify the managed queue. {error}"
                        ))
                    })?;

                let job = engine
                    .submit_reviewed_batch(
                        spec,
                        plan_items,
                        incarnation_seed,
                        move |context, plan_item| {
                            let Some(entry) = plan_item.source().and_then(|p| worker_moves.get(p))
                            else {
                                return Executed::Failed(VfsError::Io {
                                    message: "The reviewed intake item is missing.".into(),
                                });
                            };
                            let (executed, outcome) = execute_one_intake_move(context, entry);
                            let _ = send.send((entry.index, outcome));
                            executed
                        },
                    )
                    .map_err(|error| ManagedError::Quarantine(error.to_string()))?;

                let _state = engine.wait_terminal(job);
                job_id = Some(job);

                for (index, outcome) in receive.try_iter() {
                    if matches!(
                        outcome.status,
                        ManagedIntakeItemStatus::Moved | ManagedIntakeItemStatus::MovedAndLinked
                    ) {
                        moved_bytes = moved_bytes.saturating_add(outcome.bytes);
                    }
                    outcomes[index] = Some(outcome);
                }
            }
        }

        let items = outcomes
            .into_iter()
            .enumerate()
            .map(|(index, outcome)| {
                outcome.unwrap_or_else(|| ManagedIntakeItemOutcome {
                    path: plan.items[index].path.clone(),
                    action: plan.items[index].action,
                    status: ManagedIntakeItemStatus::Failed,
                    destination: None,
                    link: None,
                    observed_root_id: None,
                    bytes: 0,
                    reason: Some("The intake item did not finish.".into()),
                })
            })
            .collect();

        Ok(ManagedIntakeReport {
            plan_id,
            dry_run: false,
            job: job_id,
            moved_bytes,
            items,
        })
    }

    fn record_watch_in_place(
        &self,
        source_path: &Path,
        kind: &str,
        platform: Platform,
    ) -> Result<String, ManagedError> {
        let config = self.config()?.effective;
        for root in &config.roots {
            if let Some(root_path) = root.path.as_deref() {
                if contains_path(root_path, source_path, platform) {
                    return Ok(root.id.clone());
                }
            }
        }
        let id = planned_watch_id(source_path, &config);
        let edit = ManagedConfigEdit::AddLocation {
            draft: ManagedLocationDraft {
                id: id.clone(),
                mode: ManagedRootMode::Observe,
                path: source_path.display().to_string(),
                kind: None,
                kinds: Some(vec![kind.to_owned()]),
                layout: Some(ManagedRootLayout::Flat),
                retain_days: None,
                auto_quarantine: None,
                auto_purge: None,
                auto_configure_tools: false,
            },
        };
        self.edit_config(edit, false)?;
        Ok(id)
    }
}

struct PreparedIntakeMove {
    index: usize,
    raw_path: String,
    source: PathBuf,
    destination: PathBuf,
    root_path: PathBuf,
    parent_dir: PathBuf,
    from_vpath: VPath,
    to_vpath: VPath,
    kind: String,
    tool: Option<String>,
    action: ManagedIntakeAction,
    bytes: u64,
}

fn execute_one_intake_move(
    context: &quickthorn_ops::ItemContext,
    entry: &PreparedIntakeMove,
) -> (Executed, ManagedIntakeItemOutcome) {
    // Re-check open files and confinement right before relocating.
    if let Err(reason) = walk_before_move(&entry.source) {
        let message = format!(
            "Cannot move {} while files are in use or unreadable ({reason}). Close the app using it or switch this folder to Watch in place.",
            entry.source.display()
        );
        return (
            Executed::Failed(VfsError::Io {
                message: message.clone(),
            }),
            ManagedIntakeItemOutcome {
                path: entry.raw_path.clone(),
                action: entry.action,
                status: ManagedIntakeItemStatus::Failed,
                destination: None,
                link: None,
                observed_root_id: None,
                bytes: 0,
                reason: Some(message),
            },
        );
    }

    if let Err(error) = quickthorn_platform::rename_no_replace(&entry.source, &entry.destination) {
        let message = format!(
            "Could not move {} to {}: {error}. Close any program holding files open in this folder or choose Watch in place.",
            entry.source.display(),
            entry.destination.display()
        );
        return (
            Executed::Failed(VfsError::Io {
                message: message.clone(),
            }),
            ManagedIntakeItemOutcome {
                path: entry.raw_path.clone(),
                action: entry.action,
                status: ManagedIntakeItemStatus::Failed,
                destination: None,
                link: None,
                observed_root_id: None,
                bytes: 0,
                reason: Some(message),
            },
        );
    }

    let mut mutations = Vec::new();
    let identity = match context
        .provider
        .capture_directory_relocation_identity(&entry.to_vpath)
        .and_then(|token| {
            RelocationIdentity::new(token).map_err(|error| VfsError::InvalidInput {
                message: error.to_string(),
            })
        }) {
        Ok(identity) => identity,
        Err(error) => {
            return fail_with_rollback(
                entry,
                error,
                "Could not record undo identity for moved folder",
                None,
                false,
                mutations,
            );
        }
    };
    mutations.push(ItemMutation::Relocated {
        from: entry.from_vpath.clone(),
        to: entry.to_vpath.clone(),
        identity,
    });

    // Write a valid .quickthorn-lease.json into the relocated folder.
    let reason = match entry.tool.as_deref() {
        Some(tool) => format!("Moved from {} ({tool}) via Scan & Move", entry.raw_path),
        None => format!("Moved from {} via Scan & Move", entry.raw_path),
    };
    let lease_path = lease::path_in(&entry.destination);
    let lease_write = (|| -> Result<(), String> {
        let lease_doc = Lease::for_folder(
            None,
            entry.kind.clone(),
            Some(reason),
            entry.destination.display().to_string(),
            now(),
        )
        .map_err(|error| error.to_string())?;
        let bytes = lease_doc.encode().map_err(|error| error.to_string())?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lease_path)
            .map_err(|error| error.to_string())?;
        file.write_all(&bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        Ok(())
    })();

    if let Err(detail) = lease_write {
        return fail_with_rollback(
            entry,
            VfsError::Io {
                message: detail.clone(),
            },
            &format!("Could not write folder note in destination: {detail}"),
            Some(&lease_path),
            false,
            mutations,
        );
    }

    let lease_vpath = match VPath::from_os_path(&lease_path) {
        Ok(v) => v,
        Err(error) => {
            let detail = error.to_string();
            return fail_with_rollback(
                entry,
                VfsError::InvalidInput {
                    message: detail.clone(),
                },
                &format!("Invalid lease path: {detail}"),
                Some(&lease_path),
                false,
                mutations,
            );
        }
    };
    match context.provider.capture_mutation_proof(&lease_vpath) {
        Ok(proof) => mutations.push(ItemMutation::Created {
            target: lease_vpath,
            proof,
        }),
        Err(error) => {
            return fail_with_rollback(
                entry,
                error,
                "Could not record undo proof for folder note",
                Some(&lease_path),
                false,
                mutations,
            );
        }
    }

    // Create the directory link (NTFS junction on Windows, symlink on POSIX) for MoveAndLink.
    let link_created = if entry.action == ManagedIntakeAction::MoveAndLink {
        if let Err(error) = dir_link::create_dir_link(&entry.source, &entry.destination) {
            let detail = error.to_string();
            return fail_with_rollback(
                entry,
                VfsError::Io {
                    message: detail.clone(),
                },
                &format!(
                    "Could not create directory link at {}: {detail}",
                    entry.source.display()
                ),
                Some(&lease_path),
                false,
                mutations,
            );
        }
        match context.provider.capture_mutation_proof(&entry.from_vpath) {
            Ok(proof) => mutations.push(ItemMutation::Created {
                target: entry.from_vpath.clone(),
                proof,
            }),
            Err(error) => {
                return fail_with_rollback(
                    entry,
                    error,
                    "Could not record undo proof for directory link",
                    Some(&lease_path),
                    true,
                    mutations,
                );
            }
        }
        Some(entry.source.display().to_string())
    } else {
        None
    };

    let status = if link_created.is_some() {
        ManagedIntakeItemStatus::MovedAndLinked
    } else {
        ManagedIntakeItemStatus::Moved
    };
    (
        Executed::Done {
            bytes: entry.bytes,
            mutations,
        },
        ManagedIntakeItemOutcome {
            path: entry.raw_path.clone(),
            action: entry.action,
            status,
            destination: Some(entry.destination.display().to_string()),
            link: link_created,
            observed_root_id: None,
            bytes: entry.bytes,
            reason: None,
        },
    )
}

/// Attempt to restore the original folder cleanly after a post-rename failure.
/// If rollback succeeds, nothing changed on disk and `Executed::Failed` is returned.
/// If rollback cannot restore the folder, keep the exact durable mutations in
/// `Executed::FailedWithMutations` so Undo stays honest and never loses track of
/// the relocated folder.
fn fail_with_rollback(
    entry: &PreparedIntakeMove,
    error: VfsError,
    headline: &str,
    lease_path: Option<&Path>,
    link_was_created: bool,
    mut mutations: Vec<ItemMutation>,
) -> (Executed, ManagedIntakeItemOutcome) {
    let mut link_removed = !link_was_created;
    if link_was_created {
        match dir_link::remove_dir_link(&entry.source) {
            Ok(()) => {
                link_removed = true;
            }
            Err(rb_err) => {
                let message = format!(
                    "{headline}: {error}. Rollback could not remove the link at {} ({rb_err}); the folder currently sits at {}.",
                    entry.source.display(),
                    entry.destination.display()
                );
                // The unproved link still occupies `entry.source`, so this item cannot
                // be automatically undone; mark the failure irreversible honestly.
                mutations.push(ItemMutation::Irreversible {
                    reason: message.clone(),
                });
                return (
                    Executed::FailedWithMutations { error, mutations },
                    ManagedIntakeItemOutcome {
                        path: entry.raw_path.clone(),
                        action: entry.action,
                        status: ManagedIntakeItemStatus::Failed,
                        destination: Some(entry.destination.display().to_string()),
                        link: Some(entry.source.display().to_string()),
                        observed_root_id: None,
                        bytes: 0,
                        reason: Some(message),
                    },
                );
            }
        }
    }

    let mut lease_removed = lease_path.is_none();
    if let Some(lease_file) = lease_path {
        match fs::remove_file(lease_file) {
            Ok(()) => {
                lease_removed = true;
                mutations.retain(|m| !matches!(m, ItemMutation::Created { .. }));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                lease_removed = true;
                mutations.retain(|m| !matches!(m, ItemMutation::Created { .. }));
            }
            Err(_) => {}
        }
    }

    if link_removed && lease_removed {
        match quickthorn_platform::rename_no_replace(&entry.destination, &entry.source) {
            Ok(()) => {
                let message = format!("{headline}: {error}");
                return (
                    Executed::Failed(error),
                    ManagedIntakeItemOutcome {
                        path: entry.raw_path.clone(),
                        action: entry.action,
                        status: ManagedIntakeItemStatus::Failed,
                        destination: None,
                        link: None,
                        observed_root_id: None,
                        bytes: 0,
                        reason: Some(message),
                    },
                );
            }
            Err(rb_err) => {
                let message = format!(
                    "{headline}: {error}. Rollback could not move the folder back from {} ({rb_err}).",
                    entry.destination.display()
                );
                if mutations.is_empty() {
                    mutations.push(ItemMutation::Irreversible {
                        reason: message.clone(),
                    });
                }
                return (
                    Executed::FailedWithMutations { error, mutations },
                    ManagedIntakeItemOutcome {
                        path: entry.raw_path.clone(),
                        action: entry.action,
                        status: ManagedIntakeItemStatus::Failed,
                        destination: Some(entry.destination.display().to_string()),
                        link: None,
                        observed_root_id: None,
                        bytes: 0,
                        reason: Some(message),
                    },
                );
            }
        }
    }

    let message = format!(
        "{headline}: {error}. Rollback could not remove the folder note; the folder currently sits at {}.",
        entry.destination.display()
    );
    if mutations.is_empty() {
        mutations.push(ItemMutation::Irreversible {
            reason: message.clone(),
        });
    }
    (
        Executed::FailedWithMutations { error, mutations },
        ManagedIntakeItemOutcome {
            path: entry.raw_path.clone(),
            action: entry.action,
            status: ManagedIntakeItemStatus::Failed,
            destination: Some(entry.destination.display().to_string()),
            link: None,
            observed_root_id: None,
            bytes: 0,
            reason: Some(message),
        },
    )
}

fn prepare_intake_move(
    index: usize,
    item: &ManagedIntakeChoice,
    config: &Config,
    config_dir: &Path,
    platform: Platform,
    reserved: &mut BTreeSet<PathBuf>,
) -> Result<PreparedIntakeMove, String> {
    let source = validate_source_dir(&item.path, config, config_dir, platform, true)?;
    let walk = walk_before_move(&source).map_err(|reason| {
        format!(
            "Cannot move {} right now ({reason}). Close programs using it or choose Watch in place.",
            source.display()
        )
    })?;
    if !walk.confinement_issues.is_empty() {
        return Err(format!(
            "Refusing to move {}: {}",
            source.display(),
            walk.confinement_issues.join("; ")
        ));
    }

    let root = select_target_root(config, item.target_root.as_deref(), &item.kind)?;
    let root_path = root.path.as_deref().ok_or_else(|| {
        format!(
            "Managed location {:?} has no path on this machine.",
            root.id
        )
    })?;
    let parent_dir = root.allocation_dir(&item.kind).ok_or_else(|| {
        format!(
            "Managed location {:?} does not accept {:?} folders.",
            root.id, item.kind
        )
    })?;

    // Check bucket is not a link if it already exists.
    if parent_dir != root_path {
        if let Ok((meta, is_link)) = fs_no_follow::metadata(&parent_dir) {
            if is_link || !meta.is_dir() {
                return Err(format!(
                    "Refusing to use {} because it is a link or not a folder.",
                    parent_dir.display()
                ));
            }
        }
    }

    if !volumes_match(&source, root_path) {
        return Err(format!(
            "Cannot move {} into managed location {:?} because they are on different drives; instant undoable intake moves require the same drive. Choose Watch in place or add a managed location on the same drive.",
            source.display(),
            root.id
        ));
    }
    let destination = pick_unique_destination(&parent_dir, &source, reserved)?;
    reserved.insert(destination.clone());

    let from_vpath = VPath::from_os_path(&source).map_err(|e| e.to_string())?;
    let to_vpath = VPath::from_os_path(&destination).map_err(|e| e.to_string())?;

    Ok(PreparedIntakeMove {
        index,
        raw_path: item.path.clone(),
        source,
        destination,
        root_path: root_path.to_path_buf(),
        parent_dir,
        from_vpath,
        to_vpath,
        kind: item.kind.clone(),
        tool: item.tool.clone(),
        action: item.action,
        bytes: walk.bytes,
    })
}

fn ensure_bucket_dir(root_path: &Path, bucket: &Path) -> Result<(), String> {
    if bucket == root_path {
        return Ok(());
    }
    match fs::create_dir(bucket) {
        Ok(()) => {
            sync_directory(root_path).map_err(|error| error.to_string())?;
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let (meta, is_link) = fs_no_follow::metadata(bucket).map_err(|e| e.to_string())?;
            if is_link || !meta.is_dir() {
                return Err(format!(
                    "Refusing to place files in {}: it is a link or not a folder.",
                    bucket.display()
                ));
            }
            Ok(())
        }
        Err(error) => Err(format!(
            "Could not create kind folder {}: {error}",
            bucket.display()
        )),
    }
}

fn validate_source_dir(
    raw_path: &str,
    config: &Config,
    config_dir: &Path,
    platform: Platform,
    refuse_inside_managed: bool,
) -> Result<PathBuf, String> {
    let path = Path::new(raw_path);
    let (meta, is_link) = fs_no_follow::metadata(path)
        .map_err(|error| format!("Could not inspect {raw_path:?}: {error}"))?;
    if is_link {
        return Err(format!(
            "Refusing to act on link {raw_path:?}; only real folders can be moved or adopted."
        ));
    }
    if !meta.is_dir() {
        return Err(format!("{raw_path:?} is not a folder."));
    }
    let canonical = canonicalize(path).map_err(|error| error.to_string())?;
    if contains_path(config_dir, &canonical, platform)
        || contains_path(&canonical, config_dir, platform)
    {
        return Err("Refusing to move Quickthorn's own configuration directory.".into());
    }
    if let Some(pattern) = matches_never_touch(&canonical, &config.never_touch) {
        return Err(format!(
            "Protected by policy.never_touch pattern {pattern:?}."
        ));
    }
    if refuse_inside_managed {
        for root in &config.roots {
            if let Some(root_path) = root.path.as_deref() {
                let canon_root =
                    canonicalize(root_path).unwrap_or_else(|_| root_path.to_path_buf());
                if contains_path(&canon_root, &canonical, platform)
                    || contains_path(&canonical, &canon_root, platform)
                {
                    return Err(format!(
                        "{raw_path:?} overlaps existing managed location {:?}.",
                        root.id
                    ));
                }
            }
        }
    }
    Ok(canonical)
}

fn select_target_root<'a>(
    config: &'a Config,
    requested: Option<&str>,
    kind: &str,
) -> Result<&'a EffectiveRoot, String> {
    if let Some(id) = requested {
        let Some(root) = config.roots.iter().find(|r| r.id == id) else {
            return Err(format!("Unknown managed location {id:?}."));
        };
        if root.mode != ManagedRootMode::Allocate {
            return Err(format!("Managed location {id:?} is observe-only."));
        }
        if root.path.is_none() {
            return Err(format!(
                "Managed location {id:?} has no path on this machine."
            ));
        }
        if !root.accepts_kind(kind) {
            return Err(format!(
                "Managed location {id:?} does not accept {kind:?} folders."
            ));
        }
        return Ok(root);
    }
    config
        .roots
        .iter()
        .find(|r| r.mode == ManagedRootMode::Allocate && r.path.is_some() && r.accepts_kind(kind))
        .ok_or_else(|| {
            format!(
                "No active managed location accepts {kind:?} folders. Create a unified root first."
            )
        })
}

fn pick_unique_destination(
    parent_dir: &Path,
    source: &Path,
    reserved: &BTreeSet<PathBuf>,
) -> Result<PathBuf, String> {
    let leaf = source
        .file_name()
        .and_then(|s| s.to_str())
        .map(slug)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "folder".into());
    let parent_prefix = source
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(slug)
        .filter(|s| !s.is_empty());
    let base = match parent_prefix {
        Some(prefix) => format!("{prefix}-{leaf}"),
        None => leaf,
    };
    let check_free = |candidate: &Path| -> Result<bool, String> {
        if reserved.contains(candidate) {
            return Ok(false);
        }
        match fs_no_follow::metadata(candidate) {
            Ok(_) => Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(format!(
                "Could not check destination {}: {error}",
                candidate.display()
            )),
        }
    };
    let first = parent_dir.join(&base);
    if check_free(&first)? {
        return Ok(first);
    }
    for n in 2..10_000u32 {
        let candidate = parent_dir.join(format!("{base}-{n}"));
        if check_free(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(format!(
        "Could not find an unused destination folder name under {} for {base:?}.",
        parent_dir.display()
    ))
}

fn resolve_plan_output_parent(out: &Path) -> Result<PathBuf, ManagedError> {
    match out.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => Ok(parent.to_path_buf()),
        _ => std::env::current_dir()
            .map_err(|error| ManagedError::io(out, "resolve current directory", error)),
    }
}

fn planned_watch_id(source: &Path, config: &Config) -> String {
    let leaf = source
        .file_name()
        .and_then(|s| s.to_str())
        .map(slug)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "folder".into());
    let base = format!("watch-{leaf}");
    if !config.roots.iter().any(|r| r.id == base) {
        return base;
    }
    for n in 2..10_000u32 {
        let candidate = format!("{base}-{n}");
        if !config.roots.iter().any(|r| r.id == candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", now().timestamp())
}

fn intake_plan_digest(plan: &ManagedIntakePlan) -> Result<String, ManagedError> {
    let mut body = serde_json::to_value(plan).map_err(ManagedError::PlanEncoding)?;
    if let Some(fields) = body.as_object_mut() {
        fields.remove("integrity");
    }
    body.sort_all_objects();
    let mut hasher = blake3::Hasher::new();
    serde_json::to_writer(&mut hasher, &body).map_err(ManagedError::PlanEncoding)?;
    Ok(format!("blake3:{}", hasher.finalize().to_hex()))
}

fn verify_intake_plan(plan: &ManagedIntakePlan, path: &Path) -> Result<(), ManagedError> {
    if plan.version != INTAKE_PLAN_VERSION {
        return Err(ManagedError::InvalidPlan {
            path: path.into(),
            reason: format!("unsupported intake plan version {}", plan.version),
        });
    }
    let Some(recorded) = plan.integrity.as_deref() else {
        return Err(ManagedError::InvalidPlan {
            path: path.into(),
            reason: "intake plan is missing its integrity digest".into(),
        });
    };
    let expected = intake_plan_digest(plan)?;
    if recorded != expected {
        return Err(ManagedError::InvalidPlan {
            path: path.into(),
            reason: "intake plan integrity digest does not match its contents".into(),
        });
    }
    Ok(())
}

struct ScanState<'a> {
    config: &'a Config,
    explicit_target: Option<&'a EffectiveRoot>,
    platform: Platform,
    config_dir: PathBuf,
    managed_root_paths: Vec<PathBuf>,
    include_scratch: bool,
    max_depth: u32,
    max_entries: u64,
    measure_limit: u64,
    cancel: &'a AtomicBool,
    visited_entries: u64,
    incomplete: bool,
    incomplete_reason: Option<String>,
    skipped_managed_roots: u64,
    skipped_protected: u64,
    seen_candidates: BTreeSet<PathBuf>,
    candidates: Vec<ManagedScanCandidate>,
    warnings: Vec<String>,
}

impl ScanState<'_> {
    fn should_stop(&mut self) -> bool {
        if self.incomplete {
            return true;
        }
        if self.cancel.load(Ordering::Relaxed) {
            self.incomplete = true;
            self.incomplete_reason = Some("Scan was cancelled.".into());
            return true;
        }
        if self.visited_entries >= self.max_entries {
            self.incomplete = true;
            self.incomplete_reason = Some(format!(
                "Scan reached the entry limit ({} entries).",
                self.max_entries
            ));
            return true;
        }
        false
    }

    fn is_inside_managed_root(&self, path: &Path) -> bool {
        self.managed_root_paths
            .iter()
            .any(|root| contains_path(root, path, self.platform))
    }

    fn contains_managed_root(&self, path: &Path) -> bool {
        self.managed_root_paths
            .iter()
            .any(|root| contains_path(path, root, self.platform))
    }

    fn walk_roots(&mut self, roots: &[PathBuf]) {
        let mut queue: VecDeque<(PathBuf, u32)> = VecDeque::new();
        for root in roots {
            if self.should_stop() {
                break;
            }
            if self.is_inside_managed_root(root) {
                self.skipped_managed_roots += 1;
                continue;
            }
            if contains_path(&self.config_dir, root, self.platform) {
                continue;
            }
            if matches_never_touch(root, &self.config.never_touch).is_some() {
                self.skipped_protected += 1;
                continue;
            }
            // If the user explicitly asked to scan a temp/scratch root (e.g. S:\Tmp),
            // collect its direct non-managed, non-dot subdirectories as temp/scratch folders.
            if let Some(root_name) = root.file_name().and_then(|n| n.to_str()) {
                if is_scratch_folder_name(root_name) {
                    let kind = scratch_kind_for_name(root_name);
                    self.collect_direct_temp_children(root, kind);
                    continue;
                }
            }
            queue.push_back((root.clone(), 0));
        }

        while let Some((dir, depth)) = queue.pop_front() {
            if self.should_stop() {
                break;
            }
            if self.is_inside_managed_root(&dir) {
                self.skipped_managed_roots += 1;
                continue;
            }
            if contains_path(&self.config_dir, &dir, self.platform) {
                continue;
            }
            if matches_never_touch(&dir, &self.config.never_touch).is_some() {
                self.skipped_protected += 1;
                continue;
            }

            // Detect profile-declared advisory folders anchored at `dir`.
            self.detect_profile_folders(&dir);
            if self.should_stop() {
                break;
            }

            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(error) => {
                    self.warnings
                        .push(format!("Could not read {}: {error}", dir.display()));
                    continue;
                }
            };

            let mut children = Vec::new();
            for entry in entries {
                if self.should_stop() {
                    return;
                }
                self.visited_entries += 1;
                match entry {
                    Ok(entry) => children.push(entry.path()),
                    Err(error) => self.warnings.push(format!(
                        "Could not inspect an entry in {}: {error}",
                        dir.display()
                    )),
                }
            }
            children.sort_unstable();

            for child in children {
                if self.should_stop() {
                    return;
                }
                let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if SKIP_SYSTEM_DIRS
                    .iter()
                    .any(|skip| name.eq_ignore_ascii_case(skip))
                {
                    continue;
                }
                let Ok((meta, is_link)) = fs_no_follow::metadata(&child) else {
                    continue;
                };
                if is_link || !meta.is_dir() {
                    continue;
                }
                if self.seen_candidates.contains(&child) {
                    continue;
                }
                if self.is_inside_managed_root(&child) {
                    self.skipped_managed_roots += 1;
                    continue;
                }
                if matches_never_touch(&child, &self.config.never_touch).is_some() {
                    self.skipped_protected += 1;
                    continue;
                }
                if name.eq_ignore_ascii_case("node_modules") {
                    // Profile folders inside node_modules (e.g. .vite, .pnpm) were
                    // already checked at the repo root. Skip deep node_modules walks.
                    continue;
                }

                // A folder that contains a managed location (e.g. S:\Tmp containing
                // S:\Tmp\managed-data) cannot be moved as a whole. If it is a temp/scratch
                // container and scratch scanning is on, collect its direct non-managed
                // subfolders; otherwise continue walking inside it.
                if self.contains_managed_root(&child) {
                    if self.include_scratch && is_scratch_folder_name(name) {
                        self.collect_direct_temp_children(&child, scratch_kind_for_name(name));
                    } else if depth < self.max_depth {
                        queue.push_back((child, depth + 1));
                    }
                    continue;
                }

                if let Some((kind, tool_id)) = standalone_candidate(name, self.include_scratch) {
                    let profile = tool_id.and_then(|id| self.config.profile_catalog.get(id));
                    self.record_candidate(&child, kind, profile);
                    continue;
                }

                if depth < self.max_depth {
                    queue.push_back((child, depth + 1));
                }
            }
        }
    }

    fn collect_direct_temp_children(&mut self, parent: &Path, kind: &str) {
        let entries = match fs::read_dir(parent) {
            Ok(entries) => entries,
            Err(error) => {
                self.warnings
                    .push(format!("Could not read {}: {error}", parent.display()));
                return;
            }
        };
        let mut children = Vec::new();
        for entry in entries {
            if self.should_stop() {
                return;
            }
            self.visited_entries += 1;
            match entry {
                Ok(entry) => children.push(entry.path()),
                Err(error) => self.warnings.push(format!(
                    "Could not inspect an entry in {}: {error}",
                    parent.display()
                )),
            }
        }
        children.sort_unstable();

        for child in children {
            if self.should_stop() {
                return;
            }
            let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            // Skip hidden/config dot-directories (e.g. .vscode, .git) and system dirs.
            if name.starts_with('.')
                || SKIP_SYSTEM_DIRS
                    .iter()
                    .any(|skip| name.eq_ignore_ascii_case(skip))
            {
                continue;
            }
            let Ok((meta, is_link)) = fs_no_follow::metadata(&child) else {
                continue;
            };
            if is_link || !meta.is_dir() {
                continue;
            }
            if self.is_inside_managed_root(&child) || self.contains_managed_root(&child) {
                self.skipped_managed_roots += 1;
                continue;
            }
            if contains_path(&self.config_dir, &child, self.platform)
                || contains_path(&child, &self.config_dir, self.platform)
            {
                continue;
            }
            if matches_never_touch(&child, &self.config.never_touch).is_some() {
                self.skipped_protected += 1;
                continue;
            }
            self.record_candidate(&child, kind, None);
        }
    }

    fn detect_profile_folders(&mut self, repo_dir: &Path) {
        let profiles: Vec<&Profile> = self.config.profile_catalog.values().collect();
        for profile in profiles {
            if self.should_stop() {
                return;
            }
            if profile.data.detect.is_empty() || profile.data.folder.is_empty() {
                continue;
            }
            let detected = profile.data.detect.iter().any(|marker| {
                let marker_path = repo_dir.join(marker);
                matches!(
                    fs_no_follow::metadata(&marker_path),
                    Ok((meta, false)) if meta.is_file()
                )
            });
            if !detected {
                continue;
            }
            for label in &profile.data.folder {
                if self.should_stop() {
                    return;
                }
                let candidate_path = repo_dir.join(&label.path);
                if !path_has_no_links_between(repo_dir, &candidate_path) {
                    continue;
                }
                let Ok((meta, is_link)) = fs_no_follow::metadata(&candidate_path) else {
                    continue;
                };
                if is_link || !meta.is_dir() {
                    continue;
                }
                if self.is_inside_managed_root(&candidate_path)
                    || self.contains_managed_root(&candidate_path)
                {
                    self.skipped_managed_roots += 1;
                    continue;
                }
                if matches_never_touch(&candidate_path, &self.config.never_touch).is_some() {
                    self.skipped_protected += 1;
                    continue;
                }
                self.record_candidate(&candidate_path, &label.kind, Some(profile));
            }
        }
    }

    fn record_candidate(&mut self, path: &Path, kind: &str, profile: Option<&Profile>) {
        if !self.seen_candidates.insert(path.to_path_buf()) {
            return;
        }
        let bytes = self.measure_dir_bytes(path);
        let target_root = self.explicit_target.or_else(|| {
            self.config.roots.iter().find(|r| {
                r.mode == ManagedRootMode::Allocate && r.path.is_some() && r.accepts_kind(kind)
            })
        });

        let same_volume = target_root
            .and_then(|r| r.path.as_deref())
            .is_some_and(|root_path| volumes_match(path, root_path));

        let dirty_git = path.join(".git").exists() && {
            let walk = walk_candidate(path);
            check_git(path, &walk).map_or(true, |issues| !issues.is_empty())
        };

        let env_redirect_active = profile.is_some_and(|p| {
            !p.data.env.is_empty()
                && self.config.sessions.auto_env
                && self.config.profiles.contains(&p.data.id)
                && self.config.sessions.caches.is_some()
        });

        let (recommended_action, cross_volume_warning, reason) = if target_root.is_none() {
            (
                ManagedIntakeAction::WatchInPlace,
                false,
                format!(
                    "No active managed location accepts {kind:?} folders yet; watch in place or add an allocate root."
                ),
            )
        } else if dirty_git {
            (
                ManagedIntakeAction::WatchInPlace,
                false,
                "Contains a Git worktree with local changes; watching in place avoids disturbing Git."
                    .into(),
            )
        } else if !same_volume {
            (
                ManagedIntakeAction::WatchInPlace,
                true,
                "On a different drive from your managed location; watch in place by default (or add a managed location on this drive for instant undoable moves)."
                    .into(),
            )
        } else if profile.is_some() && kind == "cache" && !env_redirect_active {
            (
                ManagedIntakeAction::MoveAndLink,
                !same_volume,
                "Move into your managed location and leave a directory link here so builds keep working without changing project settings."
                    .into(),
            )
        } else {
            let tool_note = profile
                .map(|p| format!("{} output", p.data.id))
                .unwrap_or_else(|| format!("{kind} folder"));
            (
                ManagedIntakeAction::Move,
                !same_volume,
                format!("Move this {tool_note} cleanly into your managed location with Undo."),
            )
        };

        self.candidates.push(ManagedScanCandidate {
            path: path.display().to_string(),
            kind: kind.to_owned(),
            tool: profile.map(|p| p.data.id.clone()),
            bytes,
            target_root: target_root.map(|r| r.id.clone()),
            recommended_action,
            reason,
            same_volume,
            cross_volume_warning,
        });
    }

    fn measure_dir_bytes(&mut self, root: &Path) -> Option<u64> {
        let mut cursor = super::measurement::Measurement::new(root);
        let mut limit = self.measure_limit;
        match cursor.advance(&mut limit, || self.cancel.load(Ordering::Relaxed)) {
            Ok(total) => total,
            Err(error) => {
                if error.kind() == std::io::ErrorKind::Interrupted {
                    self.incomplete = true;
                    self.incomplete_reason = Some("Scan was cancelled.".into());
                } else {
                    self.warnings
                        .push(format!("Could not measure {}: {error}", root.display()));
                }
                None
            }
        }
    }
}

fn path_has_no_links_between(base: &Path, full: &Path) -> bool {
    let Ok(rel) = full.strip_prefix(base) else {
        return false;
    };
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        match fs_no_follow::metadata(&cur) {
            Ok((_, false)) => {}
            _ => return false,
        }
    }
    true
}

pub(super) fn matches_never_touch<'a>(path: &Path, patterns: &'a [String]) -> Option<&'a str> {
    let name: Vec<char> = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
        .chars()
        .collect();
    patterns.iter().find_map(|pattern| {
        let pat: Vec<char> = pattern.to_lowercase().chars().collect();
        glob_match(&pat, &name).then_some(pattern.as_str())
    })
}

fn is_scratch_folder_name(name: &str) -> bool {
    SCRATCH_NAMES
        .iter()
        .any(|candidate| name.eq_ignore_ascii_case(candidate))
}

fn scratch_kind_for_name(name: &str) -> &'static str {
    if name.eq_ignore_ascii_case("scratch") || name.eq_ignore_ascii_case("_scratch") {
        "scratch"
    } else {
        "tmp"
    }
}

/// Match standalone cache/temp/scratch directories that do not live next to a repo marker file.
fn standalone_candidate(
    name: &str,
    include_scratch: bool,
) -> Option<(&'static str, Option<&'static str>)> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        ".pnpm-store" | "pnpm-store" => return Some(("cache", Some("pnpm"))),
        "npm-cache" | ".npm-cache" | "_npm-cache" => return Some(("cache", Some("npm"))),
        "cargo-target" | "cargo-targets" | "cargo-tgt" => return Some(("cache", Some("cargo"))),
        "sccache" | ".sccache" => return Some(("cache", Some("sccache"))),
        "uv-cache" | ".uv-cache" => return Some(("cache", Some("uv"))),
        "pip-cache" | ".pip-cache" => return Some(("cache", Some("pip"))),
        "go-cache" | "gocache" => return Some(("cache", Some("go"))),
        "gradle-cache" => return Some(("cache", Some("gradle"))),
        "playwright-browsers" => return Some(("cache", Some("playwright"))),
        "jest-tmp" | "jest-cache" => return Some(("tmp", Some("jest"))),
        ".pytest_cache" | ".mypy_cache" | ".ruff_cache" | ".turbo" | ".parcel-cache" => {
            return Some(("cache", None));
        }
        _ => {}
    }
    if lower.starts_with("cargo-tgt") || lower.starts_with("cargo-target") {
        return Some(("cache", Some("cargo")));
    }
    if include_scratch {
        if is_scratch_folder_name(name) {
            return Some((scratch_kind_for_name(name), None));
        }
        if lower.ends_with("-cache") || lower.ends_with("_cache") {
            return Some(("cache", None));
        }
        if lower.ends_with("-tmp") || lower.ends_with("_tmp") || lower.ends_with("-temp") {
            return Some(("tmp", None));
        }
        if lower.ends_with("-scratch") || lower.ends_with("_scratch") {
            return Some(("scratch", None));
        }
    }
    None
}

fn volumes_match(left: &Path, right: &Path) -> bool {
    let Some(left_id) = super::capture_folder_identity(left) else {
        return false;
    };
    let Some(right_id) = super::capture_folder_identity(right) else {
        return false;
    };
    let (left_vol, _) = FolderIdentity::hex_keys(&left_id);
    let (right_vol, _) = FolderIdentity::hex_keys(&right_id);
    left_vol == right_vol
}

#[cfg(test)]
mod intake_unit_tests {
    use super::*;

    #[test]
    fn bare_filename_resolves_to_current_dir_for_managed_root_guard() {
        let parent = resolve_plan_output_parent(Path::new("plan.json")).expect("resolve parent");
        assert_eq!(parent, std::env::current_dir().expect("cwd"));

        let nested = resolve_plan_output_parent(Path::new("sub/plan.json")).expect("nested");
        assert_eq!(nested, Path::new("sub"));
    }

    #[test]
    fn pick_unique_destination_skips_reserved_and_existing_entries() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let parent = tmp.path().join("cache");
        let src = tmp.path().join("repo").join("target");
        fs::create_dir_all(&parent).expect("parent");
        fs::create_dir_all(&src).expect("src");
        fs::create_dir(parent.join("repo-target")).expect("existing");

        let mut reserved = BTreeSet::new();
        reserved.insert(parent.join("repo-target-2"));

        let picked = pick_unique_destination(&parent, &src, &reserved).expect("pick");
        assert_eq!(picked, parent.join("repo-target-3"));
    }

    #[test]
    fn scan_direct_temp_root_lists_non_managed_subfolders() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cfg_dir = tmp.path().join("cfg");
        let temp_root = tmp.path().join("Tmp");
        let managed_root = temp_root.join("managed-data");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::create_dir_all(&managed_root).unwrap();
        fs::create_dir_all(temp_root.join(".vscode")).unwrap();
        fs::create_dir_all(temp_root.join("job-alpha")).unwrap();
        fs::create_dir_all(temp_root.join("job-beta")).unwrap();
        fs::write(temp_root.join("job-alpha").join("a.bin"), b"1234").unwrap();

        let store = ManagedStore::at(&cfg_dir);
        let add_root = ManagedConfigEdit::AddLocation {
            draft: ManagedLocationDraft {
                id: "managed-data".into(),
                mode: ManagedRootMode::Allocate,
                path: managed_root.display().to_string(),
                kind: None,
                kinds: Some(vec!["all".into()]),
                layout: Some(ManagedRootLayout::ByKind),
                retain_days: None,
                auto_quarantine: None,
                auto_purge: None,
                auto_configure_tools: false,
            },
        };
        store.edit_config(add_root, false).unwrap();

        let cancel = AtomicBool::new(false);
        let report = store
            .scan(
                &ManagedScanRequest {
                    roots: vec![temp_root.display().to_string()],
                    include_scratch: false,
                    max_depth: None,
                    max_entries: None,
                    target_root: None,
                },
                &cancel,
            )
            .expect("scan Tmp");

        let names: Vec<_> = report
            .candidates
            .iter()
            .filter_map(|c| {
                Path::new(&c.path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(names, vec!["job-alpha", "job-beta"]);
        assert!(report.candidates.iter().all(|c| c.kind == "tmp"));
        assert!(report.skipped_managed_roots >= 1);
    }

    #[test]
    fn scan_uses_bfs_finds_standalone_caches_and_steps_into_tmp_containing_managed_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cfg_dir = tmp.path().join("cfg");
        let drive = tmp.path().join("drive");
        let managed_root = drive.join("Tmp").join("managed-data");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::create_dir_all(&managed_root).unwrap();
        fs::create_dir_all(drive.join("Tmp").join("old-run")).unwrap();

        // Alphabetically first folder with deep nested files that exceed max_entries if walked DFS.
        let deep = drive.join("aaa-huge").join("l1").join("l2").join("l3");
        fs::create_dir_all(&deep).unwrap();
        for idx in 0..80 {
            fs::write(deep.join(format!("f-{idx}.dat")), b"x").unwrap();
        }

        // Standalone tool caches and a Rust project later alphabetically.
        fs::create_dir_all(drive.join(".pnpm-store")).unwrap();
        fs::create_dir_all(drive.join("npm-cache")).unwrap();
        fs::create_dir_all(drive.join("cargo-tgt")).unwrap();
        fs::create_dir_all(drive.join("zzz-projects").join("app").join("target")).unwrap();
        fs::write(
            drive.join("zzz-projects").join("app").join("Cargo.toml"),
            "[package]\nname = \"app\"\n",
        )
        .unwrap();

        let store = ManagedStore::at(&cfg_dir);
        let add_root = ManagedConfigEdit::AddLocation {
            draft: ManagedLocationDraft {
                id: "managed-data".into(),
                mode: ManagedRootMode::Allocate,
                path: managed_root.display().to_string(),
                kind: None,
                kinds: Some(vec!["all".into()]),
                layout: Some(ManagedRootLayout::ByKind),
                retain_days: None,
                auto_quarantine: None,
                auto_purge: None,
                auto_configure_tools: false,
            },
        };
        store.edit_config(add_root, false).unwrap();

        let cancel = AtomicBool::new(false);
        let report = store
            .scan(
                &ManagedScanRequest {
                    roots: vec![drive.display().to_string()],
                    include_scratch: true,
                    max_depth: None,
                    max_entries: Some(60),
                    target_root: None,
                },
                &cancel,
            )
            .expect("scan drive");

        let paths: Vec<&str> = report.candidates.iter().map(|c| c.path.as_str()).collect();
        assert!(
            paths.iter().any(|p| p.ends_with(".pnpm-store")),
            "expected .pnpm-store in {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.ends_with("npm-cache")),
            "expected npm-cache in {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.ends_with("cargo-tgt")),
            "expected cargo-tgt in {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.ends_with("old-run")),
            "expected Tmp/old-run in {paths:?}"
        );
        assert!(
            !paths.iter().any(|p| p.ends_with("Tmp")),
            "must not propose Tmp itself when it contains managed-data: {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.ends_with("target")),
            "BFS should reach zzz-projects/app/target before aaa-huge deep files exhaust budget: {paths:?}"
        );
    }

    #[test]
    fn intake_continues_moving_remaining_folders_after_one_item_fails() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cfg_dir = tmp.path().join("cfg");
        let managed_root = tmp.path().join("managed");
        let src_dir = tmp.path().join("work");
        let folder_a = src_dir.join("folder-a");
        let folder_b = src_dir.join("folder-b");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::create_dir_all(&managed_root).unwrap();
        fs::create_dir_all(&folder_a).unwrap();
        fs::create_dir_all(&folder_b).unwrap();
        fs::write(folder_a.join("a.txt"), b"hello").unwrap();
        fs::write(folder_b.join("b.txt"), b"world").unwrap();

        let store = ManagedStore::at(&cfg_dir);
        let add_root = ManagedConfigEdit::AddLocation {
            draft: ManagedLocationDraft {
                id: "main".into(),
                mode: ManagedRootMode::Allocate,
                path: managed_root.display().to_string(),
                kind: None,
                kinds: Some(vec!["all".into()]),
                layout: Some(ManagedRootLayout::ByKind),
                retain_days: None,
                auto_quarantine: None,
                auto_purge: None,
                auto_configure_tools: false,
            },
        };
        store.edit_config(add_root, false).unwrap();

        // Pre-place `.quickthorn-lease.json` in folder_a so `prepare_intake_move` admits both
        // folders into the single Engine batch, then `execute_one_intake_move` fails on
        // folder_a (create_new collision) and rolls it back. With ErrorPolicy::Continue,
        // folder_b MUST still be moved in the same batch instead of stopping at folder_a.
        fs::write(folder_a.join(".quickthorn-lease.json"), b"{}").unwrap();
        let plan = store
            .build_intake_plan(vec![
                ManagedIntakeChoice {
                    path: folder_a.display().to_string(),
                    kind: "tmp".into(),
                    tool: None,
                    target_root: Some("main".into()),
                    action: ManagedIntakeAction::Move,
                },
                ManagedIntakeChoice {
                    path: folder_b.display().to_string(),
                    kind: "tmp".into(),
                    tool: None,
                    target_root: Some("main".into()),
                    action: ManagedIntakeAction::Move,
                },
            ])
            .expect("build plan");

        let queue_dir = tmp.path().join("queue");
        fs::create_dir_all(&queue_dir).unwrap();
        let report = store
            .intake(
                plan,
                |_| {
                    let journal = quickthorn_ops::Journal::open(queue_dir.join("queue.jsonl"))
                        .map_err(|err| ManagedError::Quarantine(err.to_string()))?;
                    let provider = Arc::new(quickthorn_vfs::MountedProvider::new(
                        quickthorn_vfs::MountTable::platform_local(),
                    ));
                    Engine::open(provider, journal, |_| {})
                        .map(Arc::new)
                        .map_err(|err| ManagedError::Quarantine(err.to_string()))
                },
                false,
            )
            .expect("intake");

        assert_eq!(report.items.len(), 2);
        assert_eq!(report.items[0].status, ManagedIntakeItemStatus::Failed);
        if cfg!(target_os = "macos") {
            // A move that Undo could not take back is put back at once.
            let reason = report.items[1].reason.as_deref().unwrap_or_default();
            assert!(reason.contains("Could not record undo proof"), "{reason}");
            assert!(folder_b.join("b.txt").exists());
            return;
        }
        assert_eq!(report.items[1].status, ManagedIntakeItemStatus::Moved);
        assert!(folder_a.exists(), "failed folder_a should stay rolled back");
        assert!(
            !folder_b.exists(),
            "folder_b must still move after folder_a fails"
        );
    }
}
