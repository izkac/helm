//! Directory comparison and synchronization contracts.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::VPathRepr;

pub const MAX_SYNC_WINDOW_ROWS: u32 = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SyncStartArgs {
    /// Supply both roots, or omit both to use the current pane roots.
    pub left: Option<VPathRepr>,
    pub right: Option<VPathRepr>,
    pub subdirs: bool,
    pub by_content: bool,
    pub ignore_date: bool,
    pub asymmetric: bool,
    pub timestamp_tolerance_secs: u64,
    /// Whole-basename wildcard. Directories are traversed independently of the filter.
    pub filter: Option<String>,
    /// Optional positive limit per side, including observations hidden by a wildcard.
    pub entry_limit: Option<u32>,
}

impl Default for SyncStartArgs {
    fn default() -> Self {
        Self {
            left: None,
            right: None,
            subdirs: true,
            by_content: false,
            ignore_date: false,
            asymmetric: false,
            timestamp_tolerance_secs: 0,
            filter: None,
            entry_limit: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncStatus {
    Scanning,
    Ready,
    Cancelled,
    Truncated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncClassification {
    LeftOnly,
    RightOnly,
    LeftNewer,
    RightNewer,
    MetadataDiffers,
    ContentDiffers,
    EqualContent,
    EqualMetadata,
    TypeConflict,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncEntryKind {
    File,
    Directory,
    Link,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SyncRow {
    /// Path relative to the compared roots. Empty denotes the roots themselves.
    pub relative_path: String,
    pub classification: SyncClassification,
    pub kinds: [Option<SyncEntryKind>; 2],
    pub size_bytes: [Option<u64>; 2],
    pub mtimes: [Option<i64>; 2],
    pub issue: Option<String>,
    /// Proposed direction. The plan preview includes any deletion safety barriers.
    pub action: SyncAction,
}

/// Display filter over classified paths. Never changes the synchronization plan.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncRowFilter {
    #[default]
    All,
    Different,
    Issues,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SyncCounts {
    pub all: u32,
    pub different: u32,
    pub issues: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SyncWindowAnswer {
    pub session: u64,
    pub left: VPathRepr,
    pub right: VPathRepr,
    pub status: SyncStatus,
    pub observed_entries: [u32; 2],
    pub bytes_read: [u64; 2],
    pub unreadable: u32,
    /// Result count after applying the display filter.
    pub total_rows: u32,
    /// Counts for the entire comparison before display filtering.
    pub counts: SyncCounts,
    pub offset: u64,
    pub rows: Vec<SyncRow>,
    pub plan_status: SyncPlanStatus,
    /// Proposed totals during verification. Only a finished preview can authorize changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_progress: Option<SyncPlanProgress>,
    pub preview: Option<SyncPlanPreview>,
    pub plan_error: Option<String>,
    pub current_job: Option<crate::JobId>,
    pub completed_jobs: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncAction {
    Automatic,
    CopyLeftToRight,
    CopyRightToLeft,
    DeleteRight,
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SyncSetActionArgs {
    pub relative_path: String,
    pub action: SyncAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SyncApplyArgs {
    pub plan_digest: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncPlanStatus {
    #[default]
    Idle,
    Preparing,
    Previewed,
    Applying,
    Applied,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SyncPlanProgress {
    pub checked_actions: u64,
    pub copy_count: u32,
    pub overwrite_count: u32,
    pub create_directories: u32,
    pub delete_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SyncPlanPreview {
    pub plan_digest: String,
    /// Files copied to previously absent destinations.
    pub copy_count: u32,
    /// Existing files replaced by an approved copy.
    pub overwrite_count: u32,
    pub delete_count: u32,
    /// Reviewed removals that cannot be recovered from provider trash.
    #[serde(default)]
    pub permanent_delete_count: u32,
    pub create_directories: u32,
    /// Bytes read from copy sources, including overwrites.
    pub known_bytes: u64,
    pub skipped_unreadable: u32,
    pub deletions_blocked: bool,
    pub blocked_reason: Option<String>,
}
