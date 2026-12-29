use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{FileColorSlot, WindowResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileColorKind {
    File,
    Dir,
    Symlink,
}

/// A rule in evaluation order. All specified conditions must match.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileColorRule {
    pub id: String,
    pub name: String,
    pub color: FileColorSlot,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    pub kind: Option<FileColorKind>,
    pub hidden: Option<bool>,
    pub readonly: Option<bool>,
    pub system: Option<bool>,
    pub executable: Option<bool>,
    pub min_size: Option<String>,
    pub max_size: Option<String>,
    pub newer_than: Option<String>,
    pub older_than: Option<String>,
}

fn enabled_by_default() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileColorLoadState {
    Missing,
    Loaded,
    LoadFailed { path: String, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct FileColorLimits {
    pub max_file_bytes: usize,
    pub max_rules: usize,
    pub max_name_patterns: usize,
    pub max_pattern_chars: usize,
    pub max_preview_rows: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct FileColorRulesResult {
    pub rules: Vec<FileColorRule>,
    /// Opaque revision echoed when saving an edit.
    pub revision: String,
    pub status: FileColorLoadState,
    pub limits: FileColorLimits,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema)]
pub struct FileColorValidationIssue {
    pub path: String,
    /// One-based index into the submitted rule list, when applicable.
    pub rule_index: Option<usize>,
    pub rule_id: Option<String>,
    pub field: String,
    pub message: String,
    pub fix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct FileColorPreviewResult {
    /// Present for a valid draft, with the draft's slot and rule id on each matching row.
    pub window: Option<WindowResult>,
    pub issues: Vec<FileColorValidationIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct FileColorSaveResult {
    pub revision: String,
    pub rules: Vec<FileColorRule>,
    /// During a dry run, the current store alongside the proposed rules and revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<FileColorRulesResult>,
}
