use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, TimeDelta};
#[cfg(windows)]
pub(super) use dunce::canonicalize;
use quickthorn_api::{
    ManagedApplyCommand, ManagedFolderReport, ManagedLeaseState, ManagedPlan, ManagedPlanIdentity,
    ManagedPlanIdentityPlatform, ManagedPlanQuery, ManagedPlannedFolder,
};
use quickthorn_platform::cleanup_walk::{self, CleanupWalk};
use quickthorn_platform::folder_identity::{FolderIdentity, IdentityBirthTime, IdentityPlatform};
use quickthorn_platform::process_probe::{OsProcessProbe, ProcessProbe, ProcessSnapshot};
use quickthorn_vfs::{LocalProvider, VPath};
#[cfg(not(windows))]
pub(super) use std::fs::canonicalize;

use super::config::{invalid, Config, PORTABLE};
use super::plan::{
    allows_quarantine, contains_path, decide_with_blocks, Decision, ExtraBlocks, FolderFacts,
    GitIssue, Platform, ProbeFacts, WalkFacts,
};
use super::project_rules::ProjectRulesCache;
use super::report::{self, Inspection, NoteFacts};
use super::{capture_folder_identity, now, ManagedError, ManagedStore};

const SCHEMA: &str = "quickthorn.plan/v1";
const PLAN_LIFETIME: TimeDelta = TimeDelta::hours(1);
// ponytail: Cap each candidate at 200,000 entries. Make it a policy setting if users need more.
pub(super) const WALK_ENTRY_BUDGET: usize = 200_000;
const WALK_BYTE_BUDGET: u64 = 1 << 40;
type WalkResult = Result<CleanupWalk, String>;

impl ManagedStore {
    /// Read and validate a reviewed plan before opening an operation queue.
    pub fn load_apply_plan(
        &self,
        command: &ManagedApplyCommand,
    ) -> Result<ManagedPlan, ManagedError> {
        let path = &command.plan;
        let invalid = |reason: &str| ManagedError::InvalidPlan {
            path: path.clone(),
            reason: reason.into(),
        };
        let file = quickthorn_platform::fs_no_follow::open_regular_file(path)
            .map_err(|error| invalid(&format!("Could not open the plan ({error})")))?;
        let plan: ManagedPlan = serde_json::from_reader(std::io::BufReader::new(file))
            .map_err(|error| invalid(&format!("The plan is invalid or altered ({error})")))?;
        self.validate_apply_plan(&plan, path)?;
        let (_, portable, local) = self.read_snapshot()?;
        check_plan_revision(&plan, path, portable.as_deref(), local.as_deref())?;
        Ok(plan)
    }

    pub(super) fn validate_apply_plan(
        &self,
        plan: &ManagedPlan,
        path: &Path,
    ) -> Result<(), ManagedError> {
        let invalid = |reason: &str| ManagedError::InvalidPlan {
            path: path.into(),
            reason: reason.into(),
        };
        if plan.schema != SCHEMA || plan.platform != std::env::consts::OS {
            return Err(invalid("The plan format or platform is unsupported"));
        }
        let Some(integrity) = plan.integrity.as_deref() else {
            return Err(invalid("The plan has no integrity digest"));
        };
        if integrity != plan_digest(plan)? {
            return Err(invalid("The plan was altered"));
        }
        let dates = |value: &str| {
            DateTime::parse_from_rfc3339(value).map_err(|_| invalid("The plan dates are invalid"))
        };
        let created = dates(&plan.created)?;
        let expires = dates(&plan.expires)?;
        let current = now();
        if expires <= current {
            return Err(invalid("The plan expired"));
        }
        if created > current || expires - created != PLAN_LIFETIME {
            return Err(invalid("The plan dates are invalid"));
        }
        Ok(())
    }

    /// Answer a cleanup plan query and optionally save the generated plan locally.
    pub fn query_plan(
        &self,
        query: ManagedPlanQuery,
        output: Option<&Path>,
    ) -> Result<ManagedPlan, ManagedError> {
        self.plan(query.root.as_deref(), output)
    }

    /// Build a cleanup plan and optionally save it to an output file.
    pub fn plan(
        &self,
        root: Option<&str>,
        output: Option<&Path>,
    ) -> Result<ManagedPlan, ManagedError> {
        self.plan_with_process_probe(root, output, &OsProcessProbe)
    }

    pub(super) fn plan_with_process_probe(
        &self,
        root: Option<&str>,
        output: Option<&Path>,
        process_probe: &impl ProcessProbe,
    ) -> Result<ManagedPlan, ManagedError> {
        self.plan_with_checks(root, output, process_probe, walk_candidate, check_git)
    }

    pub(super) fn plan_with_checks(
        &self,
        root: Option<&str>,
        output: Option<&Path>,
        process_probe: &impl ProcessProbe,
        mut walk_probe: impl FnMut(&Path) -> WalkResult,
        mut git_probe: impl FnMut(&Path, &WalkResult) -> Result<Vec<GitIssue>, String>,
    ) -> Result<ManagedPlan, ManagedError> {
        let mut processes = None;
        self.plan_with_probes(root, output, |_, _, _, folder| {
            let processes = processes
                .get_or_insert_with(|| {
                    process_probe
                        .snapshot()
                        .map(Arc::new)
                        .map_err(|error| error.to_string())
                })
                .clone();
            let walk = walk_probe(folder);
            let git = git_probe(folder, &walk);
            probe_facts(walk, processes, git)
        })
    }

    /// Collect expensive facts only for eligible folders. The probe receives the
    /// root's provider and path, plus the folder's relative and absolute paths.
    pub(super) fn plan_with_probes(
        &self,
        root: Option<&str>,
        output: Option<&Path>,
        mut probe: impl FnMut(&LocalProvider, &Path, &VPath, &Path) -> ProbeFacts,
    ) -> Result<ManagedPlan, ManagedError> {
        let (documents, portable, local) = self.read_snapshot()?;
        let config = documents.validate(&self.dir)?;
        self.check_root(&config, root)?;
        if let Some(path) = output {
            refuse_output_in_folder(&config, &self.dir.join(PORTABLE), path)?;
        }
        let created = now();
        let expires = created
            .checked_add_signed(PLAN_LIFETIME)
            .ok_or(ManagedError::PlanExpiry)?;
        let mut folders = Vec::new();
        for root_config in config
            .roots
            .iter()
            .filter(|item| root.is_none_or(|id| id == item.id))
        {
            let Some(root_path) = root_config.path.as_deref() else {
                continue;
            };
            let provider = LocalProvider::new(root_path.to_path_buf());
            let base = VPath::root();
            let mut issues = Vec::new();
            let entries = report::managed_entries(
                &provider,
                &base,
                root_path,
                root_config,
                &config,
                &mut issues,
            );
            if !issues.is_empty() {
                return Err(ManagedError::PlanRoot {
                    root: root_config.id.clone(),
                    reason: issues.join(" "),
                });
            }
            let inspection = Inspection {
                provider: &provider,
                documents: &documents,
                config: &config,
                root: Some(root_config),
                now: created,
            };
            let mut project_cache = ProjectRulesCache::default();
            for item in entries {
                let (mut report, identity, decision) = assess_folder_with_cache(
                    &inspection,
                    &item.relative,
                    &item.path,
                    item.entry.metadata.is_symlink(),
                    &mut project_cache,
                    || probe(&provider, root_path, &item.relative, &item.path),
                );
                if report.state == ManagedLeaseState::Unclassified && report.kind.is_none() {
                    report.kind = item.bucket_kind;
                }
                folders.push(ManagedPlannedFolder {
                    path: report.path,
                    identity: identity.as_ref().map(plan_identity),
                    root: root_config.id.clone(),
                    kind: report.kind,
                    verdict: decision.verdict,
                    reasons: decision.reasons,
                    bytes: decision.bytes,
                    bytes_reason: decision.bytes_reason,
                    checks: decision.checks,
                });
            }
        }
        let mut plan = ManagedPlan {
            schema: SCHEMA.into(),
            created: created.to_rfc3339_opts(SecondsFormat::AutoSi, true),
            expires: expires.to_rfc3339_opts(SecondsFormat::AutoSi, true),
            platform: std::env::consts::OS.into(),
            config_revision: config_revision(
                portable.as_deref().unwrap_or_default(),
                local.as_deref().unwrap_or_default(),
            ),
            folders,
            integrity: None,
        };
        plan.integrity = Some(plan_digest(&plan)?);
        if let Some(path) = output {
            let bytes = serde_json::to_vec_pretty(&plan).map_err(ManagedError::PlanEncoding)?;
            crate::atomic_file::write(path, &bytes)
                .map_err(|error| ManagedError::io(path, "save cleanup plan", error))?;
        }
        Ok(plan)
    }
}

pub(super) fn check_plan_revision(
    plan: &ManagedPlan,
    path: &Path,
    portable: Option<&[u8]>,
    local: Option<&[u8]>,
) -> Result<(), ManagedError> {
    if plan.config_revision
        != config_revision(portable.unwrap_or_default(), local.unwrap_or_default())
    {
        return Err(ManagedError::InvalidPlan {
            path: path.into(),
            reason: "The configuration changed after planning".into(),
        });
    }
    Ok(())
}

pub(super) fn assess_folder(
    inspection: &Inspection<'_>,
    relative: &VPath,
    path: &Path,
    link: bool,
    probe: impl FnOnce() -> ProbeFacts,
) -> (ManagedFolderReport, Option<FolderIdentity>, Decision) {
    let mut cache = ProjectRulesCache::default();
    assess_folder_with_cache(inspection, relative, path, link, &mut cache, probe)
}

fn assess_folder_with_cache(
    inspection: &Inspection<'_>,
    relative: &VPath,
    path: &Path,
    link: bool,
    project_cache: &mut ProjectRulesCache,
    probe: impl FnOnce() -> ProbeFacts,
) -> (ManagedFolderReport, Option<FolderIdentity>, Decision) {
    let mut report = report::blank(path);
    let (identity, notes) = if link {
        report.state = ManagedLeaseState::Link;
        report.reasons.push("Folder link was skipped.".into());
        (None, NoteFacts::default())
    } else {
        (
            capture_folder_identity(path),
            inspection.inspect_notes_with_cache(relative, path, &mut report, project_cache),
        )
    };
    let decision = decide_from_report(inspection, path, &report, notes, identity.is_some(), probe);
    (report, identity, decision)
}

pub(super) fn decide_from_report(
    inspection: &Inspection<'_>,
    path: &Path,
    report: &ManagedFolderReport,
    notes: NoteFacts,
    identity_available: bool,
    probe: impl FnOnce() -> ProbeFacts,
) -> Decision {
    decide_with_blocks(
        FolderFacts {
            path,
            report,
            lease_process: notes.lease_process,
            pin_error: notes.pin_error.as_deref(),
            identity_available,
            allow_quarantine: allows_quarantine(inspection.config, report.kind.as_deref()),
        },
        current_platform(),
        inspection.now,
        &inspection.config.never_touch,
        ExtraBlocks {
            supervision_lost: notes.supervision_lost.as_deref(),
            project_never_touch: notes.project_never_touch,
        },
        probe,
    )
}

pub(super) fn walk_candidate(path: &Path) -> WalkResult {
    cleanup_walk::walk(path, WALK_ENTRY_BUDGET, WALK_BYTE_BUDGET).map_err(|error| error.to_string())
}

pub(super) fn walk_before_move(path: &Path) -> WalkResult {
    cleanup_walk::walk_for_move(path, WALK_ENTRY_BUDGET, WALK_BYTE_BUDGET)
        .map_err(|error| error.to_string())
}

pub(super) fn check_git(path: &Path, walk: &WalkResult) -> Result<Vec<GitIssue>, String> {
    match walk {
        Ok(walk) if walk.git_repository_without_worktree => {
            Ok(vec![GitIssue::RepositoryWithoutWorktree])
        }
        Ok(walk) if walk.confinement_issues.is_empty() => git_issues(path, &walk.git_trees),
        Ok(_) => Err("The folder contains a link, reparse point or volume boundary.".into()),
        Err(_) => Err("The folder walk did not finish.".into()),
    }
}

pub(super) fn probe_facts(
    walk: WalkResult,
    processes: Result<Arc<ProcessSnapshot>, String>,
    git: Result<Vec<GitIssue>, String>,
) -> ProbeFacts {
    ProbeFacts {
        walk: walk.map(|walk| WalkFacts {
            bytes: walk.bytes,
            newest_modified: walk.newest_modified.map(Into::into),
            confinement_issues: walk.confinement_issues,
        }),
        processes,
        git,
    }
}

pub(super) fn plan_digest(plan: &ManagedPlan) -> Result<String, ManagedError> {
    let mut body = serde_json::to_value(plan).map_err(ManagedError::PlanEncoding)?;
    if let Some(fields) = body.as_object_mut() {
        fields.remove("integrity");
    }
    body.sort_all_objects();
    let mut digest = blake3::Hasher::new();
    serde_json::to_writer(&mut digest, &body).map_err(ManagedError::PlanEncoding)?;
    Ok(digest.finalize().to_hex().to_string())
}

pub(super) fn plan_identity(identity: &FolderIdentity) -> ManagedPlanIdentity {
    let platform = match identity.platform() {
        IdentityPlatform::Windows => ManagedPlanIdentityPlatform::Windows,
        IdentityPlatform::MacOs => ManagedPlanIdentityPlatform::MacOs,
        IdentityPlatform::Linux => ManagedPlanIdentityPlatform::Linux,
    };
    let (volume, object) = identity.hex_keys();
    ManagedPlanIdentity {
        platform,
        volume,
        object,
        guard_seconds: identity.birth_time().map(IdentityBirthTime::seconds),
        guard_nanos: identity.birth_time().map(IdentityBirthTime::nanos),
    }
}

pub(super) fn current_platform() -> Platform {
    match std::env::consts::OS {
        "windows" => Platform::Windows,
        "linux" => Platform::Linux,
        "macos" => Platform::Macos,
        _ => Platform::Other,
    }
}

fn git_issues(folder: &Path, trees: &[std::path::PathBuf]) -> Result<Vec<GitIssue>, String> {
    if trees.is_empty() {
        return Ok(Vec::new());
    }
    if !quickthorn_vcs::installed() {
        return Err("Git is not installed.".into());
    }
    let cancel = AtomicBool::new(false);
    let platform = current_platform();
    let mut issues = Vec::new();
    for tree in trees {
        let state = quickthorn_vcs::cleanup_state(tree, &cancel).map_err(|error| {
            format!(
                "Could not inspect the working tree at {}. {error}",
                tree.display()
            )
        })?;
        let external = state
            .worktrees
            .iter()
            .any(|path| !contains_path(folder, path, platform));
        issues.extend(
            [
                (state.dirty, GitIssue::Dirty),
                (state.unmerged, GitIssue::Unmerged),
                (state.unpushed, GitIssue::Unpushed),
                (state.unreachable_head, GitIssue::UnreachableHead),
                (external, GitIssue::ExternalWorktrees),
            ]
            .into_iter()
            .filter_map(|(found, issue)| found.then_some(issue)),
        );
    }
    Ok(issues)
}

/// Saving into a managed folder would change it, and planning must change nothing.
/// A file directly in a managed location is not inside a managed folder.
fn refuse_output_in_folder(
    config: &Config,
    file: &Path,
    output: &Path,
) -> Result<(), ManagedError> {
    let parent = match output.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    // A missing folder fails later with its own save error.
    let Ok(parent) = canonicalize(parent) else {
        return Ok(());
    };
    let inside = config
        .roots
        .iter()
        .filter_map(|root| root.path.as_deref())
        .filter_map(|root| canonicalize(root).ok())
        .any(|root| {
            parent
                .strip_prefix(&root)
                .is_ok_and(|rest| rest.components().next().is_some())
        });
    if inside {
        return Err(invalid(
            file,
            "--out",
            format!("{} is inside a managed folder", output.display()),
            "save the plan outside managed folders, for example directly in the managed location",
        ));
    }
    Ok(())
}

fn config_revision(portable: &[u8], local: &[u8]) -> String {
    // Prefix the portable file length so bytes cannot shift between scopes.
    let mut hasher = blake3::Hasher::new();
    hasher.update(&(portable.len() as u64).to_le_bytes());
    hasher.update(portable);
    hasher.update(local);
    hasher.finalize().to_hex().to_string()
}
