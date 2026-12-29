//! Review-only wire data. No command accepts caller-supplied paths or actions.
use super::{Deserialize, JobId, JsonSchema, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ElevationEligibility {
    Eligible,
    Ineligible { reason: ElevationReason },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FailureElevation {
    pub eligibility: ElevationEligibility,
    pub job: Option<JobId>,
    pub consent: Option<ElevationConsent>,
    pub outcome: Option<ElevationOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ElevationIssue {
    pub item: u32,
    pub reason: ElevationReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ElevationPlan {
    pub digest: String,
    pub count: u32,
    pub prompts: u32,
    pub items: Vec<u32>,
    pub actions: Vec<ElevationAction>,
    pub ineligible: Vec<ElevationIssue>,
    pub ineligible_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ElevationAudit {
    pub job: JobId,
    pub origin: JobId,
    pub digest: String,
    pub count: u32,
    pub consent: Option<ElevationConsent>,
    pub started: u64,
    pub ended: Option<u64>,
    pub items: Vec<u32>,
    pub outcomes: Vec<ElevationOutcome>,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ElevationFingerprint {
    pub volume: u64,
    pub id: [u64; 2],
    pub directory: bool,
    pub size: u64,
    /// Windows FILETIME ticks or Linux nanoseconds since the Unix epoch.
    pub modified: i64,
    pub links: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ElevationSource {
    pub path: String,
    pub identity: ElevationFingerprint,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ElevationDestination {
    pub path: String,
    pub parent: ElevationFingerprint,
    /// Present only for an explicitly reviewed overwrite.
    pub replace: Option<ElevationFingerprint>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ElevationAttributes {
    /// Unix seconds on every platform.
    pub mtime: Option<i64>,
    /// Unix seconds on every platform.
    pub atime: Option<i64>,
    pub read_only: Option<bool>,
    pub hidden: Option<bool>,
    pub archive: Option<bool>,
    pub posix_mode: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub enum ElevationAction {
    CreateDirectory {
        destination: ElevationDestination,
        /// Permission bits of the folder this one copies. Linux only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
    },
    CopyFile {
        source: ElevationSource,
        destination: ElevationDestination,
    },
    Rename {
        source: ElevationSource,
        destination: ElevationDestination,
    },
    RemoveFile {
        source: ElevationSource,
    },
    RemoveEmptyDirectory {
        source: ElevationSource,
    },
    SetAttributes {
        source: ElevationSource,
        attributes: ElevationAttributes,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub enum ElevationReason {
    NotAccessDenied,
    NotLocal,
    UnsupportedOperation,
    PartialEffectPossible,
    LinkOnPath,
    MultipleHardLinks,
    PlatformUnsupported,
    HelperNotProtected,
    HelperMissing,
    AlreadyElevated,
    NoInteractiveSession,
    DisabledBySetting,
    EvidenceUnavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub enum ElevationRefusal {
    Malformed,
    DigestMismatch,
    Expired,
    Replay,
    WrongUser,
    WrongServer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub enum ElevationConsent {
    Approved,
    ConsentDeclined,
    ConsentUnavailable { reason: String },
    HelperRefused { reason: ElevationRefusal },
    LaunchFailed { reason: String },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub enum ElevationOutcome {
    Done,
    Changed { what: String },
    LinkOnPath,
    MultipleHardLinks,
    DestinationOccupied,
    StillDenied,
    Failed { reason: String },
    NotAttempted,
    Unknown,
}
