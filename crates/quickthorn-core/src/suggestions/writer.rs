//! Debounced, lock-protected suggestion writes.
//!
//! Live records update as soon as a visit is recorded. Disk work waits for
//! [`super::schedule::WriteSchedule`] and then runs the locked transaction:
//! re-read the setting, reload, merge into the same incarnation or adopt the
//! file, prune, and publish through [`super::write_store`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ClearSuggestionsOutcome, ExclusionPurgeOutcome, FavoriteTarget, ForgetSuggestionOutcome,
    SuggestionSettingsTransition,
};
use thiserror::Error;

use crate::clock::Clock;
use crate::store_lock::{acquire_store_lock, StoreLockError};

use super::rank::{prune_expired, round_visits, score};
use super::schedule::{SuggestionTimings, WriteSchedule};
use super::store::{
    encoded_path_len, new_instance_id, open_store, read_store, CorruptReason, OpenedStore,
    ReadStore, StoreSnapshot, StoreStatus,
};
use super::{
    cmp_rank, StoreWriteError, SuggestionPath, UpdatedVisit, UtcDaySource, VisitRecord,
    CORRUPT_FILE_NAME, LOCK_WAIT, MAX_ENCODED_PATH_BYTES, MAX_EXCLUSION_PATTERNS,
    MAX_PATTERN_BYTES, RECORD_CAP, VISIT_SATURATION,
};

/// Reads whether suggestions are effectively on. Task 6.1 supplies the
/// reader that loads `settings.toml`. Tests and callers until then pass
/// their own answer.
pub trait SuggestionSettingsProbe: Send + Sync {
    /// Read the effective setting; a read error must retain pending work.
    fn suggestions_effective(&self) -> Result<bool, SuggestionStoreError>;

    /// Network volumes are skipped unless this cached setting is true.
    fn include_network(&self) -> bool {
        false
    }

    /// Removable volumes are skipped unless this cached setting is true.
    fn include_removable(&self) -> bool {
        false
    }

    /// Remember include flags without reading settings. The navigation path
    /// calls [`Self::include_network`] and [`Self::include_removable`] only.
    fn cache_include_flags(&self, _network: bool, _removable: bool) {}

    /// Cached matcher installed by settings reads, never by the query path.
    fn exclusion_matcher(&self) -> Option<super::ExclusionMatcher> {
        None
    }

    /// Bind saved patterns to the home and matcher fixed at workspace attach.
    fn set_exclusion_context(
        &self,
        _home: String,
        _matcher: Arc<std::sync::Mutex<super::ExclusionMatcher>>,
    ) {
    }

    /// How many times this probe loaded settings. The visit path stays at zero.
    fn settings_load_count(&self) -> u64 {
        0
    }

    /// `navigation.record_recent_folders`, read on the recent-folders write
    /// path so another process turning it off stops this one's saves.
    fn record_recent_folders(&self) -> bool {
        true
    }
}

impl SuggestionSettingsProbe for Box<dyn SuggestionSettingsProbe> {
    fn record_recent_folders(&self) -> bool {
        (**self).record_recent_folders()
    }

    fn suggestions_effective(&self) -> Result<bool, SuggestionStoreError> {
        (**self).suggestions_effective()
    }

    fn include_network(&self) -> bool {
        (**self).include_network()
    }

    fn include_removable(&self) -> bool {
        (**self).include_removable()
    }

    fn cache_include_flags(&self, network: bool, removable: bool) {
        (**self).cache_include_flags(network, removable);
    }

    fn exclusion_matcher(&self) -> Option<super::ExclusionMatcher> {
        (**self).exclusion_matcher()
    }
    fn set_exclusion_context(
        &self,
        home: String,
        matcher: Arc<std::sync::Mutex<super::ExclusionMatcher>>,
    ) {
        (**self).set_exclusion_context(home, matcher);
    }

    fn settings_load_count(&self) -> u64 {
        (**self).settings_load_count()
    }
}

/// Clock, calendar day, and the pause used while waiting for the lock.
///
/// Production passes [`crate::SystemClock`], [`super::SystemUtcDaySource`],
/// and [`std::thread::sleep`]. A test passes a stepped clock and a `park`
/// that advances that clock, so a busy lock does not sleep for [`LOCK_WAIT`].
pub struct WriterParts {
    pub clock: Arc<dyn Clock>,
    pub day: Arc<dyn UtcDaySource>,
    pub park: Arc<dyn Fn(Duration) + Send + Sync>,
}

/// What Forget did, plus the exclusion pattern the caller saves when asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgetReport {
    pub outcome: ForgetSuggestionOutcome,
    /// Set when `exclude` was requested and the forget itself succeeded.
    pub pattern: Option<String>,
}

/// Side effects of one settings change. Each field is the wire outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionReport {
    pub disabled: Option<SuggestionSettingsTransition>,
    pub purge: Option<ExclusionPurgeOutcome>,
    pub fresh: bool,
}

/// What a flush or a scheduled write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteReport {
    /// Nothing was waiting to be written.
    Clean,
    /// Pending visits were merged and the file was replaced.
    Wrote { records: usize },
    /// The file's incarnation changed, so pending visits were dropped.
    Adopted,
    /// The setting was off. Pending visits were dropped and nothing was written.
    Disabled,
}

/// Why [`SuggestionWriter::poll`] woke up.
#[derive(Debug)]
pub enum PollAction {
    Idle,
    Wrote(WriteReport),
    Deferred(SuggestionStoreError),
    Rechecked { dropped: bool },
}

/// Result of one [`SuggestionWriter::poll`], plus when to poll next.
#[derive(Debug)]
pub struct PollReport {
    pub action: PollAction,
    pub wake_at: Instant,
}

/// A suggestions failure mapped onto the wire error kinds.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SuggestionStoreError {
    #[error("another process holds the suggestions store lock")]
    LockBusy,
    #[error("folder suggestions are inactive for this process")]
    Inactive,
    #[error("could not update suggestions file {path}: {message}")]
    Io { path: String, message: String },
    #[error("the folder is not a local path")]
    InvalidPath,
    #[error("exclusion pattern `{entry}` is not valid")]
    InvalidPattern { entry: String },
    #[error("the exclusion list is limited to {max} patterns")]
    ExclusionLimit { max: u32 },
}

impl SuggestionStoreError {
    /// The wire kind a frontend sees for this failure.
    pub fn api_kind(&self) -> quickthorn_api::ApiErrorKind {
        match self {
            Self::LockBusy => quickthorn_api::ApiErrorKind::SuggestionsLockBusy,
            Self::Inactive => quickthorn_api::ApiErrorKind::SuggestionsStoreInactive,
            Self::Io { .. } => quickthorn_api::ApiErrorKind::SuggestionsIo,
            Self::InvalidPath => quickthorn_api::ApiErrorKind::SuggestionsInvalidPath,
            Self::InvalidPattern { entry } => {
                quickthorn_api::ApiErrorKind::SuggestionsInvalidPattern {
                    entry: entry.clone(),
                }
            }
            Self::ExclusionLimit { max } => {
                quickthorn_api::ApiErrorKind::SuggestionsExclusionLimit { max: *max }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    NoFile,
    File { instance: String, epoch: u64 },
}

#[derive(Debug, Clone)]
struct PendingVisit {
    path: SuggestionPath,
    /// Unrounded decayed sum of visits not yet written.
    partial: f64,
    day: i64,
    /// File value this partial is added to. `None` when the folder is new.
    base_visits: Option<f64>,
    base_day: i64,
}

type PublishFn =
    Box<dyn FnMut(&Path, &mut StoreSnapshot, i64) -> Result<(), StoreWriteError> + Send>;
type DeleteFn = Box<dyn FnMut(&Path) -> std::io::Result<()> + Send>;
type PurgeFn = Arc<dyn Fn(&SuggestionPath) -> bool + Send + Sync>;

/// One process's view of the suggestions file.
pub struct SuggestionWriter<P> {
    path: PathBuf,
    probe: P,
    clock: Arc<dyn Clock>,
    day: Arc<dyn UtcDaySource>,
    park: Arc<dyn Fn(Duration) + Send + Sync>,
    publish: PublishFn,
    delete_file: DeleteFn,
    cleanup: Option<SuggestionSettingsTransition>,
    live: Vec<VisitRecord>,
    pending: Vec<PendingVisit>,
    pending_purges: Vec<PurgeFn>,
    seen: Seen,
    status: StoreStatus,
    active: bool,
    recording: bool,
    schedule: WriteSchedule,
}

impl<P: SuggestionSettingsProbe> SuggestionWriter<P> {
    /// Open `path` and load it under the store lock.
    ///
    /// A missing file stays missing until the first successful write.
    pub fn open(path: PathBuf, probe: P, parts: WriterParts) -> Result<Self, SuggestionStoreError> {
        Self::open_with_publish(path, probe, parts, super::write_store)
    }

    /// [`Self::open`] with a stand-in for [`super::write_store`].
    ///
    /// Tests use this to fail one publish and prove the pending visits stay.
    pub fn open_with_publish<F>(
        path: PathBuf,
        probe: P,
        parts: WriterParts,
        publish: F,
    ) -> Result<Self, SuggestionStoreError>
    where
        F: FnMut(&Path, &mut StoreSnapshot, i64) -> Result<(), StoreWriteError> + Send + 'static,
    {
        Self::open_with_hooks(path, probe, parts, publish, default_delete)
    }

    /// [`Self::open_with_publish`] with a stand-in for deleting store files.
    pub fn open_with_hooks<F, D>(
        path: PathBuf,
        probe: P,
        parts: WriterParts,
        publish: F,
        delete_file: D,
    ) -> Result<Self, SuggestionStoreError>
    where
        F: FnMut(&Path, &mut StoreSnapshot, i64) -> Result<(), StoreWriteError> + Send + 'static,
        D: FnMut(&Path) -> std::io::Result<()> + Send + 'static,
    {
        let now = parts.clock.now();
        let mut writer = Self {
            path,
            probe,
            clock: parts.clock,
            day: parts.day,
            park: parts.park,
            publish: Box::new(publish),
            delete_file: Box::new(delete_file),
            cleanup: None,
            live: Vec::new(),
            pending: Vec::new(),
            pending_purges: Vec::new(),
            seen: Seen::NoFile,
            status: StoreStatus::Ready,
            active: true,
            recording: true,
            schedule: WriteSchedule::starting_at(now),
        };
        writer.load_initial()?;
        writer.schedule = WriteSchedule::starting_at(writer.clock.now());
        if !writer.pending_purges.is_empty() {
            writer.schedule.note_change(writer.clock.now());
        }
        Ok(writer)
    }

    /// Use `timings` for debounce, force-after, and re-check.
    ///
    /// Attach calls this before any visit, so nothing is pending and the
    /// next re-check is one interval from now.
    pub(crate) fn set_timings(&mut self, timings: SuggestionTimings) {
        self.schedule = WriteSchedule::starting_with(self.clock.now(), timings);
        if !self.pending_purges.is_empty() {
            self.schedule.note_change(self.clock.now());
        }
    }

    /// Records currently shown. This does not read the file.
    pub fn records(&self) -> &[VisitRecord] {
        &self.live
    }

    /// Folders with visits that have not been written yet.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Whether `path` still has an unwritten visit.
    pub fn pending_contains(&self, path: &SuggestionPath) -> bool {
        self.pending.iter().any(|item| &item.path == path)
    }

    /// False after the setting is observed off, or when the file is inactive.
    pub fn is_recording(&self) -> bool {
        self.recording && self.active
    }

    /// Live answer from the probe, including a flip since open.
    pub fn suggestions_effective(&self) -> Result<bool, SuggestionStoreError> {
        self.probe.suggestions_effective()
    }

    /// Whether a network volume may be learned. Read on each visit.
    pub fn include_network(&self) -> bool {
        self.probe.include_network()
    }

    /// Whether a removable volume may be learned. Read on each visit.
    pub fn include_removable(&self) -> bool {
        self.probe.include_removable()
    }

    /// A debounced write is due. This does not touch the file.
    pub fn write_due(&self) -> bool {
        self.schedule.write_due(self.clock.now())
    }

    /// Instance id of the file this process last loaded or wrote.
    pub fn instance(&self) -> Option<&str> {
        match &self.seen {
            Seen::File { instance, .. } => Some(instance.as_str()),
            Seen::NoFile => None,
        }
    }

    /// Wire diagnostic for the file this process loaded.
    pub fn wire_status(&self) -> quickthorn_api::FolderSuggestionsStatus {
        match &self.status {
            StoreStatus::InactiveNewerVersion { .. } => {
                quickthorn_api::FolderSuggestionsStatus::InactiveNewerVersion {}
            }
            StoreStatus::InactiveBackupFailed { .. } => {
                quickthorn_api::FolderSuggestionsStatus::InactiveBackupFailed {}
            }
            StoreStatus::RecoveredFromCorruption { backup, .. } => {
                quickthorn_api::FolderSuggestionsStatus::RecoveredFromCorruption {
                    backup: backup.display().to_string(),
                }
            }
            StoreStatus::Ready if self.recording && self.active => {
                quickthorn_api::FolderSuggestionsStatus::Enabled {}
            }
            StoreStatus::Ready => quickthorn_api::FolderSuggestionsStatus::DisabledBySetting {},
        }
    }

    /// Epoch this process last loaded or wrote. A missing file is epoch 0.
    pub fn epoch(&self) -> u64 {
        match &self.seen {
            Seen::File { epoch, .. } => *epoch,
            Seen::NoFile => 0,
        }
    }

    /// Update live suggestions immediately and remember the visit for the next write.
    pub fn record_visit(
        &mut self,
        path: SuggestionPath,
    ) -> Result<super::AdmitOutcome, SuggestionStoreError> {
        self.ensure_recording()?;
        validate_path(&path)?;
        if self.matches_pending_purge(&path) {
            return Ok(super::AdmitOutcome::Rejected);
        }
        let day = self.today();
        self.note_pending(path.clone(), day);
        let outcome = self.project_live(&path)?;
        if self.pending_contains(&path) {
            self.schedule.note_change(self.clock.now());
        }
        Ok(outcome)
    }

    /// Write now if a visit is waiting. Close and an explicit flush use this.
    pub fn flush(&mut self) -> Result<WriteReport, SuggestionStoreError> {
        self.write_transaction()
    }

    /// Do the write or the re-check if either is due, and report the next wake-up.
    pub fn poll(&mut self) -> PollReport {
        let now = self.clock.now();
        if self.schedule.write_due(now) {
            return self.poll_write();
        }
        if self.schedule.recheck_due(now) {
            return self.poll_recheck(now);
        }
        PollReport {
            action: PollAction::Idle,
            wake_at: self.schedule.wake_at(now),
        }
    }

    /// Remove every record and bump the epoch. A busy lock leaves both copies intact.
    ///
    /// A disabled or inactive store writes nothing.
    pub fn clear(&mut self) -> Result<ClearSuggestionsOutcome, SuggestionStoreError> {
        let _lock = self.acquire_lock()?;
        self.refuse_unless_mutable()?;
        self.ensure_active_store()?;
        let opened = open_store(&self.path, self.today());
        if !opened.is_active() {
            self.adopt_opened(&opened);
            return Err(SuggestionStoreError::Inactive);
        }
        let mut snapshot = self.snapshot_for_write(&opened);
        let removed = len_as_u64(snapshot.records.len());
        snapshot.records.clear();
        snapshot.epoch = snapshot.epoch.saturating_add(1);
        self.publish_snapshot(&mut snapshot)?;
        self.adopt_snapshot(&snapshot);
        self.pending.clear();
        self.schedule.note_persisted();
        Ok(ClearSuggestionsOutcome { removed })
    }

    /// Remove one folder. `exclude` returns a pattern for the caller to save.
    ///
    /// A list that cannot take another pattern is refused before anything changes.
    pub fn forget(
        &mut self,
        path: &SuggestionPath,
        exclude: bool,
        exclusions: &[String],
    ) -> Result<ForgetReport, SuggestionStoreError> {
        let pattern = if exclude {
            let pattern = exclusion_pattern(path)?;
            ensure_exclusion_room(&pattern, exclusions)?;
            Some(pattern)
        } else {
            validate_path(path)?;
            None
        };
        self.forget_locked(path, pattern)
    }

    /// Delete on effective off, purge new exclusions, or start empty on re-enable.
    ///
    /// `matches` decides which records a newly added exclusion removes.
    /// [`super::ExclusionMatcher::matches_suggestion`] is that predicate.
    /// The settings caller that supplies the old and new lists stays in task 6.1.
    pub fn apply_settings_transition<M>(
        &mut self,
        old_effective: bool,
        new_effective: bool,
        old_exclusions: &[String],
        new_exclusions: &[String],
        matches: M,
    ) -> Result<TransitionReport, SuggestionStoreError>
    where
        M: Fn(&SuggestionPath) -> bool + Send + Sync + 'static,
    {
        if old_effective && !new_effective {
            let disabled = self.remove_artifacts();
            self.finish_disabled(disabled.clone());
            return Ok(TransitionReport {
                disabled: Some(disabled),
                purge: None,
                fresh: false,
            });
        }
        if !old_effective && new_effective {
            return self.enable_fresh();
        }
        if new_effective && added_exclusion(old_exclusions, new_exclusions) {
            return self.purge_matching(Arc::new(matches));
        }
        Ok(TransitionReport {
            disabled: None,
            purge: None,
            fresh: false,
        })
    }

    /// What an open with suggestions off did with leftover files.
    pub fn cleanup(&self) -> Option<&SuggestionSettingsTransition> {
        self.cleanup.as_ref()
    }

    fn forget_locked(
        &mut self,
        path: &SuggestionPath,
        pattern: Option<String>,
    ) -> Result<ForgetReport, SuggestionStoreError> {
        let _lock = self.acquire_lock()?;
        self.refuse_unless_mutable()?;
        let opened = open_store(&self.path, self.today());
        if !opened.is_active() {
            return Err(SuggestionStoreError::Inactive);
        }
        let mut snapshot = self.snapshot_for_write(&opened);
        let Some(index) = snapshot
            .records
            .iter()
            .position(|record| &record.path == path)
        else {
            self.live.retain(|record| &record.path != path);
            self.pending.retain(|item| &item.path != path);
            return Ok(ForgetReport {
                outcome: ForgetSuggestionOutcome::NotPresent,
                pattern,
            });
        };
        snapshot.records.remove(index);
        snapshot.epoch = snapshot.epoch.saturating_add(1);
        self.publish_snapshot(&mut snapshot)?;
        self.adopt_snapshot(&snapshot);
        self.pending.clear();
        self.schedule.note_persisted();
        let outcome = if pattern.is_some() {
            ForgetSuggestionOutcome::ForgottenAndExcluded
        } else {
            ForgetSuggestionOutcome::Forgotten
        };
        Ok(ForgetReport { outcome, pattern })
    }

    fn enable_fresh(&mut self) -> Result<TransitionReport, SuggestionStoreError> {
        let _lock = self.acquire_lock()?;
        if let Some(version) = self.newer_version() {
            self.mark_newer(version);
            self.schedule.note_persisted();
            return Ok(TransitionReport {
                disabled: None,
                purge: None,
                fresh: false,
            });
        }
        let mut snapshot = StoreSnapshot {
            instance: new_instance_id(),
            epoch: 0,
            records: Vec::new(),
        };
        self.publish_snapshot(&mut snapshot)?;
        self.adopt_snapshot(&snapshot);
        self.pending.clear();
        self.recording = true;
        self.active = true;
        self.schedule.note_persisted();
        Ok(TransitionReport {
            disabled: None,
            purge: None,
            fresh: true,
        })
    }

    /// Retry an already-saved exclusion through the same truthful purge path.
    pub(crate) fn purge_exclusions(
        &mut self,
        matcher: super::ExclusionMatcher,
    ) -> Result<TransitionReport, SuggestionStoreError> {
        self.purge_matching(Arc::new(move |path| matcher.matches_suggestion(path)))
    }

    fn purge_matching(
        &mut self,
        matches: PurgeFn,
    ) -> Result<TransitionReport, SuggestionStoreError> {
        // Settings are already saved. Every failure must keep this predicate
        // dirty and its matches hidden until a later write can finish it.
        self.remember_purge(&matches);
        Ok(purge_report(match self.try_purge_matching() {
            Ok(()) => ExclusionPurgeOutcome::Completed,
            Err(_) => ExclusionPurgeOutcome::Pending,
        }))
    }

    fn try_purge_matching(&mut self) -> Result<(), SuggestionStoreError> {
        let _lock = self.acquire_lock()?;
        let opened = self.open_for_purge()?;
        if !opened.is_active() {
            self.adopt_opened(&opened);
            return Ok(());
        }
        let file_matches = opened
            .records()
            .iter()
            .any(|record| self.matches_pending_purge(&record.path));
        if !file_matches {
            // Under the lock the file holds nothing any purge matches, so
            // every remembered purge is complete too.
            self.pending_purges.clear();
            return Ok(());
        }
        let mut snapshot = self.snapshot_for_write(&opened);
        snapshot.epoch = snapshot.epoch.saturating_add(1);
        self.publish_snapshot(&mut snapshot)?;
        self.adopt_snapshot(&snapshot);
        self.pending.clear();
        self.pending_purges.clear();
        self.schedule.note_persisted();
        Ok(())
    }

    fn open_for_purge(&self) -> Result<OpenedStore, SuggestionStoreError> {
        // A transient read failure is not evidence that a remembered purge
        // has finished. Keep it for retry without attempting corrupt recovery.
        if let ReadStore::Corrupt(CorruptReason::Unreadable { message }) =
            read_store(&self.path, self.today())
        {
            return Err(SuggestionStoreError::Io {
                path: self.path.display().to_string(),
                message,
            });
        }
        let opened = open_store(&self.path, self.today());
        if let StoreStatus::InactiveBackupFailed { reason } = opened.status() {
            return Err(SuggestionStoreError::Io {
                path: self.path.display().to_string(),
                message: reason.to_string(),
            });
        }
        Ok(opened)
    }

    /// Reconstruct unfinished purges from saved exclusions when a store attaches.
    /// This only changes memory; the next scheduled write removes matching rows.
    pub(crate) fn defer_exclusion_purge<M>(&mut self, matches: M)
    where
        M: Fn(&SuggestionPath) -> bool + Send + Sync + 'static,
    {
        if self.live.iter().any(|record| matches(&record.path))
            || self.pending.iter().any(|item| matches(&item.path))
        {
            let matches: PurgeFn = Arc::new(matches);
            self.remember_purge(&matches);
        }
    }

    fn remember_purge(&mut self, matches: &PurgeFn) {
        self.live.retain(|record| !matches(&record.path));
        self.pending.retain(|item| !matches(&item.path));
        self.pending_purges.push(Arc::clone(matches));
        // Dirty, so `poll` runs a write transaction (which retries the purge)
        // rather than only the re-check.
        self.schedule.note_change(self.clock.now());
    }

    /// Keep rows matched by a remembered purge out of live suggestions,
    /// whatever was just adopted from the file.
    fn hide_pending_purged(&mut self) {
        self.refresh_exclusion_purge();
        let matcher = self.probe.exclusion_matcher();
        let purges = &self.pending_purges;
        self.live.retain(|record| {
            !purges.iter().any(|matches| matches(&record.path))
                && !matcher
                    .as_ref()
                    .is_some_and(|m| m.matches_suggestion(&record.path))
        });
    }

    fn matches_pending_purge(&self, path: &SuggestionPath) -> bool {
        self.pending_purges.iter().any(|matches| matches(path))
            || self
                .probe
                .exclusion_matcher()
                .is_some_and(|m| m.matches_suggestion(path))
    }

    fn strip_excluded(&self, records: &mut Vec<VisitRecord>) -> bool {
        let before = records.len();
        strip_purges(records, &self.pending_purges);
        if let Some(matcher) = self.probe.exclusion_matcher() {
            records.retain(|record| !matcher.matches_suggestion(&record.path));
        }
        records.len() != before
    }

    fn refresh_exclusion_purge(&mut self) {
        if let Some(matcher) = self.probe.exclusion_matcher() {
            self.defer_exclusion_purge(move |path| matcher.matches_suggestion(path));
        }
    }

    fn remove_artifacts(&mut self) -> SuggestionSettingsTransition {
        match self.acquire_lock() {
            Ok(_lock) => self.delete_locked(),
            Err(_) => list_remaining(&self.path),
        }
    }

    fn delete_locked(&mut self) -> SuggestionSettingsTransition {
        let mut remaining = Vec::new();
        let newer = self.newer_version();
        if let Some(version) = newer {
            self.mark_newer(version);
        }
        for path in artifact_paths(&self.path) {
            if newer.is_some() && path == self.path {
                remaining.push(path.display().to_string());
                continue;
            }
            self.delete_one(&path, &mut remaining);
        }
        if remaining.is_empty() {
            SuggestionSettingsTransition::Deleted {}
        } else {
            SuggestionSettingsTransition::Remaining { paths: remaining }
        }
    }

    fn delete_one(&mut self, path: &Path, remaining: &mut Vec<String>) {
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => remaining.push(path.display().to_string()),
            Ok(meta) if meta.is_dir() => remaining.push(path.display().to_string()),
            Ok(_) => {
                if (self.delete_file)(path).is_err() {
                    remaining.push(path.display().to_string());
                }
            }
        }
    }

    fn finish_disabled(&mut self, transition: SuggestionSettingsTransition) {
        self.live.clear();
        self.pending.clear();
        self.pending_purges.clear();
        self.recording = false;
        self.active = false;
        self.seen = Seen::NoFile;
        self.schedule.note_persisted();
        self.cleanup = Some(transition);
    }

    fn poll_write(&mut self) -> PollReport {
        let action = match self.write_transaction() {
            Ok(report) => PollAction::Wrote(report),
            Err(error) => {
                self.schedule.note_retry(self.clock.now());
                PollAction::Deferred(error)
            }
        };
        PollReport {
            action,
            wake_at: self.schedule.wake_at(self.clock.now()),
        }
    }

    fn poll_recheck(&mut self, now: Instant) -> PollReport {
        self.schedule.note_rechecked(now);
        let action = match self.recheck() {
            Ok(dropped) => PollAction::Rechecked { dropped },
            Err(error) => {
                self.schedule.note_retry(now);
                PollAction::Deferred(error)
            }
        };
        PollReport {
            action,
            wake_at: self.schedule.wake_at(self.clock.now()),
        }
    }

    fn recheck(&mut self) -> Result<bool, SuggestionStoreError> {
        if !self.probe.suggestions_effective()? {
            return Ok(self.drop_because_disabled());
        }
        let Ok(_lock) = self.acquire_lock() else {
            return Ok(false);
        };
        self.refresh_exclusion_purge();
        let opened = open_store(&self.path, self.today());
        if self.can_merge(&opened) {
            // Same incarnation, or a file this process never saw at epoch 0.
            // Keep the unwritten visits; the next write merges them.
            self.adopt_mergeable(&opened);
            return Ok(false);
        }
        if !opened.is_active() && !self.active && self.pending.is_empty() && self.live.is_empty() {
            return Ok(false);
        }
        self.adopt_opened(&opened);
        self.pending.clear();
        self.schedule.note_persisted();
        if !self.pending_purges.is_empty() {
            // Another process changed the file; a remembered purge still has
            // to reach it, so the next poll writes.
            self.schedule.note_change(self.clock.now());
        }
        Ok(true)
    }

    fn drop_because_disabled(&mut self) -> bool {
        let dropped = !self.live.is_empty() || !self.pending.is_empty();
        self.live.clear();
        self.pending.clear();
        self.pending_purges.clear();
        self.recording = false;
        self.schedule.note_persisted();
        dropped
    }

    fn write_transaction(&mut self) -> Result<WriteReport, SuggestionStoreError> {
        if self.pending.is_empty() && self.pending_purges.is_empty() {
            self.schedule.note_persisted();
            return Ok(WriteReport::Clean);
        }
        let _lock = self.acquire_lock()?;
        if !self.probe.suggestions_effective()? {
            self.drop_because_disabled();
            return Ok(WriteReport::Disabled);
        }
        self.refresh_exclusion_purge();
        let opened = if self.pending_purges.is_empty() {
            open_store(&self.path, self.today())
        } else {
            self.open_for_purge()?
        };
        let had_visits = !self.pending.is_empty();
        let merge = self.can_merge(&opened);
        if !merge {
            self.adopt_opened(&opened);
            self.pending.clear();
        }
        let purges = self.pending_purges.clone();
        self.pending
            .retain(|item| !purges.iter().any(|matches| matches(&item.path)));
        let mut snapshot = if merge {
            self.merged_snapshot(&opened)
        } else {
            snapshot_from(&opened)
        };
        let removed = self.strip_excluded(&mut snapshot.records);
        if removed {
            snapshot.epoch = snapshot.epoch.saturating_add(1);
        }
        if !removed && (!merge || self.pending.is_empty()) {
            self.pending_purges.clear();
            self.schedule.note_persisted();
            return Ok(if merge {
                WriteReport::Clean
            } else {
                WriteReport::Adopted
            });
        }
        self.publish_snapshot(&mut snapshot)?;
        let records = snapshot.records.len();
        self.adopt_snapshot(&snapshot);
        self.pending.clear();
        self.pending_purges.clear();
        self.schedule.note_persisted();
        if !merge && !had_visits {
            return Ok(WriteReport::Adopted);
        }
        Ok(WriteReport::Wrote { records })
    }

    fn load_initial(&mut self) -> Result<(), SuggestionStoreError> {
        if !self.probe.suggestions_effective()? {
            let transition = self.remove_artifacts();
            self.finish_disabled(transition);
            return Ok(());
        }
        let _lock = self.acquire_lock()?;
        let opened = open_store(&self.path, self.today());
        self.adopt_opened(&opened);
        self.refresh_exclusion_purge();
        Ok(())
    }

    /// What a write under the lock publishes: the file (plus unwritten visits
    /// when the incarnation still merges), minus every remembered purge.
    fn snapshot_for_write(&self, opened: &OpenedStore) -> StoreSnapshot {
        let mut snapshot = if self.can_merge(opened) {
            self.merged_snapshot(opened)
        } else {
            snapshot_from(opened)
        };
        self.strip_excluded(&mut snapshot.records);
        snapshot
    }

    fn merged_snapshot(&self, opened: &OpenedStore) -> StoreSnapshot {
        let mut records = opened.records().to_vec();
        apply_pending(&mut records, &self.pending, self.today());
        StoreSnapshot {
            instance: instance_of(opened),
            epoch: opened.epoch(),
            records,
        }
    }

    fn can_merge(&self, opened: &OpenedStore) -> bool {
        if !opened.is_active() {
            return false;
        }
        match &self.seen {
            Seen::NoFile => opened.instance().is_none() || opened.epoch() == 0,
            Seen::File { instance, epoch } => {
                opened.instance() == Some(instance.as_str()) && opened.epoch() == *epoch
            }
        }
    }

    /// Take the file's records and show them plus the unwritten visits.
    /// The pending list stays dirty so the next write merges it.
    fn adopt_mergeable(&mut self, opened: &OpenedStore) {
        for item in &mut self.pending {
            if let Some(record) = opened
                .records()
                .iter()
                .find(|record| record.path == item.path)
            {
                item.base_visits = Some(record.visits);
                item.base_day = record.last_visit;
            } else {
                item.base_visits = None;
            }
        }
        let mut live = opened.records().to_vec();
        apply_pending(&mut live, &self.pending, self.today());
        self.live = live;
        self.hide_pending_purged();
        self.active = true;
        // The transaction checked the setting before adopting any file data.
        self.recording = true;
        self.seen = match opened.instance() {
            Some(instance) => Seen::File {
                instance: instance.to_owned(),
                epoch: opened.epoch(),
            },
            None => Seen::NoFile,
        };
    }

    fn adopt_opened(&mut self, opened: &OpenedStore) {
        self.status = opened.status().clone();
        if !opened.is_active() {
            self.active = false;
            self.recording = false;
            self.live.clear();
            self.seen = Seen::NoFile;
            return;
        }
        self.active = true;
        // The transaction checked the setting before adopting any file data.
        self.recording = true;
        self.live = opened.records().to_vec();
        self.hide_pending_purged();
        // Recovery moved the file aside. Its new instance is only in memory
        // until the first write, so a later missing-file read is mergeable.
        // Remembering that provisional id as a persisted incarnation would
        // discard the first visits recorded after corruption recovery.
        if matches!(opened.status(), StoreStatus::RecoveredFromCorruption { .. }) {
            self.seen = Seen::NoFile;
            return;
        }
        self.seen = match opened.instance() {
            Some(instance) => Seen::File {
                instance: instance.to_owned(),
                epoch: opened.epoch(),
            },
            None => Seen::NoFile,
        };
    }

    fn adopt_snapshot(&mut self, snapshot: &StoreSnapshot) {
        self.live = snapshot.records.clone();
        self.hide_pending_purged();
        self.seen = Seen::File {
            instance: snapshot.instance.clone(),
            epoch: snapshot.epoch,
        };
        self.active = true;
        self.status = StoreStatus::Ready;
    }

    fn newer_version(&self) -> Option<u32> {
        match read_store(&self.path, self.today()) {
            ReadStore::Newer { version } => Some(version),
            _ => None,
        }
    }

    /// A `version > 1` file is left in place. Nothing is recorded or shown.
    fn mark_newer(&mut self, version: u32) {
        self.status = StoreStatus::InactiveNewerVersion { version };
        self.live.clear();
        self.pending.clear();
        self.pending_purges.clear();
        self.recording = false;
        self.active = false;
    }

    fn project_live(
        &mut self,
        path: &SuggestionPath,
    ) -> Result<super::AdmitOutcome, SuggestionStoreError> {
        let Some(item) = self.pending.iter().find(|item| &item.path == path) else {
            return Ok(super::AdmitOutcome::Rejected);
        };
        let updated = merged_update(item.base_visits, item.base_day, item.partial, item.day)
            .ok_or_else(|| SuggestionStoreError::Io {
                path: self.path.display().to_string(),
                message: "visit value is not a finite number".into(),
            })?;
        let candidate = VisitRecord {
            path: path.clone(),
            visits: updated.visits,
            last_visit: updated.last_visit,
        };
        Ok(self.place_live(candidate))
    }

    fn place_live(&mut self, candidate: VisitRecord) -> super::AdmitOutcome {
        let today = self.today();
        if let Some(index) = self
            .live
            .iter()
            .position(|record| record.path == candidate.path)
        {
            self.live[index] = candidate;
            prune_expired(&mut self.live, today);
            return super::AdmitOutcome::Updated;
        }
        if self.live.len() >= RECORD_CAP && ranks_strictly_last(&candidate, &self.live, today) {
            return super::AdmitOutcome::Rejected;
        }
        if self.live.len() >= RECORD_CAP {
            let removed = self.live.swap_remove(worst_live(&self.live, today)).path;
            self.live.push(candidate);
            return super::AdmitOutcome::Evicted { removed };
        }
        self.live.push(candidate);
        super::AdmitOutcome::Inserted
    }

    fn note_pending(&mut self, path: SuggestionPath, day: i64) {
        if let Some(item) = self.pending.iter_mut().find(|item| item.path == path) {
            item.partial = decay_add(item.partial, item.day, day);
            item.day = day;
            return;
        }
        let base = self.live.iter().find(|record| record.path == path);
        self.pending.push(PendingVisit {
            path,
            partial: 1.0,
            day,
            base_visits: base.map(|record| record.visits),
            base_day: base.map(|record| record.last_visit).unwrap_or(day),
        });
        self.trim_pending();
    }

    fn trim_pending(&mut self) {
        let today = self.today();
        while self.pending.len() > RECORD_CAP {
            let worst = worst_pending(&self.pending, today);
            self.pending.swap_remove(worst);
        }
    }

    fn publish_snapshot(
        &mut self,
        snapshot: &mut StoreSnapshot,
    ) -> Result<(), SuggestionStoreError> {
        if let Some(version) = self.newer_version() {
            self.mark_newer(version);
            return Err(SuggestionStoreError::Inactive);
        }
        let path = self.path.clone();
        let today = self.today();
        (self.publish)(&path, snapshot, today).map_err(|error| map_write(error, &self.path))
    }

    fn acquire_lock(&self) -> Result<std::fs::File, SuggestionStoreError> {
        self.ensure_parent()?;
        let path = lock_path(&self.path);
        let clock = Arc::clone(&self.clock);
        let park = Arc::clone(&self.park);
        acquire_store_lock(
            &path,
            LOCK_WAIT,
            move || clock.now(),
            move |slice| park(slice),
        )
        .map_err(map_lock_error)
    }

    fn ensure_parent(&self) -> Result<(), SuggestionStoreError> {
        let Some(parent) = self.path.parent() else {
            return Ok(());
        };
        if parent.as_os_str().is_empty() {
            return Ok(());
        }
        std::fs::create_dir_all(parent).map_err(|error| SuggestionStoreError::Io {
            path: parent.display().to_string(),
            message: error.to_string(),
        })
    }

    fn ensure_recording(&self) -> Result<(), SuggestionStoreError> {
        if self.recording && self.active {
            Ok(())
        } else {
            Err(SuggestionStoreError::Inactive)
        }
    }

    fn ensure_active_store(&self) -> Result<(), SuggestionStoreError> {
        if self.active {
            Ok(())
        } else {
            Err(SuggestionStoreError::Inactive)
        }
    }

    /// Clear and Forget re-read the setting inside the lock and write nothing
    /// when suggestions are off or this process is inactive.
    fn refuse_unless_mutable(&mut self) -> Result<(), SuggestionStoreError> {
        if self.probe.suggestions_effective()? && self.active {
            return Ok(());
        }
        self.recording = false;
        self.active = false;
        self.pending.clear();
        self.live.clear();
        Err(SuggestionStoreError::Inactive)
    }

    fn today(&self) -> i64 {
        self.day.utc_day()
    }
}

fn strip_purges(records: &mut Vec<VisitRecord>, purges: &[PurgeFn]) -> bool {
    if purges.is_empty() {
        return false;
    }
    let before = records.len();
    records.retain(|record| !purges.iter().any(|matches| matches(&record.path)));
    before != records.len()
}

/// Merge unwritten visits into `records`, then evict the lowest-ranked
/// records until at most [`RECORD_CAP`] remain. A pending visit that was
/// rejected at the cap in memory is evicted again here, so it never makes the
/// file exceed the cap.
fn apply_pending(records: &mut Vec<VisitRecord>, pending: &[PendingVisit], today: i64) {
    for item in pending {
        let (base_visits, base_day) = records
            .iter()
            .find(|record| record.path == item.path)
            .map(|record| (Some(record.visits), record.last_visit))
            .unwrap_or((None, item.day));
        let Some(updated) = merged_update(base_visits, base_day, item.partial, item.day) else {
            continue;
        };
        if let Some(record) = records.iter_mut().find(|record| record.path == item.path) {
            record.visits = updated.visits;
            record.last_visit = updated.last_visit;
        } else {
            records.push(VisitRecord {
                path: item.path.clone(),
                visits: updated.visits,
                last_visit: updated.last_visit,
            });
        }
    }
    while records.len() > RECORD_CAP {
        records.swap_remove(worst_live(records, today));
    }
}

/// `p · 2^(−max(0, day − p_day)/H) + 1`, without rounding.
fn decay_add(partial: f64, from_day: i64, to_day: i64) -> f64 {
    match score(partial, from_day, to_day) {
        Some(aged) => aged + 1.0,
        None => partial + 1.0,
    }
}

/// `round(min(cap, score(v_file, last_file, p_day) + p))`. A missing file
/// record uses `round(min(cap, p))`.
fn merged_update(
    base_visits: Option<f64>,
    base_day: i64,
    partial: f64,
    partial_day: i64,
) -> Option<UpdatedVisit> {
    let summed = match base_visits {
        Some(base) => score(base, base_day, partial_day)? + partial,
        None => partial,
    };
    if !summed.is_finite() {
        return None;
    }
    let cap = f64::from(VISIT_SATURATION);
    let capped = if summed > cap { cap } else { summed };
    let rounded = round_visits(capped)?;
    let rounded = if rounded > cap { cap } else { rounded };
    if !(rounded.is_finite() && rounded > 0.0) {
        return None;
    }
    let last_visit = match base_visits {
        Some(_) => base_day.max(partial_day),
        None => partial_day,
    };
    Some(UpdatedVisit {
        visits: rounded,
        last_visit,
    })
}

fn worst_pending(pending: &[PendingVisit], today: i64) -> usize {
    let mut worst = 0;
    for index in 1..pending.len() {
        let later = pending_record(&pending[index]);
        let current = pending_record(&pending[worst]);
        if cmp_rank(&later, &current, today) == std::cmp::Ordering::Greater {
            worst = index;
        }
    }
    worst
}

fn pending_record(item: &PendingVisit) -> VisitRecord {
    match merged_update(item.base_visits, item.base_day, item.partial, item.day) {
        Some(updated) => VisitRecord {
            path: item.path.clone(),
            visits: updated.visits,
            last_visit: updated.last_visit,
        },
        None => VisitRecord {
            path: item.path.clone(),
            visits: item.partial,
            last_visit: item.day,
        },
    }
}

fn ranks_strictly_last(candidate: &VisitRecord, records: &[VisitRecord], today: i64) -> bool {
    !records.is_empty()
        && records
            .iter()
            .all(|record| cmp_rank(candidate, record, today) == std::cmp::Ordering::Greater)
}

fn worst_live(records: &[VisitRecord], today: i64) -> usize {
    let mut worst = 0;
    for index in 1..records.len() {
        if cmp_rank(&records[index], &records[worst], today) == std::cmp::Ordering::Greater {
            worst = index;
        }
    }
    worst
}

fn snapshot_from(opened: &OpenedStore) -> StoreSnapshot {
    StoreSnapshot {
        instance: instance_of(opened),
        epoch: opened.epoch(),
        records: opened.records().to_vec(),
    }
}

fn instance_of(opened: &OpenedStore) -> String {
    opened
        .instance()
        .map(str::to_owned)
        .unwrap_or_else(new_instance_id)
}

fn validate_path(path: &SuggestionPath) -> Result<(), SuggestionStoreError> {
    let SuggestionPath::Local { segments } = path;
    let target = FavoriteTarget::Local {
        segments: segments.clone(),
    };
    crate::favorite_local_path(&target).map_err(|_| SuggestionStoreError::InvalidPath)?;
    let encoded = encoded_path_len(path).ok_or(SuggestionStoreError::InvalidPath)?;
    if encoded > MAX_ENCODED_PATH_BYTES {
        return Err(SuggestionStoreError::InvalidPath);
    }
    Ok(())
}

fn lock_path(store: &Path) -> PathBuf {
    let mut name = store
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(".lock");
    store.with_file_name(name)
}

fn map_lock_error(error: StoreLockError) -> SuggestionStoreError {
    match error {
        StoreLockError::Busy => SuggestionStoreError::LockBusy,
        StoreLockError::Io { path, message } => SuggestionStoreError::Io { path, message },
    }
}

fn map_write(error: StoreWriteError, fallback: &Path) -> SuggestionStoreError {
    match error {
        StoreWriteError::Io { path, message } => SuggestionStoreError::Io { path, message },
        StoreWriteError::Inactive => SuggestionStoreError::Inactive,
        StoreWriteError::Encode { message } => SuggestionStoreError::Io {
            path: fallback.display().to_string(),
            message,
        },
    }
}

fn len_as_u64(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// Turn `\` into `/` so an exclusion pattern does not depend on the OS separator.
pub fn normalize_exclusion_separators(text: &str) -> String {
    text.replace('\\', "/")
}

/// The exact folder as an exclusion pattern.
pub fn exclusion_pattern(path: &SuggestionPath) -> Result<String, SuggestionStoreError> {
    validate_path(path)?;
    let SuggestionPath::Local { segments } = path;
    let target = FavoriteTarget::Local {
        segments: segments.clone(),
    };
    let display = crate::favorite_target_display(&target);
    if display == "Native path unavailable on this OS" {
        return Err(SuggestionStoreError::InvalidPath);
    }
    let pattern = normalize_exclusion_separators(&display);
    if pattern.is_empty() || pattern.len() > MAX_PATTERN_BYTES {
        return Err(SuggestionStoreError::InvalidPattern { entry: pattern });
    }
    Ok(pattern)
}

pub(crate) fn ensure_exclusion_room(
    pattern: &str,
    exclusions: &[String],
) -> Result<(), SuggestionStoreError> {
    if exclusions.iter().any(|existing| existing == pattern) {
        return Ok(());
    }
    if exclusions.len() >= MAX_EXCLUSION_PATTERNS {
        return Err(SuggestionStoreError::ExclusionLimit {
            max: exclusion_max(),
        });
    }
    Ok(())
}

fn exclusion_max() -> u32 {
    u32::try_from(MAX_EXCLUSION_PATTERNS).unwrap_or(u32::MAX)
}

fn added_exclusion(old: &[String], new: &[String]) -> bool {
    new.iter()
        .any(|pattern| !old.iter().any(|kept| kept == pattern))
}

fn purge_report(purge: ExclusionPurgeOutcome) -> TransitionReport {
    TransitionReport {
        disabled: None,
        purge: Some(purge),
        fresh: false,
    }
}

fn default_delete(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.is_dir() => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "refusing to delete a directory",
        )),
        Ok(_) => std::fs::remove_file(path),
    }
}

fn list_remaining(store: &Path) -> SuggestionSettingsTransition {
    let paths = artifact_paths(store)
        .into_iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>();
    if paths.is_empty() {
        SuggestionSettingsTransition::Deleted {}
    } else {
        SuggestionSettingsTransition::Remaining { paths }
    }
}

fn artifact_paths(store: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if std::fs::symlink_metadata(store).is_ok() {
        paths.push(store.to_path_buf());
    }
    let Some(parent) = store
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return paths;
    };
    let backup = parent.join(CORRUPT_FILE_NAME);
    if std::fs::symlink_metadata(&backup).is_ok() {
        paths.push(backup);
    }
    let Some(prefix) = temp_prefix(store) else {
        return paths;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return paths;
    };
    for entry in entries.flatten() {
        if is_temp_name(&entry.file_name(), &prefix) {
            paths.push(entry.path());
        }
    }
    paths
}

fn temp_prefix(store: &Path) -> Option<String> {
    Some(format!("{}.", store.file_name()?.to_str()?))
}

/// `{store-name}.{pid}-{seq}.tmp` with digits only, the atomic-write sibling.
fn is_temp_name(name: &std::ffi::OsStr, prefix: &str) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some(rest) = name.strip_prefix(prefix) else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(".tmp") else {
        return false;
    };
    let mut parts = rest.split('-');
    let (Some(pid), Some(seq)) = (parts.next(), parts.next()) else {
        return false;
    };
    parts.next().is_none()
        && !pid.is_empty()
        && !seq.is_empty()
        && pid.bytes().all(|byte| byte.is_ascii_digit())
        && seq.bytes().all(|byte| byte.is_ascii_digit())
}
