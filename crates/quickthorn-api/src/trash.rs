//! Bounded wire contracts for the Trash pane route, inventory window, and commands.
//!
//! Native filename byte arrays and backend payload paths never cross this API:
//! rows carry opaque platform-minted keys (`v1:...`), lossy display text for
//! presentation, and nullable metadata.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ConflictPolicy, PaneSide, TabId, VPathRepr};

/// Default number of rows returned by [`crate::Query::TrashWindow`].
pub const DEFAULT_TRASH_WINDOW_LEN: u32 = 64;

/// Maximum number of rows a single [`crate::Query::TrashWindow`] call may ask for.
pub const MAX_TRASH_WINDOW_LEN: u32 = 256;

/// Maximum number of rows retained in memory by one Trash route session.
pub const MAX_TRASH_RETAINED_ROWS: usize = 100_000;

/// Coarse entry kind of a listed trash item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrashItemKind {
    File,
    Directory,
    Symlink,
    Other,
}

/// Completion state of one trash source observed during enumeration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrashSourceState {
    Complete,
    Partial,
    TimedOut,
    Unreadable,
    NotChecked,
}

/// Diagnostic summary for one trash source (e.g. home trash, mount topdir, Recycle Bin).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrashSourceStatus {
    pub id: String,
    pub label: String,
    pub state: TrashSourceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub orphan_info_count: u64,
    #[serde(default)]
    pub malformed_count: u64,
}

/// Sort column for a Trash inventory window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrashSortField {
    Name,
    OriginalLocation,
    #[default]
    DeletedAt,
    Size,
}

/// Sort specification for a Trash inventory window.
///
/// Defaults to newest-deleted first (`DeletedAt`, descending), with unknown
/// values ordered last regardless of direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct TrashSort {
    pub field: TrashSortField,
    pub descending: bool,
}

impl Default for TrashSort {
    fn default() -> Self {
        Self {
            field: TrashSortField::DeletedAt,
            descending: true,
        }
    }
}

/// Whether the current platform supports in-Quickthorn trash enumeration and restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TrashPlatformSupport {
    Supported,
    Unsupported {
        /// Plain explanation shown to the user (for example, macOS requires Finder).
        reason: String,
        /// True when `Command::OpenOsTrash` can open the OS trash in the system file manager.
        can_open_os_trash: bool,
    },
}

/// One row of a [`TrashWindow`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrashRow {
    /// Opaque platform-minted key (`v1:...`). Never display text.
    pub key: String,
    /// Lossy display name for presentation only.
    pub name: String,
    /// Display original location, or `None` when unknown (e.g. orphaned payload).
    pub original_location: Option<String>,
    /// Deletion time as UTC unix seconds, or `None` when unknown.
    pub deleted_at_secs: Option<i64>,
    /// Item size in bytes, or `None` when unknown.
    pub size_bytes: Option<u64>,
    pub kind: TrashItemKind,
    /// Stable source identifier.
    pub source_id: String,
    /// Human-facing source label.
    pub source_label: String,
    /// Whether restore-to-original is available (`false` for orphaned payloads without original path).
    pub can_restore_original: bool,
    /// Whether this row is currently selected in the Trash tab.
    pub selected: bool,
}

/// Bounded inventory window returned by [`crate::Query::TrashWindow`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrashWindow {
    pub pane: PaneSide,
    pub tab: TabId,
    pub generation: u64,
    pub selection_revision: u64,
    /// Total retained rows in this Trash session before quick-filter narrowing.
    pub total: u64,
    /// Total retained rows matching the active quick filter.
    pub filtered_total: u64,
    /// True when the platform reported more than [`MAX_TRASH_RETAINED_ROWS`] items.
    pub truncated: bool,
    /// Total items seen during enumeration (may exceed `total` when `truncated` is true).
    pub total_seen: u64,
    /// True while background enumeration is still running.
    pub loading: bool,
    pub sort: TrashSort,
    pub filter: String,
    pub cursor: Option<String>,
    pub selected_count: u64,
    pub sources: Vec<TrashSourceStatus>,
    pub support: TrashPlatformSupport,
    pub rows: Vec<TrashRow>,
}

/// Bounded capture carried by `trash.restore`, `trash.restore_to`, `trash.purge`,
/// and `trash.empty` instead of arrays of item keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrashCapture {
    pub pane: PaneSide,
    pub tab: TabId,
    pub inventory_generation: u64,
    pub selection_revision: u64,
}

/// Arguments for `trash.open`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrashOpenArgs {
    /// Target pane; defaults to the active pane when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PaneSide>,
}

/// Arguments for `trash.restore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrashRestoreArgs {
    pub capture: TrashCapture,
    /// Conflict policy (`Ask`, `Skip`, `Rename`, `Fail`). `Overwrite` and
    /// `OverwriteOlder` are always refused. Defaults to `Ask`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_policy: Option<ConflictPolicy>,
}

/// Arguments for `trash.restore_to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrashRestoreToArgs {
    pub capture: TrashCapture,
    /// Captured local destination folder; defaults to the opposite pane's File route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<VPathRepr>,
    /// Conflict policy (`Ask`, `Skip`, `Rename`, `Fail`). `Overwrite` and
    /// `OverwriteOlder` are always refused. Defaults to `Ask`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_policy: Option<ConflictPolicy>,
}

/// Arguments for `trash.purge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrashPurgeArgs {
    pub capture: TrashCapture,
    /// Must be `true` to permanently delete; no user setting can disable confirmation.
    #[serde(default)]
    pub confirmed: bool,
}

/// Arguments for `trash.empty`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrashEmptyArgs {
    pub capture: TrashCapture,
    /// Must be `true` to permanently empty; no user setting can disable confirmation.
    #[serde(default)]
    pub confirmed: bool,
}

/// Bundled command argument contracts exported into [`crate::PublicApiSurface`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrashCommandContracts {
    pub open: TrashOpenArgs,
    pub restore: TrashRestoreArgs,
    pub restore_to: TrashRestoreToArgs,
    pub purge: TrashPurgeArgs,
    pub empty: TrashEmptyArgs,
}
