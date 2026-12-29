//! Bounded results of a read-only file comparison.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ApiError, VPathRepr};

/// Maximum rows returned by a diff window.
pub const MAX_DIFF_WINDOW_ROWS: u32 = 32;

/// Bytes per binary row.
pub const DIFF_HEX_ROW_BYTES: usize = 16;

/// Arguments to the registered `compare.files` command.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CompareFilesArgs {
    /// Supply both paths, or omit both to use the workspace selection/cursors.
    pub left: Option<VPathRepr>,
    pub right: Option<VPathRepr>,
    /// Restart the current comparison on its retained paths. Omit both explicit paths.
    pub session: Option<u64>,
    /// Ignore Unicode whitespace within a line.
    pub ignore_whitespace: bool,
    /// Compare Unicode lowercase text.
    pub ignore_case: bool,
    /// Lower the default 32 MiB per-file text limit. Zero selects binary mode
    /// for nonempty files.
    pub text_limit_bytes: Option<u32>,
}

/// Progress is retained even when the event stream is missed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Comparing,
    Ready,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

/// The reason comparison switched to binary mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffBinaryReason {
    BinaryContent,
    TextSizeLimit,
    TextLineLimit,
    TextWorkLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffMode {
    Text,
    Binary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffLine {
    /// One-based source line number.
    pub number: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffTextRow {
    pub left: Option<DiffLine>,
    pub right: Option<DiffLine>,
    /// Zero-based aligned row where this change hunk begins.
    pub hunk: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffHexRow {
    pub offset: u64,
    pub left: Vec<u8>,
    pub right: Vec<u8>,
    /// Absolute offsets, including bytes present on only one side.
    pub different_offsets: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiffRows {
    Text { rows: Vec<DiffTextRow> },
    Binary { rows: Vec<DiffHexRow> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffWindowAnswer {
    pub session: u64,
    pub left: VPathRepr,
    pub right: VPathRepr,
    /// Side captions when the paths are not what the user compared, such as
    /// Git versions read into temporary files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<[String; 2]>,
    pub status: DiffStatus,
    /// Furthest byte reached per side. Restarting in binary mode preserves progress.
    pub bytes_read: [u64; 2],
    pub mode: Option<DiffMode>,
    pub encodings: Option<[DiffEncoding; 2]>,
    pub binary_reason: Option<DiffBinaryReason>,
    pub different_bytes: Option<u64>,
    pub total_rows: Option<u64>,
    pub hunk_count: Option<u32>,
    /// Closest hunk starts strictly before and after the requested offset.
    pub previous_hunk: Option<u64>,
    pub next_hunk: Option<u64>,
    /// A ready binary session can still be loading the requested window.
    pub window_pending: bool,
    pub window: Option<DiffRows>,
    pub error: Option<ApiError>,
}
