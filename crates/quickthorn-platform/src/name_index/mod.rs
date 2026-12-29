//! Optional, read-only system name index for explicit Find searches.

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant, SystemTime},
};

use thiserror::Error;

#[cfg(target_os = "windows")]
mod everything;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod everything_wire;
#[cfg(target_os = "windows")]
pub use everything::EverythingNameIndex;

#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macos;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
mod process;

#[cfg(target_os = "linux")]
pub use linux::LocateNameIndex;
#[cfg(target_os = "macos")]
pub use macos::SpotlightNameIndex;

mod native;
pub use native::NativeNameIndex;

mod translation;
pub use translation::{find_name_matches, translate, BackendQuery, Ineligible, NameMode};

/// Maximum paths delivered in one call to the sink.
pub const BATCH_SIZE: usize = 1_024;
/// Total candidate budget per root, shared across all alternatives.
pub const CANDIDATE_LIMIT: usize = 100_000;
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
pub const FIRST_BATCH_TIMEOUT: Duration = Duration::from_secs(10);

pub trait NameIndex: Send + Sync {
    fn probe(&self, deadline: Instant) -> IndexProbe;
    fn coverage(&self, root: &Path, deadline: Instant) -> RootCoverage;
    fn query(
        &self,
        request: &QueryRequest<'_>,
        sink: &mut dyn FnMut(Vec<PathBuf>),
        cancel: &AtomicBool,
    ) -> Result<QueryEnd, IndexError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendId {
    Everything,
    Spotlight,
    Plocate,
    Mlocate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexProbe {
    pub backend: Option<BackendId>,
    pub version: Option<String>,
    pub availability: Availability,
}

impl IndexProbe {
    /// Known omissions can be shown even if the backend is currently unavailable.
    pub fn omissions(&self) -> Cow<'_, Omissions> {
        match &self.availability {
            Availability::Available { omissions, .. } => Cow::Borrowed(omissions),
            Availability::Unavailable { .. } => Cow::Owned(match self.backend {
                Some(BackendId::Everything) => Omissions::everything(),
                Some(BackendId::Spotlight) => Omissions::spotlight(),
                _ => Omissions::default(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    Available {
        freshness: Freshness,
        omissions: Omissions,
    },
    Unavailable {
        reason: UnavailableReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Live,
    AsOf(SystemTime),
}

/// Bounded text for the omissions shown alongside index results.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Omissions(Vec<String>);

impl Omissions {
    fn everything() -> Self {
        let mut omissions = Self::default();
        omissions.push("Everything can omit files and folders excluded in its index settings.");
        omissions.push(
            "Everything can miss names with different accents when Match Diacritics is enabled. Turn off Match Diacritics in Everything or choose Search folders.",
        );
        omissions
    }

    fn spotlight() -> Self {
        let mut omissions = Self::default();
        omissions.push("Spotlight can omit hidden files.");
        omissions
            .push("Spotlight can omit system locations and folders excluded in Spotlight Privacy.");
        omissions
    }

    pub fn push(&mut self, note: impl Into<String>) {
        if self.0.len() < 16 {
            let mut note = note.into();
            note.truncate(note.floor_char_boundary(256));
            self.0.push(note);
        }
    }

    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum UnavailableReason {
    #[error("no name index backend is configured")]
    NoBackend,
    #[error("the system index tool is not installed")]
    NotInstalled,
    #[error("the system index is not running")]
    NotRunning,
    #[error("the index database is missing")]
    DatabaseMissing,
    #[error("the index database could not be read")]
    DatabaseUnreadable,
    #[error("the index refused the IPC request")]
    IpcRefused,
    #[error("the index tool version is unsupported")]
    UnsupportedVersion,
    #[error("the index did not respond before the deadline")]
    Timeout,
}

impl UnavailableReason {
    pub fn fix(self) -> &'static str {
        match self {
            Self::NoBackend => "Choose Search folders to search without an index.",
            Self::NotInstalled => "Install a supported system name index to use indexed search.",
            Self::NotRunning => "Start the system index and try the search again.",
            Self::DatabaseMissing => "Let the system index build its database before retrying.",
            Self::DatabaseUnreadable => {
                "Check that the index database is readable by its search tool."
            }
            Self::IpcRefused => "Check that the index accepts queries from your user session.",
            Self::UnsupportedVersion => "Use a supported version of the system index tool.",
            Self::Timeout => "Retry when the system index responds or choose Search folders.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootCoverage {
    Covered,
    NotCovered { reason: CoverageReason },
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoverageReason {
    #[error("the index prunes {0}")]
    PrunedPath(PathBuf),
    #[error("the index prunes directories named {0}")]
    PrunedName(String),
    #[error("the index prunes filesystems of type {0}")]
    PrunedFilesystem(String),
    #[error("indexing is disabled for this volume")]
    IndexingDisabled,
    #[error("the index does not cover this volume")]
    VolumeNotIndexed,
    #[error("coverage could not be checked before the deadline")]
    Timeout,
}

#[derive(Debug, Clone, Copy)]
pub struct QueryRequest<'a> {
    pub root: &'a Path,
    pub query: &'a BackendQuery,
    /// The remaining per-root budget. A backend may read one extra path to
    /// distinguish an exhausted query from a truncated one.
    pub limit: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryEnd {
    Exhausted,
    LimitReached,
    Cancelled,
}

#[derive(Debug, Error)]
pub enum IndexError {
    #[error("the index query was cancelled")]
    Cancelled,
    #[error(transparent)]
    Unavailable(#[from] UnavailableReason),
    #[error("query translation is for a different backend")]
    WrongBackend,
    #[error("unparseable index output: {0}")]
    InvalidOutput(&'static str),
    #[error("the index tool failed: {0}")]
    ProcessFailed(String),
    #[error("index I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("the index did not produce its first batch before the deadline")]
    Timeout,
    #[error("the index refused the query")]
    IpcRefused,
}

#[cfg(test)]
mod linux_tests;

#[cfg(test)]
mod macos_tests;

#[cfg(test)]
mod everything_tests;

#[cfg(test)]
mod native_tests;
