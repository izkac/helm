//! Resolve the desktop user-keymap override file.
//!
//! Policy lives here, not in the store: the platform data-dir default
//! (`<data>/keymap.toml`) or a full override via [`KEYMAP_FILE_ENV`] — the
//! same shape [`crate::settings_file`] gives `settings.toml` and
//! [`crate::session_file`] gives `session.toml`.
//!
//! This exists for the same reason the settings one does. Without it the
//! keymap composition falls back to the platform data dir, which means a
//! Playwright run — which pins every other store into its fixture
//! directory — would compose its key bindings from whatever `keymap.toml`
//! the developer or CI machine happens to have. Same test-isolation leak,
//! different file.

use quickthorn_core::UserKeymapStore;

/// Environment variable that replaces the complete default keymap file path.
pub const KEYMAP_FILE_ENV: &str = "QUICKTHORN_KEYMAP_FILE";

/// Resolve which user-keymap store the desktop should compose from.
///
/// When [`KEYMAP_FILE_ENV`] is set to a non-empty value, that path replaces
/// the platform default entirely (it is not treated as a parent of
/// `keymap.toml`).
///
/// # Errors
///
/// Returns a human-readable reason when the platform data directory cannot
/// be resolved. Callers treat this as non-fatal: the shell opens on the
/// shipped default bindings and records the reason — see
/// [`crate::state::ShellState::keymap_error`].
///
/// Resolving never reads the file. That is deliberate and matches
/// `UserKeymapStore`'s own contract: a `keymap.toml` too broken to parse
/// must still be repairable by a future reset command rather than locking
/// the user out of the only tool that could fix it.
pub fn resolve_keymap_store() -> Result<UserKeymapStore, String> {
    match std::env::var(KEYMAP_FILE_ENV) {
        Ok(value) if !value.is_empty() => Ok(UserKeymapStore::at(value)),
        _ => UserKeymapStore::open_default().map_err(|err| err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Shared with [`crate::settings_file`]: both variables are process
    /// globals and `state`'s tests set them together.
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
        let override_file = dir.path().join("custom-keymap.toml");
        let previous = std::env::var_os(KEYMAP_FILE_ENV);
        std::env::set_var(KEYMAP_FILE_ENV, &override_file);

        let resolved = resolve_keymap_store().expect("override must resolve");
        assert_eq!(resolved.path(), override_file.as_path());
        assert_ne!(
            resolved.path(),
            quickthorn_core::user_keymap_default_path()
                .expect("platform default")
                .as_path(),
            "override must not also open the platform default"
        );

        restore(KEYMAP_FILE_ENV, previous);
    }

    #[test]
    fn without_override_uses_the_platform_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let previous = std::env::var_os(KEYMAP_FILE_ENV);
        std::env::remove_var(KEYMAP_FILE_ENV);

        let resolved = resolve_keymap_store().expect("default must resolve");
        assert_eq!(
            resolved.path(),
            quickthorn_core::user_keymap_default_path()
                .expect("platform default")
                .as_path()
        );

        restore(KEYMAP_FILE_ENV, previous);
    }

    /// The recovery property `UserKeymapStore`'s module docs claim, checked
    /// at the shell's own policy layer: resolving a store must not require
    /// the file to parse, or a broken `keymap.toml` would be unrepairable.
    #[test]
    fn resolving_never_reads_the_file() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let broken = dir.path().join("keymap.toml");
        std::fs::write(&broken, "this is not [ valid toml").expect("write");
        let previous = std::env::var_os(KEYMAP_FILE_ENV);
        std::env::set_var(KEYMAP_FILE_ENV, &broken);

        let resolved = resolve_keymap_store().expect("a broken file must still resolve");
        assert_eq!(resolved.path(), broken.as_path());

        restore(KEYMAP_FILE_ENV, previous);
    }
}
