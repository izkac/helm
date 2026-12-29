//! Resolve the desktop connections store file.
//!
//! Policy lives here, not in the connection store: the platform data-dir
//! default (`<data>/connections.toml`) or a full override via
//! [`CONNECTIONS_FILE_ENV`] — the same shape [`crate::settings_file`] gives
//! settings.

use quickthorn_core::ConnectionStore;

/// Environment variable that replaces the complete default connections file path.
pub const CONNECTIONS_FILE_ENV: &str = "QUICKTHORN_CONNECTIONS_FILE";

/// Resolve which connections store the desktop should attach at open.
///
/// When [`CONNECTIONS_FILE_ENV`] is set to a non-empty value, that path
/// replaces the platform default entirely.
///
/// # Errors
///
/// Returns a human-readable reason when the platform data directory cannot
/// be resolved. Callers treat this as non-fatal — navigation still starts,
/// and connection commands fail closed with "no connection store configured".
pub fn resolve_connections_store() -> Result<ConnectionStore, String> {
    match std::env::var(CONNECTIONS_FILE_ENV) {
        Ok(value) if !value.is_empty() => Ok(ConnectionStore::at(value)),
        _ => ConnectionStore::open_default().map_err(|err| err.to_string()),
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
        let override_file = dir.path().join("custom-connections.toml");
        let previous = std::env::var_os(CONNECTIONS_FILE_ENV);
        std::env::set_var(CONNECTIONS_FILE_ENV, &override_file);

        let resolved = resolve_connections_store().expect("override must resolve");
        assert_eq!(resolved.path(), override_file.as_path());
        assert_ne!(
            resolved.path(),
            quickthorn_core::connections_default_path()
                .expect("platform default")
                .as_path(),
            "override must not also open the platform default"
        );

        restore(CONNECTIONS_FILE_ENV, previous);
    }

    #[test]
    fn without_override_uses_the_platform_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let previous = std::env::var_os(CONNECTIONS_FILE_ENV);
        std::env::remove_var(CONNECTIONS_FILE_ENV);

        let resolved = resolve_connections_store().expect("default must resolve");
        assert_eq!(
            resolved.path(),
            quickthorn_core::connections_default_path()
                .expect("platform default")
                .as_path()
        );

        restore(CONNECTIONS_FILE_ENV, previous);
    }
}
