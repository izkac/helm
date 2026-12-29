//! Favorite provenance and terminal listing tracking; all persistence is off-lock.
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use super::Workspace;
use crate::favorite_capture::CaptureRoute;
use crate::favorite_health_recorder::{FavoriteHealthFlushHandle, HealthWatch};
use crate::favorite_identity::FavoriteHealthTargetGuard;
use crate::favorite_state_store::{
    FavoriteHealthOutcome, FavoriteHealthUpdate, FavoriteStateDay, FavoriteStateDiagnostic,
    FavoriteStateDocument, FavoriteStateRecord, FavoriteStateStore,
};
use crate::session::EnumerationObserver;
use quickthorn_api::{
    FavoriteRecord, FolderOpenArgs, FolderOpenResult, FolderWorkStatus, PlaceOpenOutcome,
};

type DaySource = Arc<dyn Fn() -> Result<FavoriteStateDay, FavoriteStateDiagnostic> + Send + Sync>;
const MAX_TRACKED: usize = 64;
#[cfg(test)]
#[path = "favorite_health_tests.rs"]
mod tests;

#[derive(Clone)]
pub(super) struct Admission {
    id: String,
    guard: FavoriteHealthTargetGuard,
    epoch: u64,
    valid: Arc<AtomicBool>,
    health_enabled: bool,
    health_permitted: Arc<AtomicBool>,
    capture: Option<Arc<CaptureRoute>>,
}
#[derive(Clone)]
enum Member {
    Listing(EnumerationObserver),
    Intent(String),
    Complete(EnumerationObserver),
    Ignore,
    Failure(quickthorn_api::FavoriteFailureCause),
}
struct Pending {
    admission: Admission,
    members: Vec<Member>,
}
#[derive(Default)]
pub(super) struct Runtime {
    pub store: Option<FavoriteStateStore>,
    pub(super) permission: Option<Arc<AtomicBool>>,
    pub(super) startup_recording: Option<bool>,
    pub(super) settings_gate: Arc<std::sync::Mutex<()>>,
    pub(super) settings_publications: Arc<super::health_settings::SettingsPublications>,
    pub(super) settings_request: Arc<std::sync::atomic::AtomicU64>,
    writer: Option<FavoriteHealthFlushHandle>,
    pub(super) cache: FavoriteStateDocument,
    cache_index: HashMap<String, usize>,
    diagnostic: Option<FavoriteStateDiagnostic>,
    generation: u64,
    sequence: u64,
    available: bool,
    read_only: bool,
    source: Option<DaySource>,
    admissions: HashMap<String, Admission>,
    terminal_tokens: std::collections::VecDeque<(String, Admission)>,
    pending: Vec<Pending>,
    offloaded: Vec<Pending>,
    // Deferred missing-target failures are owned by the lookup lifecycle.
    deferred: std::collections::HashSet<String>,
    deferred_results: HashMap<String, (Admission, quickthorn_api::FavoriteFailureCause)>,
}
impl Runtime {
    pub(super) fn finish_load(
        &mut self,
        loaded: Result<crate::favorite_health_recorder::Completion, FavoriteStateDiagnostic>,
        favorites: &crate::FavoriteSnapshot,
    ) {
        let loaded = match loaded {
            Ok(loaded) if loaded.sequence > self.sequence => loaded,
            Ok(_) => return,
            Err(error) => {
                self.diagnostic = Some(error);
                self.generation = self.generation.wrapping_add(1);
                return;
            }
        };
        self.sequence = loaded.sequence;
        let mut changed = self.diagnostic != loaded.diagnostic;
        if let Some(mut document) = loaded.document {
            let favorites: HashMap<_, _> = favorites
                .entries()
                .iter()
                .map(|record| (record.id.as_str(), record))
                .collect();
            let guards: HashMap<_, _> = loaded
                .guards
                .iter()
                .map(|(id, guard)| (id.as_str(), *guard))
                .collect();
            document.favorite.retain(|record| {
                favorites.get(record.id.as_str()).is_some_and(|saved| {
                    guards
                        .get(record.id.as_str())
                        .is_none_or(|guard| FavoriteHealthTargetGuard::for_record(saved) == *guard)
                })
            });
            for record in &mut document.favorite {
                let digest = favorites
                    .get(record.id.as_str())
                    .and_then(|saved| saved.folder_target())
                    .and_then(|target| {
                        crate::favorite_identity::FavoriteTargetDigest::for_target(target).ok()
                    });
                if record.target != digest {
                    record.target = None;
                    record.captured_order = None;
                    record.identity = None;
                    record.identity_unsupported = None;
                }
            }
            if self
                .permission
                .as_ref()
                .is_some_and(|permit| !permit.load(Ordering::Acquire))
            {
                for record in &mut document.favorite {
                    record.health = None;
                }
            }
            changed |= self.cache != document;
            self.cache = document;
            self.available = true;
            self.reindex();
        }
        if matches!(
            loaded.diagnostic,
            Some(FavoriteStateDiagnostic::UnsupportedVersion { .. })
        ) {
            self.read_only = true;
            self.available = false;
        }
        self.diagnostic = loaded.diagnostic;
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
    }
    pub(super) fn suppress_health(&mut self) -> Arc<AtomicBool> {
        if let Some(previous) = &self.permission {
            previous.store(false, Ordering::Release);
        }
        let permission = Arc::new(AtomicBool::new(false));
        self.permission = Some(permission.clone());
        for record in &mut self.cache.favorite {
            record.health = None;
        }
        self.generation = self.generation.wrapping_add(1);
        permission
    }
    pub(super) fn apply_settings_completion(
        &mut self,
        completion: Result<crate::favorite_health_recorder::Completion, FavoriteStateDiagnostic>,
        favorites: &crate::FavoriteSnapshot,
    ) {
        self.finish_load(completion, favorites);
    }
    fn reindex(&mut self) {
        self.cache_index = self
            .cache
            .favorite
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.clone(), i))
            .collect();
    }
    pub(super) fn attach(&mut self, store: FavoriteStateStore) {
        self.permission
            .get_or_insert_with(|| Arc::new(AtomicBool::new(true)));
        if self
            .store
            .as_ref()
            .is_some_and(|current| current.path() == store.path())
        {
            return;
        }
        for admission in self
            .admissions
            .values()
            .chain(self.terminal_tokens.iter().map(|(_, a)| a))
            .chain(self.pending.iter().map(|p| &p.admission))
            .chain(self.offloaded.iter().map(|p| &p.admission))
        {
            admission.valid.store(false, Ordering::Release);
        }
        self.admissions.clear();
        self.terminal_tokens.clear();
        self.pending.clear();
        self.offloaded.clear();
        self.cache = FavoriteStateDocument::default();
        self.cache_index.clear();
        self.sequence = 0;
        self.read_only = false;
        self.available = false;
        match FavoriteHealthFlushHandle::spawn(store.clone()) {
            Ok(writer) => self.writer = Some(writer),
            Err(error) => {
                self.writer = None;
                self.diagnostic = Some(error);
            }
        }
        if let Some(enabled) = self.startup_recording {
            if let Some(writer) = &self.writer {
                let _ = writer.request_recording(enabled, false);
            }
        }
        self.store = Some(store);
        self.generation = self.generation.wrapping_add(1);
    }
    fn admission(
        &self,
        record: &FavoriteRecord,
        capture: Option<Arc<CaptureRoute>>,
    ) -> Option<Admission> {
        let health_permitted = self
            .permission
            .clone()
            .unwrap_or_else(|| Arc::new(AtomicBool::new(true)));
        let health_enabled =
            self.available && self.cache.health_enabled && health_permitted.load(Ordering::Acquire);
        (!self.read_only && self.writer.is_some() && (health_enabled || capture.is_some())).then(
            || Admission {
                id: record.id.clone(),
                guard: FavoriteHealthTargetGuard::for_record(record),
                epoch: self.cache.health_epoch,
                valid: Arc::new(AtomicBool::new(true)),
                // No health event may use an epoch before initial state is loaded.
                health_enabled,
                health_permitted,
                capture,
            },
        )
    }
    fn submit(&mut self, admission: Admission, outcome: FavoriteHealthOutcome) {
        if !admission.valid.load(Ordering::Acquire)
            || !admission.health_enabled
            || !admission.health_permitted.load(Ordering::Acquire)
        {
            return;
        }
        let day = self.source.as_ref().map_or_else(
            || {
                crate::LocalCalendar::snapshot(&crate::SystemLocalCalendar::default())
                    .map(FavoriteStateDay::from_local_date)
                    .map_err(|_| FavoriteStateDiagnostic::ClockUnavailable)
            },
            |source| source(),
        );
        let result = day.and_then(|day| {
            self.writer
                .as_ref()
                .ok_or(FavoriteStateDiagnostic::Busy)?
                .enqueue_with_permission(
                    FavoriteHealthUpdate {
                        id: admission.id,
                        target_guard: admission.guard,
                        day,
                        epoch: admission.epoch,
                        outcome,
                    },
                    admission.valid,
                    admission.health_permitted,
                )
        });
        if let Err(error) = result {
            self.diagnostic = Some(error);
        }
    }
}

impl Workspace {
    pub(super) fn favorite_capture_route(&self) -> Arc<CaptureRoute> {
        CaptureRoute::new(self.mounts.share(), self.folder_work.identity.port.clone())
    }
    pub fn favorite_state_store(&self) -> Option<&FavoriteStateStore> {
        self.favorite_health.store.as_ref()
    }
    pub fn favorite_health_flush_handle(&self) -> Option<FavoriteHealthFlushHandle> {
        self.favorite_health.writer.clone()
    }
    pub fn favorite_health_generation(&self) -> u64 {
        self.favorite_health.generation
    }
    pub fn favorite_state_diagnostic(&self) -> Option<&FavoriteStateDiagnostic> {
        self.favorite_health.diagnostic.as_ref()
    }
    pub fn cached_favorite_state(&self, id: &str) -> Option<&FavoriteStateRecord> {
        self.favorite_health
            .cache_index
            .get(id)
            .and_then(|&i| self.favorite_health.cache.favorite.get(i))
    }
    /// Project only validated loaded winners and the current typed target.
    /// Shared by every favorite row surface; no storage or provider work.
    pub(super) fn cached_favorite_observations(
        &self,
        record: &FavoriteRecord,
    ) -> (
        Option<quickthorn_api::FavoriteHealthObservation>,
        quickthorn_api::FavoriteIdentityStatus,
    ) {
        use quickthorn_api::FavoriteIdentityUnsupportedReason as Reason;
        use quickthorn_api::{FavoriteHealthOutcome, FavoriteIdentityStatus as Status};
        use quickthorn_platform::folder_identity::IdentityUnsupported;
        let state = self.cached_favorite_state(&record.id);
        let health_permitted = self.favorite_health.cache.health_enabled
            && self
                .favorite_health
                .permission
                .as_ref()
                .is_none_or(|permission| permission.load(Ordering::Acquire));
        let health = state
            .and_then(|state| state.health.as_ref())
            .filter(|_| health_permitted)
            .map(|health| quickthorn_api::FavoriteHealthObservation {
                last_success: health.last_success.as_ref().map(ToString::to_string),
                last_failure: health.last_failure.as_ref().map(ToString::to_string),
                last_failure_cause: health.last_failure_cause,
                last_outcome: match health.last_outcome {
                    crate::favorite_state_store::FavoriteRecordedOutcome::Success => {
                        FavoriteHealthOutcome::Success
                    }
                    crate::favorite_state_store::FavoriteRecordedOutcome::Failure => {
                        FavoriteHealthOutcome::Failure
                    }
                },
            });
        let Some(target @ quickthorn_api::FavoriteTarget::Local { .. }) = record.folder_target()
        else {
            return (health, Status::NotApplicable {});
        };
        let digest = crate::favorite_identity::FavoriteTargetDigest::for_target(target).ok();
        let state = state.filter(|state| digest.is_some() && state.target == digest);
        let identity = if state.is_some_and(|state| state.identity.is_some()) {
            Status::Recorded {}
        } else if let Some(reason) = state.and_then(|state| state.identity_unsupported) {
            Status::Unsupported {
                reason: match reason {
                    IdentityUnsupported::FileSystem => Reason::FileSystem,
                    IdentityUnsupported::NetworkVolume => Reason::NetworkVolume,
                    IdentityUnsupported::NoVolumeKey => Reason::NoVolumeKey,
                    IdentityUnsupported::NoReuseGuard => Reason::NoReuseGuard,
                    IdentityUnsupported::NotAFolder => Reason::NotAFolder,
                    IdentityUnsupported::AccessDenied => Reason::AccessDenied,
                    IdentityUnsupported::NonLocalRoute => Reason::NonLocalRoute,
                    IdentityUnsupported::ForeignPlatform => Reason::ForeignPlatform,
                },
            }
        } else {
            Status::NotYetRecorded {}
        };
        (health, identity)
    }
    pub fn set_favorite_health_day_source(&mut self, source: DaySource) {
        self.favorite_health.source = Some(source);
    }

    /// Lookup 4.1 calls this before retaining a missing-folder terminal result.
    /// `finish_deferred_favorite_failure` publishes only if the lookup survived.
    pub fn defer_favorite_health_failure(&mut self, intent: &str) {
        if intent.len() > 128 || self.favorite_health.deferred.len() >= MAX_TRACKED {
            self.favorite_health.diagnostic = Some(FavoriteStateDiagnostic::Limit {
                field: "deferred health failures",
                max: MAX_TRACKED,
            });
        } else {
            self.favorite_health.deferred.insert(intent.into());
        }
    }
    pub fn finish_deferred_favorite_failure(&mut self, intent: &str, record: bool) {
        self.favorite_health.deferred.remove(intent);
        if let Some((admission, cause)) = self.favorite_health.deferred_results.remove(intent) {
            if record {
                self.favorite_health
                    .submit(admission, FavoriteHealthOutcome::Failure(cause));
            } else {
                admission.valid.store(false, Ordering::Release);
            }
        }
    }
    pub(super) fn cancel_favorite_health(&mut self, intent: &str) {
        if let Some(admission) = self.favorite_health.admissions.remove(intent) {
            admission.valid.store(false, Ordering::Release);
        }
        for (_, admission) in self
            .favorite_health
            .terminal_tokens
            .iter()
            .filter(|(id, _)| id == intent)
        {
            admission.valid.store(false, Ordering::Release);
        }
        self.finish_deferred_favorite_failure(intent, false);
    }
    pub(super) fn invalidate_changed_favorite_health(
        &mut self,
        snapshot: &crate::FavoriteSnapshot,
    ) {
        let newer: HashMap<_, _> = snapshot
            .entries()
            .iter()
            .map(|record| (record.id.as_str(), record))
            .collect();
        let older: HashMap<_, _> = self
            .hotlist
            .entries()
            .iter()
            .map(|record| (record.id.as_str(), record))
            .collect();
        let current = |a: &Admission| {
            newer
                .get(a.id.as_str())
                .is_some_and(|record| FavoriteHealthTargetGuard::for_record(record) == a.guard)
        };
        for a in self
            .favorite_health
            .admissions
            .values()
            .chain(self.favorite_health.terminal_tokens.iter().map(|(_, a)| a))
            .chain(self.favorite_health.pending.iter().map(|p| &p.admission))
            .chain(self.favorite_health.offloaded.iter().map(|p| &p.admission))
        {
            if !current(a) {
                a.valid.store(false, Ordering::Release);
            }
        }
        self.favorite_health.cache.favorite.retain(|record| {
            match (older.get(record.id.as_str()), newer.get(record.id.as_str())) {
                (Some(old), Some(new)) => {
                    FavoriteHealthTargetGuard::for_record(old)
                        == FavoriteHealthTargetGuard::for_record(new)
                }
                _ => false,
            }
        });
        self.favorite_health.reindex();
    }
    pub(super) fn begin_favorite_health(&mut self, args: &FolderOpenArgs) {
        self.poll_favorite_health();
        let Some(id) = args.destination.favorite_id.as_deref() else {
            return;
        };
        let Some(record) = self.hotlist.get_id(id) else {
            return;
        };
        if self.favorite_health.writer.is_some()
            && !self.favorite_health.available
            && !self.favorite_health.read_only
        {
            self.favorite_health.diagnostic = Some(FavoriteStateDiagnostic::Busy);
        }
        if let Some(admission) = self.favorite_health_admission(record) {
            // A duplicate retained request is not a second activation.
            if self.favorite_health.admissions.contains_key(&args.intent) {
                return;
            }
            if self.favorite_health.admissions.len() >= MAX_TRACKED {
                self.favorite_health.diagnostic = Some(FavoriteStateDiagnostic::Limit {
                    field: "health admissions",
                    max: MAX_TRACKED,
                });
                return;
            }
            self.favorite_health
                .admissions
                .insert(args.intent.clone(), admission);
        }
    }
    pub(super) fn favorite_health_admission_token(&self, intent: &str) -> Option<Arc<AtomicBool>> {
        self.favorite_health
            .admissions
            .get(intent)
            .map(|admission| admission.valid.clone())
    }
    pub(super) fn discard_favorite_health_admission(&mut self, intent: &str) {
        if let Some(admission) = self.favorite_health.admissions.remove(intent) {
            admission.valid.store(false, Ordering::Release);
        }
    }
    pub(super) fn fail_favorite_health_preflight(
        &mut self,
        intent: &str,
        error: &crate::CoreError,
    ) {
        let admission = self.favorite_health.admissions.remove(intent);
        self.favorite_health_failed(admission, error);
    }
    pub(super) fn finish_folder_health(
        &mut self,
        args: &FolderOpenArgs,
        result: &FolderOpenResult,
        error: Option<&crate::CoreError>,
    ) {
        let Some(admission) = self.favorite_health.admissions.remove(&args.intent) else {
            return;
        };
        if !self.health_admission_current(&admission) {
            return;
        }
        self.favorite_health
            .terminal_tokens
            .push_back((args.intent.clone(), admission.clone()));
        if self.favorite_health.terminal_tokens.len() > MAX_TRACKED * 8 {
            self.favorite_health.terminal_tokens.pop_front();
        }
        let member = match result.status {
            FolderWorkStatus::Opened => result
                .tab
                .and_then(|tab| self.health_listing(tab))
                .map(Member::Listing),
            FolderWorkStatus::Failed | FolderWorkStatus::MissingFolder => self
                .favorite_terminal_failure_cause(&args.intent, error)
                .map(Member::Failure),
            _ => None,
        };
        if let Some(member) = member {
            if let Member::Failure(cause) = member {
                if self.favorite_health.deferred.contains(&args.intent) {
                    self.favorite_health
                        .deferred_results
                        .insert(args.intent.clone(), (admission, cause));
                } else {
                    self.favorite_health
                        .submit(admission, FavoriteHealthOutcome::Failure(cause));
                }
            } else {
                self.track_health(admission, vec![member]);
            }
        }
    }
    pub(super) fn favorite_health_admission(&self, record: &FavoriteRecord) -> Option<Admission> {
        let capture = matches!(
            record.folder_target(),
            Some(quickthorn_api::FavoriteTarget::Local { .. })
        )
        .then(|| self.favorite_capture_route());
        self.favorite_health.admission(record, capture)
    }
    pub(super) fn remember_favorite_health_admissions(
        &mut self,
        intent: &str,
        admissions: &[Option<Admission>],
    ) {
        for admission in admissions.iter().flatten() {
            self.favorite_health
                .terminal_tokens
                .push_back((intent.into(), admission.clone()));
        }
        while self.favorite_health.terminal_tokens.len() > MAX_TRACKED * 8 {
            self.favorite_health.terminal_tokens.pop_front();
        }
    }
    pub(super) fn resume_favorite_health(&mut self, intent: &str, admission: Option<Admission>) {
        let Some(admission) =
            admission.filter(|admission| self.health_admission_current(admission))
        else {
            return;
        };
        if self.favorite_health.admissions.len() >= MAX_TRACKED {
            self.favorite_health.diagnostic = Some(FavoriteStateDiagnostic::Limit {
                field: "health admissions",
                max: MAX_TRACKED,
            });
        } else {
            self.favorite_health
                .admissions
                .insert(intent.into(), admission);
        }
    }
    pub(super) fn favorite_health_failed(
        &mut self,
        admission: Option<Admission>,
        error: &crate::CoreError,
    ) -> bool {
        let Some(admission) =
            admission.filter(|admission| self.health_admission_current(admission))
        else {
            return false;
        };
        let Some(cause) = crate::favorite_core_failure_cause(error) else {
            return false;
        };
        self.favorite_health
            .submit(admission, FavoriteHealthOutcome::Failure(cause));
        true
    }
    pub(super) fn track_place_health(
        &mut self,
        admission: Option<Admission>,
        outcomes: &[&PlaceOpenOutcome],
    ) {
        let Some(admission) = admission else {
            return;
        };
        if !outcomes.iter().any(|o| {
            matches!(
                o,
                PlaceOpenOutcome::Opened { .. } | PlaceOpenOutcome::PendingConnection { .. }
            )
        }) {
            return;
        }
        let members: Vec<_> = outcomes
            .iter()
            .map(|outcome| match outcome {
                PlaceOpenOutcome::Opened { tab } => self
                    .health_listing(*tab)
                    .map_or(Member::Ignore, Member::Listing),
                PlaceOpenOutcome::PendingConnection { intent, .. } => {
                    Member::Intent(intent.clone())
                }
                PlaceOpenOutcome::Reused { tab } => {
                    self.health_listing(*tab).map_or(Member::Ignore, |listing| {
                        match listing.terminal() {
                            Some(Ok(())) => Member::Complete(listing),
                            Some(Err(_)) => Member::Ignore,
                            None => Member::Listing(listing),
                        }
                    })
                }
                _ => Member::Ignore,
            })
            .collect();
        if members
            .iter()
            .all(|member| matches!(member, Member::Ignore))
        {
            return;
        }
        self.track_health(admission, members);
    }
    fn track_health(&mut self, admission: Admission, members: Vec<Member>) {
        if !members
            .iter()
            .any(|member| matches!(member, Member::Intent(_)))
        {
            self.offload_health(Pending { admission, members });
            return;
        }
        if self.favorite_health.pending.len() >= MAX_TRACKED {
            self.favorite_health.diagnostic = Some(FavoriteStateDiagnostic::Limit {
                field: "pending health",
                max: MAX_TRACKED,
            });
        } else {
            self.favorite_health
                .pending
                .push(Pending { admission, members });
        }
    }
    fn offload_health(&mut self, pending: Pending) {
        if pending
            .members
            .iter()
            .any(|member| matches!(member, Member::Ignore))
        {
            return;
        }
        let listings: Vec<_> = pending
            .members
            .iter()
            .filter_map(|member| match member {
                Member::Listing(listing) | Member::Complete(listing) => Some(listing.clone()),
                _ => None,
            })
            .collect();
        if listings.len() != pending.members.len() {
            return;
        }
        self.favorite_health.offloaded.retain(|pending| !pending.members.iter().any(|member| matches!(member, Member::Listing(listing) | Member::Complete(listing) if matches!(listing.terminal(), Some(Err(_))))) && !pending.members.iter().all(|member| matches!(member, Member::Listing(listing) | Member::Complete(listing) if matches!(listing.terminal(), Some(Ok(()))))));
        if self.favorite_health.offloaded.len() >= MAX_TRACKED {
            self.favorite_health.diagnostic = Some(FavoriteStateDiagnostic::Limit {
                field: "health lifecycle guards",
                max: MAX_TRACKED,
            });
            return;
        }
        let day = self.favorite_health.source.clone().unwrap_or_else(|| {
            Arc::new(|| {
                crate::LocalCalendar::snapshot(&crate::SystemLocalCalendar::default())
                    .map(FavoriteStateDay::from_local_date)
                    .map_err(|_| FavoriteStateDiagnostic::ClockUnavailable)
            })
        });
        let result = self
            .favorite_health
            .writer
            .as_ref()
            .ok_or(FavoriteStateDiagnostic::Busy)
            .and_then(|writer| {
                writer.watch(HealthWatch {
                    id: pending.admission.id.clone(),
                    guard: pending.admission.guard,
                    epoch: pending.admission.epoch,
                    valid: pending.admission.valid.clone(),
                    listings,
                    day,
                    health_enabled: pending.admission.health_enabled,
                    health_permitted: pending.admission.health_permitted.clone(),
                    capture: pending.admission.capture.clone(),
                })
            });
        match result {
            Ok(()) => self.favorite_health.offloaded.push(pending),
            Err(error) => self.favorite_health.diagnostic = Some(error),
        }
    }
    /// A completed activation survives replacing its tab. A pair still waiting
    /// for another side loses admission when any selected route is replaced.
    pub(super) fn before_favorite_health_route_change(&mut self, tab: quickthorn_api::TabId) {
        let Some(current) = self.health_listing(tab) else {
            return;
        };
        for pending in &self.favorite_health.offloaded {
            let selected = pending.members.iter().any(|member| matches!(member, Member::Listing(listing) | Member::Complete(listing) if listing.same_listing(&current)));
            let complete = pending.members.iter().all(|member| matches!(member, Member::Listing(listing) | Member::Complete(listing) if matches!(listing.terminal(), Some(Ok(())))));
            if selected {
                if !complete {
                    pending.admission.valid.store(false, Ordering::Release);
                } else if let Some(capture) = &pending.admission.capture {
                    // A completed listing still owns its health success. Its
                    // later physical capture must not certify a replaced route.
                    capture.cancel_capture();
                }
            }
        }
    }
    fn health_listing(&self, id: quickthorn_api::TabId) -> Option<EnumerationObserver> {
        self.find_tab(id)?
            .file()
            .ok()
            .map(|file| file.session().enumeration_observer())
    }
    fn health_admission_current(&self, admission: &Admission) -> bool {
        admission.valid.load(Ordering::Acquire)
            && self.hotlist.get_id(&admission.id).is_some_and(|record| {
                FavoriteHealthTargetGuard::for_record(record) == admission.guard
            })
    }
    pub(super) fn finish_place_health_intent(
        &mut self,
        result: &FolderOpenResult,
        error: Option<&crate::CoreError>,
    ) {
        if !self.favorite_health.pending.iter().any(|pending| {
            self.health_admission_current(&pending.admission)
                && pending.members.iter().any(
                    |member| matches!(member, Member::Intent(intent) if intent == &result.intent),
                )
        }) {
            return;
        }
        let next = match result.status {
            FolderWorkStatus::Opened => result
                .tab
                .and_then(|id| self.health_listing(id))
                .map_or(Member::Ignore, Member::Listing),
            FolderWorkStatus::Failed | FolderWorkStatus::MissingFolder => self
                .favorite_terminal_failure_cause(&result.intent, error)
                .map_or(Member::Ignore, Member::Failure),
            _ => Member::Ignore,
        };
        for pending in &mut self.favorite_health.pending {
            for member in &mut pending.members {
                if matches!(member, Member::Intent(intent) if intent == &result.intent) {
                    *member = next.clone();
                }
            }
        }
    }
    /// Bounded, nonblocking lifecycle poll. Query handlers never invoke it.
    pub fn poll_favorite_health(&mut self) {
        for mut pending in std::mem::take(&mut self.favorite_health.pending) {
            if !self.health_admission_current(&pending.admission) {
                pending.admission.valid.store(false, Ordering::Release);
                continue;
            }
            for member in &mut pending.members {
                if let Member::Intent(intent) = member {
                    if let Some((status, tab, cause)) = self.favorite_health_intent_terminal(intent)
                    {
                        *member = match status {
                            FolderWorkStatus::Opened => tab
                                .and_then(|id| self.health_listing(id))
                                .map_or(Member::Ignore, Member::Listing),
                            FolderWorkStatus::Failed | FolderWorkStatus::MissingFolder => {
                                cause.map_or(Member::Ignore, Member::Failure)
                            }
                            _ => Member::Ignore,
                        };
                    }
                }
                if let Member::Listing(listing) = member {
                    if let Some(result) = listing.terminal() {
                        *member = match result {
                            Ok(()) => Member::Complete(listing.clone()),
                            Err(
                                crate::favorite_health::FavoriteFailureEvidence::Cancelled
                                | crate::favorite_health::FavoriteFailureEvidence::Unclassified,
                            ) => Member::Ignore,
                            Err(evidence) => {
                                crate::favorite_health::favorite_failure_evidence_cause(evidence)
                                    .map_or(Member::Ignore, Member::Failure)
                            }
                        };
                    }
                }
                if let Member::Complete(listing) = member {
                    if matches!(listing.terminal(), Some(Err(_))) {
                        *member = Member::Ignore;
                    }
                }
            }
            if let Some(cause) = pending.members.iter().find_map(|m| {
                if let Member::Failure(cause) = m {
                    Some(*cause)
                } else {
                    None
                }
            }) {
                self.favorite_health
                    .submit(pending.admission, FavoriteHealthOutcome::Failure(cause));
            } else if pending.members.iter().any(|m| matches!(m, Member::Ignore)) {
                pending.admission.valid.store(false, Ordering::Release);
            } else if !pending
                .members
                .iter()
                .any(|m| matches!(m, Member::Intent(_)))
            {
                self.offload_health(pending);
            } else {
                self.favorite_health.pending.push(pending);
            }
        }
        self.poll_favorite_health_cache();
    }
    /// Only consumes an already-published in-memory snapshot. Safe for query
    /// consumers: it never enqueues, flushes, probes or refreshes storage.
    pub fn poll_favorite_health_cache(&mut self) {
        let completion = self.favorite_health.writer.as_ref().and_then(|writer| {
            writer
                .completion
                .try_lock()
                .ok()
                .and_then(|mut slot| slot.take())
        });
        if let Some(completion) = completion {
            self.favorite_health
                .finish_load(Ok(completion), &self.hotlist);
        }
    }
}
