use std::sync::Arc;

use crate::archive_test::{self, ArchiveTestSummary};

use super::{
    journal_write, lock, Engine, Executed, ItemContext, JobId, JobRequest, PlanItem, Result, Shared,
};

impl Engine {
    /// Observe integrity results for the archives completed so far.
    pub fn archive_test_summary(&self, job: JobId) -> Option<ArchiveTestSummary> {
        let jobs = lock(&self.shared.jobs);
        let record = jobs.get(&job.get())?;
        if !matches!(record.spec.request, JobRequest::TestArchive { .. }) {
            return None;
        }
        Some(
            record
                .archive_test
                .as_ref()
                .map(|report| report.summary.clone())
                .unwrap_or_default(),
        )
    }
}

pub(super) fn execute(
    shared: &Arc<Shared>,
    id: u64,
    index: usize,
    item: &PlanItem,
    ctx: &ItemContext<'_>,
) -> Result<Executed> {
    if ctx.control.interrupted() {
        return Ok(Executed::Interrupted);
    }
    let checkpoint = lock(&shared.jobs)
        .get(&id)
        .and_then(|record| record.archive_test.clone());
    if let Some(report) = checkpoint.as_ref().filter(|report| report.index == index) {
        return Ok(report.outcome(item.target()));
    }
    let summary = checkpoint.map(|report| report.summary).unwrap_or_default();
    let access = super::archive_password::access(shared, id, item.target());
    let skip_error = |error: &quickthorn_vfs::VfsError| {
        super::archive_password::error_is_skipped(shared, id, error)
    };
    let report = match archive_test::verify(
        index,
        item.target(),
        ctx,
        summary,
        Some(&access),
        &skip_error,
    ) {
        Ok(Some(report)) => report,
        Ok(None) => return Ok(Executed::Interrupted),
        Err(error) => return Ok(Executed::Failed(error)),
    };
    journal_write(shared, |journal| {
        journal.archive_test_report(JobId::new(id), &report)
    })?;
    let outcome = report.outcome(item.target());
    if let Some(record) = lock(&shared.jobs).get_mut(&id) {
        record.archive_test = Some(report);
    }
    Ok(outcome)
}
