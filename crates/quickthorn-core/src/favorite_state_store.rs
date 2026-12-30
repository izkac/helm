//! Bounded machine-local favorite observations. All writing and physical
//! capture happen off the workspace lock, serialized by one persistent OS lock.
//! Failures are nonfatal diagnostics; favorites metadata is never published here.
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quickthorn_api::{FavoriteFailureCause, FavoriteTarget};
use quickthorn_platform::folder_identity::{
    FolderIdentityPort, IdentityCancelToken, IdentityCapture, IdentityError, IdentityUnsupported,
};
use rand::TryRng;
use thiserror::Error;

use crate::favorite_identity::{FavoriteHealthTargetGuard, FavoriteTargetDigest};
use crate::{FavoriteSnapshot, FavoriteStore};

mod model;
pub use model::{
    FavoriteHealthState, FavoriteRecordedOutcome, FavoriteStateDay, FavoriteStateDocument,
    FavoriteStateRecord, StateObservationOrder,
};

pub const MAX_STATE_RECORDS: usize = 10_000;
pub const MAX_STATE_BYTES: usize = 4_194_304;
/// Only complete TOML prefixes in these initial bytes can declare a future version.
pub const MAX_STATE_HEADER_BYTES: usize = 8192;
const LOCK_WAIT: Duration = Duration::from_secs(2);

pub(crate) enum IdentityProjection {
    Native(PathBuf),
    Unsupported(IdentityUnsupported),
}
pub(crate) struct FavoriteIdentityCapture<'a> {
    pub id: &'a str,
    pub target: &'a FavoriteTarget,
    pub port: &'a dyn FolderIdentityPort,
    pub cancel: &'a IdentityCancelToken,
    pub health: Option<&'a FavoriteHealthUpdate>,
    pub health_permitted: &'a dyn Fn() -> bool,
}

/// Kept separate from the blocking favorites-store diagnostic and navigation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FavoriteStateDiagnostic {
    #[error("favorite state I/O at {path}: {reason}")]
    Io { path: String, reason: String },
    #[error("invalid favorite state: {reason}")]
    Invalid { reason: String },
    #[error("favorite state version {found} is unsupported")]
    UnsupportedVersion { found: u64 },
    #[error("favorite state {field} exceeds {max}")]
    Limit { field: &'static str, max: usize },
    #[error("favorite state lock is busy")]
    Busy,
    #[error("favorite {id} target changed or was removed")]
    StaleTarget { id: String },
    #[error("favorites could not be validated: {reason}")]
    FavoritesUnavailable { reason: String },
    #[error("health observation belongs to an older recording epoch")]
    StaleHealthEpoch,
    #[error("favorite health recording is disabled")]
    HealthDisabled,
    #[error("favorite health recording epoch is exhausted")]
    HealthEpochExhausted,
    #[error("favorite state observation order is exhausted")]
    OrderExhausted,
    #[error("favorite state observation order has conflicting payloads")]
    OrderCollision,
    #[error("secure favorite-state entropy is unavailable: {reason}")]
    Entropy { reason: String },
    #[error("favorite-state clock is unavailable")]
    ClockUnavailable,
    #[error("favorite identity capture failed: {error}")]
    Capture { error: IdentityError },
    #[error("favorite native folder projection failed")]
    Projection,
}

/// Injectable work/clock boundaries. Production nonces use the fallible secure
/// OS source, never thread RNG initialization or a clock/counter fallback.
pub trait FavoriteStateRuntime: Send + Sync {
    fn now(&self) -> Instant;
    fn park(&self, wait: Duration);
    fn unix_ns(&self) -> Result<u128, FavoriteStateDiagnostic>;
    fn nonce(&self) -> Result<[u8; 16], FavoriteStateDiagnostic>;
}

struct SystemRuntime;
impl FavoriteStateRuntime for SystemRuntime {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn park(&self, wait: Duration) {
        std::thread::sleep(wait);
    }
    fn unix_ns(&self) -> Result<u128, FavoriteStateDiagnostic> {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .map_err(|_| FavoriteStateDiagnostic::ClockUnavailable)
    }
    fn nonce(&self) -> Result<[u8; 16], FavoriteStateDiagnostic> {
        let mut bytes = [0; 16];
        rand::rngs::SysRng.try_fill_bytes(&mut bytes).map_err(|e| {
            FavoriteStateDiagnostic::Entropy {
                reason: e.to_string(),
            }
        })?;
        Ok(bytes)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FavoriteHealthOutcome {
    Success,
    Failure(FavoriteFailureCause),
}

/// Recorded from actual favorite activation provenance. The fixed-size target
/// guard excludes label/preset edits and fences stale work for every kind.
#[derive(Debug, Clone)]
pub struct FavoriteHealthUpdate {
    pub id: String,
    pub target_guard: FavoriteHealthTargetGuard,
    pub day: FavoriteStateDay,
    pub epoch: u64,
    pub outcome: FavoriteHealthOutcome,
}

#[derive(Debug, Clone)]
pub struct FavoriteStateLoad {
    pub document: FavoriteStateDocument,
    /// Separate from the blocking favorites metadata diagnostic.
    pub diagnostic: Option<FavoriteStateDiagnostic>,
    /// Set-aside succeeded; this is not an explicit durable health clear.
    pub recovered: bool,
}

#[derive(Debug, Clone)]
pub struct FavoriteStateWrite {
    /// A successful recovery preceding this update remains visible to callers.
    pub diagnostic: Option<FavoriteStateDiagnostic>,
    pub document: FavoriteStateDocument,
    pub published: bool,
    /// Revision of the freshly validated snapshot used for pruning, if any.
    pub favorites_revision: Option<String>,
}

/// Clone-shared counts at the actual sidecar I/O boundaries. Reading these
/// counters performs no I/O and is useful when verifying cached query paths.
#[derive(Debug, Clone, Default)]
pub struct FavoriteStateIoCounts(Arc<IoCounts>);
#[derive(Debug, Default)]
struct IoCounts {
    reads: AtomicU64,
    write_attempts: AtomicU64,
    publications: AtomicU64,
    bytes_read: AtomicU64,
}
impl FavoriteStateIoCounts {
    pub fn bytes_read(&self) -> u64 {
        self.0.bytes_read.load(Ordering::Relaxed)
    }
    pub fn reads(&self) -> u64 {
        self.0.reads.load(Ordering::Relaxed)
    }
    pub fn write_attempts(&self) -> u64 {
        self.0.write_attempts.load(Ordering::Relaxed)
    }
    pub fn publications(&self) -> u64 {
        self.0.publications.load(Ordering::Relaxed)
    }
}

#[derive(Clone)]
pub struct FavoriteStateStore {
    favorites: FavoriteStore,
    path: PathBuf,
    runtime: Arc<dyn FavoriteStateRuntime>,
    io_counts: FavoriteStateIoCounts,
    unsupported_version: Arc<AtomicU64>,
}

impl FavoriteStateStore {
    pub fn for_favorites(favorites: &FavoriteStore) -> Self {
        let mut stem = favorites
            .path()
            .file_stem()
            .unwrap_or_default()
            .to_os_string();
        stem.push("-state.toml");
        Self {
            favorites: favorites.clone(),
            path: favorites.path().with_file_name(stem),
            runtime: Arc::new(SystemRuntime),
            io_counts: FavoriteStateIoCounts::default(),
            unsupported_version: Arc::new(AtomicU64::new(0)),
        }
    }
    pub fn with_runtime(mut self, runtime: Arc<dyn FavoriteStateRuntime>) -> Self {
        self.runtime = runtime;
        self
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn io_counts(&self) -> FavoriteStateIoCounts {
        self.io_counts.clone()
    }
    pub fn lock_path(&self) -> PathBuf {
        sibling(&self.path, ".lock")
    }

    pub fn corrupt_path(&self) -> PathBuf {
        sibling(&self.path, ".corrupt")
    }

    /// Strict inspection: missing is empty; malformed input is returned untouched.
    /// Every readable newer header latches this store and all its clones read-only.
    /// Startup/explicit refresh consumers must use `load_observed` for recovery.
    pub fn load(&self) -> Result<FavoriteStateDocument, FavoriteStateDiagnostic> {
        self.ensure_writable()?;
        self.io_counts.0.reads.fetch_add(1, Ordering::Relaxed);
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(FavoriteStateDocument::default())
            }
            Err(error) => return Err(self.io(error)),
        };
        let mut bytes = Vec::new();
        self.read_bounded(&mut file, &mut bytes, MAX_STATE_HEADER_BYTES)?;
        if let Some(found) = newer_version_header(&bytes) {
            return Err(self.latch_version(found));
        }
        let remaining = MAX_STATE_BYTES + 1 - bytes.len();
        self.read_bounded(&mut file, &mut bytes, remaining)?;
        if bytes.len() > MAX_STATE_BYTES {
            return Err(FavoriteStateDiagnostic::Limit {
                field: "bytes",
                max: MAX_STATE_BYTES,
            });
        }
        let body = std::str::from_utf8(&bytes).map_err(|e| model::invalid(e.to_string()))?;
        let document: FavoriteStateDocument =
            toml::from_str(body).map_err(|error: toml::de::Error| {
                // Parser display/message includes source snippets and raw keys.
                // Only a fixed category and numeric location may escape the store.
                model::invalid(match error.span() {
                    Some(span) => format!("invalid TOML or v1 schema at byte {}", span.start),
                    None => "invalid TOML or v1 schema".into(),
                })
            })?;
        document.validate().map_err(|diagnostic| match diagnostic {
            FavoriteStateDiagnostic::UnsupportedVersion { found } if found > 1 => {
                self.latch_version(found)
            }
            diagnostic => diagnostic,
        })?;
        Ok(document)
    }

    /// Off-workspace-lock startup/refresh read. Recovery re-reads under the
    /// persistent state lock, never setting aside a replacement published since
    /// the first read. Missing/valid/newer reads never create directories/locks.
    pub fn load_observed(&self) -> Result<FavoriteStateLoad, FavoriteStateDiagnostic> {
        let result = match self.load() {
            Ok(document) => Ok(FavoriteStateLoad {
                document,
                diagnostic: None,
                recovered: false,
            }),
            Err(diagnostic) if recoverable(&diagnostic) => {
                let _lock = self.lock()?;
                self.load_under_lock()
            }
            Err(diagnostic) => Err(diagnostic),
        };
        match result {
            Err(diagnostic @ FavoriteStateDiagnostic::UnsupportedVersion { found })
                if found > 1 =>
            {
                Ok(FavoriteStateLoad {
                    document: FavoriteStateDocument::default(),
                    diagnostic: Some(diagnostic),
                    recovered: false,
                })
            }
            result => result,
        }
    }

    // Writers already own the state lock. In particular, never call
    // `load_observed` from a transaction: that would recursively take the lock.
    fn load_under_lock(&self) -> Result<FavoriteStateLoad, FavoriteStateDiagnostic> {
        match self.load() {
            Ok(document) => Ok(FavoriteStateLoad {
                document,
                diagnostic: None,
                recovered: false,
            }),
            Err(diagnostic) if recoverable(&diagnostic) => {
                std::fs::rename(&self.path, self.corrupt_path()).map_err(|e| self.io(e))?;
                Ok(FavoriteStateLoad {
                    document: FavoriteStateDocument::default(),
                    diagnostic: Some(diagnostic),
                    recovered: true,
                })
            }
            Err(diagnostic) => Err(diagnostic),
        }
    }

    fn latch_version(&self, found: u64) -> FavoriteStateDiagnostic {
        let _ =
            self.unsupported_version
                .compare_exchange(0, found, Ordering::SeqCst, Ordering::SeqCst);
        FavoriteStateDiagnostic::UnsupportedVersion {
            found: self.unsupported_version.load(Ordering::SeqCst),
        }
    }

    fn ensure_writable(&self) -> Result<(), FavoriteStateDiagnostic> {
        match self.unsupported_version.load(Ordering::SeqCst) {
            0 => Ok(()),
            found => Err(FavoriteStateDiagnostic::UnsupportedVersion { found }),
        }
    }

    fn read_bounded(
        &self,
        file: &mut File,
        bytes: &mut Vec<u8>,
        max: usize,
    ) -> Result<(), FavoriteStateDiagnostic> {
        let before = bytes.len();
        let result = file.take(max as u64).read_to_end(bytes);
        self.io_counts
            .0
            .bytes_read
            .fetch_add((bytes.len() - before) as u64, Ordering::Relaxed);
        result.map(|_| ()).map_err(|e| self.io(e))
    }

    pub fn record_health(
        &self,
        update: FavoriteHealthUpdate,
    ) -> Result<FavoriteStateWrite, FavoriteStateDiagnostic> {
        self.record_health_if(update, || true)
    }

    /// The admission is checked after the OS-lock wait, as well as before it.
    /// A cancelled missing-folder lookup cannot publish a queued failure.
    pub(crate) fn record_health_if(
        &self,
        update: FavoriteHealthUpdate,
        admitted: impl Fn() -> bool,
    ) -> Result<FavoriteStateWrite, FavoriteStateDiagnostic> {
        self.ensure_writable()?;
        crate::favorites::validate_id(&update.id).map_err(|e| model::invalid(e.to_string()))?;
        let _lock = self.lock()?;
        if !admitted() {
            return Err(FavoriteStateDiagnostic::StaleTarget { id: update.id });
        }
        let loaded = self.load_under_lock()?;
        let diagnostic = loaded.diagnostic;
        let mut document = loaded.document;
        let before = document.clone();
        let favorites = self.favorites.load_current_snapshot().map_err(|e| {
            FavoriteStateDiagnostic::FavoritesUnavailable {
                reason: e.to_string(),
            }
        })?;
        if favorites.get_id(&update.id).is_none_or(|record| {
            FavoriteHealthTargetGuard::for_record(record) != update.target_guard
        }) {
            return Err(FavoriteStateDiagnostic::StaleTarget { id: update.id });
        }
        if !document.health_enabled {
            return Err(FavoriteStateDiagnostic::HealthDisabled);
        }
        if document.health_epoch != update.epoch {
            return Err(FavoriteStateDiagnostic::StaleHealthEpoch);
        }
        self.merge_health(&mut document, &update)?;
        if !admitted() {
            return Err(FavoriteStateDiagnostic::StaleTarget { id: update.id });
        }
        self.publish(document, &before, Some(&favorites), diagnostic)
    }

    fn merge_health(
        &self,
        document: &mut FavoriteStateDocument,
        update: &FavoriteHealthUpdate,
    ) -> Result<(), FavoriteStateDiagnostic> {
        let record = record_mut(document, &update.id);
        let skip = record
            .health
            .as_ref()
            .is_some_and(|health| match update.outcome {
                FavoriteHealthOutcome::Success => health.last_success.as_ref().is_some_and(|day| {
                    day > &update.day
                        || (day == &update.day
                            && health.last_outcome == FavoriteRecordedOutcome::Success)
                }),
                FavoriteHealthOutcome::Failure(_) => health
                    .last_failure
                    .as_ref()
                    .is_some_and(|day| day > &update.day),
            });
        if skip {
            return Ok(());
        }
        let order = self.next_order(
            record
                .health
                .as_ref()
                .map_or(0, FavoriteHealthState::maximum_order),
        )?;
        let health = record.health.get_or_insert(FavoriteHealthState {
            last_success: None,
            success_order: None,
            last_failure: None,
            failure_order: None,
            last_failure_cause: None,
            last_outcome: FavoriteRecordedOutcome::Success,
        });
        match update.outcome {
            FavoriteHealthOutcome::Success => {
                health.last_success = Some(update.day.clone());
                health.success_order = Some(order);
            }
            FavoriteHealthOutcome::Failure(cause) => {
                health.last_failure = Some(update.day.clone());
                health.failure_order = Some(order);
                health.last_failure_cause = Some(cause);
            }
        }
        health.last_outcome = health.latest()?;
        Ok(())
    }

    /// Explicit preference transition, serialized with captures and health.
    /// `reset` is required on off->on, including a previous failed disable.
    pub fn set_health_recording(
        &self,
        enabled: bool,
        reset: bool,
    ) -> Result<FavoriteStateWrite, FavoriteStateDiagnostic> {
        self.ensure_writable()?;
        let _lock = self.lock()?;
        let loaded = self.load_under_lock()?;
        let mut document = loaded.document;
        let before = document.clone();
        if document.health_enabled != enabled || reset {
            let steps = if enabled && reset && document.health_enabled {
                2
            } else {
                1
            };
            document.health_epoch = document
                .health_epoch
                .checked_add(steps)
                .filter(|epoch| *epoch <= i64::MAX as u64)
                .ok_or(FavoriteStateDiagnostic::HealthEpochExhausted)?;
            document.health_enabled = enabled;
            for record in &mut document.favorite {
                record.health = None;
            }
        }
        // A recovered empty cache is not an explicit clear: publish the header.
        let mut prior = before;
        if loaded.recovered {
            prior.health_epoch = u64::MAX;
        }
        let favorites = self.favorites.load_current_snapshot().ok();
        self.publish(document, &prior, favorites.as_ref(), loaded.diagnostic)
    }

    /// Caller validates the local route and projects `native_path` off-lock.
    /// No raw captured result can be submitted. This method validates the saved
    /// target, owns the physical capture under the state OS lock, then reloads
    /// favorites to fence target edits that occurred during a blocked OS call.
    pub fn capture_identity(
        &self,
        id: &str,
        expected_target: &FavoriteTarget,
        native_path: &Path,
        port: &dyn FolderIdentityPort,
        cancel: &IdentityCancelToken,
    ) -> Result<FavoriteStateWrite, FavoriteStateDiagnostic> {
        self.capture_identity_projected(
            FavoriteIdentityCapture {
                id,
                target: expected_target,
                port,
                cancel,
                health: None,
                health_permitted: &|| true,
            },
            || Ok(IdentityProjection::Native(native_path.to_owned())),
            || true,
        )
    }

    /// Recheck runtime ownership after the lock wait and physical return. A
    /// logical cancellation cannot release the physical state lock early.
    pub(crate) fn capture_identity_projected(
        &self,
        request: FavoriteIdentityCapture<'_>,
        project: impl FnOnce() -> Result<IdentityProjection, FavoriteStateDiagnostic>,
        admitted: impl Fn() -> bool,
    ) -> Result<FavoriteStateWrite, FavoriteStateDiagnostic> {
        let FavoriteIdentityCapture {
            id,
            target: expected_target,
            port,
            cancel,
            health,
            health_permitted,
        } = request;
        self.ensure_writable()?;
        let digest = FavoriteTargetDigest::for_target(expected_target)
            .map_err(|e| model::invalid(e.to_string()))?;
        let _lock = self.lock()?;
        if !admitted() || cancel.is_cancelled() {
            return Err(FavoriteStateDiagnostic::StaleTarget { id: id.into() });
        }
        let loaded = self.load_under_lock()?;
        let diagnostic = loaded.diagnostic;
        let mut document = loaded.document;
        let before = document.clone();
        self.current_target(id, &digest)?;
        self.ensure_writable()?;
        let projected = project()?;
        if !admitted() {
            return Err(FavoriteStateDiagnostic::StaleTarget { id: id.into() });
        }
        let captured = match projected {
            IdentityProjection::Native(native) => port
                .capture(&native, cancel)
                .map_err(|error| FavoriteStateDiagnostic::Capture { error })?,
            IdentityProjection::Unsupported(reason) => IdentityCapture::Unsupported(reason),
        };
        if cancel.is_cancelled() {
            return Err(FavoriteStateDiagnostic::Capture {
                error: IdentityError::Cancelled,
            });
        }
        let favorites = self.current_target(id, &digest)?;
        if !admitted() {
            return Err(FavoriteStateDiagnostic::StaleTarget { id: id.into() });
        }
        let record = record_mut(&mut document, id);
        let preserve = captured == IdentityCapture::Unsupported(IdentityUnsupported::AccessDenied)
            && record.identity.is_some()
            && record.target.as_ref() == Some(&digest);
        let (identity, unsupported) = match captured {
            IdentityCapture::Captured(identity) => (Some(identity), None),
            IdentityCapture::Unsupported(reason) => (None, Some(reason)),
        };
        if !preserve
            && (record.target.as_ref() != Some(&digest)
                || record.identity != identity
                || record.identity_unsupported != unsupported)
        {
            let order = self.next_order(
                record
                    .captured_order
                    .as_ref()
                    .map_or(0, StateObservationOrder::completed_unix_ns),
            )?;
            record.target = Some(digest);
            record.captured_order = Some(order);
            record.identity = identity;
            record.identity_unsupported = unsupported;
        }
        if let Some(update) = health.filter(|update| {
            health_permitted() && document.health_enabled && document.health_epoch == update.epoch
        }) {
            self.merge_health(&mut document, update)?;
        }
        if !admitted() {
            return Err(FavoriteStateDiagnostic::StaleTarget { id: id.into() });
        }
        self.publish(document, &before, Some(&favorites), diagnostic)
    }

    pub(crate) fn current_record(
        &self,
        id: &str,
        guard: FavoriteHealthTargetGuard,
    ) -> Result<quickthorn_api::FavoriteRecord, FavoriteStateDiagnostic> {
        self.favorites
            .load_current_snapshot()
            .map_err(|_| FavoriteStateDiagnostic::FavoritesUnavailable {
                reason: "Cannot read current favorites".into(),
            })?
            .get_id(id)
            .filter(|record| FavoriteHealthTargetGuard::for_record(record) == guard)
            .cloned()
            .ok_or_else(|| FavoriteStateDiagnostic::StaleTarget { id: id.into() })
    }

    pub(crate) fn reconcile_target(
        &self,
        id: &str,
        guard: FavoriteHealthTargetGuard,
        admitted: impl Fn() -> bool,
    ) -> Result<FavoriteStateWrite, FavoriteStateDiagnostic> {
        self.ensure_writable()?;
        let _lock = self.lock()?;
        let loaded = self.load_under_lock()?;
        let favorites = self.favorites.load_current_snapshot().map_err(|_| {
            FavoriteStateDiagnostic::FavoritesUnavailable {
                reason: "Cannot read current favorites".into(),
            }
        })?;
        if !admitted()
            || favorites
                .get_id(id)
                .is_none_or(|record| FavoriteHealthTargetGuard::for_record(record) != guard)
        {
            return Err(FavoriteStateDiagnostic::StaleTarget { id: id.into() });
        }
        let mut document = loaded.document.clone();
        if let Some(record) = document.favorite.iter_mut().find(|record| record.id == id) {
            record.target = None;
            record.captured_order = None;
            record.identity = None;
            record.identity_unsupported = None;
        }
        self.publish(
            document,
            &loaded.document,
            Some(&favorites),
            loaded.diagnostic,
        )
    }

    fn current_target(
        &self,
        id: &str,
        digest: &FavoriteTargetDigest,
    ) -> Result<FavoriteSnapshot, FavoriteStateDiagnostic> {
        let snapshot = self.favorites.load_current_snapshot().map_err(|e| {
            FavoriteStateDiagnostic::FavoritesUnavailable {
                reason: e.to_string(),
            }
        })?;
        let actual = snapshot
            .get_id(id)
            .and_then(|r| r.folder_target())
            .and_then(|target| FavoriteTargetDigest::for_target(target).ok());
        if actual.as_ref() != Some(digest) {
            return Err(FavoriteStateDiagnostic::StaleTarget { id: id.into() });
        }
        Ok(snapshot)
    }

    fn next_order(&self, durable: u128) -> Result<StateObservationOrder, FavoriteStateDiagnostic> {
        let timestamp = self
            .runtime
            .unix_ns()?
            .max(durable)
            .checked_add(1)
            .ok_or(FavoriteStateDiagnostic::OrderExhausted)?;
        Ok(StateObservationOrder::new(timestamp, self.runtime.nonce()?))
    }

    fn lock(&self) -> Result<File, FavoriteStateDiagnostic> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| self.io(e))?;
        }
        crate::store_lock::acquire_store_lock(
            &self.lock_path(),
            LOCK_WAIT,
            || self.runtime.now(),
            |wait| self.runtime.park(wait),
        )
        .map_err(|e| match e {
            crate::store_lock::StoreLockError::Busy => FavoriteStateDiagnostic::Busy,
            crate::store_lock::StoreLockError::Io { path, message } => {
                FavoriteStateDiagnostic::Io {
                    path,
                    reason: message,
                }
            }
        })
    }

    fn publish(
        &self,
        mut document: FavoriteStateDocument,
        before: &FavoriteStateDocument,
        favorites: Option<&FavoriteSnapshot>,
        diagnostic: Option<FavoriteStateDiagnostic>,
    ) -> Result<FavoriteStateWrite, FavoriteStateDiagnostic> {
        self.ensure_writable()?;
        if let Some(snapshot) = favorites {
            let ids: HashSet<_> = snapshot.entries().iter().map(|r| r.id.as_str()).collect();
            document.favorite.retain(|r| ids.contains(r.id.as_str()));
        }
        document.validate()?;
        let published = document != *before;
        if published {
            let body = toml::to_string(&document).map_err(|e| model::invalid(e.to_string()))?;
            if body.len() > MAX_STATE_BYTES {
                return Err(FavoriteStateDiagnostic::Limit {
                    field: "bytes",
                    max: MAX_STATE_BYTES,
                });
            }
            self.io_counts
                .0
                .write_attempts
                .fetch_add(1, Ordering::Relaxed);
            crate::atomic_file::write(&self.path, body.as_bytes()).map_err(|e| self.io(e))?;
            self.io_counts
                .0
                .publications
                .fetch_add(1, Ordering::Relaxed);
        }
        Ok(FavoriteStateWrite {
            diagnostic,
            document,
            published,
            favorites_revision: favorites.map(FavoriteSnapshot::revision),
        })
    }
    fn io(&self, error: std::io::Error) -> FavoriteStateDiagnostic {
        FavoriteStateDiagnostic::Io {
            path: self.path.display().to_string(),
            reason: error.to_string(),
        }
    }
}

fn record_mut<'a>(
    document: &'a mut FavoriteStateDocument,
    id: &str,
) -> &'a mut FavoriteStateRecord {
    let index = document
        .favorite
        .iter()
        .position(|r| r.id == id)
        .unwrap_or_else(|| {
            document
                .favorite
                .push(FavoriteStateRecord::empty(id.into()));
            document.favorite.len() - 1
        });
    &mut document.favorite[index]
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

// A readable header is a valid UTF-8 TOML prefix ending at a newline in the
// first 8 KiB (or EOF when shorter), whose root `version` is an integer > 1.
// Parsing complete prefixes handles quoted keys, TOML integer spellings,
// comments, multiline strings and table scope without matching display text.
pub(crate) fn newer_version_header(bytes: &[u8]) -> Option<u64> {
    for end in bytes.iter().enumerate().filter_map(|(index, byte)| {
        (*byte == b'\n' || (index + 1 == bytes.len() && bytes.len() < MAX_STATE_HEADER_BYTES))
            .then_some(index + 1)
    }) {
        let prefix = std::str::from_utf8(&bytes[..end]).ok()?;
        let Ok(table) = toml::from_str::<toml::Table>(prefix) else {
            continue;
        };
        if let Some(version) = table.get("version") {
            return version
                .as_integer()
                .filter(|found| *found > 1)
                .map(|found| found as u64);
        }
    }
    None
}

fn recoverable(diagnostic: &FavoriteStateDiagnostic) -> bool {
    matches!(
        diagnostic,
        FavoriteStateDiagnostic::Invalid { .. }
            | FavoriteStateDiagnostic::Limit { .. }
            | FavoriteStateDiagnostic::OrderCollision
            | FavoriteStateDiagnostic::UnsupportedVersion { found: 0 | 1 }
    )
}
