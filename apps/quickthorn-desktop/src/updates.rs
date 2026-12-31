//! Update-check IPC (ADR-0228). `quickthorn_core::updates` decides; the network
//! wait runs on a worker, outside the workspace lock.

use std::time::SystemTime;

use quickthorn_api::{Query, QueryResult};
use quickthorn_core::updates::{
    fetch_latest, UpdateChecks, UpdateError, UpdateStatus, Version, FEED_ENV,
};
use quickthorn_platform::opener::{OsSystemOpener, SystemOpener};
use tauri::State;

use crate::{acceptance, bridge, ShellState};

fn current() -> Result<Version, UpdateError> {
    env!("CARGO_PKG_VERSION").parse()
}

/// Its memory lives next to the settings file, so a private settings file
/// keeps a private memory. `None` when there is no settings store.
fn checks(shell: &ShellState) -> Option<UpdateChecks> {
    Some(UpdateChecks::beside(
        &shell.settings_path()?,
        current().ok()?,
    ))
}

/// The user's choice. Settings that cannot be read may well say no.
fn wanted(shell: &ShellState) -> bool {
    matches!(
        bridge::ask(shell, Query::Settings),
        Ok(QueryResult::Settings(settings)) if settings.updates.check
    )
}

/// Automated runs never contact GitHub on their own.
fn attended() -> bool {
    acceptance::autorun_mode() == acceptance::AutorunMode::Off
        && (!cfg!(feature = "e2e-testing") || std::env::var_os(FEED_ENV).is_some())
}

async fn on_worker<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| format!("The update check stopped: {error}"))
}

/// The check nobody asked for: a newer version worth showing, or nothing.
#[tauri::command]
pub async fn update_check_automatic(
    state: State<'_, ShellState>,
) -> Result<Option<UpdateStatus>, String> {
    if !attended() {
        return Ok(None);
    }
    let Some(checks) = checks(&state) else {
        return Ok(None);
    };
    let enabled = wanted(&state);
    on_worker(move || checks.automatic(enabled, SystemTime::now(), fetch_latest)).await
}

/// Check for Updates: always asks, whatever the setting says.
#[tauri::command]
pub async fn update_check(state: State<'_, ShellState>) -> Result<UpdateStatus, String> {
    let checks = checks(&state);
    on_worker(move || match checks {
        Some(checks) => checks.on_request(SystemTime::now(), fetch_latest),
        None => Ok(UpdateStatus::new(current()?, fetch_latest()?)),
    })
    .await?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn update_skip(state: State<'_, ShellState>, version: String) -> Result<(), String> {
    checks(&state)
        .ok_or("The skipped version cannot be saved without a settings folder.")?
        .skip(&version)
        .map_err(|error| error.to_string())
}

/// Open the release page of `version` in the web browser. The address is built
/// here, so the webview can only ever open a Quickthorn release.
#[tauri::command]
pub async fn update_open_release(version: String) -> Result<(), String> {
    open_release(&OsSystemOpener, &version)
}

fn open_release(opener: &dyn SystemOpener, version: &str) -> Result<(), String> {
    let version: Version = version
        .parse()
        .map_err(|error: UpdateError| error.to_string())?;
    opener
        .open_url(&version.page())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_platform::opener::FakeOpener;

    #[test]
    fn only_a_release_page_can_be_opened() {
        let opener = FakeOpener::new();
        assert!(open_release(&opener, "0.9.4/../../elsewhere").is_err());
        assert!(open_release(&opener, "https://example.test").is_err());
        assert_eq!(opener.opened_urls(), Vec::<String>::new());
        open_release(&opener, "0.9.4").unwrap();
        assert_eq!(
            opener.opened_urls(),
            ["https://github.com/izkac/quickthorn/releases/tag/v0.9.4"]
        );
    }

    #[test]
    fn this_build_has_a_version_the_check_understands() {
        assert!(current().is_ok());
    }
}
