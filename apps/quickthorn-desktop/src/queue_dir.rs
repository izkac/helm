//! Resolve the desktop durable queue directory.
//!
//! Policy lives here, not in the operation engine: the platform data-dir
//! default (`<data>/queue`) or a full override via [`QUEUE_DIR_ENV`].

use std::path::{Path, PathBuf};

/// Environment variable that replaces the complete default queue directory.
pub const QUEUE_DIR_ENV: &str = "QUICKTHORN_QUEUE_DIR";

/// Resolve where the desktop should open its queue journal.
///
/// When [`QUEUE_DIR_ENV`] is set to a non-empty value, that path replaces the
/// platform default entirely (it is not treated as a parent of `queue`).
///
/// # Errors
///
/// Returns a human-readable reason when the platform data directory cannot
/// be resolved. Callers that open the shell treat this as a non-fatal queue
/// error — navigation still starts.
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

    // Prove writability with a short-lived probe rather than trusting mode bits
    // alone (they lie on some mounts).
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
///
/// # Errors
///
/// Actionable message naming the path or resolution failure.
pub fn prepare_queue_dir() -> Result<PathBuf, String> {
    let dir = resolve_queue_dir()?;
    ensure_queue_dir(&dir)?;
    Ok(dir)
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
        let override_dir = dir.path().join("custom-queue");
        let previous = std::env::var_os(QUEUE_DIR_ENV);
        std::env::set_var(QUEUE_DIR_ENV, &override_dir);

        let resolved = resolve_queue_dir().expect("override must resolve");
        assert_eq!(resolved, override_dir);
        assert_ne!(
            resolved,
            quickthorn_platform::paths::default_queue_dir().expect("platform default"),
            "override must not also open the platform default"
        );

        restore(QUEUE_DIR_ENV, previous);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn without_override_uses_platform_queue_child() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let xdg = dir.path().join("xdg-data");
        let previous_queue = std::env::var_os(QUEUE_DIR_ENV);
        let previous_xdg = std::env::var_os("XDG_DATA_HOME");
        std::env::remove_var(QUEUE_DIR_ENV);
        std::env::set_var("XDG_DATA_HOME", &xdg);

        let resolved = resolve_queue_dir().expect("default must resolve");
        assert_eq!(
            resolved,
            quickthorn_platform::paths::default_queue_dir().expect("platform default")
        );
        assert_eq!(resolved, xdg.join("quickthorn").join("queue"));

        restore(QUEUE_DIR_ENV, previous_queue);
        restore("XDG_DATA_HOME", previous_xdg);
    }

    #[test]
    fn ensure_rejects_a_path_that_is_a_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("not-a-directory");
        std::fs::write(&file, b"x").expect("write");
        let err = ensure_queue_dir(&file).expect_err("file must not be a queue dir");
        assert!(
            err.contains("not-a-directory") || err.contains(&file.display().to_string()),
            "error must name the path, got: {err}"
        );
    }

    #[test]
    fn ensure_creates_a_writable_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let queue = dir.path().join("queue");
        ensure_queue_dir(&queue).expect("create");
        assert!(queue.is_dir());
        assert!(!queue.join(".quickthorn-queue-write-probe").exists());
    }
}
