//! Resolve the desktop session store file.
//!
//! Policy lives here, not in the session store: the platform data-dir
//! default (`<data>/session.toml`) or a full override via
//! [`SESSION_FILE_ENV`] — the same shape [`crate::settings_file`] gives
//! settings.

use quickthorn_core::SessionStore;

/// Environment variable that replaces the complete default session file path.
pub const SESSION_FILE_ENV: &str = "QUICKTHORN_SESSION_FILE";

/// Resolve which session store the desktop should attach at open.
///
/// When [`SESSION_FILE_ENV`] is set to a non-empty value, that path replaces
/// the platform default entirely (it is not treated as a parent of
/// `session.toml`).
///
/// # Errors
///
/// Returns a human-readable reason when the platform data directory cannot
/// be resolved. Callers that open the shell treat this as non-fatal —
/// navigation still starts on the launch root.
pub fn resolve_session_store() -> Result<SessionStore, String> {
    match std::env::var(SESSION_FILE_ENV) {
        Ok(value) if !value.is_empty() => Ok(SessionStore::at(value)),
        _ => SessionStore::open_default().map_err(|err| err.to_string()),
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
        let override_file = dir.path().join("custom-session.toml");
        let previous = std::env::var_os(SESSION_FILE_ENV);
        std::env::set_var(SESSION_FILE_ENV, &override_file);

        let resolved = resolve_session_store().expect("override must resolve");
        assert_eq!(resolved.path(), override_file.as_path());
        assert_ne!(
            resolved.path(),
            quickthorn_core::session_default_path()
                .expect("platform default")
                .as_path(),
            "override must not also open the platform default"
        );

        restore(SESSION_FILE_ENV, previous);
    }

    #[test]
    fn without_override_uses_the_platform_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let previous = std::env::var_os(SESSION_FILE_ENV);
        std::env::remove_var(SESSION_FILE_ENV);

        let resolved = resolve_session_store().expect("default must resolve");
        assert_eq!(
            resolved.path(),
            quickthorn_core::session_default_path()
                .expect("platform default")
                .as_path()
        );

        restore(SESSION_FILE_ENV, previous);
    }
}
