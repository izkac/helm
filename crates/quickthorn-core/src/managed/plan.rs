use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, TimeDelta, Utc};
pub use quickthorn_api::{
    ManagedCheck as CheckName, ManagedCheckStatus as CheckStatus, ManagedVerdict as Verdict,
};
use quickthorn_api::{ManagedFolderReport, ManagedLeaseState, ManagedSize};
pub use quickthorn_platform::process_probe::{ProcessFact, ProcessSnapshot};

use super::config::Config;
use crate::name_filter::glob_match;

#[derive(Clone, Copy)]
pub(super) enum Platform {
    Windows,
    Linux,
    Macos,
    Other,
}

#[derive(Clone, Copy)]
pub(super) struct LeaseProcess {
    pub pid: u32,
    pub started: DateTime<Utc>,
}

pub struct WalkFacts {
    pub bytes: u64,
    pub newest_modified: Option<DateTime<Utc>>,
    /// Violations found while checking the folder and descendants without following links.
    pub confinement_issues: Vec<String>,
}

pub enum GitIssue {
    Dirty,
    Unmerged,
    Unpushed,
    UnreachableHead,
    ExternalWorktrees,
    RepositoryWithoutWorktree,
}

impl GitIssue {
    fn reason(&self) -> &'static str {
        match self {
            Self::Dirty => "A Git working tree has uncommitted changes.",
            Self::Unmerged => "A Git working tree has unresolved conflicts.",
            Self::Unpushed => {
                "A Git working tree has commits or saved changes that are not on any remote."
            }
            Self::UnreachableHead => {
                "A detached Git commit is unreachable from a branch, tag or remote."
            }
            Self::ExternalWorktrees => {
                "A Git repository has linked working trees outside this folder."
            }
            Self::RepositoryWithoutWorktree => {
                "A Git repository without a working tree is inside this folder."
            }
        }
    }
}

/// Results from the bounded folder walk, process snapshot and Git checks.
/// An error means a check could not finish and carries the reason to show.
pub struct ProbeFacts {
    pub walk: Result<WalkFacts, String>,
    pub processes: Result<Arc<ProcessSnapshot>, String>,
    pub git: Result<Vec<GitIssue>, String>,
}

pub(super) struct FolderFacts<'a> {
    pub path: &'a Path,
    pub report: &'a ManagedFolderReport,
    pub lease_process: Option<LeaseProcess>,
    pub pin_error: Option<&'a str>,
    pub identity_available: bool,
    pub allow_quarantine: bool,
}

pub(super) struct Decision {
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    pub bytes: Option<u64>,
    pub bytes_reason: Option<String>,
    pub checks: BTreeMap<CheckName, CheckStatus>,
}

impl Decision {
    fn new(report: &ManagedFolderReport) -> Self {
        use CheckName::{Confinement, Git, InUse, Lease, NeverTouch, OpenFiles, Pins};

        let (bytes, bytes_reason) = match report.size {
            ManagedSize::Known { bytes } => (Some(bytes), None),
            _ => (
                None,
                Some("Size is measured only for expired folders considered for cleanup.".into()),
            ),
        };
        Self {
            verdict: Verdict::Keep,
            reasons: report.reasons.clone(),
            bytes,
            bytes_reason,
            checks: [Confinement, Pins, Lease, InUse, OpenFiles, Git, NeverTouch]
                .into_iter()
                .map(|name| (name, CheckStatus::CouldNotRun))
                .collect(),
        }
    }

    fn record(
        &mut self,
        check: CheckName,
        status: CheckStatus,
        reasons: impl IntoIterator<Item = String>,
    ) {
        self.checks.insert(check, status);
        self.reasons.extend(reasons);
    }
}

const RECENT_CHANGE: &str =
    "A file or folder changed recently. Try again after 15 minutes without changes.";
const OPEN_FILES_UNCHECKED: &str =
    "Could not check for open files using process paths and modification times.";

/// Only types with a retention period can expire and be set aside by age.
pub(super) fn allows_quarantine(config: &Config, kind: Option<&str>) -> bool {
    kind.is_some_and(|kind| config.kinds.get(kind).is_some_and(Option::is_some))
}

#[derive(Default)]
pub(super) struct ExtraBlocks<'a> {
    pub supervision_lost: Option<&'a str>,
    pub project_never_touch: Vec<String>,
}

#[cfg(test)]
pub(super) fn decide(
    facts: FolderFacts<'_>,
    platform: Platform,
    now: DateTime<Utc>,
    never_touch: &[String],
    probe: impl FnOnce() -> ProbeFacts,
) -> Decision {
    decide_with_blocks(
        facts,
        platform,
        now,
        never_touch,
        ExtraBlocks::default(),
        probe,
    )
}

pub(super) fn decide_with_blocks(
    facts: FolderFacts<'_>,
    platform: Platform,
    now: DateTime<Utc>,
    never_touch: &[String],
    extra: ExtraBlocks<'_>,
    probe: impl FnOnce() -> ProbeFacts,
) -> Decision {
    use CheckStatus::{AtApply, BestEffort, CouldNotRun, Failed, Passed};

    let report = facts.report;
    let mut decision = Decision::new(report);
    let bound = report.state == ManagedLeaseState::Bound;
    let pinned = !report.pins.is_empty();
    let pin_status = if pinned {
        Failed
    } else if facts.pin_error.is_some() {
        CouldNotRun
    } else {
        Passed
    };
    decision.record(
        CheckName::Pins,
        pin_status,
        facts.pin_error.map(str::to_owned),
    );
    decision.record(CheckName::Lease, if bound { Passed } else { Failed }, []);
    if report.state == ManagedLeaseState::Link {
        decision.record(CheckName::Confinement, Failed, []);
    }
    if !facts.identity_available {
        decision
            .reasons
            .push("Could not read the folder identity.".into());
    }

    let name: Vec<_> = facts
        .path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
        .chars()
        .collect();
    let mut pattern_reasons: Vec<_> = never_touch
        .iter()
        .filter(|pattern| glob_match(&pattern.to_lowercase().chars().collect::<Vec<_>>(), &name))
        .map(|pattern| format!("Protected by the always-keep pattern {pattern:?}."))
        .collect();
    let has_project_never_touch = !extra.project_never_touch.is_empty();
    for reason in extra.project_never_touch {
        if !decision.reasons.contains(&reason) {
            pattern_reasons.push(reason);
        }
    }
    let never_touch_failed = !pattern_reasons.is_empty() || has_project_never_touch;
    decision.record(
        CheckName::NeverTouch,
        if never_touch_failed { Failed } else { Passed },
        pattern_reasons,
    );

    if extra.supervision_lost.is_some() && report.ended.is_none() {
        decision.record(
            CheckName::InUse,
            Failed,
            ["Supervision was lost; session stays open until closed explicitly.".into()],
        );
    }

    if !bound {
        decision.verdict = Verdict::ReportOnly;
        if decision.reasons.is_empty() {
            decision
                .reasons
                .push("A valid folder note must name this location before cleanup.".into());
        }
        return decision;
    }
    if pinned {
        return decision;
    }
    if decision.checks.get(&CheckName::InUse) == Some(&Failed) {
        return decision;
    }
    if report.kind.as_deref() == Some("cache") {
        decision
            .reasons
            .push("Cache folders are kept regardless of age.".into());
        return decision;
    }
    if !facts.allow_quarantine {
        decision
            .reasons
            .push("This folder type is kept regardless of age.".into());
        return decision;
    }
    let expiry = report
        .retain_until
        .as_deref()
        .and_then(|date| DateTime::parse_from_rfc3339(date).ok());
    if expiry.is_none_or(|expiry| expiry >= now) {
        decision
            .reasons
            .push("The folder's keep date has yet to pass.".into());
        return decision;
    }

    // The verdict is already keep; skip the expensive probes (P1).
    if decision.checks.get(&CheckName::NeverTouch) == Some(&Failed) || !facts.identity_available {
        return decision;
    }

    let probes = probe();
    let newest = match probes.walk {
        Ok(walk) => {
            decision.bytes = Some(walk.bytes);
            decision.bytes_reason = None;
            let status = if !walk.confinement_issues.is_empty() {
                Failed
            } else if facts.identity_available {
                Passed
            } else {
                CouldNotRun
            };
            decision.record(CheckName::Confinement, status, walk.confinement_issues);
            walk.newest_modified
        }
        Err(reason) => {
            if decision.bytes.is_none() {
                decision.bytes_reason = Some(format!("Size could not be measured. {reason}"));
            }
            decision.record(
                CheckName::Confinement,
                CouldNotRun,
                [format!("Could not check the folder contents. {reason}")],
            );
            None
        }
    };
    check_processes(&mut decision, &facts, platform, &probes.processes);
    match platform {
        Platform::Windows => decision.record(CheckName::OpenFiles, AtApply, []),
        Platform::Linux | Platform::Macos => match newest {
            Some(time) if now - time < TimeDelta::minutes(15) => {
                decision.record(CheckName::OpenFiles, Failed, [RECENT_CHANGE.into()])
            }
            Some(_) if probes.processes.is_ok() => {
                decision.record(CheckName::OpenFiles, BestEffort, [])
            }
            _ => decision.record(
                CheckName::OpenFiles,
                CouldNotRun,
                [OPEN_FILES_UNCHECKED.into()],
            ),
        },
        Platform::Other => decision.record(
            CheckName::OpenFiles,
            CouldNotRun,
            ["An open-file check is unavailable on this system.".into()],
        ),
    }
    match probes.git {
        Ok(issues) => {
            let status = if issues.is_empty() { Passed } else { Failed };
            decision.record(
                CheckName::Git,
                status,
                issues.iter().map(|issue| issue.reason().into()),
            );
        }
        Err(reason) => decision.record(
            CheckName::Git,
            CouldNotRun,
            [format!("Could not check Git. {reason}")],
        ),
    }
    if decision
        .checks
        .values()
        .all(|status| !matches!(status, Failed | CouldNotRun))
    {
        decision.verdict = Verdict::Quarantine;
        decision
            .reasons
            .push("The keep date has passed. This folder can be set aside.".into());
    }
    decision
}

fn check_processes(
    decision: &mut Decision,
    folder: &FolderFacts<'_>,
    platform: Platform,
    processes: &Result<Arc<ProcessSnapshot>, String>,
) {
    use CheckStatus::{BestEffort, CouldNotRun, Failed, Passed};
    let snapshot = match processes {
        Ok(snapshot) => snapshot,
        Err(reason) => {
            decision.record(
                CheckName::InUse,
                CouldNotRun,
                [format!("Could not check running processes. {reason}")],
            );
            return;
        }
    };

    let mut reasons = Vec::new();
    let mut unknown_start = false;
    if let Some(lease) = folder.lease_process {
        if let Some(process) = snapshot
            .processes
            .iter()
            .find(|process| process.pid == lease.pid)
        {
            match process.started {
                Some(started)
                    if DateTime::<Utc>::from(started).timestamp() == lease.started.timestamp() =>
                {
                    reasons.push(format!(
                        "Process {} from the folder note is still running.",
                        process.pid
                    ));
                }
                None => unknown_start = true,
                Some(_) => {}
            }
        }
    }
    if let Some(process) = snapshot.processes.iter().find(|process| {
        [process.cwd.as_deref(), process.executable.as_deref()]
            .into_iter()
            .flatten()
            .any(|path| contains_path(folder.path, path, platform))
    }) {
        reasons.push(format!("Running process {} uses this folder.", process.pid));
    }
    let status = if !reasons.is_empty() {
        Failed
    } else if unknown_start {
        CouldNotRun
    } else if snapshot.uninspected > 0 {
        BestEffort
    } else {
        Passed
    };
    if unknown_start {
        reasons.push("Could not check when the process named in the folder note started.".into());
    }
    if snapshot.uninspected > 0 {
        reasons.push(format!(
            "Could not fully inspect {} running processes.",
            snapshot.uninspected
        ));
    }
    decision.record(CheckName::InUse, status, reasons);
}

pub(super) fn contains_path(folder: &Path, path: &Path, platform: Platform) -> bool {
    if !matches!(platform, Platform::Windows) {
        return path.starts_with(folder);
    }
    #[cfg(windows)]
    let (folder, path) = (dunce::simplified(folder), dunce::simplified(path));
    let mut components = path.components();
    folder.components().all(|parent| {
        components.next().is_some_and(|child| {
            child == parent
                || match (child.as_os_str().to_str(), parent.as_os_str().to_str()) {
                    (Some(child), Some(parent)) => child.to_lowercase() == parent.to_lowercase(),
                    _ => false,
                }
        })
    })
}
