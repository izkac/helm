//! `quickthorn-cli undo`, `undo --list` and `redo`: one step of the engine-owned
//! global undo and redo stacks, through the core's `file.undo` and
//! `file.redo` commands, against a durable named queue.

use std::fmt::Write as _;
use std::path::Path;

use clap::Args;
use quickthorn_api::{Command, JobId, Query, QueryResult, UndoInfo, UndoStackEntry, UndoState};
use serde::Serialize;

use crate::{escape_cli_controls, CliError, QueueLocation, QueueSession};

/// `quickthorn-cli undo` arguments.
#[derive(Debug, Clone, Args)]
pub struct UndoArgs {
    /// List the undo and redo steps, newest first, instead of undoing.
    #[arg(long)]
    pub list: bool,
    /// With `--list`, print the steps as JSON.
    #[arg(long, requires = "list")]
    pub json: bool,
    #[command(flatten)]
    pub at: QueueLocation,
}

/// Which of the two global stacks a step comes from.
#[derive(Debug, Clone, Copy)]
enum StackStep {
    Undo,
    Redo,
}

impl StackStep {
    fn command_id(self) -> &'static str {
        match self {
            Self::Undo => "file.undo",
            Self::Redo => "file.redo",
        }
    }

    /// The verb of the job the step queues, and the word the output uses.
    fn verb(self) -> &'static str {
        match self {
            Self::Undo => "undo",
            Self::Redo => "redo",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Undo => "undone",
            Self::Redo => "redone",
        }
    }

    /// The top of this stack: state, label, source job and refusal reason.
    fn top(self, info: &UndoInfo) -> (UndoState, Option<&str>, Option<JobId>, Option<&str>) {
        match self {
            Self::Undo => (
                info.state,
                info.operation_label.as_deref(),
                info.source_job_id,
                info.disabled_reason.as_deref(),
            ),
            Self::Redo => (
                info.redo_state,
                info.redo_operation_label.as_deref(),
                info.redo_source_job_id,
                info.redo_disabled_reason.as_deref(),
            ),
        }
    }
}

impl QueueSession {
    /// Dispatch the registered `file.undo` command and return its ordinary
    /// reverse-job id. Optionally wait for that job's domain outcome.
    pub fn submit_undo(&mut self, wait: bool) -> Result<JobId, CliError> {
        self.submit_step(StackStep::Undo, wait)
    }

    /// Dispatch the registered `file.redo` command and return the id of the
    /// job that applies the undone step again. Optionally wait for it.
    pub fn submit_redo(&mut self, wait: bool) -> Result<JobId, CliError> {
        self.submit_step(StackStep::Redo, wait)
    }

    fn submit_step(&mut self, step: StackStep, wait: bool) -> Result<JobId, CliError> {
        let events = wait.then(|| self.ws.subscribe());
        let before = self.job_ids()?;
        self.send(Command::Execute {
            binding_chord: None,
            id: step.command_id().into(),
            args: serde_json::Value::Null,
        })?;
        let id = match self.ask(Query::Jobs)? {
            QueryResult::Jobs(jobs) => jobs
                .into_iter()
                .find(|job| job.verb == step.verb() && !before.contains(&job.id.get()))
                .map(|job| job.id)
                .ok_or_else(|| {
                    CliError::Msg(format!(
                        "{} succeeded without exposing its job",
                        step.command_id()
                    ))
                })?,
            other => {
                unreachable!("Query::Jobs always answers with QueryResult::Jobs, got {other:?}")
            }
        };
        if let Some(events) = events {
            self.settle_with_events(id, events, true)?;
        }
        Ok(id)
    }

    fn job_ids(&mut self) -> Result<std::collections::BTreeSet<u64>, CliError> {
        match self.ask(Query::Jobs)? {
            QueryResult::Jobs(jobs) => Ok(jobs.into_iter().map(|job| job.id.get()).collect()),
            other => {
                unreachable!("Query::Jobs always answers with QueryResult::Jobs, got {other:?}")
            }
        }
    }
}

/// Undo the latest reversible operation in a durable named queue.
///
/// Undo always waits: the queue has no daemon, so returning after submission
/// would stop the only worker capable of finishing the reverse job.
pub fn run_undo(queue: &Path) -> Result<String, CliError> {
    run_step(queue, StackStep::Undo)
}

/// Redo the latest undone operation in a durable named queue, waiting for
/// the same reason [`run_undo`] does.
pub fn run_redo(queue: &Path) -> Result<String, CliError> {
    run_step(queue, StackStep::Redo)
}

/// `quickthorn-cli undo [--list [--json]]`: print the step's report or the list.
pub(crate) fn print_undo(args: &UndoArgs) -> Result<(), CliError> {
    let out = if args.list {
        run_undo_list(&args.at.queue, args.json)?
    } else {
        run_undo(&args.at.queue)?
    };
    print!("{out}");
    Ok(())
}

/// `quickthorn-cli redo`: print the step's report.
pub(crate) fn print_redo(queue: &Path) -> Result<(), CliError> {
    print!("{}", run_redo(queue)?);
    Ok(())
}

fn run_step(queue: &Path, step: StackStep) -> Result<String, CliError> {
    let mut session = QueueSession::open(Some(queue))?;
    let report = step_report(step, &session.undo_status()?);
    session.submit_step(step, true)?;
    Ok(report)
}

fn step_report(step: StackStep, info: &UndoInfo) -> String {
    let verb = step.verb();
    match step.top(info) {
        (UndoState::Ready, label, source, _) => format!(
            "{verb} operation={} source_job={}\n",
            label.unwrap_or("file operation"),
            source
                .map(|id| id.get().to_string())
                .unwrap_or_else(|| "unknown".to_owned())
        ),
        (state, _, _, reason) => format!(
            "{verb} state={state:?} reason={}\n",
            reason.unwrap_or(&format!("{verb} is not available"))
        ),
    }
}

/// `quickthorn-cli undo --list`: both stacks, newest first, as text or JSON.
pub fn run_undo_list(queue: &Path, json: bool) -> Result<String, CliError> {
    let info = QueueSession::open(Some(queue))?.undo_status()?;
    if !json {
        return Ok(format_undo_list(&info));
    }
    let list = UndoList {
        undo_depth: info.undo_depth,
        redo_depth: info.redo_depth,
        undo: &info.undo_stack,
        redo: &info.redo_stack,
    };
    let encoded = serde_json::to_string(&list)
        .map_err(|error| CliError::Msg(format!("encode undo list JSON: {error}")))?;
    Ok(format!("{encoded}\n"))
}

/// The JSON shape of `undo --list --json`. The depths count every entry;
/// the lists hold at most [`quickthorn_api::MAX_UNDO_STACK_SUMMARY`] each.
#[derive(Serialize)]
struct UndoList<'a> {
    undo_depth: u32,
    redo_depth: u32,
    undo: &'a [UndoStackEntry],
    redo: &'a [UndoStackEntry],
}

pub(crate) fn format_undo_list(info: &UndoInfo) -> String {
    let mut out = String::new();
    write_stack(&mut out, StackStep::Undo, info.undo_depth, &info.undo_stack);
    write_stack(&mut out, StackStep::Redo, info.redo_depth, &info.redo_stack);
    out
}

fn write_stack(out: &mut String, step: StackStep, depth: u32, entries: &[UndoStackEntry]) {
    let verb = step.verb();
    if depth == 0 {
        let _ = writeln!(out, "{verb}: nothing to {verb}");
        return;
    }
    let plural = if depth == 1 { "" } else { "s" };
    let _ = writeln!(out, "{verb}: {depth} step{plural}, newest first");
    for entry in entries {
        let _ = writeln!(
            out,
            "  {} (job {}): {}",
            escape_cli_controls(&entry.operation_label),
            entry.source_job_id.get(),
            entry_state(step, entry)
        );
    }
    let hidden = usize::try_from(depth)
        .unwrap_or(usize::MAX)
        .saturating_sub(entries.len());
    if hidden > 0 {
        let _ = writeln!(out, "  … and {hidden} more");
    }
}

fn entry_state(step: StackStep, entry: &UndoStackEntry) -> String {
    if entry.available {
        return "ready".to_owned();
    }
    match &entry.reason {
        Some(reason) => format!("cannot be {}: {}", step.done(), escape_cli_controls(reason)),
        None => format!("cannot be {}", step.done()),
    }
}
