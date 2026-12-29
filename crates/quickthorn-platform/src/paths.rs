//! Portable Quickthorn data-directory and default queue-directory resolution.
//!
//! `quickthorn-platform` is the only crate allowed `#[cfg(target_os)]` branching.
//! Callers (the desktop shell first) go through [`data_dir`] / [`default_queue_dir`]
//! and never invent OS path policy themselves.
//!
//! Conventions (no third-party `directories` crate):
//! - Linux: `$XDG_DATA_HOME/quickthorn`, or `~/.local/share/quickthorn` when unset
//! - macOS: `~/Library/Application Support/quickthorn`
//! - Windows: `%LOCALAPPDATA%\quickthorn`

use std::path::PathBuf;

use crate::{PlatformError, Result};

/// Resolve Quickthorn's durable platform data directory.
///
/// # Errors
///
/// [`PlatformError::DataDirUnavailable`] when the OS home / app-data base
/// cannot be determined.
pub fn data_dir() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        linux_data_dir()
    }
    #[cfg(target_os = "macos")]
    {
        macos_data_dir()
    }
    #[cfg(windows)]
    {
        windows_data_dir()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Err(PlatformError::DataDirUnavailable {
            reason: "no data-directory convention for this target".to_owned(),
        })
    }
}

/// Default durable queue directory: `<data_dir>/queue`.
///
/// # Errors
///
/// Same as [`data_dir`].
pub fn default_queue_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("queue"))
}

/// Default private external-edit session directory: `<data_dir>/edit-sessions`.
///
/// # Errors
///
/// Same as [`data_dir`].
pub fn default_edit_sessions_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("edit-sessions"))
}

#[cfg(target_os = "linux")]
fn linux_data_dir() -> Result<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return Ok(PathBuf::from(xdg).join("quickthorn"));
        }
    }
    let home = std::env::var("HOME").map_err(|_| PlatformError::DataDirUnavailable {
        reason: "HOME is unset and XDG_DATA_HOME is empty".to_owned(),
    })?;
    if home.is_empty() {
        return Err(PlatformError::DataDirUnavailable {
            reason: "HOME is empty and XDG_DATA_HOME is empty".to_owned(),
        });
    }
    Ok(PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("quickthorn"))
}

#[cfg(target_os = "macos")]
fn macos_data_dir() -> Result<PathBuf> {
    let home = std::env::var("HOME").map_err(|_| PlatformError::DataDirUnavailable {
        reason: "HOME is unset".to_owned(),
    })?;
    if home.is_empty() {
        return Err(PlatformError::DataDirUnavailable {
            reason: "HOME is empty".to_owned(),
        });
    }
    Ok(PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("quickthorn"))
}

#[cfg(windows)]
fn windows_data_dir() -> Result<PathBuf> {
    let local = std::env::var("LOCALAPPDATA").map_err(|_| PlatformError::DataDirUnavailable {
        reason: "LOCALAPPDATA is unset".to_owned(),
    })?;
    if local.is_empty() {
        return Err(PlatformError::DataDirUnavailable {
            reason: "LOCALAPPDATA is empty".to_owned(),
        });
    }
    Ok(PathBuf::from(local).join("quickthorn"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Env mutations are process-global; serialize tests that touch them.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[cfg(target_os = "linux")]
    #[test]
    fn data_dir_uses_xdg_data_home_when_set() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path().join("xdg-data");
        let previous = std::env::var_os("XDG_DATA_HOME");
        std::env::set_var("XDG_DATA_HOME", &base);

        let resolved = data_dir().expect("data_dir");
        assert_eq!(resolved, base.join("quickthorn"));
        assert_eq!(
            default_queue_dir().expect("default_queue_dir"),
            resolved.join("queue")
        );

        match previous {
            Some(value) => std::env::set_var("XDG_DATA_HOME", value),
            None => std::env::remove_var("XDG_DATA_HOME"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn data_dir_falls_back_to_local_share_under_home() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("mkdir home");
        let previous_xdg = std::env::var_os("XDG_DATA_HOME");
        let previous_home = std::env::var_os("HOME");
        std::env::remove_var("XDG_DATA_HOME");
        std::env::set_var("HOME", &home);

        let resolved = data_dir().expect("data_dir");
        assert_eq!(
            resolved,
            home.join(".local").join("share").join("quickthorn")
        );
        assert_eq!(
            default_queue_dir().expect("default_queue_dir"),
            resolved.join("queue")
        );

        match previous_xdg {
            Some(value) => std::env::set_var("XDG_DATA_HOME", value),
            None => std::env::remove_var("XDG_DATA_HOME"),
        }
        match previous_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn data_dir_uses_application_support_under_home() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("mkdir home");
        let previous_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &home);

        let resolved = data_dir().expect("data_dir");
        assert_eq!(
            resolved,
            home.join("Library")
                .join("Application Support")
                .join("quickthorn")
        );
        assert_eq!(
            default_queue_dir().expect("default_queue_dir"),
            resolved.join("queue")
        );

        match previous_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn data_dir_uses_localappdata() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let local = dir.path().join("Local");
        std::fs::create_dir_all(&local).expect("mkdir");
        let previous = std::env::var_os("LOCALAPPDATA");
        std::env::set_var("LOCALAPPDATA", &local);

        let resolved = data_dir().expect("data_dir");
        assert_eq!(resolved, local.join("quickthorn"));
        assert_eq!(
            default_queue_dir().expect("default_queue_dir"),
            resolved.join("queue")
        );

        match previous {
            Some(value) => std::env::set_var("LOCALAPPDATA", value),
            None => std::env::remove_var("LOCALAPPDATA"),
        }
    }

    #[test]
    fn default_queue_dir_is_always_the_queue_child_of_data_dir() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        // Derive relative shape from whatever data_dir resolves to on this host,
        // rather than asserting a hardcoded home path.
        let data = data_dir().expect("data_dir must resolve on a developer/CI host");
        let queue = default_queue_dir().expect("default_queue_dir");
        assert_eq!(queue, data.join("queue"));
        assert_eq!(queue.file_name().and_then(|n| n.to_str()), Some("queue"));
    }

    #[test]
    fn data_dir_unavailable_display_names_the_reason() {
        let err = crate::PlatformError::DataDirUnavailable {
            reason: "HOME is unset".to_owned(),
        };
        let msg = err.to_string();
        assert!(
            msg.contains("HOME is unset"),
            "message should carry the reason, got: {msg}"
        );
        assert!(
            msg.contains("data directory"),
            "message should identify the data directory, got: {msg}"
        );
    }
}
