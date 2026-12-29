//! Resolve the TUI's saved find searches file.

use quickthorn_core::{SavedSearchError, SavedSearchStore};

/// Environment variable that replaces the complete default saved-searches
/// path (`<data-dir>/saved-searches.json`).
pub const SAVED_SEARCHES_FILE_ENV: &str = "QUICKTHORN_SAVED_SEARCHES_FILE";

/// Resolve the injected path or Quickthorn's platform-data default. A non-empty
/// [`SAVED_SEARCHES_FILE_ENV`] is the complete file path, not a directory;
/// a missing file is an empty store.
pub fn resolve_saved_searches_store() -> Result<SavedSearchStore, SavedSearchError> {
    match std::env::var(SAVED_SEARCHES_FILE_ENV) {
        Ok(value) if !value.is_empty() => Ok(SavedSearchStore::at(value)),
        _ => SavedSearchStore::open_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_override_replaces_the_complete_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let override_file = dir.path().join("custom-saved-searches.json");
        let _var = quickthorn_testkit::env::scoped_var(
            SAVED_SEARCHES_FILE_ENV,
            Some(override_file.as_os_str()),
        );

        let resolved = resolve_saved_searches_store().expect("override must resolve");
        assert_eq!(resolved.path(), override_file.as_path());
        assert_ne!(
            resolved.path(),
            quickthorn_core::saved_searches_default_path()
                .expect("platform default")
                .as_path(),
            "override is the complete file path"
        );
    }

    #[test]
    fn without_override_uses_the_core_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let _var = quickthorn_testkit::env::scoped_var(SAVED_SEARCHES_FILE_ENV, None);

        let resolved = resolve_saved_searches_store().expect("default must resolve");
        assert_eq!(
            resolved.path(),
            quickthorn_core::saved_searches_default_path()
                .expect("platform default")
                .as_path()
        );
    }

    /// The shell attaches the store the environment names (the isolated
    /// helper points `QUICKTHORN_SAVED_SEARCHES_FILE` at its private tempdir), so
    /// the shared `find.saved.*` commands and `Query::SavedSearches` reach
    /// that file — never the platform default.
    #[test]
    fn the_shell_reads_and_writes_the_saved_searches_file_the_environment_names() {
        use quickthorn_api::{Command, Query, QueryResult};

        let root = tempfile::tempdir().expect("root");
        let app = crate::test_support::open_isolated_app(root.path());
        let shell = crate::app::App::shell(&app);
        let saved = shell
            .with_workspace(|ws, _, _| {
                ws.saved_search_store()
                    .map(|store| store.path().to_path_buf())
            })
            .expect("the shell attaches a saved-search store");
        assert_eq!(
            saved.file_name().and_then(|name| name.to_str()),
            Some("saved-searches.json")
        );
        assert_ne!(
            saved,
            quickthorn_core::saved_searches_default_path().expect("platform default"),
            "the environment's file, not the platform default"
        );
        // Attaching read nothing, so a file written now is what the next
        // query reads.
        std::fs::write(
            &saved,
            r#"{"version": 1, "searches": [{"name": "Seeded", "criteria": {"name": "*.rs"}}]}"#,
        )
        .expect("seed saved searches");

        let names = || {
            shell.with_workspace(
                |workspace, registry, keymap| match quickthorn_core::handle_query(
                    Some(workspace),
                    registry,
                    keymap,
                    Query::SavedSearches,
                )
                .expect("saved searches query")
                {
                    QueryResult::SavedSearches(entries) => entries
                        .into_iter()
                        .map(|entry| entry.name)
                        .collect::<Vec<_>>(),
                    other => panic!("SavedSearches answered {other:?}"),
                },
            )
        };
        assert_eq!(names(), ["Seeded"]);

        shell.with_workspace(|workspace, registry, _| {
            quickthorn_core::handle_command(
                workspace,
                registry,
                Command::Execute {
                    binding_chord: None,
                    id: "find.saved.save".to_owned(),
                    args: serde_json::json!({ "name": "Added", "criteria": { "name": "*.md" } }),
                },
            )
            .expect("save through the shell's registry");
        });
        assert_eq!(names(), ["Seeded", "Added"]);
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&saved).expect("file")).expect("JSON");
        assert_eq!(written["searches"][1]["name"], "Added");
    }
}
