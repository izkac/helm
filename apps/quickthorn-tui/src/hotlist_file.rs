//! Resolve the TUI's durable hotlist file.

use quickthorn_core::{HotlistError, HotlistStore};

/// Environment variable that replaces the complete default hotlist path.
pub const HOTLIST_FILE_ENV: &str = "QUICKTHORN_HOTLIST_FILE";

/// Resolve the injected path or Quickthorn's platform-data default.
pub fn resolve_hotlist_store() -> Result<HotlistStore, HotlistError> {
    match std::env::var(HOTLIST_FILE_ENV) {
        Ok(value) if !value.is_empty() => Ok(HotlistStore::at(value)),
        _ => HotlistStore::open_default(),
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
        let _hotlist_var =
            quickthorn_testkit::env::scoped_var(HOTLIST_FILE_ENV, Some(override_file.as_os_str()));

        let resolved = resolve_hotlist_store().expect("override must resolve");
        assert_eq!(resolved.path(), override_file.as_path());
        assert_ne!(
            resolved.path(),
            quickthorn_core::hotlist_default_path()
                .expect("platform default")
                .as_path(),
            "override is the complete file path"
        );
    }

    #[test]
    fn without_override_uses_the_core_default() {
        let _guard = quickthorn_testkit::env::env_lock();
        let _hotlist_var = quickthorn_testkit::env::scoped_var(HOTLIST_FILE_ENV, None);

        let resolved = resolve_hotlist_store().expect("default must resolve");
        assert_eq!(
            resolved.path(),
            quickthorn_core::hotlist_default_path()
                .expect("platform default")
                .as_path()
        );
    }
}
