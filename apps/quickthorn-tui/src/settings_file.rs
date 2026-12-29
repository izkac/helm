//! Resolve the TUI settings file.
//!
//! Policy mirrors `quickthorn-desktop`'s `settings_file.rs`: the platform data-dir
//! default (`<data>/settings.toml`) or a full override via
//! [`SETTINGS_FILE_ENV`] — the same shape [`crate::queue_dir`] gives the
//! durable queue directory, and the SAME env var name `quickthorn-desktop` uses
//! (not a second, TUI-only name): a developer or e2e harness sets one
//! variable regardless of which shell is under test.

use quickthorn_core::SettingsStore;

/// Environment variable that replaces the complete default settings file path.
pub const SETTINGS_FILE_ENV: &str = "QUICKTHORN_SETTINGS_FILE";

/// Resolve which settings store the TUI should attach at open.
///
/// When [`SETTINGS_FILE_ENV`] is set to a non-empty value, that path replaces
/// the platform default entirely (it is not treated as a parent of
/// `settings.toml`).
///
/// # Errors
///
/// Returns a human-readable reason when the platform data directory cannot
/// be resolved. Callers that open the shell treat this as non-fatal —
/// navigation still starts, and `[safety]`/`[panel]` read as their own
/// defaults until it is fixed.
pub fn resolve_settings_store() -> Result<SettingsStore, String> {
    match std::env::var(SETTINGS_FILE_ENV) {
        Ok(value) if !value.is_empty() => Ok(SettingsStore::at(value)),
        _ => SettingsStore::open_default().map_err(|err| err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restore(key: &str, previous: Option<std::ffi::OsString>) {
        match previous {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }

    #[test]
    fn env_override_replaces_the_complete_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let override_file = dir.path().join("custom-settings.toml");
        let previous = std::env::var_os(SETTINGS_FILE_ENV);
        std::env::set_var(SETTINGS_FILE_ENV, &override_file);

        let resolved = resolve_settings_store().expect("override must resolve");
        assert_eq!(resolved.path(), override_file.as_path());
        assert_ne!(
            resolved.path(),
            quickthorn_core::settings_default_path()
                .expect("platform default")
                .as_path(),
            "override must not also open the platform default"
        );

        restore(SETTINGS_FILE_ENV, previous);
    }

    #[test]
    fn without_override_uses_the_platform_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let previous = std::env::var_os(SETTINGS_FILE_ENV);
        std::env::remove_var(SETTINGS_FILE_ENV);

        let resolved = resolve_settings_store().expect("default must resolve");
        assert_eq!(
            resolved.path(),
            quickthorn_core::settings_default_path()
                .expect("platform default")
                .as_path()
        );

        restore(SETTINGS_FILE_ENV, previous);
    }
}
