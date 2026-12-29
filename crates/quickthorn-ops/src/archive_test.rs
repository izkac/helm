use quickthorn_vfs::{
    is_archive_extension, sniff_archive, verify_archive_with_access, ArchiveAccess,
    ArchiveVerifyError, ArchiveVerifyFailure, VPath, VfsError,
};
use serde::{Deserialize, Serialize};

use crate::{Executed, ItemContext, Plan, PlanItem, Result};

/// Maximum number of member and container failures retained for one job.
pub const MAX_ARCHIVE_TEST_FAILURES: usize = 64;
const MAX_DIAGNOSTIC_CHARS: usize = 1024;

/// A member or container that could not be verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveTestFailure {
    pub archive: String,
    /// Absent for errors encountered before or between members.
    pub member: Option<String>,
    pub failure: ArchiveVerifyFailure,
}

/// Results from the completed archive checks in one verification job.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveTestSummary {
    pub checked: u64,
    pub ok: u64,
    pub failures: Vec<ArchiveTestFailure>,
    pub overflow: u64,
}

impl ArchiveTestSummary {
    fn failure(&mut self, archive: &VPath, member: Option<&str>, failure: ArchiveVerifyFailure) {
        if self.failures.len() >= MAX_ARCHIVE_TEST_FAILURES {
            self.overflow = self.overflow.saturating_add(1);
            return;
        }
        self.failures.push(ArchiveTestFailure {
            archive: bounded(&archive.display()),
            member: member.map(bounded),
            failure: match failure {
                ArchiveVerifyFailure::Corrupt(reason) => {
                    ArchiveVerifyFailure::Corrupt(bounded(&reason))
                }
                ArchiveVerifyFailure::Unsupported(reason) => {
                    ArchiveVerifyFailure::Unsupported(bounded(&reason))
                }
                ArchiveVerifyFailure::Unreadable(reason) => {
                    ArchiveVerifyFailure::Unreadable(bounded(&reason))
                }
                ArchiveVerifyFailure::Encrypted => ArchiveVerifyFailure::Encrypted,
            },
        });
    }

    fn failed(&self) -> u64 {
        (self.failures.len() as u64).saturating_add(self.overflow)
    }
}

fn bounded(text: &str) -> String {
    text.chars().take(MAX_DIAGNOSTIC_CHARS).collect()
}

/// Cumulative report and the terminal result of the item that added to it.
/// If the engine restarts before recording Finished, the same result can
/// settle the item without adding its counts a second time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ArchiveTestCheckpoint {
    pub(crate) index: usize,
    pub(crate) summary: ArchiveTestSummary,
    bytes: u64,
    failed: bool,
}

impl ArchiveTestCheckpoint {
    pub(crate) fn outcome(&self, archive: &VPath) -> Executed {
        if self.failed {
            return Executed::Failed(VfsError::Io {
                message: format!("{} failed archive integrity checks", archive.display()),
            });
        }
        Executed::Done {
            bytes: self.bytes,
            mutations: Vec::new(),
        }
    }
}

pub(crate) fn scan(sources: &[VPath]) -> Result<Plan> {
    crate::plan::require_sources(sources)?;
    let items = sources
        .iter()
        .cloned()
        .map(PlanItem::test_archive)
        .collect();
    Ok(Plan::new(items, Vec::new()))
}

pub(crate) fn verify(
    index: usize,
    archive: &VPath,
    ctx: &ItemContext<'_>,
    mut summary: ArchiveTestSummary,
    access: Option<&ArchiveAccess>,
    skip_error: &dyn Fn(&VfsError) -> bool,
) -> quickthorn_vfs::Result<Option<ArchiveTestCheckpoint>> {
    let previous_failures = summary.failed();
    let mut bytes = 0u64;
    let poll = || ctx.control.interrupted();
    if poll() {
        return Ok(None);
    }
    let result = sniff_archive(ctx.provider, archive)
        .map_err(|error| {
            if is_password_error(&error) {
                ArchiveVerifyError::Vfs(error)
            } else {
                classify_sniff(archive, error).into()
            }
        })
        .and_then(|kind| {
            verify_archive_with_access(
                ctx.provider,
                archive,
                kind,
                &poll,
                &mut |count| {
                    bytes = bytes.saturating_add(count);
                    if let Some(progress) = ctx.progress {
                        progress(bytes);
                    }
                },
                &mut |name, result| {
                    summary.checked = summary.checked.saturating_add(1);
                    match result {
                        Ok(()) => summary.ok = summary.ok.saturating_add(1),
                        Err(failure) => summary.failure(archive, Some(name), failure),
                    }
                },
                access,
            )
        });
    match result {
        Err(ArchiveVerifyError::Cancelled) => return Ok(None),
        Err(ArchiveVerifyError::Vfs(error)) if skip_error(&error) => {
            summary.failure(archive, None, ArchiveVerifyFailure::Encrypted);
        }
        Err(ArchiveVerifyError::Vfs(error)) if is_password_error(&error) => return Err(error),
        Err(ArchiveVerifyError::Vfs(error)) => {
            summary.failure(
                archive,
                None,
                ArchiveVerifyFailure::Unreadable(error.to_string()),
            );
        }
        Err(ArchiveVerifyError::Failure(failure)) => summary.failure(archive, None, failure),
        Ok(()) => {}
    }
    let failed = summary.failed() > previous_failures;
    Ok((!poll()).then_some(ArchiveTestCheckpoint {
        index,
        summary,
        bytes,
        failed,
    }))
}

fn is_password_error(error: &VfsError) -> bool {
    matches!(
        error,
        VfsError::ArchivePasswordRequired { .. } | VfsError::ArchivePasswordRejected { .. }
    )
}

fn classify_sniff(archive: &VPath, error: VfsError) -> ArchiveVerifyFailure {
    match error {
        VfsError::InvalidInput { message } => {
            let recognized = archive
                .segments()
                .last()
                .is_some_and(|name| is_archive_extension(&name.display()));
            if recognized {
                ArchiveVerifyFailure::Corrupt(message)
            } else {
                ArchiveVerifyFailure::Unsupported(message)
            }
        }
        other => ArchiveVerifyFailure::Unreadable(other.to_string()),
    }
}
