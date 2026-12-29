//! Folder-suggestions store attached to a workspace.
//!
//! Session recents stay in [`super::folders`]. This module learns a visit
//! only after that promotion, and only when a store is attached. Disk work
//! waits for [`Self::flush_suggestions`], drop, or the `quickthorn-suggestions`
//! thread. That thread sleeps until the writer’s next wake, and never longer
//! than the attach tick (1 s in production), so the 5 s debounce and the 30 s
//! force and re-check are met without a busy loop.
//!
//! Classification inputs (compiled roots, exclusion matcher, settings probe,
//! calendar) sit on an `Arc` the learn path reads without the writer mutex.
//! The visit is classified first. If the writer mutex is busy — the thread
//! can hold it while `poll` waits on the cross-process file lock — the
//! classified visit goes on a side queue and the trace line is appended when
//! that queue is drained.

use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, TryLockError, Weak};
use std::time::{Duration, Instant};

use quickthorn_api::FavoriteTarget;
use quickthorn_vfs::ProviderKind;

use super::Workspace;
use crate::suggestions::{
    classify_visit, cmp_rank, compile_exclusions, format_trace_day, format_visits, score,
    CompiledRoots, ExclusionMatcher, PollAction, SuggestionDay, SuggestionPath,
    SuggestionSettingsProbe, SuggestionStoreError, SuggestionWriter, SuggestionsAttachDiagnostic,
    SuggestionsAttachOptions, TraceLog, UtcDaySource, VisitOrigin, VisitRecord, WriterParts,
    RECORD_CAP,
};

struct SharedProbe {
    probe: Arc<dyn SuggestionSettingsProbe>,
    exclusions: Arc<Mutex<ExclusionMatcher>>,
}

impl SuggestionSettingsProbe for SharedProbe {
    fn suggestions_effective(&self) -> Result<bool, SuggestionStoreError> {
        self.probe.suggestions_effective()
    }

    fn include_network(&self) -> bool {
        self.probe.include_network()
    }

    fn include_removable(&self) -> bool {
        self.probe.include_removable()
    }

    fn cache_include_flags(&self, network: bool, removable: bool) {
        self.probe.cache_include_flags(network, removable);
    }

    fn exclusion_matcher(&self) -> Option<ExclusionMatcher> {
        Some(lock_mutex(&self.exclusions).clone())
    }

    fn settings_load_count(&self) -> u64 {
        self.probe.settings_load_count()
    }

    fn record_recent_folders(&self) -> bool {
        self.probe.record_recent_folders()
    }
}

/// Roots, exclusions, and the settings probe. Learn reads these without the
/// writer mutex. The probe is shared with the writer, so a settings flip is
/// visible on the next visit.
struct ClassInputs {
    roots: CompiledRoots,
    drives: quickthorn_platform::drives::DriveCache,
    exclusions: Arc<Mutex<ExclusionMatcher>>,
    probe: Arc<dyn SuggestionSettingsProbe>,
    day: Arc<dyn UtcDaySource>,
}

struct SuggestionsInner {
    writer: SuggestionWriter<SharedProbe>,
    trace: Option<TraceLog>,
    /// Bumped when a newer attach replaces this store, and again on drop so
    /// the thread that captured the old value exits without another poll.
    generation: u64,
}

/// A visit that already passed eligibility. `day` and `display` are captured
/// at classification so the trace line does not change while the visit waits.
struct QueuedVisit {
    admission: Arc<VisitAdmission>,
    path: SuggestionPath,
    origin: VisitOrigin,
    favorite: bool,
    day: i64,
    tab: u64,
    display: String,
}

/// Follows a navigation from pending completion through classification and
/// the side queue. Destructive mutations invalidate it under the writer lock,
/// which also serializes its final admission. Registration never takes that
/// lock, so navigation cannot wait for store I/O.
pub(super) struct VisitAdmission {
    target: FavoriteTarget,
    valid: AtomicBool,
}

pub(crate) struct SuggestionsState {
    inner: Mutex<Option<SuggestionsInner>>,
    /// Ranked records, status, and epoch for the folder query. The query
    /// clones this and never takes `inner`, so a timer blocked on the file
    /// lock cannot stall it.
    published: Mutex<PublishedSuggestions>,
    class: RwLock<Option<Arc<ClassInputs>>>,
    queue: Mutex<VecDeque<QueuedVisit>>,
    admissions: Mutex<Vec<Weak<VisitAdmission>>>,
    generation: AtomicU64,
    attached: AtomicBool,
    queued_learns: AtomicU64,
    skipped_polls: AtomicU64,
    timer_alive: Mutex<Option<Arc<AtomicBool>>>,
    /// The recent-folders writer, opened beside this store at attach.
    pub(super) recent: Mutex<Option<crate::recent_folders::RecentWriter>>,
    /// The recent-folders file attach chose, kept when the writer could not open.
    pub(super) recent_path: Mutex<Option<PathBuf>>,
}

pub(crate) fn empty_suggestions_state() -> Arc<SuggestionsState> {
    Arc::new(SuggestionsState {
        inner: Mutex::new(None),
        published: Mutex::new(unpublished_suggestions()),
        class: RwLock::new(None),
        queue: Mutex::new(VecDeque::new()),
        admissions: Mutex::new(Vec::new()),
        generation: AtomicU64::new(0),
        attached: AtomicBool::new(false),
        queued_learns: AtomicU64::new(0),
        skipped_polls: AtomicU64::new(0),
        timer_alive: Mutex::new(None),
        recent: Mutex::new(None),
        recent_path: Mutex::new(None),
    })
}

impl SuggestionsState {
    /// The saved `record_recent_folders`, through the attach probe.
    pub(super) fn record_recent_setting(&self) -> bool {
        class_inputs(self).is_none_or(|class| class.probe.record_recent_folders())
    }

    pub(super) fn begin_visit(&self, target: &FavoriteTarget) -> Arc<VisitAdmission> {
        let admission = Arc::new(VisitAdmission {
            target: target.clone(),
            valid: AtomicBool::new(true),
        });
        let mut admissions = lock_mutex(&self.admissions);
        // Keep only live handoffs: no path tombstones or mutation history
        // accumulate as the user browses or forgets folders.
        admissions.retain(|pending| pending.strong_count() != 0);
        admissions.push(Arc::downgrade(&admission));
        admission
    }

    /// Caller holds `inner` until the mutation and invalidation both finish.
    fn invalidate_visits(&self, matches: impl Fn(&FavoriteTarget) -> bool) {
        lock_mutex(&self.admissions).retain(|pending| {
            let Some(admission) = pending.upgrade() else {
                return false;
            };
            if matches(&admission.target) {
                admission.valid.store(false, Ordering::SeqCst);
                return false;
            }
            true
        });
    }

    fn invalidate_excluded_visits(&self, matcher: &ExclusionMatcher) {
        self.invalidate_visits(|target| match target {
            FavoriteTarget::Local { segments } => {
                matcher.matches_suggestion(&SuggestionPath::Local {
                    segments: segments.clone(),
                })
            }
            _ => false,
        });
    }
}

struct TimerDone(Arc<AtomicBool>);

impl Drop for TimerDone {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Workspace {
    /// Attach the suggestions file. Session recents are unchanged when this
    /// is never called.
    ///
    /// The probe, calendar, clock, and exclusion roots are fixed here.
    /// Network and removable answers are read from the probe on each visit.
    /// `background_tick: Some(_)` starts one `quickthorn-suggestions` thread.
    pub fn attach_suggestions_store<P>(
        &mut self,
        path: PathBuf,
        options: SuggestionsAttachOptions<P>,
    ) -> Result<(), SuggestionStoreError>
    where
        P: SuggestionSettingsProbe + 'static,
    {
        let (generation, tick) = install_store(self, path, options)?;
        self.suggestions.attached.store(true, Ordering::SeqCst);
        if let Some(tick) = tick {
            spawn_suggestions_timer(
                &self.suggestions,
                Arc::clone(&self.folder_state),
                generation,
                tick,
            )?;
        }
        Ok(())
    }

    /// Attach without letting a suggestion-store failure prevent workspace open.
    /// CLI uses this shared startup helper. Desktop (9.1) and TUI (10.1)
    /// must use it when their startup wiring is added.
    /// On failure, suggestions are inactive for this process (`NotAttached`),
    /// with no recording or writes. The next process start retries attachment.
    /// The caller displays the diagnostic, then continues opening the workspace.
    /// After a successful attach, install saved exclusions with
    /// [`Self::set_suggestion_exclusions`] before exposing suggestions.
    pub fn attach_suggestions_store_or_diagnose<P>(
        &mut self,
        path: PathBuf,
        options: SuggestionsAttachOptions<P>,
    ) -> Option<SuggestionsAttachDiagnostic>
    where
        P: SuggestionSettingsProbe + 'static,
    {
        let Err(reason) = self.attach_suggestions_store(path.clone(), options) else {
            return None;
        };
        self.suggestions.attached.store(false, Ordering::SeqCst);
        super::recent_store::detach(&self.suggestions);
        let mut held = hold_writer(&self.suggestions);
        *held.guard = None;
        *self
            .suggestions
            .class
            .write()
            .unwrap_or_else(PoisonError::into_inner) = None;
        lock_mutex(&self.suggestions.queue).clear();
        Some(SuggestionsAttachDiagnostic { path, reason })
    }

    /// Replace the matcher and hide matching live and pending records at once.
    /// A bad list leaves the previous matcher in place. Matches are remembered
    /// for purge on the next write, including a failed purge from a prior process.
    /// This does not write settings or perform store I/O.
    pub fn set_suggestion_exclusions(
        &mut self,
        patterns: &[String],
    ) -> Result<(), SuggestionStoreError> {
        let class = class_inputs(&self.suggestions).ok_or(SuggestionStoreError::Inactive)?;
        let home = class.roots.home().to_owned();
        let refs: Vec<&str> = patterns.iter().map(String::as_str).collect();
        let matcher = compile_exclusions(&refs, &home)?;
        *lock_mutex(&class.exclusions) = matcher.clone();
        let mut held = lock_and_drain(&self.suggestions);
        if let Some(inner) = held.as_mut() {
            self.suggestions.invalidate_excluded_visits(&matcher);
            inner
                .writer
                .defer_exclusion_purge(move |candidate| matcher.matches_suggestion(candidate));
        }
        Ok(())
    }

    /// Apply one suggestion-settings change on the attached writer.
    ///
    /// Effective means `record_recent_folders && folder_suggestions`. The
    /// compiled matcher is the purge predicate. Include flags are cached for
    /// the next visit; that cache is not a settings-file read.
    ///
    /// No store attached: nothing is purged or deleted, and the report is empty.
    /// The settings file is the caller's to save. Dispatch returns this
    /// report through `QueryResult::SuggestionSettingsUpdated`.
    pub fn apply_suggestion_settings(
        &self,
        old: &crate::NavigationSettings,
        new: &crate::NavigationSettings,
    ) -> Result<crate::suggestions::TransitionReport, SuggestionStoreError> {
        apply_settings(&self.suggestions, old, new)
    }

    /// Paths retained by the last off-state cleanup, if any could not be deleted.
    /// Reads only published metadata: no file I/O or writer mutex.
    pub fn suggestion_pending_deletion(&self) -> Option<Vec<PathBuf>> {
        let published = lock_mutex(&self.suggestions.published);
        match published.cleanup.as_ref() {
            Some(quickthorn_api::SuggestionSettingsTransition::Remaining { paths }) => {
                Some(paths.iter().map(PathBuf::from).collect())
            }
            _ => None,
        }
    }

    /// Settings loads performed by the suggestions probe. Visits do not add to it.
    #[doc(hidden)]
    pub fn suggestion_settings_loads_for_test(&self) -> u64 {
        class_inputs(&self.suggestions)
            .map(|class| class.probe.settings_load_count())
            .unwrap_or(0)
    }

    /// Promote a completed visit, then write it. A missing store does nothing.
    pub fn flush_suggestions(&mut self) -> Result<(), SuggestionStoreError> {
        if !self.suggestions_attached() {
            return Ok(());
        }
        self.record_successful_folder_visits();
        super::recent_store::save(&self.suggestions, &self.folder_state, true);
        let mut guard = lock_and_drain(&self.suggestions);
        let Some(inner) = guard.as_mut() else {
            return Ok(());
        };
        inner.writer.flush()?;
        persist_trace(inner)
    }

    /// Promote, drain, write, and stop the timer under one hold of the mutex.
    ///
    /// The thread only polls under that mutex, so it cannot write the same
    /// pending visits again. The generation bump makes the thread exit on its
    /// next wake even if the `Arc` is still alive for this call. No store
    /// attached: this is a no-op and session recents stay as they were.
    pub(super) fn flush_suggestions_on_drop(&mut self) {
        if !self.suggestions_attached() {
            return;
        }
        self.record_successful_folder_visits();
        super::recent_store::save(&self.suggestions, &self.folder_state, true);
        let mut guard = lock_and_drain(&self.suggestions);
        if let Some(inner) = guard.as_mut() {
            inner.generation = inner.generation.wrapping_add(1);
            let _ = inner.writer.flush();
            let _ = persist_trace(inner);
        }
        self.suggestions.attached.store(false, Ordering::SeqCst);
    }

    /// Drive one debounce check from [`super::Workspace::poll_folder_work`].
    ///
    /// The idle timer promotes the same completed visits before polling.
    ///
    /// This runs on the caller's (UI) thread, so it never waits for the writer
    /// mutex: when the timer holds it (possibly waiting on the cross-process
    /// file lock), the poll is skipped and the timer does the work.
    pub(super) fn poll_suggestions(&mut self) {
        let due = match try_lock_and_drain(&self.suggestions) {
            Some(guard) => guard.as_ref().is_some_and(|inner| inner.writer.write_due()),
            None => {
                self.suggestions
                    .skipped_polls
                    .fetch_add(1, Ordering::SeqCst);
                return;
            }
        };
        if due {
            self.record_successful_folder_visits();
        }
        let Some(mut guard) = try_lock_and_drain(&self.suggestions) else {
            self.suggestions
                .skipped_polls
                .fetch_add(1, Ordering::SeqCst);
            return;
        };
        if let Some(inner) = guard.as_mut() {
            let report = inner.writer.poll();
            if matches!(report.action, PollAction::Wrote(_)) {
                let _ = persist_trace(inner);
            }
        }
    }

    pub(super) fn suggestions_attached(&self) -> bool {
        self.suggestions.attached.load(Ordering::SeqCst)
    }

    /// Learn one folder the session-recent promotion already accepted.
    ///
    /// Uses the cached drive snapshot only. A cold cache skips the visit.
    /// The writer mutex is `try_lock`: when the timer holds it, the visit is
    /// queued and learned the next time that mutex is taken.
    pub(super) fn arm_adjacent_visit(&self) {
        *self.origin_lock() = Some(VisitOrigin::Adjacent);
    }

    pub(super) fn disarm_visit_origin(&self) {
        self.origin_lock().take();
    }

    /// The armed child/parent origin, otherwise history or jump from the mode.
    pub(super) fn consume_visit_origin(&self, history: bool) -> VisitOrigin {
        self.origin_lock().take().unwrap_or(if history {
            VisitOrigin::History
        } else {
            VisitOrigin::Jump
        })
    }

    /// Remove one folder from the suggestion store and from session recents.
    ///
    /// `exclude` asks the writer for a pattern. Saving that pattern is the
    /// caller's settings write. A writer error leaves session recents in place.
    pub fn forget_suggestion(
        &mut self,
        target: &FavoriteTarget,
        exclude: bool,
        current_exclusions: &[String],
    ) -> Result<crate::suggestions::ForgetReport, SuggestionStoreError> {
        let FavoriteTarget::Local { segments } = target else {
            return Err(SuggestionStoreError::InvalidPath);
        };
        let path = SuggestionPath::Local {
            segments: segments.clone(),
        };
        let report = {
            let mut held = lock_and_drain(&self.suggestions);
            let Some(inner) = held.as_mut() else {
                return Err(SuggestionStoreError::Inactive);
            };
            let report = inner.writer.forget(&path, exclude, current_exclusions)?;
            self.suggestions
                .invalidate_visits(|pending| pending == target);
            report
        };
        self.forget_recent_folder(target);
        Ok(report)
    }

    /// One page of the published snapshot. Today comes from the attach
    /// calendar. This does not take the writer mutex or read settings.
    pub(crate) fn folder_suggestions_window(
        &self,
        offset: u64,
        len: u32,
    ) -> quickthorn_api::FolderSuggestionsWindow {
        let published = lock_mutex(&self.suggestions.published).clone();
        let today = class_inputs(&self.suggestions)
            .map(|class| class.day.utc_day())
            .unwrap_or(0);
        let mut records = published.records.to_vec();
        records.sort_by(|left, right| cmp_rank(left, right, today));
        let ranked: Vec<quickthorn_api::FolderSuggestionRecord> = records
            .iter()
            .filter_map(|record| suggestion_wire(record, today))
            .collect();
        let total = u64::try_from(ranked.len()).unwrap_or(u64::MAX);
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(ranked.len());
        let end = start
            .saturating_add(usize::try_from(len).unwrap_or(usize::MAX))
            .min(ranked.len());
        let shown = u64::try_from(end).unwrap_or(u64::MAX);
        quickthorn_api::FolderSuggestionsWindow {
            records: ranked[start..end].to_vec(),
            total,
            more: shown < total,
            epoch: published.epoch,
            status: published.status,
        }
    }

    /// Availability of the two suggestion commands from the published status.
    pub(crate) fn suggestion_command_unavailable_reason(&self) -> Option<&'static str> {
        let published = lock_mutex(&self.suggestions.published);
        match &published.status {
            quickthorn_api::FolderSuggestionsStatus::DisabledBySetting {} => {
                Some(crate::suggestions::SUGGESTIONS_OFF_REASON)
            }
            quickthorn_api::FolderSuggestionsStatus::NotAttached {}
            | quickthorn_api::FolderSuggestionsStatus::InactiveNewerVersion {}
            | quickthorn_api::FolderSuggestionsStatus::InactiveBackupFailed {} => {
                Some(crate::suggestions::STORE_INACTIVE_REASON)
            }
            quickthorn_api::FolderSuggestionsStatus::Enabled {}
            | quickthorn_api::FolderSuggestionsStatus::RecoveredFromCorruption { .. } => None,
        }
    }

    /// The published snapshot says the writer will accept a forget.
    fn suggestion_store_is_mutable(&self) -> bool {
        let published = lock_mutex(&self.suggestions.published);
        matches!(
            &published.status,
            quickthorn_api::FolderSuggestionsStatus::Enabled {}
                | quickthorn_api::FolderSuggestionsStatus::RecoveredFromCorruption { .. }
        )
    }

    /// `folders.forget_suggestion`. Save an exclusion before purging its
    /// records, and remove recents only after that settings save succeeds.
    pub(crate) fn execute_forget_suggestion(
        &mut self,
        args: quickthorn_api::ForgetSuggestionArgs,
    ) -> crate::Result<quickthorn_api::ForgetSuggestionOutcome> {
        let FavoriteTarget::Local { segments } = &args.path else {
            return Err(crate::CoreError::SuggestionsInvalidPath);
        };
        let exclude = args.exclude.unwrap_or(false);
        let pattern = if exclude {
            Some(
                crate::suggestions::exclusion_pattern(&SuggestionPath::Local {
                    segments: segments.clone(),
                })
                .map_err(crate::error::suggestion_failure)?,
            )
        } else {
            None
        };
        // A store that cannot forget answers that fact before any settings
        // read. An exclusion is only loaded when the writer can record it,
        // so a missing settings file cannot replace "store is inactive".
        if !self.suggestion_store_is_mutable() {
            return Err(crate::CoreError::SuggestionsStoreInactive);
        }
        if let Some(pattern) = pattern {
            let current = self.suggestion_exclusion_list()?;
            crate::suggestions::ensure_exclusion_room(&pattern, &current)
                .map_err(crate::error::suggestion_failure)?;
            let path = SuggestionPath::Local {
                segments: segments.clone(),
            };
            let present = lock_mutex(&self.suggestions.published)
                .records
                .iter()
                .any(|record| record.path == path);
            let report = self.save_suggestion_exclusion(&current, &pattern)?;
            self.forget_recent_folder(&args.path);
            return Ok(
                if report.is_some_and(|r| {
                    r.purge == Some(quickthorn_api::ExclusionPurgeOutcome::Pending)
                }) {
                    quickthorn_api::ForgetSuggestionOutcome::ForgottenAndExcludedPurgePending
                } else if present {
                    quickthorn_api::ForgetSuggestionOutcome::ForgottenAndExcluded
                } else {
                    quickthorn_api::ForgetSuggestionOutcome::NotPresent
                },
            );
        }
        self.forget_suggestion(&args.path, false, &[])
            .map(|report| report.outcome)
            .map_err(crate::error::suggestion_failure)
    }

    /// `folders.clear_suggestions`. A busy file lock leaves both copies as they were.
    pub(crate) fn execute_clear_suggestions(
        &mut self,
    ) -> crate::Result<quickthorn_api::ClearSuggestionsOutcome> {
        let mut held = lock_and_drain(&self.suggestions);
        let Some(inner) = held.as_mut() else {
            return Err(crate::CoreError::SuggestionsStoreInactive);
        };
        let outcome = inner
            .writer
            .clear()
            .map_err(crate::error::suggestion_failure)?;
        self.suggestions.invalidate_visits(|_| true);
        Ok(outcome)
    }

    fn suggestion_exclusion_list(&self) -> crate::Result<Vec<String>> {
        let store = crate::dispatch::settings_store(self)?;
        Ok(store
            .load()
            .map_err(crate::CoreError::from)?
            .navigation
            .suggestion_exclusions)
    }

    fn save_suggestion_exclusion(
        &mut self,
        current: &[String],
        pattern: &str,
    ) -> crate::Result<Option<crate::suggestions::TransitionReport>> {
        let mut exclusions = current.to_vec();
        if !exclusions.iter().any(|existing| existing == pattern) {
            exclusions.push(pattern.to_owned());
        }
        let report = self.update_settings(
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(exclusions.clone().into_boxed_slice()),
            None,
            Box::default(),
        )?;
        if report.is_some() {
            return Ok(report);
        }
        // The same exclusion may already be saved while its purge is pending
        // (including one saved by a different process). Retry it even though
        // the settings transition itself had no change to report.
        let class =
            class_inputs(&self.suggestions).ok_or(crate::CoreError::SuggestionsStoreInactive)?;
        let refs: Vec<_> = exclusions.iter().map(String::as_str).collect();
        let matcher = compile_exclusions(&refs, class.roots.home())
            .map_err(crate::error::suggestion_failure)?;
        *lock_mutex(&class.exclusions) = matcher.clone();
        let mut held = lock_and_drain(&self.suggestions);
        let inner = held
            .as_mut()
            .ok_or(crate::CoreError::SuggestionsStoreInactive)?;
        self.suggestions.invalidate_excluded_visits(&matcher);
        inner
            .writer
            .purge_exclusions(matcher)
            .map(Some)
            .map_err(crate::error::suggestion_failure)
    }

    /// A missing directory offers Forget only for a Suggested row that is not
    /// also a saved favorite. Reads the published snapshot, not the writer.
    pub(super) fn suggestion_offers_forget(&self, target: &FavoriteTarget) -> bool {
        let FavoriteTarget::Local { segments } = target else {
            return false;
        };
        if self.folder_is_favorite(target) {
            return false;
        }
        let path = SuggestionPath::Local {
            segments: segments.clone(),
        };
        let records = Arc::clone(&lock_mutex(&self.suggestions.published).records);
        records.iter().any(|record| record.path == path)
    }

    /// Suggestions the folder query can score without taking the writer mutex.
    ///
    /// The snapshot is an `Arc` replaced whenever the live list changes. The
    /// query clones that `Arc` under `published` only, then scores outside the
    /// lock. Today is the attach calendar, also outside the writer. An empty
    /// snapshot returns today `0` and no records, so a disabled or inactive
    /// store adds nothing for the query to hash.
    pub(super) fn ranked_suggestion_records(&self) -> (Vec<VisitRecord>, i64) {
        let records = Arc::clone(&lock_mutex(&self.suggestions.published).records);
        if records.is_empty() {
            return (Vec::new(), 0);
        }
        let today = class_inputs(&self.suggestions)
            .map(|class| class.day.utc_day())
            .unwrap_or(0);
        let mut ranked = records.to_vec();
        ranked.sort_by(|left, right| cmp_rank(left, right, today));
        (ranked, today)
    }

    /// `true` while the suggestions thread has not exited.
    #[doc(hidden)]
    pub fn suggestions_timer_alive_for_test(&self) -> Option<Arc<AtomicBool>> {
        lock_mutex(&self.suggestions.timer_alive).clone()
    }

    /// `true` when the writer mutex is held, which is how the timer looks
    /// while it waits on the cross-process file lock.
    #[doc(hidden)]
    pub fn suggestions_lock_busy_for_test(&self) -> bool {
        match self.suggestions.inner.try_lock() {
            Ok(guard) => {
                let mut held = HeldSuggestions {
                    state: &self.suggestions,
                    guard,
                };
                drain_queue(&self.suggestions.queue, &mut held);
                false
            }
            Err(TryLockError::Poisoned(poisoned)) => {
                let mut held = HeldSuggestions {
                    state: &self.suggestions,
                    guard: poisoned.into_inner(),
                };
                drain_queue(&self.suggestions.queue, &mut held);
                false
            }
            Err(TryLockError::WouldBlock) => true,
        }
    }

    /// How many learns took the side queue because `try_lock` failed.
    #[doc(hidden)]
    pub fn suggestions_queued_learn_count_for_test(&self) -> u64 {
        self.suggestions.queued_learns.load(Ordering::SeqCst)
    }

    /// How many `poll_folder_work` polls skipped the store because the timer
    /// held it.
    #[doc(hidden)]
    pub fn suggestions_skipped_poll_count_for_test(&self) -> u64 {
        self.suggestions.skipped_polls.load(Ordering::SeqCst)
    }

    /// Display paths waiting to be learned, oldest first.
    #[doc(hidden)]
    pub fn suggestions_queued_displays_for_test(&self) -> Vec<String> {
        lock_mutex(&self.suggestions.queue)
            .iter()
            .map(|visit| visit.display.clone())
            .collect()
    }

    /// Display paths in the in-memory store. This does not read the file.
    #[doc(hidden)]
    pub fn suggestions_live_displays_for_test(&self) -> Vec<String> {
        let guard = lock_and_drain(&self.suggestions);
        guard.as_ref().map(live_displays).unwrap_or_default()
    }

    fn folder_is_favorite(&self, target: &FavoriteTarget) -> bool {
        self.hotlist
            .entries()
            .iter()
            .any(|record| record.place.targets().any(|place| &place.target == target))
    }

    fn origin_lock(&self) -> MutexGuard<'_, Option<VisitOrigin>> {
        self.visit_origin_override
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

pub(super) fn learn_successful_folder_visit(
    state: &SuggestionsState,
    admission: Arc<VisitAdmission>,
    target: &FavoriteTarget,
    origin: VisitOrigin,
    tab: u64,
    kind: ProviderKind,
    favorite: bool,
) -> Option<SuggestionPath> {
    if !state.attached.load(Ordering::SeqCst) {
        return None;
    }
    let class = class_inputs(state)?;
    let snapshot = class.drives.read_cached();
    let classified = classify_visit(target, kind, &class.roots, snapshot.as_ref())?;
    if (classified.network && !class.probe.include_network())
        || (classified.removable && !class.probe.include_removable())
        || lock_mutex(&class.exclusions).matches_suggestion(&classified.path)
    {
        return None;
    }
    let eligible = classified.path.clone();
    accept_learned_visit(
        state,
        QueuedVisit {
            admission,
            path: classified.path,
            origin,
            favorite,
            day: class.day.utc_day(),
            tab,
            display: crate::favorite_target_display(target),
        },
    );
    Some(eligible)
}

fn install_store<P>(
    ws: &mut Workspace,
    path: PathBuf,
    options: SuggestionsAttachOptions<P>,
) -> Result<(u64, Option<Duration>), SuggestionStoreError>
where
    P: SuggestionSettingsProbe + 'static,
{
    let SuggestionsAttachOptions {
        probe,
        day,
        clock,
        trace,
        roots,
        background_tick,
        timings,
    } = options;
    // Hide the store while the new writer replaces the old one so a visit
    // cannot land on a half-swapped pair. A failed open puts the flag back.
    let was_attached = ws.suggestions.attached.swap(false, Ordering::SeqCst);
    let recent_clock = Arc::clone(&clock);
    let recent_path = path.clone();
    let shared: Arc<dyn SuggestionSettingsProbe> = Arc::new(probe);
    let class = Arc::new(ClassInputs {
        roots: CompiledRoots::compile(&roots),
        drives: ws.drives.clone(),
        exclusions: Arc::new(Mutex::new(ExclusionMatcher::none())),
        probe: Arc::clone(&shared),
        day: Arc::clone(&day),
    });
    shared.set_exclusion_context(class.roots.home().to_owned(), Arc::clone(&class.exclusions));
    let park: Arc<dyn Fn(Duration) + Send + Sync> = Arc::new(std::thread::sleep);
    let mut writer = match SuggestionWriter::open(
        path,
        SharedProbe {
            probe: Arc::clone(&shared),
            exclusions: Arc::clone(&class.exclusions),
        },
        WriterParts { clock, day, park },
    ) {
        Ok(writer) => writer,
        Err(error) => {
            ws.suggestions
                .attached
                .store(was_attached, Ordering::SeqCst);
            return Err(error);
        }
    };
    writer.set_timings(timings);
    let generation = ws.suggestions.generation.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut slot = ws
            .suggestions
            .class
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = Some(class);
    }
    let mut held = hold_writer(&ws.suggestions);
    *held.guard = Some(SuggestionsInner {
        writer,
        trace: trace.map(crate::suggestions::TraceSink::into_log),
        generation,
    });
    drain_queue(&ws.suggestions.queue, &mut held);
    drop(held);
    super::recent_store::attach(
        &ws.suggestions,
        &ws.folder_state,
        &recent_path,
        recent_clock,
        timings,
    );
    Ok((generation, background_tick))
}

fn spawn_suggestions_timer(
    state: &Arc<SuggestionsState>,
    folders: Arc<super::folders::FolderState>,
    generation: u64,
    tick: Duration,
) -> Result<(), SuggestionStoreError> {
    let alive = Arc::new(AtomicBool::new(true));
    *lock_mutex(&state.timer_alive) = Some(Arc::clone(&alive));
    let weak = Arc::downgrade(state);
    std::thread::Builder::new()
        .name("quickthorn-suggestions".into())
        .spawn(move || {
            let _done = TimerDone(alive);
            suggestions_timer_loop(weak, folders, generation, tick);
        })
        .map_err(|error| SuggestionStoreError::Io {
            path: "quickthorn-suggestions".into(),
            message: error.to_string(),
        })?;
    Ok(())
}

/// One thread per attach. It exits when the workspace is gone, the store is
/// cleared, or `generation` no longer matches (a newer attach, or drop).
fn suggestions_timer_loop(
    weak: Weak<SuggestionsState>,
    folders: Arc<super::folders::FolderState>,
    generation: u64,
    tick: Duration,
) {
    let tick = nonzero_tick(tick);
    loop {
        let Some(state) = weak.upgrade() else {
            return;
        };
        folders.promote_successful_visits(&state);
        super::recent_store::save(&state, &folders, false);
        let Some(sleep_for) = timer_tick(&state, generation, tick) else {
            return;
        };
        drop(state);
        std::thread::sleep(sleep_for);
    }
}

fn timer_tick(state: &SuggestionsState, generation: u64, tick: Duration) -> Option<Duration> {
    let mut held = hold_writer(state);
    if held.as_ref()?.generation != generation {
        return None;
    }
    drain_queue(&state.queue, &mut held);
    let wake_at = {
        let inner = held.as_mut()?;
        if inner.generation != generation {
            return None;
        }
        let report = inner.writer.poll();
        if matches!(report.action, PollAction::Wrote(_)) {
            let _ = persist_trace(inner);
        }
        report.wake_at
    };
    drain_queue(&state.queue, &mut held);
    Some(tick_sleep(wake_at, tick))
}

/// Sleep until the writer’s next wake, capped at `tick`. A deadline that has
/// already passed still sleeps `tick`, so a clock that stays due cannot spin.
fn tick_sleep(wake_at: Instant, tick: Duration) -> Duration {
    let until = wake_at.saturating_duration_since(Instant::now());
    let slice = if until.is_zero() {
        tick
    } else {
        until.min(tick)
    };
    if slice.is_zero() {
        Duration::from_millis(1)
    } else {
        slice
    }
}

fn nonzero_tick(tick: Duration) -> Duration {
    if tick.is_zero() {
        Duration::from_millis(1)
    } else {
        tick
    }
}

fn accept_learned_visit(state: &SuggestionsState, visit: QueuedVisit) {
    let held = match state.inner.try_lock() {
        Ok(guard) => Some(HeldSuggestions { state, guard }),
        Err(TryLockError::Poisoned(poisoned)) => Some(HeldSuggestions {
            state,
            guard: poisoned.into_inner(),
        }),
        Err(TryLockError::WouldBlock) => None,
    };
    let Some(mut held) = held else {
        enqueue_visit(state, visit);
        return;
    };
    accept_locked(&state.queue, &mut held, visit);
}

fn accept_locked(
    queue: &Mutex<VecDeque<QueuedVisit>>,
    guard: &mut MutexGuard<'_, Option<SuggestionsInner>>,
    visit: QueuedVisit,
) {
    drain_queue(queue, guard);
    if let Some(inner) = guard.as_mut() {
        apply_learned(inner, &visit);
    }
}

fn enqueue_visit(state: &SuggestionsState, visit: QueuedVisit) {
    let mut queue = lock_mutex(&state.queue);
    while queue.len() >= RECORD_CAP {
        queue.pop_front();
    }
    queue.push_back(visit);
    state.queued_learns.fetch_add(1, Ordering::SeqCst);
}

fn drain_queue(
    queue: &Mutex<VecDeque<QueuedVisit>>,
    guard: &mut MutexGuard<'_, Option<SuggestionsInner>>,
) {
    let mut queue = lock_mutex(queue);
    let Some(inner) = guard.as_mut() else {
        queue.clear();
        return;
    };
    while let Some(visit) = queue.pop_front() {
        apply_learned(inner, &visit);
    }
}

fn apply_learned(inner: &mut SuggestionsInner, visit: &QueuedVisit) {
    if let Some(trace) = inner.trace.as_mut() {
        let day = format_trace_day(visit.day);
        trace.push(
            &day,
            visit.tab,
            visit.origin,
            visit.favorite,
            &visit.display,
        );
    }
    if inner.writer.is_recording() && visit.admission.valid.load(Ordering::SeqCst) {
        let _ = inner.writer.record_visit(visit.path.clone());
    }
}

fn class_inputs(state: &SuggestionsState) -> Option<Arc<ClassInputs>> {
    let slot = state.class.read().unwrap_or_else(PoisonError::into_inner);
    slot.as_ref().map(Arc::clone)
}

/// Holds the writer mutex and publishes the live list when dropped.
///
/// The folder query never takes this mutex. It reads [`SuggestionsState::published`].
struct HeldSuggestions<'a> {
    state: &'a SuggestionsState,
    guard: MutexGuard<'a, Option<SuggestionsInner>>,
}

impl Drop for HeldSuggestions<'_> {
    fn drop(&mut self) {
        publish_suggestions(self.state, &self.guard);
    }
}

impl<'a> Deref for HeldSuggestions<'a> {
    type Target = MutexGuard<'a, Option<SuggestionsInner>>;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl<'a> DerefMut for HeldSuggestions<'a> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

fn hold_writer(state: &SuggestionsState) -> HeldSuggestions<'_> {
    HeldSuggestions {
        state,
        guard: lock_mutex(&state.inner),
    }
}

fn publish_suggestions(state: &SuggestionsState, guard: &MutexGuard<'_, Option<SuggestionsInner>>) {
    let snapshot = match guard.as_ref() {
        Some(inner) => PublishedSuggestions {
            records: Arc::from(inner.writer.records().to_vec()),
            status: inner.writer.wire_status(),
            epoch: inner.writer.epoch(),
            cleanup: inner.writer.cleanup().cloned(),
        },
        None => unpublished_suggestions(),
    };
    *lock_mutex(&state.published) = snapshot;
}

/// What the folder-suggestions query reads. Status, epoch, and cleanup are copied out
/// of the writer when the guard drops, so the query never takes that mutex.
#[derive(Clone)]
struct PublishedSuggestions {
    records: Arc<[VisitRecord]>,
    status: quickthorn_api::FolderSuggestionsStatus,
    epoch: u64,
    cleanup: Option<quickthorn_api::SuggestionSettingsTransition>,
}

fn unpublished_suggestions() -> PublishedSuggestions {
    PublishedSuggestions {
        records: Arc::from(Vec::<VisitRecord>::new()),
        status: quickthorn_api::FolderSuggestionsStatus::NotAttached {},
        epoch: 0,
        cleanup: None,
    }
}

fn lock_and_drain(state: &SuggestionsState) -> HeldSuggestions<'_> {
    let mut held = hold_writer(state);
    drain_queue(&state.queue, &mut held);
    held
}

/// [`lock_and_drain`] without waiting: `None` while another holder (the
/// timer) has the writer mutex.
fn try_lock_and_drain(state: &SuggestionsState) -> Option<HeldSuggestions<'_>> {
    let guard = match state.inner.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => return None,
    };
    let mut held = HeldSuggestions { state, guard };
    drain_queue(&state.queue, &mut held);
    Some(held)
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn live_displays(inner: &SuggestionsInner) -> Vec<String> {
    inner
        .writer
        .records()
        .iter()
        .map(|record| path_display(&record.path))
        .collect()
}

fn suggestion_wire(
    record: &VisitRecord,
    today: i64,
) -> Option<quickthorn_api::FolderSuggestionRecord> {
    let visits = format_visits(record.visits)?;
    let scored = format_visits(score(record.visits, record.last_visit, today)?)?;
    let day = SuggestionDay::from_utc_day(record.last_visit)?;
    let SuggestionPath::Local { segments } = &record.path;
    let target = FavoriteTarget::Local {
        segments: segments.clone(),
    };
    Some(quickthorn_api::FolderSuggestionRecord {
        id: super::folders::suggestion_result_id(&target),
        display_path: crate::favorite_target_display(&target),
        visits: quickthorn_api::SuggestionDecimal(visits),
        last_visit: format!("{:04}-{:02}-{:02}", day.year, day.month, day.day),
        score: quickthorn_api::SuggestionDecimal(scored),
        target,
    })
}

fn path_display(path: &SuggestionPath) -> String {
    let SuggestionPath::Local { segments } = path;
    crate::favorite_target_display(&FavoriteTarget::Local {
        segments: segments.clone(),
    })
}

fn persist_trace(inner: &mut SuggestionsInner) -> Result<(), SuggestionStoreError> {
    let Some(trace) = inner.trace.as_mut() else {
        return Ok(());
    };
    trace
        .write_file()
        .map_err(|error| SuggestionStoreError::Io {
            path: trace.path().display().to_string(),
            message: error.to_string(),
        })
}

pub(super) fn apply_settings(
    suggestions: &Arc<SuggestionsState>,
    old: &crate::NavigationSettings,
    new: &crate::NavigationSettings,
) -> Result<crate::suggestions::TransitionReport, SuggestionStoreError> {
    let default = crate::suggestions::DEFAULT_FOLDER_SUGGESTIONS;
    let old_effective = old.suggestions_effective(default);
    let new_effective = new.suggestions_effective(default);
    let Some(class) = class_inputs(suggestions) else {
        return Ok(crate::suggestions::TransitionReport {
            disabled: None,
            purge: None,
            fresh: false,
        });
    };
    let home = class.roots.home().to_owned();
    let refs: Vec<&str> = new
        .suggestion_exclusions
        .iter()
        .map(String::as_str)
        .collect();
    let matcher = compile_exclusions(&refs, &home)?;
    let report = {
        let mut held = lock_and_drain(suggestions);
        let Some(inner) = held.as_mut() else {
            return Ok(crate::suggestions::TransitionReport {
                disabled: None,
                purge: None,
                fresh: false,
            });
        };
        let purge = matcher.clone();
        let report = inner.writer.apply_settings_transition(
            old_effective,
            new_effective,
            &old.suggestion_exclusions,
            &new.suggestion_exclusions,
            move |candidate| purge.matches_suggestion(candidate),
        );
        if old_effective && !new_effective {
            suggestions.invalidate_visits(|_| true);
        } else {
            suggestions.invalidate_excluded_visits(&matcher);
        }
        *lock_mutex(&class.exclusions) = matcher;
        report
    };
    class
        .probe
        .cache_include_flags(new.suggest_network_folders, new.suggest_removable_folders);
    report
}
