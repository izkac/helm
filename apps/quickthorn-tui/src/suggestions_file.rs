//! Non-fatal folder-suggestions startup, using the desktop's store policy.
use std::path::PathBuf;
use std::sync::Arc;

use quickthorn_api::FolderSuggestionsStatus;
use quickthorn_core::suggestions::{
    production_suggestions_probe, trace_path_from_env, SuggestionRoots, SuggestionStoreError,
    SuggestionsAttachOptions, SystemUtcDaySource, TraceSink, SUGGESTIONS_BACKGROUND_TICK,
};
use quickthorn_core::{SettingsStore, Workspace};

/// Kept typed on the shell even when browsing can continue.
#[derive(Debug, thiserror::Error)]
pub enum SuggestionsStartupDiagnostic {
    #[error("Folder suggestions: {0}")]
    Resolution(String),
    #[error("Folder suggestions are inactive: {0}")]
    Settings(String),
    #[error("{}: {reason}; inactive for this process, retry at next start", path.display())]
    Attach {
        path: PathBuf,
        reason: SuggestionStoreError,
    },
    #[error("Recovered corrupt folder suggestions; backup: {backup}")]
    Recovered { backup: String },
    #[error("Folder suggestions are inactive: a newer version wrote this file")]
    NewerVersion,
    #[error("Folder suggestions are inactive: corrupt file backup failed")]
    BackupFailed,
    #[error("Folder suggestion exclusions: {0}")]
    Exclusions(SuggestionStoreError),
    #[error("Suggestions are off, but these files could not be deleted yet: {}. Quickthorn retries the next time it starts.", .0.join(", "))]
    PendingDeletion(Vec<String>),
}

pub fn resolve_suggestions_store() -> Result<PathBuf, SuggestionStoreError> {
    quickthorn_core::suggestions::default_path()
}

pub(crate) fn attach_suggestions_store(
    workspace: &mut Workspace,
    settings: Option<SettingsStore>,
) -> Option<SuggestionsStartupDiagnostic> {
    let trace = trace_path_from_env().map(TraceSink::from_path);
    let path = match resolve_suggestions_store() {
        Ok(path) => path,
        Err(error) => return Some(SuggestionsStartupDiagnostic::Resolution(error.to_string())),
    };
    let Some(settings) = settings else {
        return Some(SuggestionsStartupDiagnostic::Settings(
            "the settings store could not be resolved".into(),
        ));
    };
    let navigation = match settings.load() {
        Ok(document) => document.navigation,
        Err(error) => return Some(SuggestionsStartupDiagnostic::Settings(error.to_string())),
    };
    if let Some(diagnostic) = workspace.attach_suggestions_store_or_diagnose(
        path,
        SuggestionsAttachOptions {
            probe: production_suggestions_probe(settings),
            day: Arc::new(SystemUtcDaySource),
            clock: Arc::new(quickthorn_core::SystemClock),
            trace,
            roots: SuggestionRoots::from_process(),
            background_tick: Some(SUGGESTIONS_BACKGROUND_TICK),
            timings: Default::default(),
        },
    ) {
        return Some(SuggestionsStartupDiagnostic::Attach {
            path: diagnostic.path,
            reason: diagnostic.reason,
        });
    }
    if navigation.record_recent_folders {
        hydrate_drive_cache(workspace.drives());
    }
    workspace
        .set_suggestion_exclusions(&navigation.suggestion_exclusions)
        .err()
        .map(SuggestionsStartupDiagnostic::Exclusions)
        .or_else(|| {
            workspace.suggestion_pending_deletion().map(|paths| {
                SuggestionsStartupDiagnostic::PendingDeletion(
                    paths
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect(),
                )
            })
        })
}

/// Fill a cold drive cache once, on a named background thread.
///
/// Visits only read the cache, and a visit with no snapshot is skipped as an
/// unknown volume, so the terminal hydrates it like the CLI does: at startup
/// when recent folders are kept (saved recents and learning both need it),
/// and after a Settings save that leaves them on. While recents are off the
/// cache stays cold. Probing stays off the UI thread so a slow
/// mount never delays startup or the Settings screen.
pub(crate) fn hydrate_drive_cache(cache: &quickthorn_platform::drives::DriveCache) {
    if cache.read_cached().is_some() {
        return;
    }
    let cache = cache.clone();
    // Spawn failure only means visits stay skipped until the next start.
    let _ = std::thread::Builder::new()
        .name("quickthorn-drive-hydrate".into())
        .spawn(move || {
            let _ = cache.read();
        });
}

pub(crate) fn status_diagnostic(
    status: FolderSuggestionsStatus,
) -> Option<SuggestionsStartupDiagnostic> {
    match status {
        FolderSuggestionsStatus::RecoveredFromCorruption { backup } => {
            Some(SuggestionsStartupDiagnostic::Recovered { backup })
        }
        FolderSuggestionsStatus::InactiveNewerVersion {} => {
            Some(SuggestionsStartupDiagnostic::NewerVersion)
        }
        FolderSuggestionsStatus::InactiveBackupFailed {} => {
            Some(SuggestionsStartupDiagnostic::BackupFailed)
        }
        _ => None,
    }
}
