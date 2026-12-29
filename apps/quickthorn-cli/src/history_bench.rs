//! `history-filter-path` and `history-filter-status`: one History window
//! (first page, 50 rows) filtered by path text and by status over a History
//! of finished jobs (`--entries`, at most the 100,000-job History limit).
//!
//! The History is real engine state: two jobs run on a fake file system
//! with a journal, compaction retires them, and their records are repeated
//! under new job ids with numbered paths. Opening that journal recovers every
//! job, so the timed `Engine::queue_window` call scans the same summaries a
//! restarted Quickthorn holds. Building, writing and opening the journal happen
//! before the timer; the timed call touches no disk.

use std::fmt::Display;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{HistoryFilter, JobId, JobState, StatusGroup};
use quickthorn_ops::{
    ConflictPolicy, Engine, ErrorPolicy, JobRequest, JobSpec, Journal, QueueView, QueueWindow,
    RetentionPolicy,
};
use quickthorn_testkit::{FakeVfs, FaultRule};
use quickthorn_vfs::{VPath, VfsError};
use serde_json::Value;

use crate::CliError;

/// Most finished jobs History keeps (`history.keep_jobs` upper bound).
const MAX_HISTORY_JOBS: usize = 100_000;
/// Fewest jobs, so a tiny `--entries` still has a problem job to find.
const MIN_HISTORY_JOBS: usize = 10;
/// Rows the timed window asks for, as the desktop History tab does.
const PAGE: u32 = 50;
/// Every tenth job ended with failures.
const PROBLEM_EVERY: usize = 10;
/// Replaced in every string of a template record by the job's number.
const MARK: &str = "historymark";

pub(super) struct Measured {
    pub(super) path: Duration,
    pub(super) status: Duration,
}

fn error(context: &str, error: impl Display) -> CliError {
    CliError::Msg(format!("History benchmark: {context}: {error}"))
}

fn vpath(path: &str) -> Result<VPath, CliError> {
    VPath::parse(path).map_err(|e| error("fixture path", e))
}

/// Run one clean copy and one copy whose source cannot be read, then compact
/// the journal so both are History records. Returns their ids.
fn write_templates(journal: &Path) -> Result<[JobId; 2], CliError> {
    let clean = vpath(&format!("/src/report-{MARK}.dat"))?;
    let broken = vpath(&format!("/src/broken-{MARK}.dat"))?;
    let vfs = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .file(&clean.display(), 1)
        .file(&broken.display(), 1)
        .build();
    vfs.schedule(
        FaultRule::fail(
            quickthorn_testkit::OpKind::Read,
            VfsError::Io {
                message: format!("broken-{MARK}.dat cannot be read"),
            },
        )
        .on_path(&broken),
    );
    let engine = Engine::open(
        Arc::new(vfs),
        Journal::open(journal).map_err(|e| error("open template journal", e))?,
        |_| {},
    )
    .map_err(|e| error("open template engine", e))?;
    let mut ids = [JobId::new(0); 2];
    for (slot, (source, expected)) in ids.iter_mut().zip([
        (clean, JobState::Completed),
        (broken, JobState::CompletedWithErrors),
    ]) {
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![source],
                        destination: vpath("/dst")?,
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Continue),
            )
            .map_err(|e| error("submit template job", e))?;
        let state = engine.wait(id);
        if state != Some(expected) {
            return Err(error(
                "template job",
                format!("ended {state:?}, expected {expected:?}"),
            ));
        }
        *slot = id;
    }
    drop(engine);
    Journal::open(journal)
        .and_then(|mut journal| journal.compact())
        .map_err(|e| error("compact template journal", e))?;
    Ok(ids)
}

fn stamp(value: &mut Value, number: &str) {
    match value {
        Value::String(text) if text.contains(MARK) => *text = text.replace(MARK, number),
        Value::Array(items) => items.iter_mut().for_each(|item| stamp(item, number)),
        Value::Object(fields) => fields.values_mut().for_each(|field| stamp(field, number)),
        _ => {}
    }
}

/// Rewrite the journal with `jobs` History jobs: job `n` repeats the problem
/// template when `n` is a multiple of [`PROBLEM_EVERY`], else the clean one.
fn write_history(journal: &Path, templates: [JobId; 2], jobs: usize) -> Result<(), CliError> {
    let text = std::fs::read_to_string(journal)?;
    let mut shared = String::new();
    let mut records: [Vec<Value>; 2] = Default::default();
    for line in text.lines() {
        let value: Value = serde_json::from_str(line).map_err(|e| error("journal line", e))?;
        let job = value
            .as_object()
            .filter(|record| record.len() == 1)
            .and_then(|record| record.values().next())
            .and_then(|body| body.get("job"))
            .and_then(Value::as_u64);
        match job.and_then(|job| templates.iter().position(|id| id.get() == job)) {
            Some(template) => records[template].push(value),
            None => {
                shared.push_str(line);
                shared.push('\n');
            }
        }
    }
    if records.iter().any(|template| {
        !template
            .iter()
            .any(|record| record.get("Retired").is_some())
    }) {
        return Err(error(
            "compaction",
            "the template jobs were not retired to History records",
        ));
    }
    let mut out = shared;
    for job in 1..=jobs {
        let number = format!("{job:06}");
        let template = &records[usize::from(job % PROBLEM_EVERY == 0)];
        for record in template {
            let mut record = record.clone();
            stamp(&mut record, &number);
            if let Some(body) = record
                .as_object_mut()
                .and_then(|record| record.values_mut().next())
            {
                body["job"] = Value::from(job as u64);
            }
            out.push_str(&record.to_string());
            out.push('\n');
        }
    }
    std::fs::write(journal, out)?;
    Ok(())
}

fn check(window: &QueueWindow, total: u64, what: &str) -> Result<(), CliError> {
    if window.total != total || window.jobs.len() as u64 != total.min(u64::from(PAGE)) {
        return Err(error(
            what,
            format!(
                "matched {} jobs with {} rows, expected {total}",
                window.total,
                window.jobs.len()
            ),
        ));
    }
    Ok(())
}

pub(super) fn measure(entries: usize, samples: usize) -> Result<Measured, CliError> {
    let jobs = entries.clamp(MIN_HISTORY_JOBS, MAX_HISTORY_JOBS);
    let temp = tempfile::tempdir()?;
    let journal = temp.path().join("queue.jsonl");
    let templates = write_templates(&journal)?;
    write_history(&journal, templates, jobs)?;
    let keep = u32::try_from(jobs).map_err(|e| error("History size", e))?;
    let policy = RetentionPolicy::new(keep, None).map_err(|e| error("retention", e))?;
    let engine = Engine::open(
        Arc::new(FakeVfs::builder().build()),
        Journal::open_with(&journal, policy).map_err(|e| error("open History journal", e))?,
        |_| {},
    )
    .map_err(|e| error("open History engine", e))?;
    let recovered = engine.queue_window(QueueView::History, 0, 0, None).total;
    if recovered != jobs as u64 {
        return Err(error(
            "recovered History",
            format!("holds {recovered} jobs, expected {jobs}"),
        ));
    }

    // One clean job in the middle; fixed-width numbers make the text unique.
    let target = (jobs / 2..=jobs)
        .find(|job| job % PROBLEM_EVERY != 0)
        .unwrap_or(1);
    let by_path = HistoryFilter {
        path: Some(format!("REPORT-{target:06}")),
        ..HistoryFilter::default()
    };
    let by_status = HistoryFilter {
        status: Some(StatusGroup::Problems),
        ..HistoryFilter::default()
    };
    let problems = (jobs / PROBLEM_EVERY) as u64;
    let sample = |filter: &HistoryFilter| {
        let start = Instant::now();
        let window = engine.queue_window(QueueView::History, 0, PAGE, Some(filter));
        (start.elapsed(), window)
    };
    let mut best = Measured {
        path: Duration::MAX,
        status: Duration::MAX,
    };
    // The first pass warms the same call and is not counted.
    for round in 0..=samples {
        let (elapsed, window) = sample(&by_path);
        check(&window, 1, "path filter")?;
        if window.jobs[0].id.get() != target as u64 {
            return Err(error("path filter", "matched the wrong job"));
        }
        if round > 0 {
            best.path = best.path.min(elapsed);
        }
        let (elapsed, window) = sample(&by_status);
        check(&window, problems, "status filter")?;
        if window
            .jobs
            .iter()
            .any(|job| job.state != JobState::CompletedWithErrors)
        {
            return Err(error("status filter", "returned a job without problems"));
        }
        if round > 0 {
            best.status = best.status.min(elapsed);
        }
    }
    Ok(best)
}
