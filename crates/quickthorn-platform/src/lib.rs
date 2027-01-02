//! Quickthorn platform integration.
//!
//! `quickthorn-platform` is the only crate allowed `#[cfg(target_os)]` branching.
//! Its portable OS seams today:
//!
//! - [`drives`] — drive / mount enumeration (`DriveCache`, `DriveProbe`, …)
//! - [`trash`] — OS trash / recycle-bin port (`Trash`, `OsTrash`, `FakeTrash`)
//! - [`editor`] — external editor launch port (`EditorLauncher`, `OsEditorLauncher`, …)
//! - [`edit_temp`] — private external-edit session storage and orphan recovery
//! - [`terminal`] — external terminal launch port (`TerminalLauncher`, `OsTerminalLauncher`, …)
//! - [`opener`] — "open with OS default handler" port (`SystemOpener`, `OsSystemOpener`, …)
//! - [`launcher`] — on-demand executable classify/launch (`ExecutableLauncher`, `OsExecutableLauncher`, …)
//! - [`file_properties`] — OS properties-dialog handoff port (`SystemProperties`,
//!   `OsSystemProperties`, `FakeSystemProperties`, `UnsupportedSystemProperties`)
//! - [`file_type_icons`] — themed file-type icon port (`FileTypeIconSource`,
//!   `OsFileTypeIcons`, `FileTypeIconCache`, `FakeFileTypeIcons`, …)
//! - [`credentials`] — OS keychain port (`CredentialStore`, `OsKeychain`, …)
//! - [`discovery`] — bounded DNS-SD + WS-Discovery LAN browse (`DiscoveryProbe`, …)
//! - [`paths`] — Quickthorn data-directory resolution
//! - [`pdf_process`] — resource limits and pipe transport for PDF page workers
//! - [`local_time`] — local time-zone identifier and UTC offsets (find's
//!   calendar date ranges)
//!
//! # Consuming the trash port
//!
//! Import through the module path (same style as drives):
//!
//! ```ignore
//! use quickthorn_platform::trash::{
//!     FakeTrash, OsTrash, Trash, TrashError, TrashMoveOutcome, TrashReceipt,
//!     TrashRestoreError,
//! };
//! ```
//!
//! Production injects [`trash::OsTrash`]; tests inject [`trash::FakeTrash`].
//! The port is **fail-closed**: a trash error means the path was not removed
//! permanently. Permanent delete stays on `VfsProvider::delete` — never a
//! fallback inside this crate. No Quickthorn env knobs configure trash behavior.
//!
//! # Consuming the editor port
//!
//! ```ignore
//! use quickthorn_platform::editor::{
//!     FakeEditor, OsEditorLauncher, EditorLauncher, EditorError, resolve_editor_command,
//! };
//! ```
//!
//! Production injects [`editor::OsEditorLauncher`]; tests inject
//! [`editor::FakeEditor`]. Resolve the command via [`editor::resolve_editor_command`]:
//! attached `tools.editor`, `VISUAL`, `EDITOR`, then Windows `notepad.exe`,
//! macOS `open -e`, or Linux `xdg-open`.
//!
//! # Consuming the terminal port
//!
//! ```ignore
//! use quickthorn_platform::terminal::{
//!     FakeTerminal, OsTerminalLauncher, TerminalLauncher, TerminalError,
//!     resolve_terminal_program, default_terminal_program,
//! };
//! ```
//!
//! Production injects [`terminal::OsTerminalLauncher`]; tests inject
//! [`terminal::FakeTerminal`]. Resolve the program via
//! [`terminal::resolve_terminal_program`] (`QUICKTHORN_TERMINAL`, then platform default).
//!
//! # Consuming the system-properties port
//!
//! ```ignore
//! use quickthorn_platform::file_properties::{
//!     FakeSystemProperties, OsSystemProperties, PropertiesError, PropertiesRequest,
//!     Support, SystemProperties, UnsupportedSystemProperties, MAX_ITEMS,
//! };
//! ```
//!
//! Production injects [`file_properties::OsSystemProperties`]; tests inject
//! [`file_properties::FakeSystemProperties`]. Ask
//! [`file_properties::SystemProperties::support`] first — it is a runtime
//! check, so a caller can fall back to Quickthorn's own dialog with a reason instead
//! of promising a window that never appears. `show` is fire-and-forget: `Ok`
//! means the platform accepted the request and nothing further about the
//! dialog is asserted or awaited.
//!
//! Call `support` **when the user asks for properties**, not eagerly at
//! startup: on macOS it sends an Apple Event, so the first call can raise the
//! system's Automation permission prompt (an unanswered prompt reports
//! unavailable). macOS `show` is also all-or-nothing — one missing path fails
//! the whole batch — where Linux and Windows are best-effort per item.
//!
//! # Consuming the themed file-type icon port
//!
//! ```ignore
//! use quickthorn_platform::file_type_icons::{
//!     ContentType, EntryKind, FakeFileTypeIcons, FileTypeIconCache, FileTypeIconSource,
//!     IconAnswer, IconError, IconFormat, IconSize, OsFileTypeIcons, Support,
//!     UnsupportedFileTypeIcons,
//! };
//! ```
//!
//! Production injects [`file_type_icons::OsFileTypeIcons`] behind a
//! [`file_type_icons::FileTypeIconCache`]; tests inject
//! [`file_type_icons::FakeFileTypeIcons`]. The type comes from the **name** and
//! the icon comes from the **type**, so ten thousand `.zip` files cost one
//! lookup. Nothing here opens, stats or reads the file being depicted, and
//! nothing is keyed by a path.
//!
//! `Ok(IconAnswer::None)` means the theme has no icon for that type — ordinary
//! operation, answered with bundled artwork and never shown as an error. `Err`
//! means the platform could not be asked at all. Ask
//! [`file_type_icons::FileTypeIconSource::support`] first; it is a real runtime
//! check.
//!
//! Only the Linux route is verified against a real icon theme. Windows and
//! macOS have unit tests and cross-compilation only.
//!
//! # Consuming the credential port
//!
//! ```ignore
//! use quickthorn_platform::credentials::{
//!     FakeCredentialStore, OsKeychain, CredentialStore, SFTP_SERVICE, sftp_account,
//! };
//! ```
//!
//! Production injects [`credentials::OsKeychain`]; tests inject
//! [`credentials::FakeCredentialStore`]. Quickthorn must not write secrets into
//! Quickthorn-owned config files.
//!
//! # Consuming the discovery port
//!
//! ```ignore
//! use quickthorn_platform::discovery::{
//!     DiscoveryProbe, FakeDiscovery, LanDiscoveryProbe, SERVICE_TYPE_SMB,
//!     SERVICE_TYPE_SFTP_SSH,
//! };
//! ```
//!
//! Production injects [`discovery::LanDiscoveryProbe`], which concurrently
//! composes DNS-SD and WS-Discovery under one caller deadline. Tests / CI inject
//! [`discovery::FakeDiscovery`] (JSON fixture). Discover lists candidates only;
//! it does not register Locations (callers: `locations.discover` /
//! `quickthorn-cli discover`).

use thiserror::Error;

pub mod claude_hook;
pub mod cleanup_walk;
pub mod clipboard;
pub mod credentials;
#[cfg(windows)]
pub mod dir_enum;
pub mod dir_link;
#[cfg(windows)]
pub mod dir_watch;
pub mod discovery;
pub mod drives;
pub mod edit_temp;
pub mod editor;
pub mod elevation;
pub mod environment;
pub mod file_attrs;
pub mod file_batch;
pub mod file_properties;
pub mod file_tools;
pub mod file_type_icons;
pub mod find_fast;
pub mod folder_identity;
pub mod fresh_env;
pub mod fs_no_follow;
pub mod host_env;
pub mod known_folders;
pub mod launcher;
pub mod legacy_text;
#[cfg(windows)]
pub mod links;
pub mod local_time;
#[cfg(windows)]
pub mod locked_file;
pub mod managed_exec;
#[cfg(windows)]
pub mod mapped_copy;
pub mod name_index;
#[cfg(windows)]
pub mod named_streams;
#[cfg(windows)]
pub mod namespace_lock;
#[cfg(windows)]
pub mod native_copy;
pub mod native_names;
pub mod ntfs_mft;
pub mod online_only;
pub mod opener;
pub mod paths;
pub mod pdf_process;
pub mod previous_name;
pub mod process_identity;
pub mod process_probe;
pub mod process_runner;
pub mod quarantine_fs;
pub mod quick_access;
mod rename_no_replace;
pub mod scheduler;
pub mod shell;
pub mod shell_hook;
pub mod shell_menu;
pub mod smb_mount;
pub mod smb_network;
#[cfg(windows)]
pub mod sparse_copy;
pub mod terminal;
pub mod trash;
pub mod user_env;
pub mod vcs_clients;

#[cfg(windows)]
pub use rename_no_replace::{
    create_staging_file, create_staging_file_rw, open_sequential_read, rename_checked_directory,
    rename_open_handle_no_replace,
};
pub use rename_no_replace::{
    rename as rename_no_replace, supported as rename_no_replace_supported,
};

/// Errors from platform (OS) integration.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PlatformError {
    /// Placeholder until OS-specific backends are implemented.
    #[error("platform integration is not implemented yet")]
    Unimplemented,

    /// Quickthorn's durable data directory could not be resolved from the OS
    /// environment (missing home / app-data base, empty override, …).
    #[error("cannot resolve Quickthorn data directory: {reason}")]
    DataDirUnavailable {
        /// Human-readable reason naming what was missing or empty.
        reason: String,
    },

    /// A candidate drive/mount could not be queried during enumeration.
    ///
    /// Reported per-candidate so a single failure degrades enumeration
    /// instead of discarding the entries that did enumerate successfully —
    /// see [`drives::DriveSnapshot`].
    #[error("drive {root} could not be enumerated: {reason}")]
    DriveUnavailable {
        /// Display form of the candidate mount root that failed.
        root: String,
        /// Human-readable reason (e.g. an `io::Error` message).
        reason: String,
    },

    /// A drive root inspection failed without proving current unavailability.
    ///
    /// The network entry remains in the snapshot with cached access Unknown.
    #[error("drive {root} access inspection was inconclusive: {reason}")]
    DriveInspectionInconclusive {
        /// Display form of the candidate mount root that was inspected.
        root: String,
        /// Human-readable reason from the inconclusive inspection failure.
        reason: String,
    },

    /// A listable drive/mount could not report its filesystem capacity.
    ///
    /// The drive remains in the snapshot with unknown capacity; this error
    /// records only the failed capacity decoration.
    #[error("drive {root} space could not be queried: {reason}")]
    DriveSpaceUnavailable {
        /// Display form of the mount root whose capacity query failed.
        root: String,
        /// Human-readable reason from the native capacity call.
        reason: String,
    },
}

/// Result alias for platform fallible paths.
pub type Result<T> = std::result::Result<T, PlatformError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_error_display_is_actionable() {
        let err = PlatformError::Unimplemented;
        let msg = err.to_string();
        assert!(
            msg.contains("not implemented"),
            "PlatformError display should be actionable, got: {msg}"
        );
    }

    /// Task 1.1: the drive-enumeration error path is typed (a distinct
    /// variant, not a stringly-typed catch-all) and its display names both
    /// the failing root and the reason, so a surfaced error is actionable.
    #[test]
    fn drive_unavailable_error_display_names_root_and_reason() {
        let err = PlatformError::DriveUnavailable {
            root: "/broken".to_string(),
            reason: "permission denied".to_string(),
        };
        let msg = err.to_string();
        assert!(
            msg.contains("/broken"),
            "message should name the failing root, got: {msg}"
        );
        assert!(
            msg.contains("permission denied"),
            "message should carry the reason, got: {msg}"
        );
    }

    #[test]
    fn drive_space_unavailable_is_distinct_and_actionable() {
        let err = PlatformError::DriveSpaceUnavailable {
            root: "/stale-share".to_string(),
            reason: "device is not ready".to_string(),
        };
        assert_ne!(
            err,
            PlatformError::DriveUnavailable {
                root: "/stale-share".to_string(),
                reason: "device is not ready".to_string(),
            }
        );
        let msg = err.to_string();
        assert!(msg.contains("/stale-share"), "message omitted root: {msg}");
        assert!(
            msg.contains("device is not ready"),
            "message omitted reason: {msg}"
        );
    }
}
