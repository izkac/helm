//! Resolve the desktop saved-searches file (workspace-find-redesign 7.3).
//!
//! Policy lives here, not in the store: the platform data-dir default
//! (`<data>/saved-searches.json`) or a full override via
//! [`SAVED_SEARCHES_FILE_ENV`]. The recent-searches history is the store's
//! own sibling file (`saved-searches.recent.json`), so a replaced path brings
//! its own history and needs no second variable.

use quickthorn_core::SavedSearchStore;

/// Environment variable that replaces the complete default saved-searches
/// path.
pub const SAVED_SEARCHES_FILE_ENV: &str = "QUICKTHORN_SAVED_SEARCHES_FILE";

/// Resolve which durable saved-searches store the desktop should attach at
/// open.
///
/// A non-empty [`SAVED_SEARCHES_FILE_ENV`] value is the complete file path,
/// not a directory. A missing file is valid and loads as an empty store; a
/// malformed or newer file is reported by the operation that reads it, never
/// here.
///
/// # Errors
///
/// Returns a human-readable reason when the platform data directory cannot
/// be resolved. Startup treats this as non-fatal and leaves the store
/// unattached.
pub fn resolve_saved_searches_store() -> Result<SavedSearchStore, String> {
    match std::env::var(SAVED_SEARCHES_FILE_ENV) {
        Ok(value) if !value.is_empty() => Ok(SavedSearchStore::at(value)),
        _ => SavedSearchStore::open_default().map_err(|error| error.to_string()),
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
        let _override = quickthorn_testkit::env::scoped_var(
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
            "override must not also open the platform default"
        );
    }

    #[test]
    fn without_override_uses_the_platform_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let _override = quickthorn_testkit::env::scoped_var(SAVED_SEARCHES_FILE_ENV, None);

        let resolved = resolve_saved_searches_store().expect("default must resolve");

        assert_eq!(
            resolved.path(),
            quickthorn_core::saved_searches_default_path()
                .expect("platform default")
                .as_path()
        );
    }
}
