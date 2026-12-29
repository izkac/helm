//! Shared validation and observation types for explicit dynamic favorite targets.
//!
//! Templates use the closed core grammar: at most 4,096 UTF-8 bytes and 32
//! tokens, with 128-byte names and 255-byte newest patterns. Schema lengths
//! count JSON characters; core additionally enforces these byte/placement limits.
//! Environment values (32,767 bytes) and resolved paths (32,768 bytes) use native
//! storage bytes: Unix bytes or Windows UTF-16 storage bytes. JSON character
//! lengths cannot enforce those native bounds.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Expected destinations name the saved pair sides, before swapping panes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DynamicPairExpectation {
    pub left: crate::FavoriteTarget,
    pub right: crate::FavoriteTarget,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct DynamicPairResolutions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<Box<DynamicTargetResolution>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<Box<DynamicTargetResolution>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct DynamicPairSideError {
    pub side: crate::PairSide,
    pub error: DynamicTargetError,
}

/// Applies only to explicit editor/CLI dynamic input, never loaded templates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NativeVariablePolicy {
    #[default]
    Convert,
    Literal,
}

impl NativeVariablePolicy {
    pub(crate) fn is_convert(&self) -> bool {
        *self == Self::Convert
    }

    /// Schemars otherwise hides a default that serde omits on serialization.
    pub(crate) fn schema_skips_default(_: &Self) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DynamicDraftWarning {
    UndefinedVariable { name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DynamicTargetClass {
    NoIo,
    FileSystem,
}

/// Saved syntax from the parsed-template cache, never a resolved destination.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DynamicTargetObservation {
    #[schemars(length(max = 4096))]
    pub template: String,
    pub class: DynamicTargetClass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TemplateProblem {
    UnknownToken,
    WrongCase,
    MisplacedToken,
    RepeatedBase,
    RepeatedNewest,
    EmptyToken,
    UnclosedToken,
    UnescapedBrace,
    InvalidName,
    InvalidPattern,
    RelativeTemplate,
    Traversal,
    LimitExceeded,
    InvalidRemotePath,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KnownFolder {
    Home,
    Desktop,
    Documents,
    Downloads,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InvalidResolvedPathCause {
    NotAbsolute,
    Traversal,
    UnsupportedForm,
    TooLong,
    InvalidComponent,
}

/// Names only: native environment values occur solely in the destination.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct DynamicResolutionFacts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_date: Option<String>,
    #[serde(default)]
    #[schemars(length(max = 32))]
    pub variables: Vec<String>,
    #[serde(default)]
    #[schemars(length(max = 32))]
    pub known_folders: Vec<KnownFolder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest: Option<NewestResolutionFact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_root: Option<crate::FavoriteTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct NewestResolutionFact {
    pub name: crate::FavoritePathSegment,
    pub examined: u64,
    pub skipped_missing_mtime: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnsupportedLocationCause {
    Remote,
    Archive,
    Virtual,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DynamicTargetError {
    InvalidTemplate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record_id: Option<String>,
        offset: u32,
        problem: TemplateProblem,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suggestion: Option<String>,
    },
    LocalOnlyToken {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record_id: Option<String>,
        token: String,
        offset: u32,
    },
    UndefinedVariable {
        name: String,
    },
    EmptyVariable {
        name: String,
    },
    EnvironmentValueTooLong {
        name: String,
        max: u64,
    },
    UnavailableKnownFolder {
        folder: KnownFolder,
    },
    LocalDateUnavailable,
    InvalidResolvedPath {
        cause: InvalidResolvedPathCause,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    NeedsResolution {
        template: String,
    },
    NoMatch {
        parent: crate::FavoriteTarget,
        pattern: String,
    },
    TooManyEntries {
        parent: crate::FavoriteTarget,
        limit: u64,
        examined: u64,
    },
    UnsupportedLocation {
        cause: UnsupportedLocationCause,
    },
    Cancelled,
    ResolutionExpired {
        intent: String,
        generation: u64,
    },
    NoRepository {
        start: crate::FavoriteTarget,
    },
    NoCurrentFolder,
    MissingFolder {
        plan: Box<MissingFolderPlan>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MissingFolderBlockedBy {
    Remote,
    MissingBase,
    Newest,
    NonLiteralOrDate,
    ProbeLimit,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct MissingFolderPlan {
    pub resolved: crate::ResolvedFolderDestination,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_ancestor: Option<crate::FavoriteTarget>,
    #[schemars(length(max = 8))]
    pub missing: Vec<crate::FavoritePathSegment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<crate::FavoriteTarget>,
    pub creatable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<MissingFolderBlockedBy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HotlistCreateMissingFolderArgs {
    pub id: String,
    pub expected: crate::FavoriteTarget,
    pub capture: crate::FolderOpenContext,
    #[schemars(length(min = 1, max = 128))]
    pub intent: String,
    #[serde(default)]
    pub confirmed: bool,
    #[serde(default)]
    pub mode: crate::FolderOpenMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<crate::PairSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_mode: Option<crate::PairOpenMode>,
    #[serde(default)]
    pub swap: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MissingFolderCreationStatus {
    Pending,
    Opened,
    Failed,
    Cancelled,
    Stale,
    ResolutionChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreatedMissingFolder {
    pub segment: crate::FavoritePathSegment,
    pub target: crate::FavoriteTarget,
    pub job: crate::JobId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MissingFolderCreationResult {
    pub intent: String,
    pub status: MissingFolderCreationStatus,
    pub plan: MissingFolderPlan,
    #[schemars(length(max = 8))]
    pub created: Vec<CreatedMissingFolder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_job: Option<crate::JobId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<crate::ApiError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<crate::FolderOpenResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_open: Option<crate::PairOpenResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<DynamicTargetResolution>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DynamicResolveSource {
    Favorite {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        side: Option<crate::PairSide>,
    },
    Draft {
        target: crate::FavoriteTarget,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DynamicResolveArgs {
    pub source: DynamicResolveSource,
    pub context: crate::FolderOpenContext,
    #[schemars(length(min = 1, max = 128))]
    pub intent: String,
    pub generation: u64,
    #[serde(default)]
    pub allow_filesystem: bool,
    #[serde(default)]
    pub native_variables: NativeVariablePolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_folder: Option<crate::FavoriteTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DynamicResolutionStatus {
    Pending,
    Complete,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DynamicResolutionProgress {
    Normal,
    Slow,
    Stalled,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DynamicResolutionOutcome {
    Resolved {
        destination: Box<crate::ResolvedFolderDestination>,
    },
    Error {
        error: crate::ApiError,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct DynamicTargetResolution {
    #[schemars(length(min = 1, max = 128))]
    pub intent: String,
    pub generation: u64,
    pub store_revision: String,
    pub source: DynamicResolveSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_target: Option<crate::FavoriteTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 4096))]
    pub canonical_template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<DynamicTargetClass>,
    pub status: DynamicResolutionStatus,
    pub progress: DynamicResolutionProgress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<DynamicResolutionOutcome>,
    #[serde(default)]
    pub facts: DynamicResolutionFacts,
    #[serde(default)]
    pub warnings: Vec<DynamicDraftWarning>,
}

/// Exact retained explicit resolution; never an implicit permission grant.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct DynamicResolutionRef {
    #[schemars(length(min = 1, max = 128))]
    pub intent: String,
    pub generation: u64,
}
