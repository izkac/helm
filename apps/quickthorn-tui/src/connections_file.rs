//! Resolve the TUI saved-connections file.

use quickthorn_core::ConnectionStore;

/// Environment variable that replaces the complete default connections path.
pub const CONNECTIONS_FILE_ENV: &str = "QUICKTHORN_CONNECTIONS_FILE";

/// Resolve the injected path or Quickthorn's platform-data default.
pub fn resolve_connections_store() -> Result<ConnectionStore, String> {
    match std::env::var(CONNECTIONS_FILE_ENV) {
        Ok(value) if !value.is_empty() => Ok(ConnectionStore::at(value)),
        _ => ConnectionStore::open_default().map_err(|err| err.to_string()),
    }
}
