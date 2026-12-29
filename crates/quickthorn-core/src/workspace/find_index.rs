//! Workspace admission and status for the optional system name index.

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

use quickthorn_api::{
    FindIndexAvailability, FindIndexBackend, FindIndexCoverage, FindIndexCoverageReason,
    FindIndexFallbackReason as Reason, FindIndexFreshness, FindIndexMode, FindIndexProbe,
    FindIndexRootStatus, FindIndexStatus, FindIndexUnavailableReason, FindNameMode, FindNameTarget,
    FindRoot, FindSource, RemoteRouteIdentity,
};
use quickthorn_platform::name_index::{
    translate, Availability, BackendId, BackendQuery, CoverageReason, Freshness, IndexProbe,
    NameIndex, NameMode, RootCoverage, UnavailableReason, PROBE_TIMEOUT,
};
use quickthorn_vfs::{ProviderKind, VPath};

use super::Workspace;
use crate::{
    find::{IndexRoot, RootChoice},
    CoreError, FindCriteria, Result, UseSystemIndex,
};

const PROBE_CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct FindIndex {
    backend: Option<Arc<dyn NameIndex>>,
    cached_probe: Option<(Instant, IndexProbe)>,
}

struct IndexAdmission {
    backend: Arc<dyn NameIndex>,
    deadline: Instant,
    queries: Vec<BackendQuery>,
    source: FindSource,
}

impl Workspace {
    /// Attach a name index without probing it. Existing Find workers retain their source.
    pub fn set_name_index(&mut self, backend: Arc<dyn NameIndex>) {
        self.find_index = FindIndex {
            backend: Some(backend),
            cached_probe: None,
        };
    }

    pub(super) fn resolve_find_index_mode(&self, explicit: Option<FindIndexMode>) -> FindIndexMode {
        explicit.unwrap_or_else(|| {
            let setting = self
                .favorite_health
                .settings_publications
                .latest()
                .map_or(UseSystemIndex::default(), |published| {
                    published.settings.find.use_system_index
                });
            match setting {
                UseSystemIndex::Off => FindIndexMode::Off,
                UseSystemIndex::Auto => FindIndexMode::Auto,
            }
        })
    }

    pub(super) fn resolve_find_index_roots(
        &self,
        mode: FindIndexMode,
        criteria: &FindCriteria,
        roots: &[(VPath, Option<RemoteRouteIdentity>)],
    ) -> Result<Vec<RootChoice>> {
        if mode == FindIndexMode::Off {
            return Ok(roots
                .iter()
                .map(|_| RootChoice::Walk(Reason::SettingOff))
                .collect());
        }
        // A non-recursive listing avoids a potentially volume-wide candidate set.
        // Explicit index-only requests still use the verifier's depth filter.
        if mode == FindIndexMode::Auto && criteria.max_depth == Some(0) {
            return Ok(roots
                .iter()
                .map(|_| RootChoice::Walk(Reason::CriteriaNotSupported))
                .collect());
        }
        let eligible = index_name_mode(criteria).and_then(|name_mode| {
            let backend = self.find_index.backend.as_ref().ok_or(Reason::NoBackend)?;
            Ok((backend, name_mode))
        });
        let native_roots: Vec<_> = roots
            .iter()
            .map(|(root, _)| {
                eligible?;
                self.local_index_path(root).ok_or(Reason::RootNotLocal)
            })
            .collect();
        let refuse = |(root, remote): &(VPath, Option<RemoteRouteIdentity>), reason: Reason| {
            CoreError::FindIndexUnavailable {
                root: Box::new(FindRoot {
                    path: root.display(),
                    remote: remote.clone(),
                }),
                reason,
                detail: admission_detail(reason).into(),
            }
        };
        // Require refuses on the first root that fails a check needing no
        // port call (criteria, backend, locality), wherever it sits.
        if mode == FindIndexMode::Require {
            if let Some((root, &Err(reason))) =
                roots.iter().zip(&native_roots).find(|(_, n)| n.is_err())
            {
                return Err(refuse(root, reason));
            }
        }
        // Probe once for all local roots.
        let admission = eligible.and_then(|(backend, name_mode)| {
            if native_roots.iter().any(|root| root.is_ok()) {
                IndexAdmission::probe(backend, &criteria.name, name_mode)
            } else {
                Err(Reason::RootNotLocal)
            }
        });
        roots
            .iter()
            .zip(native_roots)
            .map(|(root, native)| {
                let plan = if matches!(admission, Err(Reason::CriteriaNotSupported)) {
                    // A translation refusal applies to the whole query.
                    Err(Reason::CriteriaNotSupported)
                } else {
                    native.and_then(|native| {
                        admission
                            .as_ref()
                            .map_err(|&reason| reason)?
                            .plan_root(native, mode)
                    })
                };
                match plan {
                    Ok(plan) => Ok(RootChoice::Index(plan)),
                    Err(reason) if mode == FindIndexMode::Require => Err(refuse(root, reason)),
                    Err(reason) => Ok(RootChoice::Walk(reason)),
                }
            })
            .collect()
    }

    pub(crate) fn find_index_status(
        &mut self,
        roots: Vec<FindRoot>,
        refresh: bool,
    ) -> Result<FindIndexStatus> {
        if roots.len() > quickthorn_api::FIND_MAX_ROOTS {
            return Err(CoreError::InvalidArguments {
                id: "FindIndexStatus".into(),
                message: format!("select at most {} folders", quickthorn_api::FIND_MAX_ROOTS),
            });
        }
        let probe = match self.find_index.cached_probe.as_ref() {
            Some((time, probe))
                if !refresh
                    && self.clock.now().saturating_duration_since(*time) < PROBE_CACHE_TTL =>
            {
                probe.clone()
            }
            _ => {
                let probe = self.probe_index();
                self.find_index.cached_probe = Some((self.clock.now(), probe.clone()));
                probe
            }
        };
        let roots = roots
            .into_iter()
            .map(|root| {
                let path = VPath::parse(&root.path)?;
                let coverage = match self.local_index_path(&path) {
                    None => FindIndexCoverage::NotCovered {
                        reason: FindIndexCoverageReason::RootNotLocal,
                    },
                    Some(native) => match &self.find_index.backend {
                        Some(backend)
                            if matches!(probe.availability, Availability::Available { .. }) =>
                        {
                            api_coverage(backend.coverage(&native, Instant::now() + PROBE_TIMEOUT))
                        }
                        _ => FindIndexCoverage::Unknown,
                    },
                };
                Ok(FindIndexRootStatus { root, coverage })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(FindIndexStatus {
            probe: api_probe(probe),
            roots,
        })
    }

    fn probe_index(&self) -> IndexProbe {
        self.find_index.backend.as_ref().map_or_else(
            || IndexProbe {
                backend: None,
                version: None,
                availability: Availability::Unavailable {
                    reason: UnavailableReason::NoBackend,
                },
            },
            |backend| backend.probe(Instant::now() + PROBE_TIMEOUT),
        )
    }

    fn local_index_path(&self, path: &VPath) -> Option<PathBuf> {
        let (provider, relative) = self.mounts.resolve(path).ok()?;
        if provider.kind() != ProviderKind::Local {
            return None;
        }
        let native = provider.to_os_path(&relative).ok()?;
        native.is_absolute().then_some(native)
    }
}

impl IndexAdmission {
    fn probe(
        backend: &Arc<dyn NameIndex>,
        pattern: &str,
        name_mode: NameMode,
    ) -> std::result::Result<Self, Reason> {
        let deadline = Instant::now() + PROBE_TIMEOUT;
        let probe = backend.probe(deadline);
        let queries = probe
            .backend
            .map(|id| translate(id, pattern, name_mode))
            .transpose()
            .map_err(|_| Reason::CriteriaNotSupported)?;
        let (freshness, omissions) = match probe.availability {
            Availability::Available {
                freshness,
                omissions,
            } => (freshness, omissions),
            Availability::Unavailable { reason } => {
                return Err(match reason {
                    UnavailableReason::NoBackend => Reason::NoBackend,
                    UnavailableReason::Timeout => Reason::ProbeTimeout,
                    _ => Reason::BackendUnavailable,
                });
            }
        };
        let (id, queries) = probe
            .backend
            .zip(queries)
            .ok_or(Reason::BackendUnavailable)?;
        Ok(Self {
            backend: Arc::clone(backend),
            deadline,
            queries,
            source: FindSource::Index {
                backend: api_backend(id),
                freshness: api_freshness(freshness),
                omissions: omissions.as_slice().to_vec(),
                stale_entries: 0,
                limited: false,
            },
        })
    }

    fn plan_root(
        &self,
        native: PathBuf,
        mode: FindIndexMode,
    ) -> std::result::Result<IndexRoot, Reason> {
        if Instant::now() >= self.deadline {
            return Err(Reason::ProbeTimeout);
        }
        match self.backend.coverage(&native, self.deadline) {
            RootCoverage::Covered => {}
            RootCoverage::Unknown => return Err(Reason::CoverageUnknown),
            RootCoverage::NotCovered {
                reason: CoverageReason::Timeout,
            } => return Err(Reason::ProbeTimeout),
            RootCoverage::NotCovered { .. } => return Err(Reason::RootNotCovered),
        }
        Ok(IndexRoot {
            backend: Arc::clone(&self.backend),
            native,
            queries: self.queries.clone(),
            source: self.source.clone(),
            fallback_to_walk: mode == FindIndexMode::Auto,
        })
    }
}

fn index_name_mode(criteria: &FindCriteria) -> std::result::Result<NameMode, Reason> {
    if criteria.skip_git_ignored
        || criteria.content.is_some()
        || criteria.search_archives
        || criteria.name_target != FindNameTarget::Name
        || criteria.name.split(';').all(|part| part.trim().is_empty())
    {
        return Err(Reason::CriteriaNotSupported);
    }
    match criteria.name_mode {
        FindNameMode::Text => Ok(NameMode::Text),
        FindNameMode::Wildcard => Ok(NameMode::Wildcard),
        FindNameMode::Exact => Ok(NameMode::Exact),
        FindNameMode::Regex => Err(Reason::CriteriaNotSupported),
    }
}

fn admission_detail(reason: Reason) -> &'static str {
    match reason {
        Reason::SettingOff => "System index search is turned off.",
        Reason::NoBackend => "Quickthorn has no system name index to use.",
        Reason::BackendUnavailable => "The system name index is unavailable.",
        Reason::RootNotLocal => "The system index only searches local folders.",
        Reason::RootNotCovered => "The system index does not cover this folder.",
        Reason::CoverageUnknown => {
            "Quickthorn could not confirm that the index covers this folder."
        }
        Reason::CriteriaNotSupported => "The system index does not support these search criteria.",
        Reason::ProbeTimeout => "The system index did not respond in time.",
        Reason::IndexQueryFailed => "The system index could not complete the search.",
        Reason::IndexLimitReached => "The system index returned too many matches.",
    }
}

fn api_backend(backend: BackendId) -> FindIndexBackend {
    match backend {
        BackendId::Everything => FindIndexBackend::Everything,
        BackendId::Spotlight => FindIndexBackend::Spotlight,
        BackendId::Plocate => FindIndexBackend::Plocate,
        BackendId::Mlocate => FindIndexBackend::Mlocate,
    }
}

fn api_freshness(freshness: Freshness) -> FindIndexFreshness {
    match freshness {
        Freshness::Live => FindIndexFreshness::Live,
        Freshness::AsOf(time) => {
            let unix_ms = match time.duration_since(UNIX_EPOCH) {
                Ok(age) => i64::try_from(age.as_millis()).unwrap_or(i64::MAX),
                Err(before) => i64::try_from(before.duration().as_millis())
                    .unwrap_or(i64::MAX)
                    .saturating_neg(),
            };
            FindIndexFreshness::AsOf { unix_ms }
        }
    }
}

fn api_probe(probe: IndexProbe) -> FindIndexProbe {
    let availability = match probe.availability {
        Availability::Available {
            freshness,
            omissions,
        } => FindIndexAvailability::Available {
            freshness: api_freshness(freshness),
            omissions: omissions.as_slice().to_vec(),
        },
        Availability::Unavailable { reason } => FindIndexAvailability::Unavailable {
            fix: reason.fix().into(),
            reason: match reason {
                UnavailableReason::NoBackend => FindIndexUnavailableReason::NoBackend,
                UnavailableReason::NotInstalled => FindIndexUnavailableReason::NotInstalled,
                UnavailableReason::NotRunning => FindIndexUnavailableReason::NotRunning,
                UnavailableReason::DatabaseMissing => FindIndexUnavailableReason::DatabaseMissing,
                UnavailableReason::DatabaseUnreadable => {
                    FindIndexUnavailableReason::DatabaseUnreadable
                }
                UnavailableReason::IpcRefused => FindIndexUnavailableReason::IpcRefused,
                UnavailableReason::UnsupportedVersion => {
                    FindIndexUnavailableReason::UnsupportedVersion
                }
                UnavailableReason::Timeout => FindIndexUnavailableReason::Timeout,
            },
        },
    };
    FindIndexProbe {
        backend: probe.backend.map(api_backend),
        version: probe.version,
        availability,
    }
}

fn api_coverage(coverage: RootCoverage) -> FindIndexCoverage {
    match coverage {
        RootCoverage::Covered => FindIndexCoverage::Covered,
        RootCoverage::Unknown => FindIndexCoverage::Unknown,
        RootCoverage::NotCovered { reason } => FindIndexCoverage::NotCovered {
            reason: match reason {
                CoverageReason::PrunedPath(path) => FindIndexCoverageReason::PrunedPath {
                    path: path.display().to_string(),
                },
                CoverageReason::PrunedName(name) => FindIndexCoverageReason::PrunedName { name },
                CoverageReason::PrunedFilesystem(filesystem) => {
                    FindIndexCoverageReason::PrunedFilesystem { filesystem }
                }
                CoverageReason::IndexingDisabled => FindIndexCoverageReason::IndexingDisabled,
                CoverageReason::VolumeNotIndexed => FindIndexCoverageReason::VolumeNotIndexed,
                CoverageReason::Timeout => FindIndexCoverageReason::Timeout,
            },
        },
    }
}
