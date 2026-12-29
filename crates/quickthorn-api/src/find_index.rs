use crate::{FindRoot, FIND_MAX_ROOTS};
use schemars::JsonSchema;
use serde::{de::Error, Deserialize, Deserializer, Serialize};

/// Search method requested for one Find. An omitted override uses the setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FindIndexMode {
    #[default]
    Off,
    Auto,
    Require,
}

/// Persisted default search method.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FindIndexSetting {
    Off,
    #[default]
    Auto,
}

/// Where one Find root was searched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindSource {
    #[default]
    Walk,
    Index {
        backend: FindIndexBackend,
        freshness: FindIndexFreshness,
        #[serde(default, deserialize_with = "bounded_omissions")]
        #[schemars(length(max = 16))]
        omissions: Vec<String>,
        #[serde(default)]
        stale_entries: u64,
        #[serde(default)]
        limited: bool,
    },
}

/// Why a root used the walk or why an index search has partial coverage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FindIndexFallbackReason {
    SettingOff,
    NoBackend,
    BackendUnavailable,
    RootNotLocal,
    RootNotCovered,
    CoverageUnknown,
    CriteriaNotSupported,
    ProbeTimeout,
    IndexQueryFailed,
    IndexLimitReached,
}

/// Native name index used by Find.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FindIndexBackend {
    Everything,
    Spotlight,
    Plocate,
    Mlocate,
}

/// How current the index reports its contents are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindIndexFreshness {
    Live,
    AsOf {
        /// Database timestamp in milliseconds since the Unix epoch.
        unix_ms: i64,
    },
}

/// Probe and coverage returned by `Query::FindIndexStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FindIndexStatus {
    pub probe: FindIndexProbe,
    /// Coverage in request order, with at most `FIND_MAX_ROOTS` entries.
    #[serde(default, deserialize_with = "bounded_roots")]
    #[schemars(length(max = 16))]
    pub roots: Vec<FindIndexRootStatus>,
}

/// Index discovery result. The backend and version can be unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FindIndexProbe {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<FindIndexBackend>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub availability: FindIndexAvailability,
}

/// Whether the discovered backend is ready to answer Find.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindIndexAvailability {
    Available {
        freshness: FindIndexFreshness,
        #[serde(default, deserialize_with = "bounded_omissions")]
        #[schemars(length(max = 16))]
        omissions: Vec<String>,
    },
    Unavailable {
        reason: FindIndexUnavailableReason,
        /// One sentence explaining how to proceed.
        fix: String,
    },
}

/// Why the backend could not answer a probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FindIndexUnavailableReason {
    NoBackend,
    NotInstalled,
    NotRunning,
    DatabaseMissing,
    DatabaseUnreadable,
    IpcRefused,
    UnsupportedVersion,
    Timeout,
}

/// Coverage of one requested folder, including its provider identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FindIndexRootStatus {
    pub root: FindRoot,
    pub coverage: FindIndexCoverage,
}

/// Whether the index includes a requested Find root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindIndexCoverage {
    Covered,
    NotCovered { reason: FindIndexCoverageReason },
    Unknown,
}

/// Why an index excludes a root or could not check its coverage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindIndexCoverageReason {
    RootNotLocal,
    PrunedPath { path: String },
    PrunedName { name: String },
    PrunedFilesystem { filesystem: String },
    IndexingDisabled,
    VolumeNotIndexed,
    Timeout,
}

pub(crate) fn bounded_roots<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let roots = Vec::deserialize(deserializer)?;
    if roots.len() > FIND_MAX_ROOTS {
        return Err(D::Error::custom("too many Find index roots"));
    }
    Ok(roots)
}

fn bounded_omissions<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let notes = Vec::<String>::deserialize(deserializer)?;
    if notes.len() > 16 || notes.iter().any(|note| note.len() > 256) {
        return Err(D::Error::custom(
            "Find index omissions allow up to 16 notes of 256 bytes each",
        ));
    }
    Ok(notes)
}
