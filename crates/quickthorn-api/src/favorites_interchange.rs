//! Bounded favorites import/export contracts. Core validates untrusted input.
use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{FavoritePlace, FavoritePlaceTarget};

pub const FAVORITES_IMPORT_DEFAULT_LEN: u32 = 50;
pub const FAVORITES_IMPORT_MAX_LEN: u32 = 200;
pub const FAVORITES_IMPORT_MAX_CANDIDATES: usize = 10_000;
pub const FAVORITES_IMPORT_MAX_VARIABLES: usize = 32;
pub const FAVORITES_IMPORT_MAX_REPORTS: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoritesImportSource {
    TotalCommander,
    DoubleCommander,
    Explorer,
    Gtk,
    Quickthorn,
}

/// Platform availability for one source; the shared preview command can still
/// accept file sources when Explorer Quick Access is unavailable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FavoritesImportSourceAvailability {
    pub source: FavoritesImportSource,
    pub unavailable_reason: Option<FavoritesInterchangeError>,
}

fn automatic_encoding() -> String {
    "auto".into()
}

fn import_variables_schema(
    generator: &mut schemars::gen::SchemaGenerator,
) -> schemars::schema::Schema {
    let mut schema = BTreeMap::<String, String>::json_schema(generator).into_object();
    schema.object().max_properties = Some(FAVORITES_IMPORT_MAX_VARIABLES as u32);
    let mut name = schemars::schema::SchemaObject::default();
    name.string().max_length = Some(65536);
    schema.object().property_names = Some(Box::new(name.into()));
    let mut value = String::json_schema(generator).into_object();
    value.string().max_length = Some(4096);
    schema.object().additional_properties = Some(Box::new(value.into()));
    schema.into()
}

/// Encoding choices are validated by core, including Windows `codepage:N`.
/// Variables are path values, never shell input: at most 32, names at most
/// 65536 UTF-8 bytes and values at most 4096. Schema character bounds are upper
/// bounds; core enforces the stricter byte lengths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportOptions {
    #[serde(default = "automatic_encoding")]
    #[schemars(length(max = 32))]
    pub encoding: String,
    #[serde(default)]
    #[schemars(schema_with = "import_variables_schema")]
    pub variables: BTreeMap<String, String>,
}

impl Default for FavoritesImportOptions {
    fn default() -> Self {
        Self {
            encoding: automatic_encoding(),
            variables: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportPreviewArgs {
    pub source: FavoritesImportSource,
    #[serde(default)]
    #[schemars(length(max = 32768))]
    pub path: Option<String>,
    #[serde(default)]
    pub options: FavoritesImportOptions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportApplyArgs {
    pub preview: String,
    pub expected_revision: String,
    /// None uses preview defaults; an explicit empty list selects nothing.
    #[serde(default)]
    #[schemars(length(max = 10000))]
    pub select: Option<Vec<String>>,
    #[serde(default)]
    pub select_all: bool,
    #[serde(default)]
    #[schemars(length(max = 10000))]
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportCancelArgs {
    pub preview: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoritesExportFormat {
    Quickthorn,
    Gtk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesExportArgs {
    pub format: FavoritesExportFormat,
    #[schemars(length(max = 32768))]
    pub path: String,
    #[serde(default)]
    pub overwrite: bool,
}

/// Mirrors a place using the existing lossless typed targets, without IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FavoritesImportPlace {
    Folder {
        target: FavoritePlaceTarget,
    },
    Pair {
        left: FavoritePlaceTarget,
        right: FavoritePlaceTarget,
    },
}

impl From<FavoritePlace> for FavoritesImportPlace {
    fn from(place: FavoritePlace) -> Self {
        match place {
            FavoritePlace::Folder(target) => Self::Folder { target },
            FavoritePlace::Pair { left, right } => Self::Pair { left, right },
        }
    }
}

impl From<FavoritesImportPlace> for FavoritePlace {
    fn from(place: FavoritesImportPlace) -> Self {
        match place {
            FavoritesImportPlace::Folder { target } => Self::Folder(target),
            FavoritesImportPlace::Pair { left, right } => Self::Pair { left, right },
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum FavoritesImportStatus {
    New,
    AlreadySaved,
    DuplicateInSource,
    Unsupported,
    RemoteWithoutConnection,
    AmbiguousConnection,
    UnresolvedVariable,
    SkippedCommand,
    OverLimit,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum FavoritesImportNoteKind {
    ControlsRemoved,
    BidiRemoved,
    EmptyLabelFallback,
    LabelShortened,
    FlattenedSubmenu,
    UnclosedSubmenu,
    AcceleratorRemoved,
    AcceleratorMapped,
    AcceleratorAmbiguous,
    QuickKeyInvalid,
    QuickKeyOccupied,
    SharedLabel,
    VariableExpanded,
    VariableUnresolved,
    TemplatePreserved,
    SecondPaneDropped,
    SortIgnored,
    AliasInvalid,
    AliasConflict,
    PinStateUnknown,
    SourceLimitReached,
    StoreLimitExceeded,
    RedirectNotFollowed,
    IgnoredAfterGap,
    SkippedCommand,
}

/// Detail has already been sanitized/redacted by core. Never raw parser text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportNote {
    pub kind: FavoritesImportNoteKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 1024))]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoritesImportUnsupportedReason {
    Credentials,
    ShellNamespace,
    FilesystemPlugin,
    DriveRelative,
    RelativePath,
    UnsupportedScheme,
    ForeignPlatform,
    UncRoutingUnavailable,
    UnknownTargetKind,
    UnresolvedEntry,
    Encoding,
    InvalidTarget,
    NotFilesystemFolder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportCandidate {
    pub id: String,
    #[schemars(length(max = 256))]
    pub label: String,
    #[schemars(length(max = 256))]
    pub group: Option<String>,
    pub place: Option<FavoritesImportPlace>,
    #[schemars(length(max = 64))]
    pub alias: Option<String>,
    #[schemars(range(min = 1, max = 9))]
    pub quick_key: Option<u8>,
    pub status: FavoritesImportStatus,
    #[schemars(length(max = 64))]
    pub notes: Vec<FavoritesImportNote>,
    pub reason: Option<FavoritesImportUnsupportedReason>,
    pub selectable: bool,
    pub selected: bool,
    pub existing_favorite_id: Option<String>,
    /// Ambiguity details are available through the preview-bound matching-ID query.
    #[serde(default)]
    pub matching_connection_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportConnectionMatchesWindow {
    pub preview: String,
    #[schemars(length(max = 32))]
    pub candidate: String,
    pub offset: u64,
    pub total: u64,
    #[schemars(length(max = 200))]
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoritesImportState {
    Pending,
    Ready,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportStarted {
    pub preview: String,
    pub state: FavoritesImportState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportPreviewWindow {
    pub preview: String,
    pub source: FavoritesImportSource,
    pub state: FavoritesImportState,
    #[schemars(length(max = 200))]
    pub candidates: Vec<FavoritesImportCandidate>,
    pub offset: u64,
    pub total: u64,
    pub counts: BTreeMap<FavoritesImportStatus, u64>,
    /// Totals over the complete preview, independent of paging/filtering.
    pub note_counts: BTreeMap<FavoritesImportNoteKind, u64>,
    pub digest: Option<String>,
    pub store_revision: Option<String>,
    pub connections_revision: Option<String>,
    pub options: FavoritesImportOptions,
    pub limits_exceeded: bool,
    /// Source-wide reports such as redirects and ignored numbering gaps.
    #[schemars(length(max = 10000))]
    pub reports: Vec<FavoritesImportNote>,
    pub error: Option<FavoritesInterchangeError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportApplied {
    pub preview: String,
    #[schemars(length(max = 10000))]
    pub favorite_ids: Vec<String>,
    #[schemars(length(max = 256))]
    pub group_ids: Vec<String>,
    pub revision: String,
    pub undo_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesImportCancelled {
    pub preview: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesExportDropped {
    pub groups: u64,
    pub aliases: u64,
    pub quick_keys: u64,
    pub pairs: u64,
    pub dynamic_targets: u64,
    pub unresolved: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesExported {
    pub format: FavoritesExportFormat,
    pub written: u64,
    pub dropped: FavoritesExportDropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoritesImportBound {
    SourceBytes,
    ConnectionsBytes,
    StoreBytes,
    LineBytes,
    AttributeBytes,
    XmlDepth,
    MenuDepth,
    Candidates,
    Variables,
    VariableBytes,
    Favorites,
    Groups,
    LabelBytes,
    AliasBytes,
    TargetBytes,
    ExportBytes,
    PreviewWindow,
    SourceReports,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoritesImportSyntaxProblem {
    InvalidDocument,
    DoctypeForbidden,
    InvalidUtf8,
    UnsupportedVersion,
    UnknownTopLevelField,
    MissingRequiredField,
    InvalidAttribute,
    UnbalancedXml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoritesInterchangeOperation {
    ReadSource,
    ReadStore,
    Apply,
    WriteExport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoritesImportOptionField {
    SourcePath,
    Encoding,
    Variables,
    Selection,
    Preview,
    Candidate,
    ExpectedRevision,
    ExpectedDigest,
    Destination,
}

/// Safe error vocabulary: do not copy raw input or parser diagnostics here.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FavoritesInterchangeError {
    StalePreview {
        preview: String,
    },
    RevisionConflict {
        expected: String,
        current: String,
    },
    DigestConflict {
        expected: String,
        current: String,
    },
    LimitExceeded {
        bound: FavoritesImportBound,
        limit: u64,
    },
    NothingSelected,
    NoStore,
    StoreLoadFailed,
    SourceUnavailable {
        source: FavoritesImportSource,
        platform: String,
    },
    Encoding {
        encoding: String,
    },
    Syntax {
        source: FavoritesImportSource,
        problem: FavoritesImportSyntaxProblem,
    },
    InvalidOptions {
        field: FavoritesImportOptionField,
    },
    Timeout,
    Cancelled,
    DestinationExists,
    ForbiddenDestination,
    Io {
        operation: FavoritesInterchangeOperation,
    },
}

/// Argument inventory keeps registry schemas in generated frontend types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoritesInterchangeContracts {
    pub preview: FavoritesImportPreviewArgs,
    pub apply: FavoritesImportApplyArgs,
    pub cancel: FavoritesImportCancelArgs,
    pub export: FavoritesExportArgs,
}
