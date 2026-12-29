//! Desktop folder-suggestions store resolution and startup diagnostics.

use std::path::PathBuf;
use std::sync::Arc;

use quickthorn_api::FolderSuggestionsStatus;
use quickthorn_core::recent_folders::RecentStatus;
use quickthorn_core::suggestions::{
    production_suggestions_probe, trace_path_from_env, SuggestionRoots, SuggestionsAttachOptions,
    SystemUtcDaySource, TraceSink, SUGGESTIONS_BACKGROUND_TICK,
};
use quickthorn_core::{SettingsStore, Workspace};

/// Resolve the complete environment override, otherwise the shared core default.
/// Missing files load empty. Resolution failures never prevent shell startup.
pub fn resolve_suggestions_store() -> Result<PathBuf, String> {
    quickthorn_core::suggestions::default_path().map_err(|error| error.to_string())
}

pub(crate) fn attach_suggestions_store(
    workspace: &mut Workspace,
    settings: Option<SettingsStore>,
) -> Option<String> {
    // Both variables are startup inputs, never read from the query path.
    let trace = trace_path_from_env().map(TraceSink::from_path);
    let path = match resolve_suggestions_store() {
        Ok(path) => path,
        Err(reason) => return Some(reason),
    };
    let Some(settings) = settings else {
        return Some(format!(
            "{}: folder suggestions are inactive because the settings store could not be resolved",
            path.display()
        ));
    };
    let navigation = match settings.load() {
        Ok(document) => document.navigation,
        Err(error) => return Some(error.to_string()),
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
        return Some(format!(
            "{}: {}; inactive for this process, retry at next start",
            diagnostic.path.display(),
            diagnostic.reason
        ));
    }
    workspace
        .set_suggestion_exclusions(&navigation.suggestion_exclusions)
        .err()
        .map(|error| error.to_string())
        .or_else(|| {
            workspace.suggestion_pending_deletion().map(|paths| {
                let paths = paths
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "Folder suggestions are off, but these files could not be deleted yet: {paths}; Quickthorn retries at the next start"
                )
            })
        })
}

pub(crate) fn suggestions_status_reason(status: &FolderSuggestionsStatus) -> Option<String> {
    match status {
        FolderSuggestionsStatus::RecoveredFromCorruption { backup } => Some(format!(
            "Recovered corrupt folder suggestions; backup: {backup}"
        )),
        FolderSuggestionsStatus::InactiveNewerVersion {} => {
            Some("Folder suggestions are inactive: a newer version wrote this file".into())
        }
        FolderSuggestionsStatus::InactiveBackupFailed {} => {
            Some("Folder suggestions are inactive: corrupt file backup failed".into())
        }
        FolderSuggestionsStatus::Enabled {}
        | FolderSuggestionsStatus::DisabledBySetting {}
        | FolderSuggestionsStatus::NotAttached {} => None,
    }
}

/// Config reason for the recent-folders file beside the suggestions store.
pub(crate) fn recent_folders_status_reason(status: &RecentStatus) -> Option<String> {
    match status {
        RecentStatus::RecoveredFromCorruption { backup, .. } => Some(format!(
            "Recovered corrupt recent folders; backup: {}",
            backup.display()
        )),
        RecentStatus::InactiveNewerVersion { .. } => {
            Some("Recent folders are not saved: a newer version wrote this file".into())
        }
        RecentStatus::InactiveBackupFailed { .. } => {
            Some("Recent folders are not saved: corrupt file backup failed".into())
        }
        RecentStatus::Ready => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_api::{FolderSuggestionsStatus, Query, QueryResult};
    use quickthorn_core::suggestions::{ENV_FILE, FILE_NAME};

    #[test]
    fn env_override_replaces_the_complete_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("custom-suggestions.toml");
        let _override = quickthorn_testkit::env::scoped_var(ENV_FILE, Some(path.as_os_str()));
        assert_eq!(resolve_suggestions_store().expect("override"), path);
        assert_ne!(
            path,
            quickthorn_platform::paths::data_dir()
                .expect("data dir")
                .join(FILE_NAME)
        );
    }

    #[test]
    fn without_override_uses_the_platform_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let _override = quickthorn_testkit::env::scoped_var(ENV_FILE, None);
        assert_eq!(
            resolve_suggestions_store().expect("default"),
            quickthorn_platform::paths::data_dir()
                .expect("data dir")
                .join(FILE_NAME)
        );
    }

    #[test]
    fn empty_override_uses_the_platform_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let _override =
            quickthorn_testkit::env::scoped_var(ENV_FILE, Some(std::ffi::OsStr::new("")));
        assert_eq!(
            resolve_suggestions_store().expect("default"),
            quickthorn_platform::paths::data_dir()
                .expect("data dir")
                .join(FILE_NAME)
        );
    }

    fn open_fixture(stores: &std::path::Path, path: &std::path::Path) -> crate::ShellState {
        let _pinned = crate::test_support::pin_stores_in(stores);
        let _override = quickthorn_testkit::env::scoped_var(ENV_FILE, Some(path.as_os_str()));
        let _trace = quickthorn_testkit::env::scoped_var("QUICKTHORN_SUGGESTIONS_TRACE", None);
        let settings = quickthorn_core::SettingsStore::at(stores.join("settings.toml"));
        let mut document = settings.load().expect("settings");
        document.navigation.folder_suggestions = Some(true);
        settings.save(&document).expect("save settings");
        crate::ShellState::open(stores).expect("suggestions never block startup")
    }

    #[test]
    fn fix_pending_delete_startup_bridge_names_retained_temp_directory() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let _pinned = crate::test_support::pin_stores_in(dir.path());
        let settings = SettingsStore::at(dir.path().join("settings.toml"));
        let mut document = settings.load().expect("settings");
        document.navigation.folder_suggestions = Some(false);
        settings.save(&document).expect("save settings off");
        let remaining = dir.path().join(format!("{FILE_NAME}.123-1.tmp"));
        std::fs::create_dir(&remaining).expect("temp sibling directory");

        let state = crate::ShellState::open(dir.path()).expect("cleanup never blocks startup");
        assert!(remaining.is_dir(), "cleanup must never delete directories");
        let result = crate::bridge::ask(&state, Query::FolderSuggestions { offset: 0, len: 1 })
            .expect("query");
        assert!(matches!(result, QueryResult::FolderSuggestions(window)
            if matches!(window.status, FolderSuggestionsStatus::DisabledBySetting {})
                && window.records.is_empty()));
        let diagnostic = serde_json::to_value(crate::bridge::ConfigDiagnostics::from_shell(&state))
            .expect("bridge serialization");
        let reason = diagnostic["suggestionsError"]
            .as_str()
            .expect("pending deletion reason");
        assert!(
            reason.contains(&remaining.display().to_string()),
            "{reason}"
        );
        assert!(reason.contains("off"), "{reason}");
        assert!(reason.contains("next start"), "{reason}");
    }

    #[test]
    fn startup_recovers_the_override_and_serializes_the_backup_diagnostic() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("custom-suggestions.toml");
        let corrupt = "this is corrupt TOML [";
        std::fs::write(&path, corrupt).expect("corrupt fixture");
        let state = open_fixture(dir.path(), &path);
        let result = crate::bridge::ask(&state, Query::FolderSuggestions { offset: 0, len: 1 })
            .expect("query");
        let QueryResult::FolderSuggestions(window) = result else {
            panic!("suggestions observation");
        };
        let FolderSuggestionsStatus::RecoveredFromCorruption { backup } = window.status else {
            panic!("recovered store: {:?}", window.status);
        };
        assert_eq!(std::fs::read_to_string(&backup).expect("backup"), corrupt);
        let diagnostic = serde_json::to_value(crate::bridge::ConfigDiagnostics::from_shell(&state))
            .expect("bridge serialization");
        let reason = diagnostic["suggestionsError"]
            .as_str()
            .expect("suggestions reason");
        assert!(reason.contains(&backup), "{reason}");
        assert!(reason.contains("corrupt"), "{reason}");
    }

    /// go-to-search 3.2: a damaged recent-folders file beside the store is
    /// moved aside and named in Config.
    #[test]
    fn startup_recovers_corrupt_recent_folders_and_names_the_backup() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("custom-suggestions.toml");
        let recents = quickthorn_core::recent_folders::path_beside(&path);
        std::fs::write(&recents, "this is corrupt TOML [").expect("corrupt fixture");
        let state = open_fixture(dir.path(), &path);
        let diagnostic = serde_json::to_value(crate::bridge::ConfigDiagnostics::from_shell(&state))
            .expect("bridge serialization");
        let reason = diagnostic["recentFoldersError"]
            .as_str()
            .expect("recent folders reason");
        let backup = dir
            .path()
            .join(quickthorn_core::recent_folders::CORRUPT_FILE_NAME);
        assert!(backup.exists(), "{reason}");
        assert!(reason.contains(&backup.display().to_string()), "{reason}");
        assert!(diagnostic["suggestionsError"].is_null(), "{diagnostic}");
    }

    #[test]
    fn startup_newer_store_is_inactive_and_untouched() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(FILE_NAME);
        let bytes = "version = 2\n";
        std::fs::write(&path, bytes).expect("newer fixture");
        let state = open_fixture(dir.path(), &path);
        let result = crate::bridge::ask(&state, Query::FolderSuggestions { offset: 0, len: 1 })
            .expect("query");
        assert!(matches!(result, QueryResult::FolderSuggestions(window)
            if matches!(window.status, FolderSuggestionsStatus::InactiveNewerVersion {})));
        let diagnostic = serde_json::to_value(crate::bridge::ConfigDiagnostics::from_shell(&state))
            .expect("bridge serialization");
        assert!(diagnostic["suggestionsError"]
            .as_str()
            .expect("reason")
            .contains("newer"));
        assert_eq!(std::fs::read_to_string(&path).expect("unchanged"), bytes);
    }

    #[test]
    fn startup_attach_failure_keeps_browsing_available() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let parent = dir.path().join("not-a-directory");
        std::fs::write(&parent, "file").expect("parent fixture");
        let path = parent.join(FILE_NAME);
        let state = open_fixture(dir.path(), &path);
        assert!(crate::bridge::ask(&state, Query::Workspace).is_ok());
        let diagnostic = serde_json::to_value(crate::bridge::ConfigDiagnostics::from_shell(&state))
            .expect("bridge serialization");
        assert!(diagnostic["suggestionsError"]
            .as_str()
            .expect("attach reason")
            .contains(&path.display().to_string()));
    }
}
