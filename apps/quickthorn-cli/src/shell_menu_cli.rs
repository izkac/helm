//! Headless CLI surface for native OS shell context menus (`quickthorn-cli shell-menu`).
//!
//! Exercises the same validated [`ShellMenuRequest`] and isolated
//! [`ShellMenuHost`] worker process (`--quickthorn-shell-menu-worker`) that
//! `quickthorn-desktop` uses, giving a headless P2 proof of listing and running real
//! shell verbs without a GUI popup.

use std::path::PathBuf;

use clap::Subcommand;
use quickthorn_platform::shell_menu::{
    OsShellMenu, ShellMenuHost, ShellMenuOutcome, ShellMenuRequest, ShellMenuService, Support,
};

use crate::CliError;

/// `quickthorn-cli shell-menu` subcommands.
#[derive(Debug, Subcommand)]
pub enum ShellMenuAction {
    /// List top-level native OS context menu items for one or more local paths
    /// (or a folder background with `--folder`).
    List {
        /// Local or UNC paths to inspect (all items must share one parent folder
        /// unless `--folder` is passed with a single directory path).
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Inspect the folder background menu rather than item selection.
        #[arg(long)]
        folder: bool,
        /// Include extended shell verbs (equivalent to holding Shift).
        #[arg(long)]
        extended: bool,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Invoke one canonical shell context menu verb (e.g. a third-party shell
    /// extension verb) against local paths via the isolated worker.
    Run {
        /// Canonical verb name to invoke.
        #[arg(long)]
        verb: String,
        /// Local or UNC paths to act on.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Target the folder background menu rather than item selection.
        #[arg(long)]
        folder: bool,
        /// Include extended shell verbs while resolving `--verb`.
        #[arg(long)]
        extended: bool,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

fn build_request(paths: Vec<PathBuf>, folder: bool) -> Result<ShellMenuRequest, CliError> {
    if folder {
        if paths.len() != 1 {
            return Err(CliError::Msg(
                "--folder requires exactly one directory path".to_owned(),
            ));
        }
        let dir = paths
            .into_iter()
            .next()
            .ok_or_else(|| CliError::Msg("--folder requires a directory path".to_owned()))?;
        ShellMenuRequest::folder_background(dir).map_err(|err| CliError::Msg(err.to_string()))
    } else {
        ShellMenuRequest::items(paths).map_err(|err| CliError::Msg(err.to_string()))
    }
}

pub fn run_shell_menu(action: ShellMenuAction) -> Result<(), CliError> {
    if let Support::Unavailable(reason) = OsShellMenu.support() {
        return Err(CliError::Msg(reason));
    }
    let host = ShellMenuHost::new();
    match action {
        ShellMenuAction::List {
            paths,
            folder,
            extended,
            json,
        } => {
            let request = build_request(paths, folder)?;
            let items = host
                .list_items(&request, extended)
                .map_err(|err| CliError::Msg(err.to_string()))?;
            if json {
                let text = serde_json::to_string_pretty(&items)
                    .map_err(|err| CliError::Msg(format!("json encode failed: {err}")))?;
                println!("{text}");
            } else {
                for item in &items {
                    let verb = item.verb.as_deref().unwrap_or("-");
                    let kind = if item.is_submenu { "submenu" } else { "item" };
                    println!("{}\t{}\t{}\t{}", item.id, kind, verb, item.label);
                }
            }
            Ok(())
        }
        ShellMenuAction::Run {
            verb,
            paths,
            folder,
            extended,
            json,
        } => {
            let request = build_request(paths, folder)?;
            let outcome = host
                .invoke_verb(&request, &verb, extended)
                .map_err(|err| CliError::Msg(err.to_string()))?;
            if json {
                let text = serde_json::to_string_pretty(&outcome)
                    .map_err(|err| CliError::Msg(format!("json encode failed: {err}")))?;
                println!("{text}");
            } else {
                match outcome {
                    ShellMenuOutcome::Invoked { verb } => {
                        println!("invoked: {}", verb.as_deref().unwrap_or("(unnamed)"));
                    }
                    ShellMenuOutcome::DelegateToQuickthorn { verb } => {
                        println!("delegate-to-quickthorn: {verb:?}");
                    }
                    ShellMenuOutcome::QuickthornAction { id } => {
                        println!("quickthorn-action: {id}");
                    }
                    ShellMenuOutcome::Cancelled => {
                        println!("cancelled");
                    }
                }
            }
            Ok(())
        }
    }
}
