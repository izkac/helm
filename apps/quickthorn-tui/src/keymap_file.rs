//! Terminal user-keymap path policy, matching the desktop store contract.

use quickthorn_core::UserKeymapStore;

/// Replaces the complete platform-default keymap TOML path.
pub const KEYMAP_FILE_ENV: &str = "QUICKTHORN_KEYMAP_FILE";

/// Resolve without reading, so a malformed document remains resettable.
pub fn resolve_keymap_store() -> Result<UserKeymapStore, String> {
    match std::env::var_os(KEYMAP_FILE_ENV).filter(|value| !value.is_empty()) {
        Some(path) => Ok(UserKeymapStore::at(std::path::PathBuf::from(path))),
        None => UserKeymapStore::open_default().map_err(|error| error.to_string()),
    }
}
