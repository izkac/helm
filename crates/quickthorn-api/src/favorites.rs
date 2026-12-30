//! Stable favorites and bounded folder navigation contracts.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{DynamicPairExpectation, DynamicPairResolutions, PaneSide, TabId, VPathRepr};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HotlistRelocateArgs {
    #[schemars(regex(pattern = r"^[A-Za-z0-9_-]{1,128}$"))]
    pub id: String,
    /// Opaque random 128-bit right. Echo unchanged; never decode or persist.
    #[schemars(regex(pattern = r"^[0-9a-f]{32}$"))]
    pub token: String,
    pub choice: FavoriteRelocationChoice,
    #[schemars(regex(pattern = r"^[0-9]{1,20}:[0-9a-f]{16}$"))]
    pub expected_revision: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoriteRelocationChoice {
    UpdateAndOpen,
    OpenOnce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RelocationStaleReason {
    UnknownToken,
    Expired,
    TargetChanged,
    CandidateChanged,
    Superseded,
    ContextChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum HotlistRelocateResult {
    Updated {
        mutation: FavoriteMutationResult,
        open: FolderOpenResult,
    },
    OpenOnce {
        open: FolderOpenResult,
    },
    StaleOffer {
        reason: RelocationStaleReason,
    },
    RevisionConflict {
        error: crate::ApiError,
        open_once_available: bool,
        #[schemars(schema_with = "relocation_expiry_schema")]
        expires_at: String,
    },
    VerificationFailed {
        error: crate::ApiError,
    },
}

/// An explicit alias resolution; display strings never reconstruct the target.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolvedAliasPath {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_resolution: Option<Box<crate::DynamicResolutionRef>>,

    pub text: String,
    pub alias: String,
    pub favorite_id: String,
    pub label: String,
    pub rest: String,
    pub target: FavoriteTarget,
    pub display: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_label: Option<String>,
    pub directory_intent: bool,
    pub bare: bool,
    pub store_revision: String,
    /// Exact cached folder matches, bounded by the workspace's open tabs.
    /// Empty for pure, workspace-free alias resolution.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub existing_tabs: Vec<FolderExistingTab>,
}

/// The typed destination shown to the user, rechecked before committing.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AliasPathExpectation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_resolution: Option<Box<crate::DynamicResolutionRef>>,

    pub text: String,
    pub store_revision: String,
    pub target: FavoriteTarget,
    pub directory_intent: bool,
    pub bare: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AliasSuggestion {
    pub favorite_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AliasPathOutcome {
    Resolved { resolution: ResolvedAliasPath },
    Error { error: AliasPathError },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AliasPathInvalidReason {
    Empty,
    TooLong,
    ForbiddenCharacter,
    EscapesTarget,
    UnsupportedSeparator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AliasUnavailableCause {
    NoStore,
    LoadFailed,
    NoValidRevision,
    MigrationRequired,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AliasPathError {
    DynamicTarget {
        text: String,
        favorite_id: String,
        error: Box<crate::DynamicTargetError>,
    },
    UnknownAlias {
        text: String,
        entered_name: String,
        #[serde(default)]
        #[schemars(length(max = 5))]
        suggestions: Vec<AliasSuggestion>,
        literal_hint: String,
    },
    AliasUnavailable {
        text: String,
        cause: AliasUnavailableCause,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diagnostic: Option<String>,
    },
    InvalidAliasPath {
        text: String,
        reason: AliasPathInvalidReason,
    },
    TargetNeedsRepair {
        text: String,
        favorite_id: String,
        cause: String,
    },
    NotAFolderDestination {
        text: String,
        favorite_id: String,
    },
    StaleResolution {
        text: String,
        expected_revision: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_revision: Option<String>,
        /// Fresh resolution or failure; producers never nest another stale wrapper.
        current: Box<AliasPathOutcome>,
    },
    LocalOnly {
        text: String,
        alias: String,
        connection_id: String,
        connection_label: String,
    },
    NotConnected {
        text: String,
        alias: String,
        connection_id: String,
        connection_label: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AliasCompletion {
    pub alias: String,
    pub favorite_id: String,
    pub label: String,
    pub display: String,
    pub insert_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AliasCompletionWindow {
    #[serde(default)]
    #[schemars(length(max = 50))]
    pub rows: Vec<AliasCompletion>,
    pub more: bool,
    pub store_revision: String,
}

/// Core classifies the raw entry; frontends render this observation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FolderEntryObservation {
    Search,
    Path,
    Alias {
        outcome: Box<AliasPathOutcome>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completions: Option<AliasCompletionWindow>,
    },
}

/// Tolerantly loaded legacy aliases can remain searchable but unaddressable.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AliasTokenObservation {
    pub usable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<AliasPathInvalidReason>,
}

/// A transient preview fence for one submitted custom Find root.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindAliasExpectation {
    pub root_index: u32,
    pub expectation: AliasPathExpectation,
}

/// One exact native component. Non-UTF-8 data is tagged with its OS encoding.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FavoritePathSegment {
    Text { value: String },
    Native { encoding: String, hex: String },
}

/// Durable destination identity, independent of presentation and runtime mounts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FavoriteTarget {
    Local {
        segments: Vec<FavoritePathSegment>,
    },
    SavedConnection {
        connection_id: String,
        relative_path: String,
    },
    Template {
        #[schemars(length(max = 4096))]
        template: String,
    },
    RemoteTemplate {
        connection_id: String,
        #[schemars(length(max = 4096))]
        template: String,
    },
    UnresolvedLegacy {
        path: String,
        reason: String,
    },
}

/// A shortcut's metadata. Vec order in its document is its saved order.
///
/// On the wire a folder record has no `kind` and one `target`; a pair has
/// `kind = "pair"` and `left` and `right`. Any other combination is refused
/// while decoding, so a record is always exactly one [`FavoritePlace`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "FavoriteRecordWire", into = "FavoriteRecordWire")]
pub struct FavoriteRecord {
    pub id: String,
    pub name: String,
    pub place: FavoritePlace,
    pub group_id: Option<String>,
    pub alias: Option<String>,
    pub quick_key: Option<u8>,
}

impl FavoriteRecord {
    /// An ungrouped single-folder record without alias, quick key or preset.
    pub fn folder(id: impl Into<String>, name: impl Into<String>, target: FavoriteTarget) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            place: FavoritePlace::Folder(target.into()),
            group_id: None,
            alias: None,
            quick_key: None,
        }
    }

    pub fn kind(&self) -> FavoriteRecordKind {
        self.place.kind()
    }

    /// The one typed target of a single-folder record; `None` for a pair.
    pub fn folder_target(&self) -> Option<&FavoriteTarget> {
        match &self.place {
            FavoritePlace::Folder(folder) => Some(&folder.target),
            FavoritePlace::Pair { .. } => None,
        }
    }
}

/// What a record opens: one folder, or a fixed left and right pair.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FavoritePlace {
    Folder(FavoritePlaceTarget),
    Pair {
        left: FavoritePlaceTarget,
        right: FavoritePlaceTarget,
    },
}

impl FavoritePlace {
    pub fn kind(&self) -> FavoriteRecordKind {
        match self {
            Self::Folder(_) => FavoriteRecordKind::Folder,
            Self::Pair { .. } => FavoriteRecordKind::Pair,
        }
    }

    /// Every stored target in wire order: the folder, or left then right.
    pub fn targets(&self) -> impl Iterator<Item = &FavoritePlaceTarget> {
        let (first, second) = match self {
            Self::Folder(folder) => (folder, None),
            Self::Pair { left, right } => (left, Some(right)),
        };
        std::iter::once(first).chain(second)
    }
}

/// Record kind as observed on the wire. Stored folder records omit `kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoriteRecordKind {
    #[default]
    Folder,
    Pair,
}

impl FavoriteRecordKind {
    /// Whether this is the default single-folder kind.
    pub fn is_folder(&self) -> bool {
        *self == Self::Folder
    }
}

/// The only `kind` value a stored record may carry; absence means folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoritePairKind {
    Pair,
}

/// A pair's fixed side; also names one side for pick-only resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PairSide {
    Left,
    Right,
}

/// A stored target plus its optional arrival view. On the wire the `view`
/// table sits inside the target table, beside `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FavoritePlaceTarget {
    pub target: FavoriteTarget,
    pub view: Option<FavoriteViewPreset>,
}

impl From<FavoriteTarget> for FavoritePlaceTarget {
    fn from(target: FavoriteTarget) -> Self {
        Self { target, view: None }
    }
}

/// Arrival view applied once by a favorite activation. Every field is
/// optional; an absent field leaves that aspect of the view unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoriteViewPreset {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<FavoriteViewSort>,
    /// Quick-filter pattern, 1 to 256 UTF-8 bytes, no control characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<FavoriteHiddenEntries>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing: Option<FavoriteLanding>,
}

/// A preset sort always names both the column and the direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoriteViewSort {
    pub key: FavoriteSortKey,
    pub direction: FavoriteSortDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoriteSortKey {
    Name,
    Ext,
    Size,
    Mtime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoriteSortDirection {
    Asc,
    Desc,
}

impl From<FavoriteSortKey> for crate::SortKey {
    fn from(key: FavoriteSortKey) -> Self {
        match key {
            FavoriteSortKey::Name => Self::Name,
            FavoriteSortKey::Ext => Self::Ext,
            FavoriteSortKey::Size => Self::Size,
            FavoriteSortKey::Mtime => Self::Mtime,
        }
    }
}

impl From<FavoriteSortDirection> for crate::SortDirection {
    fn from(direction: FavoriteSortDirection) -> Self {
        match direction {
            FavoriteSortDirection::Asc => Self::Asc,
            FavoriteSortDirection::Desc => Self::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoriteHiddenEntries {
    Show,
    Hide,
}

/// Cursor landing after the arrival listing completes. The wire literal is
/// exactly `newest-file` (hotlist-store spec), not the snake_case convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum FavoriteLanding {
    #[serde(rename = "newest-file")]
    NewestFile,
}

/// Exact stored shape of a record. Field order keeps folder records
/// byte-identical to the pre-pair layout: `kind`, `left` and `right` are
/// omitted for a folder.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FavoriteRecordWire {
    id: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<FavoritePairKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<FavoritePlaceTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    left: Option<FavoritePlaceTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    right: Option<FavoritePlaceTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quick_key: Option<u8>,
}

impl TryFrom<FavoriteRecordWire> for FavoriteRecord {
    type Error = String;

    fn try_from(wire: FavoriteRecordWire) -> Result<Self, Self::Error> {
        let place =
            match (wire.kind, wire.target, wire.left, wire.right) {
                (None, Some(target), None, None) => FavoritePlace::Folder(target),
                (None, None, _, _) => return Err("missing field `target`".into()),
                (None, Some(_), _, _) => return Err(
                    "a folder favorite has one `target`; `left` and `right` need `kind = \"pair\"`"
                        .into(),
                ),
                (Some(FavoritePairKind::Pair), None, Some(left), Some(right)) => {
                    FavoritePlace::Pair { left, right }
                }
                (Some(FavoritePairKind::Pair), Some(_), _, _) => {
                    return Err("a pair has `left` and `right`, not `target`".into())
                }
                (Some(FavoritePairKind::Pair), None, None, _) => {
                    return Err("missing field `left`".into())
                }
                (Some(FavoritePairKind::Pair), None, Some(_), None) => {
                    return Err("missing field `right`".into())
                }
            };
        Ok(Self {
            id: wire.id,
            name: wire.name,
            place,
            group_id: wire.group_id,
            alias: wire.alias,
            quick_key: wire.quick_key,
        })
    }
}

impl From<FavoriteRecord> for FavoriteRecordWire {
    fn from(record: FavoriteRecord) -> Self {
        let (kind, target, left, right) = match record.place {
            FavoritePlace::Folder(target) => (None, Some(target), None, None),
            FavoritePlace::Pair { left, right } => {
                (Some(FavoritePairKind::Pair), None, Some(left), Some(right))
            }
        };
        Self {
            id: record.id,
            name: record.name,
            kind,
            target,
            left,
            right,
            group_id: record.group_id,
            alias: record.alias,
            quick_key: record.quick_key,
        }
    }
}

// Schema-only mirror of `FavoriteRecordWire`: a folder record or a pair
// record, never a mixture. Its doc comment is the public description.
/// A shortcut's metadata. Vec order in its document is its saved order. A
/// folder record has one `target`; a pair has `kind: "pair"`, `left` and
/// `right`.
#[derive(JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[allow(dead_code)]
enum FavoriteRecordSchema {
    Folder {
        id: String,
        name: String,
        target: FavoritePlaceTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quick_key: Option<u8>,
    },
    Pair {
        id: String,
        name: String,
        kind: FavoritePairKind,
        left: FavoritePlaceTarget,
        right: FavoritePlaceTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quick_key: Option<u8>,
    },
}

impl JsonSchema for FavoriteRecord {
    fn schema_name() -> String {
        "FavoriteRecord".into()
    }

    fn json_schema(generator: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
        FavoriteRecordSchema::json_schema(generator)
    }
}

// Exact stored shape of a target with its optional `view`. The variant list
// mirrors `FavoriteTarget`; the conversions below are exhaustive, so a new
// target form cannot be added to one and forgotten in the other.
/// A typed target as stored in a favorite, with its optional arrival `view`.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum FavoritePlaceTargetWire {
    Local {
        segments: Vec<FavoritePathSegment>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<FavoriteViewPreset>,
    },
    SavedConnection {
        connection_id: String,
        relative_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<FavoriteViewPreset>,
    },
    Template {
        #[schemars(length(max = 4096))]
        template: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<FavoriteViewPreset>,
    },
    RemoteTemplate {
        connection_id: String,
        #[schemars(length(max = 4096))]
        template: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<FavoriteViewPreset>,
    },
    UnresolvedLegacy {
        path: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<FavoriteViewPreset>,
    },
}

impl From<FavoritePlaceTargetWire> for FavoritePlaceTarget {
    fn from(wire: FavoritePlaceTargetWire) -> Self {
        match wire {
            FavoritePlaceTargetWire::Local { segments, view } => Self {
                target: FavoriteTarget::Local { segments },
                view,
            },
            FavoritePlaceTargetWire::SavedConnection {
                connection_id,
                relative_path,
                view,
            } => Self {
                target: FavoriteTarget::SavedConnection {
                    connection_id,
                    relative_path,
                },
                view,
            },
            FavoritePlaceTargetWire::UnresolvedLegacy { path, reason, view } => Self {
                target: FavoriteTarget::UnresolvedLegacy { path, reason },
                view,
            },
            FavoritePlaceTargetWire::Template { template, view } => Self {
                target: FavoriteTarget::Template { template },
                view,
            },
            FavoritePlaceTargetWire::RemoteTemplate {
                connection_id,
                template,
                view,
            } => Self {
                target: FavoriteTarget::RemoteTemplate {
                    connection_id,
                    template,
                },
                view,
            },
        }
    }
}

impl From<FavoritePlaceTarget> for FavoritePlaceTargetWire {
    fn from(place: FavoritePlaceTarget) -> Self {
        let view = place.view;
        match place.target {
            FavoriteTarget::Local { segments } => Self::Local { segments, view },
            FavoriteTarget::SavedConnection {
                connection_id,
                relative_path,
            } => Self::SavedConnection {
                connection_id,
                relative_path,
                view,
            },
            FavoriteTarget::UnresolvedLegacy { path, reason } => {
                Self::UnresolvedLegacy { path, reason, view }
            }
            FavoriteTarget::Template { template } => Self::Template { template, view },
            FavoriteTarget::RemoteTemplate {
                connection_id,
                template,
            } => Self::RemoteTemplate {
                connection_id,
                template,
                view,
            },
        }
    }
}

impl Serialize for FavoritePlaceTarget {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        FavoritePlaceTargetWire::from(self.clone()).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FavoritePlaceTarget {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        FavoritePlaceTargetWire::deserialize(deserializer).map(Self::from)
    }
}

impl JsonSchema for FavoritePlaceTarget {
    fn schema_name() -> String {
        "FavoritePlaceTarget".into()
    }

    fn json_schema(generator: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
        FavoritePlaceTargetWire::json_schema(generator)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoriteGroup {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CapturedFolderPane {
    pub pane: PaneSide,
    pub tab: TabId,
    pub route_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderOpenContext {
    pub source: CapturedFolderPane,
    pub other: CapturedFolderPane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderOpenMode {
    #[default]
    Current,
    NewTab,
    Other,
    OtherNewTab,
    SwitchTab,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderSearchSource {
    #[default]
    All,
    Favorites,
    Recent,
    OpenTabs,
    // Learned folders (folder suggestions, opt-in). Consumers that do not
    // style it render the row as an ordinary non-favorite folder. A doc
    // comment would split this variant out of the string enum in the schema.
    Suggested,
    Project,
}

/// Folder navigation or direct-match-only transfer destination suggestions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderSearchMode {
    #[default]
    Browse,
    Destination,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FolderDestinationAvailability {
    Available,
    NotConnected {
        connection_id: String,
        label: String,
    },
    NeedsRepair {
        reason: String,
    },
    NotRepresentable,
    Unsupported {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderTransferDestination {
    pub target: FavoriteTarget,
    pub display: String,
    pub editable_text: Option<String>,
    pub availability: FolderDestinationAvailability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FolderDestinationInput {
    Favorite {
        id: String,
        /// Required for a pair, refused for a single-folder favorite.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        side: Option<PairSide>,
    },
    SearchResult {
        id: String,
        query: FolderSearchArgs,
        revision: String,
    },
    Target {
        target: FavoriteTarget,
        source: FolderSearchSource,
    },
    Path {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dynamic_resolution: Option<Box<crate::DynamicResolutionRef>>,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderDestinationArgs {
    pub input: FolderDestinationInput,
    pub context: Option<FolderOpenContext>,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderDestinationResolution {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<ResolvedAliasPath>,
    pub generation: u64,
    pub favorite_id: Option<String>,
    pub result_id: Option<String>,
    pub destination: FolderTransferDestination,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct FolderExistingTab {
    pub pane: PaneSide,
    pub tab: TabId,
    pub route_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderSearchRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<crate::FavoriteHealthObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<crate::FavoriteIdentityStatus>,
    /// Shared-project badge and provenance can coexist with every saved/recent field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<crate::ProjectPlaceProvenance>,
    /// Saved template and class only; opening or highlighting does not resolve it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<crate::DynamicTargetObservation>,
    /// A favorite's alias, for a caller that asked for an outline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_token: Option<AliasTokenObservation>,
    /// Live shortcuts for this row's canonical favorite ID, if any.
    #[serde(default)]
    pub bindings: Vec<String>,
    #[serde(default)]
    pub destination: Option<FolderTransferDestination>,
    pub availability: FolderAvailability,
    pub id: String,
    pub name: String,
    pub path: VPathRepr,
    pub target: FavoriteTarget,
    pub favorite_id: Option<String>,
    pub group: Option<String>,
    pub quick_key: Option<u8>,
    pub recent: bool,
    /// Learned suggestion. Omitted when false so a result with no suggestions
    /// keeps the bytes it had before this field existed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub suggested: bool,
    pub existing_tabs: Vec<FolderExistingTab>,
    pub switch_tab: Option<FolderExistingTab>,
    /// The folder favorite's arrival preset, read from the favorites cache.
    /// Present only for a favorite row whose record has one; recent and
    /// open-tab rows that are not favorites never carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<FavoriteViewPreset>,
    /// Present when a saved SFTP or SMB connection matched the search: the
    /// row's target is that connection's saved root. Read from the cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<FolderConnectionObservation>,
}

/// A saved connection behind a folder-search row, from the connection cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderConnectionObservation {
    pub kind: crate::ConnectionKind,
    /// A mount of this connection is listed now. Searching never connects.
    pub connected: bool,
}

/// One side of a stored pair as observed: which side it is, its display path,
/// its typed target, its arrival preset and its cache-only availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FavoritePairSideRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<crate::DynamicTargetObservation>,
    pub side: PairSide,
    /// Display only; activation uses the record ID.
    pub path: VPathRepr,
    pub target: FavoriteTarget,
    #[serde(default)]
    pub view: Option<FavoriteViewPreset>,
    pub availability: FolderAvailability,
}

/// Both sides of a pair, always together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FavoritePairSides {
    pub left: FavoritePairSideRow,
    pub right: FavoritePairSideRow,
}

/// A pair matched by folder search, identified by its record ID. Never merged
/// with the folder or recent row of either side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderSearchPairRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<crate::FavoriteHealthObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<crate::FavoriteIdentityStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_token: Option<AliasTokenObservation>,
    pub id: String,
    pub name: String,
    pub alias: Option<String>,
    pub group: Option<String>,
    #[schemars(range(min = 1, max = 9))]
    pub quick_key: Option<u8>,
    /// Live shortcuts for this record ID, if any.
    #[serde(default)]
    pub bindings: Vec<String>,
    pub left: FavoritePairSideRow,
    pub right: FavoritePairSideRow,
}

/// A saved group and what Open group as tabs would consider in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FavoriteGroupSummary {
    pub id: String,
    pub name: String,
    /// Single-folder favorites eligible to open as tabs.
    pub eligible: u64,
    /// Pairs in the group; they never open as tabs.
    pub pairs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FolderAvailability {
    Ready,
    ConnectionRequired,
    Repair { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FolderSearchArgs {
    /// Exact invoking pane/tab route; absent retains the active-pane legacy behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<CapturedFolderPane>,
    #[serde(
        default = "default_alias_len",
        skip_serializing_if = "is_default_alias_len"
    )]
    #[schemars(range(min = 1, max = 50))]
    pub alias_len: u32,
    pub mode: FolderSearchMode,
    pub generation: u64,
    pub text: String,
    pub source: FolderSearchSource,
    pub offset: u64,
    pub len: u32,
    pub expected_revision: Option<String>,
    /// Ask for the grouped outline; `offset` and `len` then count its positions.
    #[serde(default, skip_serializing_if = "is_false")]
    pub outline: bool,
}

impl Default for FolderSearchArgs {
    fn default() -> Self {
        Self {
            context: None,
            alias_len: default_alias_len(),
            mode: FolderSearchMode::Browse,
            generation: 0,
            text: String::new(),
            source: FolderSearchSource::All,
            offset: 0,
            len: 50,
            expected_revision: None,
            outline: false,
        }
    }
}

fn is_default_alias_len(value: &u32) -> bool {
    *value == default_alias_len()
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_alias_len() -> u32 {
    20
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FavoriteQuickKey {
    #[schemars(range(min = 1, max = 9))]
    pub slot: u8,
    pub id: String,
    pub name: String,
}

/// Availability of the current cached favorite store, independent of recents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FavoriteStoreState {
    Loaded,
    Empty,
    Unavailable { diagnostic: String },
}

/// Bounded navigation menu observed for a captured pane and tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderQuickMenu {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<crate::ProjectPlacesState>,
    pub store_revision: String,
    pub store: FavoriteStoreState,
    pub bindings: FolderPickerBindings,
    #[schemars(length(max = 15))]
    pub sections: Vec<FolderQuickMenuSection>,
    #[schemars(length(max = 9))]
    pub quick_keys: Vec<FavoriteQuickKey>,
    pub favorites_total: u64,
    #[schemars(range(max = 12))]
    pub favorites_shown: u64,
    pub favorites_omitted: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FolderQuickMenuSection {
    Project {
        /// The logical root folder's name, never a name supplied by the file.
        name: String,
        #[schemars(length(max = 12))]
        rows: Vec<FolderQuickMenuRow>,
        /// Eligible deduplicated section rows before the cap.
        total: u64,
        omitted: u64,
    },
    Ungrouped {
        #[schemars(length(max = 12))]
        rows: Vec<FolderQuickMenuRow>,
    },
    Group {
        id: String,
        name: String,
        #[schemars(length(max = 12))]
        rows: Vec<FolderQuickMenuRow>,
    },
    Recent {
        #[schemars(length(max = 5))]
        rows: Vec<FolderQuickMenuRow>,
    },
    Suggested {
        #[schemars(length(max = 5))]
        rows: Vec<FolderQuickMenuRow>,
    },
}

/// Favorite rows activate by current cached ID; recent rows use their target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderQuickMenuRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<crate::FavoriteHealthObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<crate::FavoriteIdentityStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<crate::ProjectPlaceProvenance>,
    /// Project-defined display group; personal groups already have sections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<crate::DynamicTargetObservation>,
    pub id: String,
    pub name: String,
    pub path: VPathRepr,
    pub target: FavoriteTarget,
    pub favorite_id: Option<String>,
    pub source: FolderSearchSource,
    #[schemars(range(min = 1, max = 9))]
    pub quick_key: Option<u8>,
    #[serde(default)]
    pub bindings: Vec<String>,
    pub availability: FolderAvailability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HotlistWindow {
    pub revision: String,
    pub offset: u64,
    pub total: u64,
    pub entries: Vec<crate::HotlistEntry>,
    pub groups: Vec<FavoriteGroup>,
    /// Last valid snapshot remains visible after a failed external refresh.
    pub diagnostic: Option<String>,
    pub mutations_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderPickerBindings {
    pub open: String,
    pub new_tab: String,
    pub other: String,
    pub quick_key_modifier: String,
    #[serde(default)]
    pub copy_here: Option<String>,
    #[serde(default)]
    pub move_here: Option<String>,
    /// Favorite places: open the selected pair in both panes' current tabs.
    /// Picker-scoped, plain-key default; `None` when the user unbound it.
    #[serde(default)]
    pub pair_current_tabs: Option<String>,
    /// Favorite places: open the selected pair with its sides swapped.
    #[serde(default)]
    pub pair_swapped: Option<String>,
    /// Favorite places: add both panes as one pair.
    #[serde(default)]
    pub add_both_panes: Option<String>,
    /// Favorite places: Undo open (the last pair or group activation).
    #[serde(default)]
    pub undo_open: Option<String>,
    /// Explicit dynamic target preview; scoped to the picker, never global.
    #[serde(default)]
    pub show_target: Option<String>,
}

impl Default for FolderPickerBindings {
    fn default() -> Self {
        Self {
            open: "Enter".into(),
            new_tab: "Ctrl+Enter".into(),
            other: "Alt+Enter".into(),
            quick_key_modifier: "Alt".into(),
            copy_here: Some("F5".into()),
            move_here: Some("F6".into()),
            pair_current_tabs: Some("F3".into()),
            pair_swapped: Some("F4".into()),
            add_both_panes: Some("F7".into()),
            undo_open: Some("F8".into()),
            show_target: Some("F9".into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderSearchWindow {
    /// Cache-only status for the invoking pane; entries remain in the paged rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<crate::ProjectPlacesState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<FolderEntryObservation>,
    #[serde(default)]
    pub mode: FolderSearchMode,
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub path_input: bool,
    /// Scoped dialog actions; these reserve no workspace chords.
    #[serde(default)]
    pub bindings: FolderPickerBindings,
    pub revision: String,
    pub store_revision: String,
    pub offset: u64,
    pub total: u64,
    pub rows: Vec<FolderSearchRow>,
    pub diagnostic: Option<String>,
    pub more: bool,
    pub text: String,
    pub source: FolderSearchSource,
    /// Fixed ID assignments, at most nine, independent of the current page.
    pub quick_keys: Vec<FavoriteQuickKey>,
    /// Matching pair records in rank order, paged by the same `offset` and
    /// `len` as `rows` but never merged into them.
    #[serde(default)]
    #[schemars(length(max = 200))]
    pub pairs: Vec<FolderSearchPairRow>,
    /// Every matching pair, before paging.
    #[serde(default)]
    pub pairs_total: u64,
    /// Every saved group in order, with its Open group as tabs eligibility.
    #[serde(default)]
    #[schemars(length(max = 256))]
    pub groups: Vec<FavoriteGroupSummary>,
    /// Present only when the request asked for it. `rows` and `pairs` then hold
    /// exactly the results this page's positions point at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<FolderOutline>,
}

/// One ordered list of headings, folders and pairs, with every section known
/// even when its entries are on another page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderOutline {
    /// Positions in the whole outline, before paging.
    pub total: u64,
    /// Position to highlight first; none when nothing can be selected.
    pub initial: Option<u64>,
    #[schemars(length(max = 258))]
    pub sections: Vec<FolderOutlineSection>,
    /// The positions of this page, starting at the window's `offset`.
    #[schemars(length(max = 200))]
    pub items: Vec<FolderOutlineItem>,
    /// Why folded groups could not be read or saved; folding still works until
    /// Quickthorn closes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold_diagnostic: Option<String>,
}

/// A run of entries. `group` and `elsewhere` sections start with a heading;
/// the others have none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderOutlineSection {
    pub kind: FolderOutlineSectionKind,
    /// Favorite group ID, for a `group` section.
    pub id: Option<String>,
    /// Favorite group name, for a `group` section.
    pub name: Option<String>,
    /// Position of the heading, or of the first entry without one.
    pub offset: u64,
    /// Entries, not counting the heading. A folded group still reports them.
    pub count: u64,
    /// Single-folder favorites Open group as tabs would consider.
    pub eligible: u64,
    pub folded: bool,
}

/// `ungrouped`: favorites outside any group. `group`: one saved group.
/// `matches`: favorites that match typed text. `elsewhere`: matching folders
/// that are not favorites. `results`: any other source, in its own order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderOutlineSectionKind {
    Ungrouped,
    Group,
    Matches,
    Elsewhere,
    Results,
}

/// One position: an index into the outline's `sections`, or into this page's
/// `rows` or `pairs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FolderOutlineItem {
    Heading { section: u32 },
    Folder { row: u32 },
    Pair { pair: u32 },
}

/// Every explicit mutation carries the revision the editor actually read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FavoriteMutation {
    Add { record: FavoriteRecord },
    Edit { record: FavoriteRecord },
    Remove { id: String },
    Reorder { id: String, before: Option<String> },
    ReorderGroup { id: String, before: Option<String> },
    SaveGroup { group: FavoriteGroup },
    RemoveGroup { id: String },
    Undo { token: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoriteMutationArgs {
    /// Native input policy for explicit dynamic Add/Edit, never loaded records.
    #[serde(
        default,
        skip_serializing_if = "crate::NativeVariablePolicy::is_convert"
    )]
    #[schemars(skip_serializing_if = "crate::NativeVariablePolicy::schema_skips_default")]
    pub native_variables: crate::NativeVariablePolicy,
    pub expected_revision: String,
    pub mutation: FavoriteMutation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FavoriteMutationResult {
    pub revision: String,
    pub record_id: Option<String>,
    pub changed: bool,
    pub undo_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ResolvedFolderDestination {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<crate::ProjectPlaceProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<ResolvedAliasPath>,
    pub target: FavoriteTarget,
    pub path: VPathRepr,
    pub source: FolderSearchSource,
}

/// Null retains the existing no-argument Add command; objects capture a pane or
/// supply an explicit typed record from the manager.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum HotlistAddArgs {
    Fields(Box<HotlistAddFields>),
    NoArgs(()),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HotlistAddFields {
    /// Only an explicitly supplied dynamic record uses native input conversion.
    #[serde(
        default,
        skip_serializing_if = "crate::NativeVariablePolicy::is_convert"
    )]
    #[schemars(skip_serializing_if = "crate::NativeVariablePolicy::schema_skips_default")]
    pub native_variables: crate::NativeVariablePolicy,
    /// Classified dropped-folder offer. Save uses its core-owned target and revision.
    #[serde(default)]
    pub dropped_folder: Option<u64>,
    /// Completed shared Save connection flow for an unsaved remote offer.
    #[serde(default)]
    pub saved_connection_id: Option<String>,
    /// Existing folder-context token; core revalidates it when preparing the write.
    #[serde(default)]
    pub folder_context: Option<u64>,
    #[serde(default)]
    pub source: Option<CapturedFolderPane>,
    #[serde(default)]
    pub record: Option<FavoriteRecord>,
    /// Add both panes as a pair: `source` and `other` are the two panes'
    /// captured active tabs; the Left capture becomes `left`.
    #[serde(default)]
    pub both_panes: Option<FolderOpenContext>,
    /// The store revision the editor read. Required when `record` is a pair
    /// or carries a view preset (else `FavoriteValidation { field:
    /// "expected_revision" }`); a stale one is `FavoriteConflict`.
    #[serde(default)]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HotlistGoArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<FavoriteTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_pair: Option<DynamicPairExpectation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 128))]
    pub intent: Option<String>,
    #[serde(default, skip_serializing_if = "generation_is_zero")]
    pub generation: u64,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub context: Option<FolderOpenContext>,
    #[serde(default)]
    pub mode: FolderOpenMode,
    /// Pair only; absent means [`PairOpenMode::NewTabs`]. A typed argument
    /// error for a single-folder favorite.
    #[serde(default)]
    pub pair_mode: Option<PairOpenMode>,
    /// Pair only: exchange the sides for this one activation.
    #[serde(default)]
    pub swap: bool,
    /// Pick-only: with `side`, `hotlist.go` opens nothing. It answers
    /// `QueryResult::FolderDestination(ResolvedFolderDestination)`, that side
    /// of a pair's durable typed destination without its view preset, and
    /// changes no pane, tab, cursor, selection, history, recent folder or
    /// connection. A single-folder favorite refuses `side`
    /// (`FavoriteValidation { field: "side" }`); `pair_mode`, `swap` or a
    /// non-default `mode` together with `side` is a typed argument error.
    #[serde(default)]
    pub side: Option<PairSide>,
}

/// How a pair activation reaches its two panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PairOpenMode {
    /// Reuse a tab already at the side's target in that pane, else append one.
    #[default]
    NewTabs,
    /// Navigate both panes' captured active tabs, with history entries.
    CurrentTabs,
}

/// `hotlist.open_group`: open a group's folder favorites as tabs in the
/// captured invoking pane (`context.source`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HotlistOpenGroupArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 128))]
    pub intent: Option<String>,
    #[serde(default, skip_serializing_if = "generation_is_zero")]
    pub generation: u64,
    pub group_id: String,
    #[serde(default)]
    pub context: Option<FolderOpenContext>,
    /// Required to open the first [`PLACE_GROUP_TAB_LIMIT`] of a larger group.
    #[serde(default)]
    pub accept_truncation: bool,
}

/// Fold or unfold favorite groups in the pickers. Name groups by ID, or set
/// `all`; exactly one of the two. Favorites themselves are not changed.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HotlistFoldGroupsArgs {
    pub folded: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 256))]
    pub group_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub all: bool,
}

fn generation_is_zero(value: &u64) -> bool {
    *value == 0
}

/// Exact observation of a caller-owned group preparation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GroupOpenStatus {
    pub intent: String,
    pub generation: u64,
    pub status: crate::DynamicResolutionStatus,
    pub progress: crate::DynamicResolutionProgress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Box<GroupOpenResult>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<crate::ApiError>,
}

/// Most tabs one Open group as tabs activation may create or reuse.
pub const PLACE_GROUP_TAB_LIMIT: u64 = 16;

/// Why an attempted group entry was not opened, without a listing failure.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlaceSkipReason {
    /// Unresolved legacy target, forgotten connection, or a target this OS
    /// cannot represent; the reason names the repair.
    NeedsRepair { reason: String },
}

/// Outcome of one pair side or one group entry. Acceptance into the shared
/// connection path is `PendingConnection`, never `Opened`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlaceOpenOutcome {
    Opened {
        tab: TabId,
    },
    Reused {
        tab: TabId,
    },
    PendingConnection {
        /// Folder intent to poll or cancel through the shared folder path.
        intent: String,
        tab: Option<TabId>,
        connection_attempt: Option<u64>,
    },
    Failed {
        error: crate::ApiError,
        /// The tab that remains, e.g. a remote side that failed after
        /// acceptance keeps its recovery tab; absent when the failure came
        /// before any tab was created.
        #[serde(default)]
        tab: Option<TabId>,
    },
    /// The captured tab or generation changed; `tab` names a surviving tab
    /// the activation had already touched, absent when none survives.
    Stale {
        #[serde(default)]
        tab: Option<TabId>,
    },
    Skipped {
        reason: PlaceSkipReason,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairSideOutcome {
    /// The pane this side went to; differs from the side when swapped.
    pub pane: PaneSide,
    pub outcome: PlaceOpenOutcome,
}

/// `hotlist.go` answer for a pair record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairOpenResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolutions: Option<Box<DynamicPairResolutions>>,
    pub id: String,
    pub mode: PairOpenMode,
    pub swapped: bool,
    pub left: PairSideOutcome,
    pub right: PairSideOutcome,
    /// An Undo-open receipt now exists for this activation.
    pub undo_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct GroupEntryOutcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Box<crate::DynamicTargetResolution>>,
    /// Favorite record ID.
    pub id: String,
    pub outcome: PlaceOpenOutcome,
}

/// `hotlist.open_group` answer. Bounded: at most sixteen entries; the rest
/// are counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GroupOpenResult {
    pub group_id: String,
    pub pane: PaneSide,
    /// Single-folder favorites in the group, in saved order.
    pub eligible: u64,
    #[schemars(length(max = 16))]
    pub entries: Vec<GroupEntryOutcome>,
    /// Eligible entries beyond the limit, opened only by a later activation.
    pub not_attempted: u64,
    /// Record IDs of the group's first pairs in saved order, at most
    /// [`PLACE_GROUP_TAB_LIMIT`]. Pairs target both panes and never open as
    /// tabs.
    #[schemars(length(max = 16))]
    pub skipped_pair_ids: Vec<String>,
    /// Every pair in the group, including those beyond `skipped_pair_ids`.
    pub skipped_pairs: u64,
    pub undo_available: bool,
}

/// Open group as tabs where no attempted entry opened, was reused or was
/// accepted: every attempted entry's typed cause, and nothing changed. The
/// detail of [`crate::ApiErrorKind::GroupNothingOpened`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct GroupNothingOpened {
    /// Single-folder favorites in the group, in saved order.
    pub eligible: u64,
    /// Each attempted entry with its failure or skip cause, in saved order.
    #[schemars(length(max = 16))]
    pub entries: Vec<GroupEntryOutcome>,
    /// Eligible entries beyond the limit that were not attempted.
    pub not_attempted: u64,
    /// Every pair in the group (pairs never open as tabs).
    pub skipped_pairs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UndoOpenTabOutcome {
    /// A tab the activation created, unchanged since, was closed.
    Closed,
    /// A tab navigated in place, unchanged since, went back through history.
    Returned,
    /// The user changed the tab after the activation; it was left as is.
    Changed,
    /// The tab no longer exists.
    Gone,
    /// Unchanged, but closing it would empty its pane.
    KeptLastTab,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UndoOpenTab {
    pub pane: PaneSide,
    pub tab: TabId,
    pub outcome: UndoOpenTabOutcome,
}

/// `hotlist.undo_open` answer: every effect of the receipt, at most 18 tabs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UndoOpenResult {
    #[schemars(length(max = 18))]
    pub tabs: Vec<UndoOpenTab>,
    /// Previously active tabs made active again, at most one per pane.
    #[schemars(length(max = 2))]
    pub reactivated: Vec<TabId>,
    pub focus: PaneSide,
}

/// Why a place command cannot run right now. Cache-only: no provider I/O.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlaceUnavailable {
    /// Add both panes: this pane's active route has no durable folder target
    /// (a catalogue or other virtual route, or a remote folder without one
    /// saved connection). Both panes are listed when both lack one.
    PaneNotDurable { pane: PaneSide },
    /// Open group as tabs: the group holds no single-folder favorite.
    GroupEmpty { group_id: String },
    /// Open group as tabs: no such group.
    UnknownGroup { group_id: String },
    /// Undo open: no pair or group activation left a receipt.
    NoReceipt,
}

/// Whether one place command can run now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PlaceCommandState {
    Available,
    Unavailable { reasons: Vec<PlaceUnavailable> },
}

/// Answer to `Query::PlaceAvailability`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlaceAvailability {
    /// `hotlist.add { both_panes }`.
    pub add_both_panes: PlaceCommandState,
    /// `hotlist.open_group` for the queried group; absent when none was named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_group: Option<PlaceCommandState>,
    /// `hotlist.undo_open`.
    pub undo_open: PlaceCommandState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderResolveArgs {
    /// Pure project activation resolves this stable identity in the captured
    /// pane's current project, rather than trusting a supplied absolute target.
    /// Favorite-owned merged rows keep `favorite_id` and omit this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<crate::ProjectPlaceIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_resolution: Option<Box<crate::DynamicResolutionRef>>,

    #[serde(default)]
    pub favorite_id: Option<String>,
    #[serde(default)]
    pub target: Option<FavoriteTarget>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub source: FolderSearchSource,
    #[serde(default)]
    pub context: Option<FolderOpenContext>,
    /// Required with a pair `favorite_id`; refused otherwise. The answer is
    /// that side's typed target without its view preset.
    #[serde(default)]
    pub side: Option<PairSide>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderOpenArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<FavoriteTarget>,
    #[serde(default, skip_serializing_if = "generation_is_zero")]
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_expectation: Option<AliasPathExpectation>,
    pub destination: FolderResolveArgs,
    pub context: FolderOpenContext,
    #[serde(default)]
    pub mode: FolderOpenMode,
    #[serde(default)]
    pub existing_tab: Option<FolderExistingTab>,
    /// Caller-generated bounded intent identity; duplicate pending activation coalesces.
    pub intent: String,
}

/// Arguments accepted by ordinary favorite command execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum HotlistGoCommandArgs {
    Fields(Box<HotlistGoArgs>),
    NoArgs(()),
}

impl<'de> Deserialize<'de> for HotlistGoCommandArgs {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::Null => Ok(Self::NoArgs(())),
            serde_json::Value::Object(_) => serde_json::from_value(value)
                .map(Self::Fields)
                .map_err(serde::de::Error::custom),
            _ => Err(serde::de::Error::custom(
                "expected null or a HotlistGoArgs object",
            )),
        }
    }
}

impl HotlistGoCommandArgs {
    pub fn into_fields(self) -> HotlistGoArgs {
        match self {
            Self::Fields(fields) => *fields,
            Self::NoArgs(()) => HotlistGoArgs::default(),
        }
    }

    /// Classify only after deserializing the complete argument value.
    pub fn has_target(&self) -> bool {
        matches!(self, Self::Fields(fields) if fields.id.is_some() || fields.name.is_some())
    }
}

/// The only argument object safe to persist in a favorite key binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FavoriteBindingArgs {
    pub id: String,
}

/// Argument schemas registered under Execute's generic JSON boundary.
/// Keeping them in the public schema generates the same typed contracts for
/// frontend callers that registry handlers deserialize.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FavoriteCommandContracts {
    pub relocate: HotlistRelocateArgs,
    pub create_missing_folder: crate::HotlistCreateMissingFolderArgs,
    pub add: HotlistAddArgs,
    pub go: HotlistGoCommandArgs,
    pub open_group: HotlistOpenGroupArgs,
    pub fold_groups: HotlistFoldGroupsArgs,
    pub mutate: FavoriteMutationArgs,
    pub resolve: FolderResolveArgs,
    pub open: FolderOpenArgs,
    pub complete: FolderCompletionArgs,
    pub cancel: FolderCancelArgs,
}

/// Captured Add prefill. An unsaved remote offers the shared Save connection
/// draft first; the relative folder survives that separate persistence step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderFavoriteDraft {
    pub source: CapturedFolderPane,
    pub name: String,
    /// First saved ID for this exact typed target, from cached metadata only.
    pub saved_id: Option<String>,
    pub target: Option<FavoriteTarget>,
    pub connection: Option<FolderRemoteDraft>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderRemoteDraft {
    #[serde(flatten)]
    pub transport: crate::RemoteFields,
    pub kind: crate::ConnectionKind,
    pub host: String,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub remote_root: Option<String>,
    pub share: Option<String>,
    pub relative_path: String,
}

/// A dropped-folder offer has no pane identity. Save remains explicit hotlist.add.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DroppedFavoriteDraft {
    pub token: u64,
    pub name: String,
    pub saved_id: Option<String>,
    pub target: Option<FavoriteTarget>,
    pub connection: Option<FolderRemoteDraft>,
}

/// One caller-owned completion stream; increasing generations supersede it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderCompletionArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_resolution: Option<Box<crate::DynamicResolutionRef>>,

    pub intent: String,
    pub generation: u64,
    pub text: String,
    pub context: FolderOpenContext,
    #[serde(default = "default_folder_window")]
    pub len: u32,
}

fn default_folder_window() -> u32 {
    50
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderCancelArgs {
    pub intent: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderWorkStatus {
    MissingFolder,
    ResolutionChanged,
    Pending,
    Opened,
    Unchanged,
    Switched,
    Complete,
    Cancelled,
    Stale,
    Failed,
}

/// Acceptance of an open is separate from the listing's eventual outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderOpenResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relocation: Option<Box<FavoriteRelocationObservation>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Box<crate::DynamicTargetResolution>>,
    pub intent: String,
    pub status: FolderWorkStatus,
    pub tab: Option<TabId>,
    pub error: Option<crate::ApiError>,
    pub connection_attempt: Option<u64>,
    /// The directory is gone and this row is Suggested but not a favorite.
    /// The caller may offer Forget. Quickthorn does not forget on its own.
    #[serde(default, skip_serializing_if = "is_false")]
    pub offer_forget: bool,
}

/// A missing favorite lookup never changes its saved target or destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum FavoriteRelocationObservation {
    Offered {
        #[schemars(regex(pattern = r"^[A-Za-z0-9_-]{1,128}$"))]
        favorite_id: String,
        /// Full display path only. Confirmation authority is the opaque token.
        #[schemars(length(max = 262144))]
        candidate: String,
        #[schemars(regex(pattern = r"^[0-9a-f]{32}$"))]
        token: String,
        #[schemars(schema_with = "relocation_expiry_schema")]
        expires_at: String,
    },
    InTrash {
        #[schemars(regex(pattern = r"^[A-Za-z0-9_-]{1,128}$"))]
        favorite_id: String,
    },
    NotFound {
        #[schemars(regex(pattern = r"^[A-Za-z0-9_-]{1,128}$"))]
        favorite_id: String,
        limited_coverage: bool,
    },
    Ambiguous {
        #[schemars(regex(pattern = r"^[A-Za-z0-9_-]{1,128}$"))]
        favorite_id: String,
    },
    VolumeUnavailable {
        #[schemars(regex(pattern = r"^[A-Za-z0-9_-]{1,128}$"))]
        favorite_id: String,
    },
    VolumeMismatch {
        #[schemars(regex(pattern = r"^[A-Za-z0-9_-]{1,128}$"))]
        favorite_id: String,
    },
    TimedOut {
        #[schemars(regex(pattern = r"^[A-Za-z0-9_-]{1,128}$"))]
        favorite_id: String,
    },
    Busy {
        #[schemars(regex(pattern = r"^[A-Za-z0-9_-]{1,128}$"))]
        favorite_id: String,
    },
}

fn relocation_expiry_schema(
    generator: &mut schemars::gen::SchemaGenerator,
) -> schemars::schema::Schema {
    let mut schema = String::json_schema(generator).into_object();
    schema.format = Some("date-time".into());
    schema.into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderCompletionRow {
    pub name: String,
    pub destination: ResolvedFolderDestination,
}

/// At most 200 rows and 4,096 scanned entries. Incomplete never means no match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderCompletionWindow {
    pub intent: String,
    pub generation: u64,
    pub text: String,
    pub status: FolderWorkStatus,
    pub rows: Vec<FolderCompletionRow>,
    pub scanned: u32,
    pub incomplete: bool,
    pub error: Option<crate::ApiError>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The record shape before pairs existed, with its exact serde attributes.
    #[derive(Serialize)]
    struct PrePairRecord<'a> {
        id: &'a str,
        name: &'a str,
        target: &'a FavoriteTarget,
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        alias: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        quick_key: Option<u8>,
    }

    fn local(parts: &[&str]) -> FavoriteTarget {
        FavoriteTarget::Local {
            segments: parts
                .iter()
                .map(|part| FavoritePathSegment::Text {
                    value: (*part).into(),
                })
                .collect(),
        }
    }

    #[test]
    fn folder_records_keep_their_pre_pair_bytes_both_ways() {
        let target = local(&["home", "me", "projects"]);
        let mut record = FavoriteRecord::folder("favorite-projects", "Projects", target.clone());
        record.group_id = Some("group-work".into());
        record.quick_key = Some(3);
        let old = serde_json::to_string(&PrePairRecord {
            id: &record.id,
            name: &record.name,
            target: &target,
            group_id: record.group_id.as_deref(),
            alias: None,
            quick_key: record.quick_key,
        })
        .expect("old");
        assert_eq!(serde_json::to_string(&record).expect("new"), old);
        assert_eq!(
            serde_json::from_str::<FavoriteRecord>(&old).expect("decode"),
            record
        );
        assert_eq!(record.kind(), FavoriteRecordKind::Folder);
        assert_eq!(record.folder_target(), Some(&target));
    }

    #[test]
    fn a_pair_has_kind_left_and_right_with_views_inside_each_target() {
        let wire = json!({
            "id": "pair-ab",
            "name": "A and B",
            "kind": "pair",
            "left": {
                "kind": "local",
                "segments": [{"kind": "text", "value": "a"}],
                "view": {
                    "sort": {"key": "mtime", "direction": "desc"},
                    "filter": ".log",
                    "hidden": "show",
                    "landing": "newest-file",
                },
            },
            "right": {"kind": "saved_connection", "connection_id": "conn-b", "relative_path": "reports"},
        });
        let record: FavoriteRecord = serde_json::from_value(wire.clone()).expect("pair");
        let FavoritePlace::Pair { left, right } = &record.place else {
            panic!("expected a pair, got {record:?}");
        };
        assert_eq!(left.target, local(&["a"]));
        assert_eq!(
            left.view,
            Some(FavoriteViewPreset {
                sort: Some(FavoriteViewSort {
                    key: FavoriteSortKey::Mtime,
                    direction: FavoriteSortDirection::Desc,
                }),
                filter: Some(".log".into()),
                hidden: Some(FavoriteHiddenEntries::Show),
                landing: Some(FavoriteLanding::NewestFile),
            })
        );
        assert_eq!(right.view, None);
        assert_eq!(record.kind(), FavoriteRecordKind::Pair);
        assert_eq!(record.folder_target(), None);
        assert_eq!(serde_json::to_value(&record).expect("encode"), wire);
    }

    #[test]
    fn the_landing_literal_is_exactly_newest_file_with_a_hyphen() {
        let preset: FavoriteViewPreset =
            serde_json::from_value(json!({"landing": "newest-file"})).expect("decode");
        assert_eq!(preset.landing, Some(FavoriteLanding::NewestFile));
        assert_eq!(
            serde_json::to_value(&preset).expect("encode"),
            json!({"landing": "newest-file"})
        );
        assert!(
            serde_json::from_value::<FavoriteViewPreset>(json!({"landing": "newest_file"}))
                .is_err()
        );
    }

    #[test]
    fn failed_and_stale_outcomes_carry_an_optional_tab() {
        let failed_with_tab = json!({
            "kind": "failed",
            "error": {"kind": "Vfs", "target": "/deep", "reason": "connection lost", "action": null},
            "tab": 4,
        });
        let outcome: PlaceOpenOutcome =
            serde_json::from_value(failed_with_tab.clone()).expect("failed");
        assert!(
            matches!(outcome, PlaceOpenOutcome::Failed { tab: Some(tab), .. } if tab == TabId::new(4))
        );
        assert_eq!(
            serde_json::to_value(&outcome).expect("encode"),
            failed_with_tab
        );
        let stale: PlaceOpenOutcome =
            serde_json::from_value(json!({"kind": "stale", "tab": null})).expect("stale");
        assert_eq!(stale, PlaceOpenOutcome::Stale { tab: None });
        let early: PlaceOpenOutcome = serde_json::from_value(json!({
            "kind": "failed",
            "error": {"kind": "Vfs", "target": null, "reason": "missing", "action": null},
        }))
        .expect("failure before any tab");
        assert!(matches!(early, PlaceOpenOutcome::Failed { tab: None, .. }));
    }

    #[test]
    fn mixed_or_incomplete_record_bodies_are_refused() {
        let target = json!({"kind": "local", "segments": []});
        for (case, wire) in [
            (
                "folder with a side",
                json!({"id": "x", "name": "X", "target": target, "left": target}),
            ),
            (
                "pair with a target",
                json!({"id": "x", "name": "X", "kind": "pair", "target": target, "left": target, "right": target}),
            ),
            (
                "pair without right",
                json!({"id": "x", "name": "X", "kind": "pair", "left": target}),
            ),
            (
                "pair without left",
                json!({"id": "x", "name": "X", "kind": "pair", "right": target}),
            ),
            ("folder without target", json!({"id": "x", "name": "X"})),
            (
                "explicit folder kind",
                json!({"id": "x", "name": "X", "kind": "folder", "target": target}),
            ),
            (
                "unknown record field",
                json!({"id": "x", "name": "X", "target": target, "colour": "red"}),
            ),
            (
                "unknown target field",
                json!({"id": "x", "name": "X", "target": {"kind": "local", "segments": [], "tint": 1}}),
            ),
            (
                "unknown view field",
                json!({"id": "x", "name": "X", "target": {"kind": "local", "segments": [], "view": {"zoom": 2}}}),
            ),
            (
                "sort without direction",
                json!({"id": "x", "name": "X", "target": {"kind": "local", "segments": [], "view": {"sort": {"key": "size"}}}}),
            ),
        ] {
            assert!(
                serde_json::from_value::<FavoriteRecord>(wire).is_err(),
                "{case} must be refused"
            );
        }
    }

    #[test]
    fn place_arguments_use_their_frozen_names() {
        let go: HotlistGoArgs = serde_json::from_value(json!({
            "id": "pair-ab", "pair_mode": "current_tabs", "swap": true,
        }))
        .expect("go");
        assert_eq!(go.pair_mode, Some(PairOpenMode::CurrentTabs));
        assert!(go.swap);
        let side: HotlistGoArgs =
            serde_json::from_value(json!({"id": "pair-ab", "side": "left"})).expect("side");
        assert_eq!(side.side, Some(PairSide::Left));
        assert_eq!(HotlistGoArgs::default().pair_mode, None);
        assert!(!HotlistGoArgs::default().swap);

        let resolve: FolderResolveArgs =
            serde_json::from_value(json!({"favorite_id": "pair-ab", "side": "right"}))
                .expect("resolve");
        assert_eq!(resolve.side, Some(PairSide::Right));
        let input: FolderDestinationInput =
            serde_json::from_value(json!({"kind": "favorite", "id": "pair-ab", "side": "left"}))
                .expect("destination");
        assert_eq!(
            input,
            FolderDestinationInput::Favorite {
                id: "pair-ab".into(),
                side: Some(PairSide::Left)
            }
        );
        // An older caller's destination input stays byte-identical.
        let legacy = json!({"kind": "favorite", "id": "f"});
        let parsed: FolderDestinationInput =
            serde_json::from_value(legacy.clone()).expect("legacy destination");
        assert_eq!(serde_json::to_value(&parsed).expect("encode"), legacy);

        let group: HotlistOpenGroupArgs =
            serde_json::from_value(json!({"group_id": "g"})).expect("group");
        assert!(!group.accept_truncation, "truncation is opt-in");
        assert!(serde_json::from_value::<HotlistOpenGroupArgs>(json!({})).is_err());
    }
}
