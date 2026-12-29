use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use quickthorn_platform::name_index::{
    translate, Availability, BackendId, CoverageReason, Freshness, NameMode, Omissions,
    RootCoverage, UnavailableReason,
};
use serde::Deserialize;

use super::{require_absolute, FakeNameIndex, FakeNameIndexError, QueryFault};

impl FakeNameIndex {
    /// Load a dev fixture from JSON text.
    ///
    /// ```json
    /// {
    ///   "backend": "mlocate",
    ///   "version": "fixture",
    ///   "as_of_unix_seconds": 1730000000,
    ///   "omissions": ["Hidden names"],
    ///   "coverage": { "/docs": "covered", "/archive": "volume_not_indexed" },
    ///   "candidates": ["/docs/report.txt", "/docs/deleted.txt"],
    ///   "queries": [
    ///     { "root": "/docs", "pattern": "*.log", "mode": "wildcard",
    ///       "candidates": ["/docs/error.log"] }
    ///   ],
    ///   "batch_delay_ms": 5,
    ///   "query_fault": { "fail_after": 1 }
    /// }
    /// ```
    ///
    /// - Only `backend` is required. Values are `everything`, `spotlight`,
    ///   `plocate` and `mlocate`. Freshness defaults to live.
    /// - Set `unavailable` to `no_backend`, `not_installed`, `not_running`,
    ///   `database_missing`, `database_unreadable`, `ipc_refused`,
    ///   `unsupported_version` or `timeout` to return an unavailable probe.
    /// - Coverage defaults to `unknown` for unlisted roots. Other values are
    ///   `covered`, `indexing_disabled`, `volume_not_indexed`, `timeout` and
    ///   objects with one of `pruned_path`, `pruned_name` or `pruned_filesystem`
    ///   as a key and the corresponding path, name or filesystem as its value.
    /// - All roots and candidates use native absolute paths. On Windows, use
    ///   ordinary drive-qualified or UNC paths with backslashes escaped for
    ///   JSON, such as `"C:\\work"`. Coverage and query scope accept the
    ///   equivalent verbatim paths and either drive-letter case.
    ///   Generic candidates use the reference matcher. Each `queries` entry
    ///   overrides the candidate list for one exact root and translated
    ///   pattern, preserving the order and duplicates in the list. Its
    ///   mode is `text` (default), `wildcard` or `exact`.
    /// - `probe_delay_ms`, `coverage_delay_ms`, and `batch_delay_ms` default
    ///   to zero. Set `query_fault` to `"timeout"` to miss the first batch or
    ///   `{"fail_after": N}` to fail after delivering N candidates.
    pub fn from_json(json: &str) -> Result<Self, FakeNameIndexError> {
        let doc: Fixture = serde_json::from_str(json)?;
        let backend = doc.backend.into();
        let mut fake = Self::available(backend)
            .with_probe_delay(Duration::from_millis(doc.probe_delay_ms))
            .with_coverage_delay(Duration::from_millis(doc.coverage_delay_ms))
            .with_batch_delay(Duration::from_millis(doc.batch_delay_ms));
        fake.probe.version = doc.version;
        fake.probe.availability = if let Some(reason) = doc.unavailable {
            Availability::Unavailable {
                reason: reason.into(),
            }
        } else {
            let freshness = match doc.as_of_unix_seconds {
                Some(seconds) => Freshness::AsOf(
                    UNIX_EPOCH
                        .checked_add(Duration::from_secs(seconds))
                        .ok_or(FakeNameIndexError::InvalidTimestamp)?,
                ),
                None => Freshness::Live,
            };
            let mut omissions = Omissions::default();
            for note in doc.omissions {
                omissions.push(note);
            }
            Availability::Available {
                freshness,
                omissions,
            }
        };

        for (root, coverage) in doc.coverage {
            require_absolute(&root)?;
            if let FixtureCoverage::PrunedPath(path) = &coverage {
                require_absolute(path)?;
            }
            fake = fake.with_coverage(root, coverage.into());
        }
        for path in &doc.candidates {
            require_absolute(path)?;
        }
        fake.indexed_paths = doc.candidates;
        for script in doc.queries {
            require_absolute(&script.root)?;
            for path in &script.candidates {
                require_absolute(path)?;
            }
            let queries = translate(backend, &script.pattern, script.mode.into())
                .map_err(|_| FakeNameIndexError::InvalidPattern(script.pattern.clone()))?;
            let [query]: [_; 1] = queries
                .try_into()
                .map_err(|_| FakeNameIndexError::InvalidPattern(script.pattern))?;
            fake = fake.with_candidates(script.root, query, script.candidates);
        }
        if let Some(fault) = doc.query_fault {
            fake = fake.with_query_fault(fault.into());
        }
        Ok(fake)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    backend: FixtureBackend,
    version: Option<String>,
    as_of_unix_seconds: Option<u64>,
    unavailable: Option<FixtureUnavailable>,
    query_fault: Option<FixtureFault>,
    #[serde(default)]
    omissions: Vec<String>,
    #[serde(default)]
    coverage: HashMap<PathBuf, FixtureCoverage>,
    #[serde(default)]
    candidates: Vec<PathBuf>,
    #[serde(default)]
    queries: Vec<FixtureQuery>,
    #[serde(default)]
    probe_delay_ms: u64,
    #[serde(default)]
    coverage_delay_ms: u64,
    #[serde(default)]
    batch_delay_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureQuery {
    root: PathBuf,
    pattern: String,
    #[serde(default)]
    mode: FixtureMode,
    candidates: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FixtureBackend {
    Everything,
    Spotlight,
    Plocate,
    Mlocate,
}

impl From<FixtureBackend> for BackendId {
    fn from(value: FixtureBackend) -> Self {
        match value {
            FixtureBackend::Everything => Self::Everything,
            FixtureBackend::Spotlight => Self::Spotlight,
            FixtureBackend::Plocate => Self::Plocate,
            FixtureBackend::Mlocate => Self::Mlocate,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FixtureMode {
    #[default]
    Text,
    Wildcard,
    Exact,
}

impl From<FixtureMode> for NameMode {
    fn from(value: FixtureMode) -> Self {
        match value {
            FixtureMode::Text => Self::Text,
            FixtureMode::Wildcard => Self::Wildcard,
            FixtureMode::Exact => Self::Exact,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FixtureUnavailable {
    NoBackend,
    NotInstalled,
    NotRunning,
    DatabaseMissing,
    DatabaseUnreadable,
    IpcRefused,
    UnsupportedVersion,
    Timeout,
}

impl From<FixtureUnavailable> for UnavailableReason {
    fn from(value: FixtureUnavailable) -> Self {
        match value {
            FixtureUnavailable::NoBackend => Self::NoBackend,
            FixtureUnavailable::NotInstalled => Self::NotInstalled,
            FixtureUnavailable::NotRunning => Self::NotRunning,
            FixtureUnavailable::DatabaseMissing => Self::DatabaseMissing,
            FixtureUnavailable::DatabaseUnreadable => Self::DatabaseUnreadable,
            FixtureUnavailable::IpcRefused => Self::IpcRefused,
            FixtureUnavailable::UnsupportedVersion => Self::UnsupportedVersion,
            FixtureUnavailable::Timeout => Self::Timeout,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FixtureCoverage {
    Covered,
    Unknown,
    PrunedPath(PathBuf),
    PrunedName(String),
    PrunedFilesystem(String),
    IndexingDisabled,
    VolumeNotIndexed,
    Timeout,
}

impl From<FixtureCoverage> for RootCoverage {
    fn from(value: FixtureCoverage) -> Self {
        let reason = match value {
            FixtureCoverage::Covered => return Self::Covered,
            FixtureCoverage::Unknown => return Self::Unknown,
            FixtureCoverage::PrunedPath(path) => CoverageReason::PrunedPath(path),
            FixtureCoverage::PrunedName(name) => CoverageReason::PrunedName(name),
            FixtureCoverage::PrunedFilesystem(fs) => CoverageReason::PrunedFilesystem(fs),
            FixtureCoverage::IndexingDisabled => CoverageReason::IndexingDisabled,
            FixtureCoverage::VolumeNotIndexed => CoverageReason::VolumeNotIndexed,
            FixtureCoverage::Timeout => CoverageReason::Timeout,
        };
        Self::NotCovered { reason }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FixtureFault {
    Timeout,
    FailAfter(usize),
}

impl From<FixtureFault> for QueryFault {
    fn from(value: FixtureFault) -> Self {
        match value {
            FixtureFault::Timeout => Self::Timeout,
            FixtureFault::FailAfter(count) => Self::FailAfter(count),
        }
    }
}
