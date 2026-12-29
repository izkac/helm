//! Resolve the desktop hotlist file.
//!
//! Policy lives here, not in the store: the platform data-dir default
//! (`<data>/hotlist.toml`) or a full override via [`HOTLIST_FILE_ENV`].

use quickthorn_core::HotlistStore;

/// Environment variable that replaces the complete default hotlist path.
pub const HOTLIST_FILE_ENV: &str = "QUICKTHORN_HOTLIST_FILE";

/// Resolve which durable hotlist store the desktop should attach at open.
///
/// A non-empty [`HOTLIST_FILE_ENV`] value is the complete file path, not a
/// directory. A missing file is valid and loads as an empty hotlist.
///
/// # Errors
///
/// Returns a human-readable reason when the platform data directory cannot
/// be resolved. Startup treats this as non-fatal and leaves the hotlist store
/// unattached.
pub fn resolve_hotlist_store() -> Result<HotlistStore, String> {
    match std::env::var(HOTLIST_FILE_ENV) {
        Ok(value) if !value.is_empty() => Ok(HotlistStore::at(value)),
        _ => HotlistStore::open_default().map_err(|error| error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_override_replaces_the_complete_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let override_file = dir.path().join("custom-hotlist.toml");
        let _override =
            quickthorn_testkit::env::scoped_var(HOTLIST_FILE_ENV, Some(override_file.as_os_str()));

        let resolved = resolve_hotlist_store().expect("override must resolve");

        assert_eq!(resolved.path(), override_file.as_path());
        assert_ne!(
            resolved.path(),
            quickthorn_core::hotlist_default_path()
                .expect("platform default")
                .as_path(),
            "override must not also open the platform default"
        );
    }

    #[test]
    fn without_override_uses_the_platform_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let _override = quickthorn_testkit::env::scoped_var(HOTLIST_FILE_ENV, None);

        let resolved = resolve_hotlist_store().expect("default must resolve");

        assert_eq!(
            resolved.path(),
            quickthorn_core::hotlist_default_path()
                .expect("platform default")
                .as_path()
        );
    }
}
