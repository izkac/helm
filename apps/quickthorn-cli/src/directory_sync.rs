use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use clap::{Args, Subcommand};
use quickthorn_api::{
    Command, Query, QueryResult, SyncAction, SyncApplyArgs, SyncPlanStatus, SyncRowFilter,
    SyncSetActionArgs, SyncStartArgs, SyncStatus, SyncWindowAnswer, MAX_SYNC_WINDOW_ROWS,
};
use quickthorn_core::Workspace;
use quickthorn_vfs::VPath;
use serde::Serialize;

use crate::{
    describe_api_error, ephemeral_queue_dir, handle_command, handle_query, open_engine,
    open_workspace_pair, CliError, DispatchContext,
};

#[derive(Debug, Subcommand)]
pub enum SyncCommand {
    /// Scan both roots and print the plan digest and a bounded comparison window.
    Compare(SyncOptions),
    /// Apply the exact plan reviewed with the same roots, options and actions.
    Apply {
        #[command(flatten)]
        options: SyncOptions,
        #[arg(long)]
        plan_digest: String,
    },
}

#[derive(Debug, Args)]
pub struct SyncOptions {
    left: PathBuf,
    right: PathBuf,
    #[arg(long)]
    no_subdirs: bool,
    #[arg(long)]
    by_content: bool,
    #[arg(long)]
    ignore_date: bool,
    /// Mirror left to right. Right-only results can be deleted.
    #[arg(long)]
    asymmetric: bool,
    #[arg(long, default_value_t = 0)]
    timestamp_tolerance_secs: u64,
    /// Whole-basename wildcard.
    #[arg(long)]
    filter: Option<String>,
    /// Optional positive scan limit per side, before wildcard filtering.
    #[arg(long)]
    entry_limit: Option<u32>,
    /// Filter displayed rows before offset and len. The plan still covers all results.
    #[arg(long, default_value = "all", value_parser = ["all", "different", "issues"])]
    show: String,
    #[arg(long)]
    skip: Vec<String>,
    #[arg(long)]
    copy_left_to_right: Vec<String>,
    #[arg(long)]
    copy_right_to_left: Vec<String>,
    #[arg(long)]
    delete_right: Vec<String>,
    #[arg(long, default_value_t = 0)]
    offset: u64,
    #[arg(long, default_value_t = MAX_SYNC_WINDOW_ROWS)]
    len: u32,
    #[arg(long)]
    json: bool,
}

impl SyncCommand {
    pub(crate) fn run(self) -> Result<String, CliError> {
        let (options, approval) = match self {
            Self::Compare(options) => (options, None),
            Self::Apply {
                options,
                plan_digest,
            } => (options, Some(plan_digest)),
        };
        options.run(approval)
    }
}

impl SyncOptions {
    fn run(self, approval: Option<String>) -> Result<String, CliError> {
        let left = exact_absolute(&self.left)?;
        let right = exact_absolute(&self.right)?;
        let queue = approval
            .as_ref()
            .map(|_| ephemeral_queue_dir())
            .transpose()?;
        let (mut ws, ctx) = open_workspace_pair(&self.left)?;
        execute(
            &mut ws,
            &ctx,
            "sync.start",
            SyncStartArgs {
                left: Some(left.display().into()),
                right: Some(right.display().into()),
                subdirs: !self.no_subdirs,
                by_content: self.by_content,
                ignore_date: self.ignore_date,
                asymmetric: self.asymmetric,
                timestamp_tolerance_secs: self.timestamp_tolerance_secs,
                filter: self.filter,
                entry_limit: self.entry_limit,
            },
        )?;
        let show = match self.show.as_str() {
            "different" => SyncRowFilter::Different,
            "issues" => SyncRowFilter::Issues,
            _ => SyncRowFilter::All,
        };
        let range = (self.offset, self.len, show);
        wait(&mut ws, &ctx, (0, 0, show), |answer| {
            answer.status != SyncStatus::Scanning
        })?;
        let mut overrides = BTreeMap::new();
        for (paths, action) in [
            (self.skip, SyncAction::Skip),
            (self.copy_left_to_right, SyncAction::CopyLeftToRight),
            (self.copy_right_to_left, SyncAction::CopyRightToLeft),
            (self.delete_right, SyncAction::DeleteRight),
        ] {
            for relative_path in paths {
                if overrides
                    .insert(relative_path.clone(), action)
                    .is_some_and(|prior| prior != action)
                {
                    return Err(CliError::Msg(format!(
                        "Multiple actions were supplied for {relative_path}"
                    )));
                }
            }
        }
        for (relative_path, action) in overrides {
            execute(
                &mut ws,
                &ctx,
                "sync.set_action",
                SyncSetActionArgs {
                    relative_path,
                    action,
                },
            )?;
        }
        execute(&mut ws, &ctx, "sync.preview", ())?;
        let mut answer = wait(&mut ws, &ctx, range, |answer| {
            answer.plan_status != SyncPlanStatus::Preparing
        })?;
        if let (Some(plan_digest), Some(queue)) = (approval, queue.as_ref()) {
            let engine = open_engine(queue.path(), &ws, None)?;
            ws.attach_engine(Arc::new(engine));
            execute(&mut ws, &ctx, "sync.apply", SyncApplyArgs { plan_digest })?;
            answer = wait(&mut ws, &ctx, range, |answer| {
                answer.plan_status != SyncPlanStatus::Applying
            })?;
        }
        if self.json {
            serde_json::to_string_pretty(&answer).map_err(|error| CliError::Msg(error.to_string()))
        } else {
            Ok(format_window(&answer))
        }
    }
}

fn exact_absolute(path: &Path) -> Result<VPath, CliError> {
    let absolute = std::path::absolute(path).map_err(|error| CliError::Path(error.to_string()))?;
    if absolute.to_str().is_none() {
        return Err(CliError::Path(
            "Synchronization roots require Unicode paths".into(),
        ));
    }
    VPath::from_os_path(&absolute).map_err(|error| CliError::Path(error.to_string()))
}

fn execute(
    ws: &mut Workspace,
    ctx: &DispatchContext,
    id: &str,
    args: impl Serialize,
) -> Result<(), CliError> {
    let args = serde_json::to_value(args).map_err(|error| CliError::Msg(error.to_string()))?;
    handle_command(
        ws,
        &ctx.registry,
        Command::Execute {
            id: id.into(),
            args,
            binding_chord: None,
        },
    )
    .map(|_| ())
    .map_err(|error| CliError::Msg(describe_api_error(&error)))
}

fn wait(
    ws: &mut Workspace,
    ctx: &DispatchContext,
    (offset, len, show): (u64, u32, SyncRowFilter),
    finished: impl Fn(&SyncWindowAnswer) -> bool,
) -> Result<SyncWindowAnswer, CliError> {
    loop {
        let result = handle_query(
            Some(ws),
            &ctx.registry,
            &ctx.keymap,
            Query::SyncWindow { offset, len, show },
        )
        .map_err(|error| CliError::Msg(describe_api_error(&error)))?;
        let QueryResult::SyncWindow(answer) = result else {
            return Err(CliError::Msg("Unexpected synchronization result".into()));
        };
        if let Some(error) = answer.plan_error {
            let message = if answer.completed_jobs == 0 {
                error
            } else {
                format!(
                    "{} jobs completed before synchronization stopped. {error}",
                    answer.completed_jobs
                )
            };
            return Err(CliError::Msg(message));
        }
        if finished(&answer) {
            return Ok(answer);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn format_window(answer: &SyncWindowAnswer) -> String {
    use std::fmt::Write as _;

    let mut output = format!(
        "{:?}  {} ↔ {}\n",
        answer.status,
        answer.left.as_str(),
        answer.right.as_str()
    );
    for row in &answer.rows {
        let _ = writeln!(
            output,
            "{:?}  {:?}  {}",
            row.classification, row.action, row.relative_path
        );
        if let Some(issue) = &row.issue {
            let _ = writeln!(output, "  {issue}");
        }
    }
    if let Some(preview) = &answer.preview {
        let _ = writeln!(
            output,
            "{} copies, {} overwrites, {} deletions, {} new directories, {} bytes, {} unreadable",
            preview.copy_count,
            preview.overwrite_count,
            preview.delete_count,
            preview.create_directories,
            preview.known_bytes,
            preview.skipped_unreadable
        );
        if preview.permanent_delete_count != 0 {
            let _ = writeln!(
                output,
                "Permanently delete {} entries",
                preview.permanent_delete_count
            );
        }
        if let Some(reason) = &preview.blocked_reason {
            let _ = writeln!(output, "{reason}");
        }
        let _ = writeln!(output, "Plan digest {}", preview.plan_digest);
    }
    if answer.plan_status == SyncPlanStatus::Applied {
        let _ = writeln!(output, "{} jobs completed", answer.completed_jobs);
    }
    output
}
