//! Headless CLI surface for user-owned `commands.toml` (`quickthorn-cli user-commands`).
//!
//! Drives the exact same core `Query::UserCommands` and `Command::RunUserCommand`
//! contract that Desktop and TUI frontends use (P2 proof).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Subcommand;
use quickthorn_api::{Command, Query, QueryResult, UserCommandRunOutcome, UserCommandRunRequest};
use quickthorn_core::{handle_command, handle_query};
use quickthorn_platform::drives::DriveCache;

use crate::{
    open_settings_workspace, open_workspace_pair_with_drives, settings_store_from_flag, CliError,
};

/// `quickthorn-cli user-commands` subcommands.
#[derive(Debug, Subcommand)]
pub enum UserCommandsAction {
    /// List saved user commands from your user-owned `commands.toml`.
    List {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Settings TOML path (used to locate sibling `commands.toml`).
        #[arg(long)]
        store: Option<PathBuf>,
    },
    /// Validate `commands.toml` without executing any command.
    Validate {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Settings TOML path (used to locate sibling `commands.toml`).
        #[arg(long)]
        store: Option<PathBuf>,
    },
    /// Resolve, validate, and run a saved user command by ID.
    Run {
        /// Stable user command ID from `commands.toml`.
        id: String,
        /// Active working directory (defaults to the current directory).
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Optional entry filename in `--dir` to focus before expanding `{cursor_*}`.
        #[arg(long)]
        cursor: Option<String>,
        /// Resolve and validate without spawning any process or writing temp files.
        #[arg(long)]
        dry_run: bool,
        /// Confirm execution of commands configured with `confirm = true`.
        #[arg(long)]
        confirm: bool,
        /// Print machine-readable JSON (refusals print JSON to stderr).
        #[arg(long)]
        json: bool,
        /// Settings TOML path (used to locate sibling `commands.toml`).
        #[arg(long)]
        store: Option<PathBuf>,
    },
}

pub(super) fn run_user_commands(action: UserCommandsAction) -> Result<(), CliError> {
    match action {
        UserCommandsAction::List { json, store } => {
            let (mut ws, ctx, _root) = open_settings_workspace(store)?;
            let QueryResult::UserCommands(snap) = handle_query(
                Some(&mut ws),
                &ctx.registry,
                &ctx.keymap,
                Query::UserCommands,
            )
            .map_err(|error| CliError::api_output(error, json))?
            else {
                return Err(CliError::Msg(
                    "Query::UserCommands returned an unexpected result".to_owned(),
                ));
            };
            if json {
                let text = serde_json::to_string_pretty(&snap)
                    .map_err(|err| CliError::Msg(format!("json encode failed: {err}")))?;
                println!("{text}");
            } else {
                if let Some(err) = &snap.load_error {
                    println!("load_error: {err}");
                }
                for cmd in &snap.commands {
                    println!(
                        "{}\t{}\t{}\t{}{}",
                        cmd.id,
                        cmd.run_mode.as_str(),
                        cmd.program,
                        cmd.title,
                        if cmd.pinned { " [pinned]" } else { "" }
                    );
                }
            }
            Ok(())
        }
        UserCommandsAction::Validate { json, store } => {
            let (mut ws, ctx, _root) = open_settings_workspace(store)?;
            let QueryResult::UserCommands(snap) = handle_query(
                Some(&mut ws),
                &ctx.registry,
                &ctx.keymap,
                Query::UserCommands,
            )
            .map_err(|error| CliError::api_output(error, json))?
            else {
                return Err(CliError::Msg(
                    "Query::UserCommands returned an unexpected result".to_owned(),
                ));
            };
            if let Some(err) = snap.load_error {
                if json {
                    let payload = serde_json::json!({
                        "valid": false,
                        "error": err,
                        "path": snap.path,
                    });
                    eprintln!(
                        "{}",
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| err.clone())
                    );
                }
                return Err(CliError::Msg(err));
            }
            if json {
                let payload = serde_json::json!({
                    "valid": true,
                    "count": snap.commands.len(),
                    "path": snap.path,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload)
                        .map_err(|err| CliError::Msg(format!("json encode failed: {err}")))?
                );
            } else {
                println!("commands.toml valid ({} command(s))", snap.commands.len());
            }
            Ok(())
        }
        UserCommandsAction::Run {
            id,
            dir,
            cursor,
            dry_run,
            confirm,
            json,
            store,
        } => {
            let target_dir = match dir {
                Some(path) => path,
                None => std::env::current_dir().map_err(|err| {
                    CliError::Msg(format!("cannot read current directory: {err}"))
                })?,
            };
            let settings_store = settings_store_from_flag(store)?;
            let (mut ws, ctx) = open_workspace_pair_with_drives(
                &target_dir,
                DriveCache::native(),
                Some(&settings_store),
            )?;
            ws.set_settings_store(settings_store);

            // Wait briefly for initial directory enumeration so cursor lookup sees entries.
            let tab_id =
                match handle_query(Some(&mut ws), &ctx.registry, &ctx.keymap, Query::Workspace)
                    .map_err(|error| CliError::api_output(error, json))?
                {
                    QueryResult::Workspace(snap) => snap.left.active_tab,
                    _ => {
                        return Err(CliError::Msg(
                            "unexpected workspace query result".to_owned(),
                        ));
                    }
                };
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut rows = Vec::new();
            while Instant::now() < deadline {
                if let Ok(QueryResult::Window(window)) = handle_query(
                    Some(&mut ws),
                    &ctx.registry,
                    &ctx.keymap,
                    Query::ListWindow {
                        tab: tab_id,
                        offset: 0,
                        len: 500,
                    },
                ) {
                    rows = window.rows;
                    if window.complete {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if let Some(target_name) = cursor {
                let idx = rows
                    .iter()
                    .position(|r| r.name == target_name)
                    .ok_or_else(|| {
                        CliError::Msg(format!(
                            "cursor entry `{target_name}` not found in {}",
                            target_dir.display()
                        ))
                    })?;
                let _ = handle_command(
                    &mut ws,
                    &ctx.registry,
                    Command::Execute {
                        id: "cursor.to".to_owned(),
                        args: serde_json::json!({ "index": idx }),
                        binding_chord: None,
                    },
                )
                .map_err(|error| CliError::api_output(error, json))?;
            }

            let outcome = handle_command(
                &mut ws,
                &ctx.registry,
                Command::RunUserCommand(Box::new(UserCommandRunRequest {
                    id,
                    scope: None,
                    dry_run,
                    confirmed: confirm,
                })),
            )
            .map_err(|error| CliError::api_output(error, json))?;

            let Some(QueryResult::UserCommandOutcome(outcome)) = outcome else {
                return Err(CliError::Msg(
                    "user-commands run returned an unexpected core result".to_owned(),
                ));
            };

            if json {
                let text = serde_json::to_string_pretty(&outcome)
                    .map_err(|err| CliError::Msg(format!("json encode failed: {err}")))?;
                println!("{text}");
            } else {
                match *outcome {
                    UserCommandRunOutcome::DryRun { plan } => {
                        println!(
                            "{} [dry-run]: {} {}",
                            plan.id,
                            plan.program,
                            plan.args.join(" ")
                        );
                    }
                    UserCommandRunOutcome::ConfirmationRequired { plan } => {
                        println!(
                            "confirmation required for `{}` ({} {}). Re-run with --confirm.",
                            plan.id,
                            plan.program,
                            plan.args.join(" ")
                        );
                    }
                    UserCommandRunOutcome::LaunchedDetached { plan } => {
                        println!("launched detached: {} ({})", plan.id, plan.program);
                    }
                    UserCommandRunOutcome::LaunchedTerminal { plan } => {
                        println!("launched in terminal: {} ({})", plan.id, plan.program);
                    }
                    UserCommandRunOutcome::StartedCapture { plan, run_id } => {
                        println!(
                            "started capture run #{}: {} ({})",
                            run_id.get(),
                            plan.id,
                            plan.program
                        );
                    }
                }
            }
            Ok(())
        }
    }
}
