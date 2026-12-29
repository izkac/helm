//! `quickthorn-cli trash-bin list|restore|purge|empty` (Task 4.3).
//!
//! Drives the exact same `quickthorn-core` Trash route, commands, and `quickthorn-ops`
//! engine that `quickthorn-desktop` and `quickthorn-tui` use (P2).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::{Subcommand, ValueEnum};
use quickthorn_api::{
    ApiError, ApiErrorKind, Command, ConflictPolicy, JobError, JobInfo, PaneSide, Query,
    QueryResult, TabId, TrashCapture, TrashEmptyArgs, TrashOpenArgs, TrashPlatformSupport,
    TrashPurgeArgs, TrashRestoreArgs, TrashRestoreToArgs, TrashRow, TrashSort, TrashSortField,
    TrashSourceState, TrashWindow, DEFAULT_TRASH_WINDOW_LEN,
};
use quickthorn_platform::trash::Trash;
use serde::Serialize;

use super::{wire_path, CliError, QueueArgs, QueueSession};

pub(super) const TRASH_READY_TIMEOUT: Duration = Duration::from_secs(60);

/// Sort column accepted by `quickthorn-cli trash-bin list --sort`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TrashSortArg {
    Name,
    OriginalLocation,
    DeletedAt,
    Size,
}

impl From<TrashSortArg> for TrashSortField {
    fn from(value: TrashSortArg) -> Self {
        match value {
            TrashSortArg::Name => Self::Name,
            TrashSortArg::OriginalLocation => Self::OriginalLocation,
            TrashSortArg::DeletedAt => Self::DeletedAt,
            TrashSortArg::Size => Self::Size,
        }
    }
}

/// Sort direction accepted by `quickthorn-cli trash-bin list --direction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TrashDirectionArg {
    Asc,
    Desc,
}

/// Collision policy accepted by `quickthorn-cli trash-bin restore --on-conflict`.
///
/// Overwrite is intentionally absent: Trash restore never overwrites existing files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TrashConflictArg {
    Skip,
    Rename,
    Fail,
}

impl From<TrashConflictArg> for ConflictPolicy {
    fn from(value: TrashConflictArg) -> Self {
        match value {
            TrashConflictArg::Skip => Self::Skip,
            TrashConflictArg::Rename => Self::Rename,
            TrashConflictArg::Fail => Self::Fail,
        }
    }
}

/// Subcommands under `quickthorn-cli trash-bin`.
#[derive(Subcommand, Debug)]
pub enum TrashBinAction {
    /// List items currently in the OS trash, with source status and truncation.
    List {
        /// Zero-based row offset in the sorted and filtered Trash view.
        #[arg(long, default_value_t = 0)]
        offset: u64,
        /// Maximum rows to return (0 = counts only; max 256).
        #[arg(long, default_value_t = DEFAULT_TRASH_WINDOW_LEN)]
        limit: u32,
        /// Sort column (`deleted-at`, `name`, `original-location`, `size`).
        #[arg(long, value_enum, default_value_t = TrashSortArg::DeletedAt)]
        sort: TrashSortArg,
        /// Sort direction (`asc` or `desc`; defaults to `desc` for `deleted-at` and `size`, `asc` for `name` and `original-location`).
        #[arg(long, value_enum)]
        direction: Option<TrashDirectionArg>,
        /// Case-insensitive substring filter matching name or original location.
        #[arg(long, default_value = "")]
        filter: String,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Optional queue directory (for symmetry with job subcommands).
        #[arg(long, value_name = "DIR")]
        queue: Option<PathBuf>,
    },
    /// Restore one or more Trash items by opaque key (never overwrites).
    Restore {
        /// Opaque item keys (`v1:...`) from `trash-bin list`.
        #[arg(required = true)]
        keys: Vec<String>,
        /// Optional local destination folder (defaults to each item's original path).
        #[arg(long, value_name = "FOLDER")]
        to: Option<PathBuf>,
        /// Collision policy when destination exists (`skip`, `rename`, or `fail`).
        #[arg(long, value_enum, default_value_t = TrashConflictArg::Fail)]
        on_conflict: TrashConflictArg,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        queue: QueueArgs,
    },
    /// Permanently delete one or more Trash items by opaque key (requires `--confirm`).
    Purge {
        /// Opaque item keys (`v1:...`) from `trash-bin list`.
        #[arg(required = true)]
        keys: Vec<String>,
        /// Required acknowledgement that permanent deletion cannot be undone.
        #[arg(long)]
        confirm: bool,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        queue: QueueArgs,
    },
    /// Permanently delete every listed Trash item (requires `--confirm`, or `--dry-run`).
    Empty {
        /// Required acknowledgement that emptying Trash cannot be undone.
        #[arg(long)]
        confirm: bool,
        /// Report item count and a bounded sample without deleting anything.
        #[arg(long)]
        dry_run: bool,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        queue: QueueArgs,
    },
}

#[derive(Debug, Serialize)]
struct TrashJobReport {
    job: u64,
    waited: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<quickthorn_api::JobState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skipped: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recreated_parents: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    errors: Vec<JobError>,
}

#[derive(Debug, Serialize)]
struct TrashEmptyDryRunReport {
    dry_run: bool,
    total: u64,
    truncated: bool,
    total_seen: u64,
    sources: Vec<quickthorn_api::TrashSourceStatus>,
    support: TrashPlatformSupport,
    sample: Vec<TrashRow>,
}

fn map_error_for_output(err: CliError, json: bool) -> CliError {
    if !json {
        return err;
    }
    match err {
        CliError::Json(serialized) => CliError::Json(serialized),
        CliError::Api(api) => {
            let wire = ApiError {
                kind: api.kind.clone(),
                target: api.target.clone(),
                reason: api.reason.clone(),
                action: api.action.clone(),
            };
            match serde_json::to_string_pretty(&wire) {
                Ok(serialized) => CliError::Json(serialized),
                Err(_) => CliError::Api(api),
            }
        }
        other => {
            let api = ApiError {
                kind: ApiErrorKind::InvalidArguments,
                target: None,
                reason: other.to_string(),
                action: None,
            };
            match serde_json::to_string_pretty(&api) {
                Ok(serialized) => CliError::Json(serialized),
                Err(_) => other,
            }
        }
    }
}

fn open_trash_session(session: &mut QueueSession) -> Result<(PaneSide, TabId), CliError> {
    session.send(Command::Execute {
        id: "trash.open".into(),
        args: serde_json::to_value(TrashOpenArgs {
            pane: Some(PaneSide::Left),
        })
        .map_err(|e| CliError::Msg(e.to_string()))?,
        binding_chord: None,
    })?;
    let tab = match session.ask(Query::Workspace)? {
        QueryResult::Workspace(snap) => snap.left.active_tab,
        other => {
            return Err(CliError::Msg(format!(
                "unexpected Workspace query result: {other:?}"
            )));
        }
    };
    let ready = session
        .ws
        .wait_trash_ready(tab, TRASH_READY_TIMEOUT)
        .map_err(CliError::Core)?;
    if !ready {
        return Err(CliError::Msg(
            "timed out waiting for trash inventory enumeration".into(),
        ));
    }
    Ok((PaneSide::Left, tab))
}

fn query_window(
    session: &mut QueueSession,
    pane: PaneSide,
    tab: TabId,
    offset: u64,
    len: u32,
    sort: Option<TrashSort>,
    filter: Option<String>,
) -> Result<TrashWindow, CliError> {
    match session.ask(Query::TrashWindow {
        pane,
        tab,
        offset,
        len,
        sort,
        filter,
    })? {
        QueryResult::TrashWindow(window) => Ok(window),
        other => Err(CliError::Msg(format!(
            "unexpected TrashWindow query result: {other:?}"
        ))),
    }
}

fn select_keys(
    session: &mut QueueSession,
    pane: PaneSide,
    tab: TabId,
    keys: &[String],
) -> Result<TrashCapture, CliError> {
    let mut seen = HashSet::with_capacity(keys.len());
    let mut unique_keys = Vec::with_capacity(keys.len());
    for key in keys {
        if seen.insert(key.as_str()) {
            unique_keys.push(key.clone());
        }
    }
    session.send(Command::ClearTrashSelection { pane, tab })?;
    let mut expected_selected = 0u64;
    for key in unique_keys {
        session.send(Command::ToggleTrashSelect {
            pane,
            tab,
            key: key.clone(),
        })?;
        expected_selected += 1;
        let check = query_window(session, pane, tab, 0, 0, None, None)?;
        if check.selected_count != expected_selected {
            return Err(CliError::Api(
                ApiError {
                    kind: ApiErrorKind::InvalidArguments,
                    target: Some(key),
                    reason: "trash item key was not found in the current trash inventory".into(),
                    action: Some(
                        "run `quickthorn-cli trash-bin list --json` to read current keys".into(),
                    ),
                }
                .into(),
            ));
        }
    }
    let final_win = query_window(session, pane, tab, 0, 0, None, None)?;
    Ok(TrashCapture {
        pane: final_win.pane,
        tab: final_win.tab,
        inventory_generation: final_win.generation,
        selection_revision: final_win.selection_revision,
    })
}

fn execute_trash_job(
    session: &mut QueueSession,
    cmd_id: &str,
    args: serde_json::Value,
    wait: bool,
    json: bool,
) -> Result<String, CliError> {
    let events = wait.then(|| session.ws.subscribe());
    let queued = session.send(Command::Execute {
        id: cmd_id.into(),
        args,
        binding_chord: None,
    })?;
    let job_id = match queued {
        Some(QueryResult::JobQueued(id)) => id,
        other => {
            return Err(CliError::Msg(format!(
                "{cmd_id} did not return a queued job id (got {other:?})"
            )));
        }
    };

    if !wait {
        if json {
            let report = TrashJobReport {
                job: job_id.get(),
                waited: false,
                state: None,
                skipped: None,
                failure_count: None,
                recreated_parents: Vec::new(),
                errors: Vec::new(),
            };
            return serde_json::to_string_pretty(&report).map_err(|e| CliError::Msg(e.to_string()));
        }
        return Ok(format!("queued {job_id}"));
    }

    let settle_res = if let Some(events) = events {
        session.settle_with_events(job_id, events, true)
    } else {
        session.settle(job_id)
    };
    let info: JobInfo = session.job(job_id)?;
    let errors = if info.failure_count > 0 {
        match session.ask(Query::JobErrors {
            job: job_id,
            offset: 0,
            len: 20,
        })? {
            QueryResult::JobErrors(win) => win.errors,
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };

    if json {
        let report = TrashJobReport {
            job: job_id.get(),
            waited: true,
            state: Some(info.state),
            skipped: Some(info.skipped),
            failure_count: Some(info.failure_count),
            recreated_parents: info.recreated_parents.clone(),
            errors,
        };
        let rendered =
            serde_json::to_string_pretty(&report).map_err(|e| CliError::Msg(e.to_string()))?;
        return match settle_res {
            Ok(()) => Ok(rendered),
            Err(_) => Err(CliError::Json(rendered)),
        };
    }

    settle_res?;
    let mut lines = vec![format!(
        "{job_id}: {:?} (skipped: {}, failures: {})",
        info.state, info.skipped, info.failure_count
    )];
    if !info.recreated_parents.is_empty() {
        lines.push(format!(
            "recreated parents: {}",
            info.recreated_parents.join(", ")
        ));
    }
    Ok(lines.join("\n"))
}

fn render_window_text(window: &TrashWindow) -> String {
    let mut out = Vec::new();
    match &window.support {
        TrashPlatformSupport::Unsupported {
            reason,
            can_open_os_trash,
        } => {
            out.push(format!("Trash unsupported: {reason}"));
            if *can_open_os_trash {
                out.push("Hint: open the OS trash in your system file manager.".to_owned());
            }
            return out.join("\n");
        }
        TrashPlatformSupport::Supported => {}
    }

    out.push(format!(
        "trash: {} item(s) ({} matching filter){}",
        window.total,
        window.filtered_total,
        if window.truncated {
            format!(" [TRUNCATED: {} seen]", window.total_seen)
        } else {
            String::new()
        }
    ));
    for src in &window.sources {
        let state_label = match src.state {
            TrashSourceState::Complete => "complete",
            TrashSourceState::Partial => "partial",
            TrashSourceState::TimedOut => "timed-out",
            TrashSourceState::Unreadable => "unreadable",
            TrashSourceState::NotChecked => "not-checked",
        };
        let mut line = format!("source [{}]: {} ({state_label})", src.id, src.label);
        if let Some(detail) = &src.detail {
            line.push_str(&format!(" - {detail}"));
        }
        if src.orphan_info_count > 0 || src.malformed_count > 0 {
            line.push_str(&format!(
                " (orphan_info={}, malformed={})",
                src.orphan_info_count, src.malformed_count
            ));
        }
        out.push(line);
    }
    for row in &window.rows {
        let origin = row.original_location.as_deref().unwrap_or("<unknown>");
        let deleted = row
            .deleted_at_secs
            .map(|s| s.to_string())
            .unwrap_or_else(|| "-".to_owned());
        let size = row
            .size_bytes
            .map(|s| s.to_string())
            .unwrap_or_else(|| "-".to_owned());
        out.push(format!(
            "{}\t{}\t{}\t{}\t{}",
            row.key, row.name, origin, deleted, size
        ));
    }
    out.join("\n")
}

/// Run `quickthorn-cli trash-bin` against the production OS trash backend.
pub fn run_trash_bin(action: TrashBinAction) -> Result<String, CliError> {
    run_trash_bin_inner(action, None)
}

/// Run `quickthorn-cli trash-bin` against an injected `Trash` backend (FakeTrash tests).
pub fn run_trash_bin_with_trash(
    action: TrashBinAction,
    trash: Arc<dyn Trash>,
) -> Result<String, CliError> {
    run_trash_bin_inner(action, Some(trash))
}

fn run_trash_bin_inner(
    action: TrashBinAction,
    trash: Option<Arc<dyn Trash>>,
) -> Result<String, CliError> {
    let json = match &action {
        TrashBinAction::List { json, .. }
        | TrashBinAction::Restore { json, .. }
        | TrashBinAction::Purge { json, .. }
        | TrashBinAction::Empty { json, .. } => *json,
    };

    let result = run_trash_bin_core(action, trash);
    result.map_err(|err| map_error_for_output(err, json))
}

fn run_trash_bin_core(
    action: TrashBinAction,
    trash: Option<Arc<dyn Trash>>,
) -> Result<String, CliError> {
    match action {
        TrashBinAction::List {
            offset,
            limit,
            sort,
            direction,
            filter,
            json,
            queue,
        } => {
            let mut session = match trash {
                Some(t) => QueueSession::open_with_trash(queue.as_deref(), t)?,
                None => QueueSession::open(queue.as_deref())?,
            };
            let (pane, tab) = open_trash_session(&mut session)?;
            let field: TrashSortField = sort.into();
            let descending = match direction {
                Some(TrashDirectionArg::Asc) => false,
                Some(TrashDirectionArg::Desc) => true,
                None => matches!(field, TrashSortField::DeletedAt | TrashSortField::Size),
            };
            let trash_sort = TrashSort { field, descending };
            let window = query_window(
                &mut session,
                pane,
                tab,
                offset,
                limit,
                Some(trash_sort),
                Some(filter),
            )?;
            if json {
                serde_json::to_string_pretty(&window).map_err(|e| CliError::Msg(e.to_string()))
            } else {
                Ok(render_window_text(&window))
            }
        }
        TrashBinAction::Restore {
            keys,
            to,
            on_conflict,
            json,
            queue,
        } => {
            let opts = queue.options();
            let mut session = match trash {
                Some(t) => QueueSession::open_with_trash(opts.location, t)?,
                None => QueueSession::open(opts.location)?,
            };
            let (pane, tab) = open_trash_session(&mut session)?;
            let capture = select_keys(&mut session, pane, tab, &keys)?;
            let policy: ConflictPolicy = on_conflict.into();
            match to {
                Some(dest_path) => {
                    let destination = wire_path(&dest_path)?;
                    let args = serde_json::to_value(TrashRestoreToArgs {
                        capture,
                        destination: Some(destination),
                        conflict_policy: Some(policy),
                    })
                    .map_err(|e| CliError::Msg(e.to_string()))?;
                    execute_trash_job(&mut session, "trash.restore_to", args, opts.waits(), json)
                }
                None => {
                    let args = serde_json::to_value(TrashRestoreArgs {
                        capture,
                        conflict_policy: Some(policy),
                    })
                    .map_err(|e| CliError::Msg(e.to_string()))?;
                    execute_trash_job(&mut session, "trash.restore", args, opts.waits(), json)
                }
            }
        }
        TrashBinAction::Purge {
            keys,
            confirm,
            json,
            queue,
        } => {
            let opts = queue.options();
            let mut session = match trash {
                Some(t) => QueueSession::open_with_trash(opts.location, t)?,
                None => QueueSession::open(opts.location)?,
            };
            let (pane, tab) = open_trash_session(&mut session)?;
            let capture = select_keys(&mut session, pane, tab, &keys)?;
            let args = serde_json::to_value(TrashPurgeArgs {
                capture,
                confirmed: confirm,
            })
            .map_err(|e| CliError::Msg(e.to_string()))?;
            execute_trash_job(&mut session, "trash.purge", args, opts.waits(), json)
        }
        TrashBinAction::Empty {
            confirm,
            dry_run,
            json,
            queue,
        } => {
            let opts = queue.options();
            let mut session = match trash {
                Some(t) => QueueSession::open_with_trash(opts.location, t)?,
                None => QueueSession::open(opts.location)?,
            };
            let (pane, tab) = open_trash_session(&mut session)?;
            if dry_run {
                let win = query_window(
                    &mut session,
                    pane,
                    tab,
                    0,
                    DEFAULT_TRASH_WINDOW_LEN,
                    None,
                    None,
                )?;
                if json {
                    let report = TrashEmptyDryRunReport {
                        dry_run: true,
                        total: win.total,
                        truncated: win.truncated,
                        total_seen: win.total_seen,
                        sources: win.sources,
                        support: win.support,
                        sample: win.rows,
                    };
                    return serde_json::to_string_pretty(&report)
                        .map_err(|e| CliError::Msg(e.to_string()));
                }
                let mut lines = vec![format!(
                    "dry-run: would permanently delete {} item(s){}",
                    win.total,
                    if win.truncated {
                        format!(
                            " [TRUNCATED: {} seen — confirmed empty would refuse]",
                            win.total_seen
                        )
                    } else {
                        String::new()
                    }
                )];
                for row in &win.rows {
                    lines.push(format!("  {} ({})", row.name, row.key));
                }
                return Ok(lines.join("\n"));
            }
            let win = query_window(&mut session, pane, tab, 0, 0, None, None)?;
            let capture = TrashCapture {
                pane: win.pane,
                tab: win.tab,
                inventory_generation: win.generation,
                selection_revision: win.selection_revision,
            };
            let args = serde_json::to_value(TrashEmptyArgs {
                capture,
                confirmed: confirm,
            })
            .map_err(|e| CliError::Msg(e.to_string()))?;
            execute_trash_job(&mut session, "trash.empty", args, opts.waits(), json)
        }
    }
}
