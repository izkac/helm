//! When a suggestions write or a background re-check is due.
//!
//! Task 4.1 drives this from the workspace timer. The shape matches the
//! locations discovery loop: that loop keeps a `pending_event` deadline and
//! wakes at `deadline.min(next_browse)`. [`WriteSchedule::wake_at`] is that
//! deadline. `poll` does the file work once the deadline has passed, and
//! `flush` writes immediately the way session `save_now` does on close.

use std::time::{Duration, Instant};

use super::{RECHECK_INTERVAL, WRITE_DEBOUNCE, WRITE_FORCE_AFTER};

/// Debounce, force-after, and re-check intervals for one writer.
///
/// [`Self::default`] is the frozen product schedule: 5 s, 30 s, and 30 s.
/// Tests pass a shorter schedule through [`super::SuggestionsAttachOptions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuggestionTimings {
    pub debounce: Duration,
    pub force_after: Duration,
    pub recheck: Duration,
}

impl Default for SuggestionTimings {
    fn default() -> Self {
        Self {
            debounce: WRITE_DEBOUNCE,
            force_after: WRITE_FORCE_AFTER,
            recheck: RECHECK_INTERVAL,
        }
    }
}

/// Debounce, force-after, and re-check deadlines for one writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteSchedule {
    first_unwritten: Option<Instant>,
    last_change: Option<Instant>,
    retry_not_before: Option<Instant>,
    next_recheck: Instant,
    debounce: Duration,
    force_after: Duration,
    recheck: Duration,
}

impl WriteSchedule {
    /// A writer that has not yet changed anything. The first re-check is one
    /// interval after `now`. Uses the frozen product intervals.
    pub fn starting_at(now: Instant) -> Self {
        Self::starting_with(now, SuggestionTimings::default())
    }

    /// [`Self::starting_at`] with caller-chosen intervals.
    pub(crate) fn starting_with(now: Instant, timings: SuggestionTimings) -> Self {
        Self {
            first_unwritten: None,
            last_change: None,
            retry_not_before: None,
            next_recheck: add(now, timings.recheck),
            debounce: timings.debounce,
            force_after: timings.force_after,
            recheck: timings.recheck,
        }
    }

    /// One more unwritten change landed at `now`.
    pub fn note_change(&mut self, now: Instant) {
        if self.first_unwritten.is_none() {
            self.first_unwritten = Some(now);
        }
        self.last_change = Some(now);
    }

    /// The pending changes are on disk, or they were discarded on purpose.
    pub fn note_persisted(&mut self) {
        self.first_unwritten = None;
        self.last_change = None;
        self.retry_not_before = None;
    }

    /// A write failed. Try again one debounce after `now`, not in a tight loop.
    pub fn note_retry(&mut self, now: Instant) {
        self.retry_not_before = Some(add(now, self.debounce));
    }

    /// A background re-check just finished, successfully or not.
    pub fn note_rechecked(&mut self, now: Instant) {
        self.next_recheck = add(now, self.recheck);
    }

    /// A write is due: 5 s after the last change, or 30 s after the first.
    pub fn write_due(&self, now: Instant) -> bool {
        let Some(last) = self.last_change else {
            return false;
        };
        if self.retry_not_before.is_some_and(|earliest| now < earliest) {
            return false;
        }
        let first = self.first_unwritten.unwrap_or(last);
        elapsed(now, last) >= self.debounce || elapsed(now, first) >= self.force_after
    }

    /// The idle re-check is due. This does not depend on pending edits.
    pub fn recheck_due(&self, now: Instant) -> bool {
        now >= self.next_recheck
    }

    /// When the caller should poll again. A deadline already passed means now.
    pub fn wake_at(&self, now: Instant) -> Instant {
        let deadline = match self.next_write_at() {
            Some(write) => write.min(self.next_recheck),
            None => self.next_recheck,
        };
        deadline.max(now)
    }

    fn next_write_at(&self) -> Option<Instant> {
        let last = self.last_change?;
        let first = self.first_unwritten.unwrap_or(last);
        let due = add(last, self.debounce).min(add(first, self.force_after));
        Some(match self.retry_not_before {
            Some(earliest) => due.max(earliest),
            None => due,
        })
    }
}

fn add(instant: Instant, duration: Duration) -> Instant {
    instant.checked_add(duration).unwrap_or(instant)
}

fn elapsed(now: Instant, earlier: Instant) -> Duration {
    now.saturating_duration_since(earlier)
}
