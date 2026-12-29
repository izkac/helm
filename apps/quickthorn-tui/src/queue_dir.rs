//! Resolve the TUI durable queue directory.
//!
//! Policy mirrors [`quickthorn-desktop`]'s `queue_dir.rs` — platform data-dir default
//! (`<data>/queue`) or a full override via [`QUEUE_DIR_ENV`].

use std::path::{Path, PathBuf};

/// Environment variable that replaces the complete default queue directory.
pub const QUEUE_DIR_ENV: &str = "QUICKTHORN_QUEUE_DIR";

/// Resolve where the TUI should open its queue journal.
///
/// When [`QUEUE_DIR_ENV`] is set to a non-empty value, that path replaces the
/// platform default entirely (it is not treated as a parent of `queue`).
pub fn resolve_queue_dir() -> Result<PathBuf, String> {
    match std::env::var(QUEUE_DIR_ENV) {
        Ok(value) if !value.is_empty() => Ok(PathBuf::from(value)),
        _ => quickthorn_platform::paths::default_queue_dir().map_err(|err| err.to_string()),
    }
}

/// Ensure `dir` exists and is writable; return an actionable error otherwise.
pub fn ensure_queue_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("cannot create queue directory {}: {err}", dir.display()))?;

    let meta = std::fs::metadata(dir)
        .map_err(|err| format!("cannot read queue directory {}: {err}", dir.display()))?;
    if !meta.is_dir() {
        return Err(format!(
            "queue path {} exists but is not a directory",
            dir.display()
        ));
    }

    let probe = dir.join(".quickthorn-queue-write-probe");
    std::fs::write(&probe, b"")
        .map_err(|err| format!("queue directory {} is not writable: {err}", dir.display()))?;
    if let Err(err) = std::fs::remove_file(&probe) {
        return Err(format!(
            "queue directory {} is not writable: could not remove probe: {err}",
            dir.display()
        ));
    }
    Ok(())
}

/// Resolve and prepare the queue directory for shell open.
pub fn prepare_queue_dir() -> Result<PathBuf, String> {
    let dir = resolve_queue_dir()?;
    ensure_queue_dir(&dir)?;
    Ok(dir)
}
