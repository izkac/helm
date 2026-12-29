//! Read-only `.quickthorn/places.toml` v1 contracts. Core owns validation and discovery.
//!
//! String limits count UTF-8 bytes (JSON Schema lengths are only an upper
//! bound). Targets are literal portable segments: `.` alone is the root;
//! no expansion, normalization, case folding or canonicalization is allowed.
//! Validation is all-or-nothing, including duplicate targets and more than
//! 16 distinct groups. Labels/groups reject controls and bidi formatting.

use schemars::{schema::Schema, JsonSchema};
use serde::{Deserialize, Serialize};

use crate::{CapturedFolderPane, VPathRepr};

pub const PROJECT_PLACES_VERSION: u32 = 1;
pub const PROJECT_PLACES_MAX_FILE_BYTES: usize = 64 * 1024;
pub const PROJECT_PLACES_MAX_ENTRIES: usize = 100;
pub const PROJECT_PLACES_MAX_GROUPS: usize = 16;
pub const PROJECT_PLACES_MAX_LABEL_BYTES: usize = 128;
pub const PROJECT_PLACES_MAX_GROUP_BYTES: usize = 64;
pub const PROJECT_PLACES_MAX_TARGET_BYTES: usize = 1024;
pub const PROJECT_PLACES_MAX_TARGET_SEGMENTS: usize = 32;
pub const PROJECT_PLACES_MAX_SEGMENT_BYTES: usize = 255;
pub const PROJECT_PLACES_MAX_DIAGNOSTICS: usize = 16;
pub const PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES: usize = 256;
pub const PROJECT_PLACES_QUICK_MENU_LIMIT: usize = 12;

fn version_schema(generator: &mut schemars::gen::SchemaGenerator) -> Schema {
    let mut schema = u32::json_schema(generator).into_object();
    schema.enum_values = Some(vec![PROJECT_PLACES_VERSION.into()]);
    schema.into()
}

/// File shape, not a validation certificate. Use core's parser for untrusted bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectPlacesDocument {
    #[schemars(schema_with = "version_schema")]
    pub version: u32,
    #[serde(default)]
    #[schemars(length(max = 100))]
    pub place: Vec<ProjectPlaceDefinition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectPlaceDefinition {
    #[schemars(length(min = 1, max = 128))]
    pub label: String,
    #[schemars(length(min = 1, max = 1024))]
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 64))]
    pub group: Option<String>,
}

/// Opaque identity derived from the logical project root and target segments.
/// File order, labels and cache revisions do not participate in identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ProjectPlaceIdentity(pub String);

/// Pick-only provenance. Consumers verify links separately before acting.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectPlaceProvenance {
    pub project_root: VPathRepr,
    #[schemars(length(min = 1, max = 1024))]
    pub relative_target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectPlacesStatus {
    Disabled,
    NotApplicable,
    Pending,
    None,
    Active,
    Invalid,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectPlacesField {
    File,
    Version,
    Place,
    Label,
    Group,
    Target,
}

/// Bounded text includes any excerpt; raw file content is never a separate field.
/// `index` is zero-based; `line` is one-based when a TOML span is available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectPlacesDiagnostic {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    pub field: ProjectPlacesField,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[schemars(length(max = 256))]
    pub message: String,
}

/// Cache-only pane observation, also carried beside a folder-search window.
/// Invalid/unavailable states explain their reason through bounded diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectPlacesState {
    pub status: ProjectPlacesStatus,
    pub root: Option<VPathRepr>,
    pub file: Option<VPathRepr>,
    pub revision: String,
    #[schemars(length(max = 16))]
    pub diagnostics: Vec<ProjectPlacesDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectPlaceEntry {
    pub id: ProjectPlaceIdentity,
    #[schemars(length(min = 1, max = 128))]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 64))]
    pub group: Option<String>,
    #[schemars(length(min = 1, max = 1024))]
    pub relative_target: String,
    /// Absolute logical VFS destination, never a canonical/native expansion.
    pub destination: VPathRepr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectPlacesSnapshot {
    #[serde(flatten)]
    pub state: ProjectPlacesState,
    #[schemars(length(max = 100))]
    pub entries: Vec<ProjectPlaceEntry>,
}

/// Show the cached project's file in this exact captured pane/tab, even if invalid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectPlacesShowFileArgs {
    pub context: CapturedFolderPane,
}

/// Resolve the stable identity against the captured pane's current project cache,
/// then use the existing personal favorites Add semantics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectPlaceAddFavoriteArgs {
    pub context: CapturedFolderPane,
    pub id: ProjectPlaceIdentity,
}

/// Schema inventory for Execute's typed JSON arguments and the read-only file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectPlacesContracts {
    pub document: ProjectPlacesDocument,
    pub show_file: ProjectPlacesShowFileArgs,
    pub add_favorite: ProjectPlaceAddFavoriteArgs,
}
