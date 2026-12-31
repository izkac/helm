//! `quickthorn-cli updates check`: the desktop's update check, without a window.

use clap::Subcommand;
use quickthorn_core::updates::{fetch_latest, UpdateError, UpdateStatus};

use crate::CliError;

#[derive(Debug, Subcommand)]
pub enum UpdatesAction {
    /// Ask GitHub now, whatever `updates.check` says. Nothing is downloaded,
    /// installed or remembered.
    Check {
        /// Print one JSON record.
        #[arg(long)]
        json: bool,
    },
}

pub fn run(action: UpdatesAction) -> Result<(), CliError> {
    let UpdatesAction::Check { json } = action;
    let status = check().map_err(|error| CliError::Msg(error.to_string()))?;
    if json {
        let record = serde_json::to_string(&status).map_err(|e| CliError::Json(e.to_string()))?;
        println!("{record}");
    } else if status.available {
        println!(
            "Quickthorn {} is available. You have {}.\n{}",
            status.latest, status.current, status.url
        );
    } else {
        println!(
            "Quickthorn {} is up to date. The latest release is {}.",
            status.current, status.latest
        );
    }
    Ok(())
}

fn check() -> Result<UpdateStatus, UpdateError> {
    let current = env!("CARGO_PKG_VERSION").parse()?;
    Ok(UpdateStatus::new(current, fetch_latest()?))
}
