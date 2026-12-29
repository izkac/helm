//! Headless CLI surface for external VCS quick actions (`quickthorn-cli vcs run`).
//!
//! Drives the exact same core target validation, gating checks, and Tortoise
//! argv builder (`Command::RunVcsQuickAction`) that desktop and TUI frontends use.

use std::path::PathBuf;

use clap::{Subcommand, ValueEnum};
use quickthorn_api::{
    Command, QueryResult, VcsQuickActionKind, VcsQuickActionProvider, VcsQuickActionRequest,
};
use quickthorn_core::handle_command;

use crate::{open_settings_workspace, CliError};

/// External VCS provider for `quickthorn-cli vcs run`.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliVcsProvider {
    Git,
    Svn,
}

impl From<CliVcsProvider> for VcsQuickActionProvider {
    fn from(value: CliVcsProvider) -> Self {
        match value {
            CliVcsProvider::Git => Self::Git,
            CliVcsProvider::Svn => Self::Svn,
        }
    }
}

/// Supported external VCS quick actions for `quickthorn-cli vcs run`.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliVcsAction {
    Commit,
    Pull,
    Push,
    Update,
    Log,
    Diff,
    Revert,
    Fetch,
    Add,
    Lock,
    Unlock,
}

impl From<CliVcsAction> for VcsQuickActionKind {
    fn from(value: CliVcsAction) -> Self {
        match value {
            CliVcsAction::Commit => Self::Commit,
            CliVcsAction::Pull => Self::Pull,
            CliVcsAction::Push => Self::Push,
            CliVcsAction::Update => Self::Update,
            CliVcsAction::Log => Self::Log,
            CliVcsAction::Diff => Self::Diff,
            CliVcsAction::Revert => Self::Revert,
            CliVcsAction::Fetch => Self::Fetch,
            CliVcsAction::Add => Self::Add,
            CliVcsAction::Lock => Self::Lock,
            CliVcsAction::Unlock => Self::Unlock,
        }
    }
}

/// `quickthorn-cli vcs` subcommands.
#[derive(Debug, Subcommand)]
pub enum VcsAction {
    /// Resolve, validate, and optionally launch an external VCS quick action.
    Run {
        /// Version control provider (`git` or `svn`).
        #[arg(value_enum)]
        provider: CliVcsProvider,
        /// Quick action to run (e.g. `commit`, `pull`, `push`, `update`, `log`, `diff`).
        #[arg(value_enum)]
        action: CliVcsAction,
        /// Target file or folder paths (defaults to the current working directory).
        paths: Vec<PathBuf>,
        /// Resolve and validate without launching the external VCS client.
        #[arg(long)]
        dry_run: bool,
        /// Print machine-readable JSON (refusals print JSON to stderr).
        #[arg(long)]
        json: bool,
        /// Settings TOML path (defaults to `data_dir()/settings.toml`).
        #[arg(long)]
        store: Option<PathBuf>,
    },
}

pub(super) fn run_vcs(action: VcsAction) -> Result<(), CliError> {
    match action {
        VcsAction::Run {
            provider,
            action,
            paths,
            dry_run,
            json,
            store,
        } => {
            let (mut ws, ctx, _root) = open_settings_workspace(store)?;
            let resolved_paths: Vec<String> = if paths.is_empty() {
                let cwd = std::env::current_dir().map_err(|err| {
                    CliError::Msg(format!("cannot read current directory: {err}"))
                })?;
                vec![crate::exact_os_text(cwd.as_os_str())?]
            } else {
                paths
                    .iter()
                    .map(|path| crate::exact_os_text(path.as_os_str()))
                    .collect::<Result<_, _>>()?
            };

            let cmd = Command::RunVcsQuickAction(Box::new(VcsQuickActionRequest {
                provider: provider.into(),
                action: action.into(),
                scope: None,
                paths: resolved_paths,
                dry_run,
            }));
            let outcome = handle_command(&mut ws, &ctx.registry, cmd)
                .map_err(|error| CliError::api_output(error, json))?;

            let Some(QueryResult::VcsQuickActionOutcome(plan)) = outcome else {
                return Err(CliError::Msg(
                    "vcs run returned an unexpected core result".to_owned(),
                ));
            };

            if json {
                let text = serde_json::to_string_pretty(&plan)
                    .map_err(|err| CliError::Msg(format!("json encode failed: {err}")))?;
                println!("{text}");
            } else {
                println!(
                    "{} {} ({}){}",
                    plan.provider.as_str(),
                    plan.action.as_str(),
                    plan.client,
                    if plan.dry_run { " [dry-run]" } else { "" }
                );
                println!("executable: {}", plan.executable);
                println!("args: {}", plan.args.join(" "));
                if let Some(cwd) = &plan.cwd {
                    println!("cwd: {cwd}");
                }
            }
            Ok(())
        }
    }
}
