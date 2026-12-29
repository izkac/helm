//! Date criteria for find (workspace-find-redesign 6.5): resolved once, at
//! `find.start` submission, into absolute unix-second bounds.
//!
//! # Relative ages (`within` / `older_than`)
//!
//! Resolved against the workspace's wall clock ([`crate::WallClock`],
//! injected by tests) at submission — a running search never re-reads the
//! clock. `hours`, `days` and `weeks` are fixed durations (3 600 / 86 400 /
//! 604 800 s — `days` is the legacy `modified_within_days` conversion);
//! `months` and `years` step the UTC calendar date back (a missing day
//! clamps to the month's last: one month before 31 March is 28/29
//! February), keeping the time of day. `within` keeps entries modified at
//! or after the cut-off; `older_than` keeps entries modified before it.
//!
//! # Calendar ranges (`range`)
//!
//! Day boundaries are this machine's **local time zone**, resolved through
//! the OS ([`OsLocalZone`] → `quickthorn_platform::local_time`; no bundled zone
//! database, so arbitrary IANA zones are out of scope). `timezone` is
//! `local` (resolved at submission and recorded as the zone's identifier in
//! the submitted query) or that identifier itself — anything else is
//! refused on `modified.timezone`. A day starts at its local midnight: the
//! first instant whose local time is that day's 00:00 — or, when a
//! transition skips midnight, the transition itself. Days are never assumed
//! to be 24 hours (a DST day is 23 or 25). The range keeps entries modified
//! at or after `from`'s start and before the start of the day after `to`
//! (so all of `to` is included).
//!
//! An entry with no modified time is never judged by a date criterion: it
//! is skipped and counted ([`quickthorn_api::FindCoverage::skipped_unknown_metadata`]).

use quickthorn_api::{FindAgeUnit, FindCriteriaProblem, FindModified};

use crate::error::{CoreError, Result};

/// A time zone's rules, as far as find needs them.
pub trait ZoneRules: Send + Sync {
    /// The zone's identifier (recorded in the submitted query), or `None`
    /// when it cannot be named.
    fn id(&self) -> Option<String>;
    /// Offset from UTC (seconds east) in force at the instant `utc` (unix
    /// seconds), or `None` when it cannot be determined.
    fn utc_offset_seconds(&self, utc: i64) -> Option<i32>;
}

/// The machine's local time zone, straight from the OS (see
/// `quickthorn_platform::local_time`) — what `find.start` uses outside tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsLocalZone;

impl ZoneRules for OsLocalZone {
    fn id(&self) -> Option<String> {
        quickthorn_platform::local_time::local_zone_id()
    }

    fn utc_offset_seconds(&self, utc: i64) -> Option<i32> {
        quickthorn_platform::local_time::local_utc_offset_seconds(utc)
    }
}

/// `modified.timezone` value that means "this machine's local zone".
pub const LOCAL_TIMEZONE: &str = "local";

/// A modified-date criterion resolved at submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModified {
    /// Entries modified at or after this unix second.
    pub after: Option<i64>,
    /// Entries modified strictly before this unix second.
    pub before: Option<i64>,
    /// The criterion as the submitted query records it (`local` replaced by
    /// the zone's identifier).
    pub recorded: FindModified,
}

const DAY: i64 = 86_400;

/// Days since 1970-01-01 of a proleptic Gregorian date (Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let (month, day) = (i64::from(month), i64::from(day));
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Inverse of [`days_from_civil`].
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    // `month` is 1..=12 and `day` 1..=31 by construction.
    (year, month as u32, day as u32)
}

pub(crate) fn month_length(year: i64, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 31,
    }
}

/// `YYYY-MM-DD` of a real proleptic Gregorian day → `(year, month, day)`.
pub(crate) fn calendar_day(text: &str) -> Option<(i32, u32, u32)> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = text.get(range)?;
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let year = i32::try_from(year).ok()?;
    ((1..=12).contains(&month) && (1..=month_length(i64::from(year), month)).contains(&day))
        .then_some((year, month, day))
}

/// First instant (unix seconds) of the local calendar day `year-month-day`
/// in `zone`: the earliest instant whose local time is that day's 00:00,
/// or — when a transition skips local midnight — the transition itself.
/// Assumes, as every real zone does, at most one offset change within a
/// day either side of that midnight. `None` when the zone cannot give an
/// offset.
pub fn day_start(zone: &dyn ZoneRules, year: i32, month: u32, day: u32) -> Option<i64> {
    // Local midnight read as if it were UTC.
    let local = days_from_civil(i64::from(year), month, day) * DAY;
    let local_at =
        |utc: i64| -> Option<i64> { Some(utc + i64::from(zone.utc_offset_seconds(utc)?)) };
    // Every offset in force around that midnight gives a candidate instant;
    // one is real when that offset is in force at it.
    let mut candidates: Vec<i64> = Vec::with_capacity(3);
    for probe in [local - DAY, local, local + DAY] {
        let offset = i64::from(zone.utc_offset_seconds(probe)?);
        let instant = local - offset;
        if !candidates.contains(&instant) {
            candidates.push(instant);
        }
    }
    let mut real = Vec::with_capacity(candidates.len());
    for &instant in &candidates {
        if local_at(instant)? == local {
            real.push(instant);
        }
    }
    if let Some(first) = real.into_iter().min() {
        return Some(first);
    }
    // Midnight never happens (a forward jump over it): the day starts at the
    // first instant whose local time is past it — the transition. Search
    // between the candidates: before the earliest, local time is still the
    // previous day; at the latest, it is already this one.
    let mut low = *candidates.iter().min()?;
    let mut high = *candidates.iter().max()?;
    if local_at(low)? >= local || local_at(high)? < local {
        return None;
    }
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if local_at(middle)? >= local {
            high = middle;
        } else {
            low = middle;
        }
    }
    Some(high)
}

/// The cut-off `amount` `unit`s before `now` (see the module docs).
fn age_cutoff(now: i64, amount: u32, unit: FindAgeUnit) -> i64 {
    let amount = i64::from(amount);
    let seconds = |per: i64| now.saturating_sub(amount.saturating_mul(per));
    let months = match unit {
        FindAgeUnit::Hours => return seconds(3_600),
        FindAgeUnit::Days => return seconds(DAY),
        FindAgeUnit::Weeks => return seconds(7 * DAY),
        FindAgeUnit::Months => amount,
        FindAgeUnit::Years => amount * 12,
    };
    let (days, time_of_day) = (now.div_euclid(DAY), now.rem_euclid(DAY));
    let (year, month, day) = civil_from_days(days);
    let total = year * 12 + i64::from(month) - 1 - months;
    let (year, month) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
    let day = day.min(month_length(year, month));
    days_from_civil(year, month, day) * DAY + time_of_day
}

fn field_error(field: &str, reason: impl Into<String>) -> CoreError {
    CoreError::InvalidFindCriteria {
        field: field.to_owned(),
        problem: FindCriteriaProblem::InvalidValue,
        reason: reason.into(),
    }
}

/// Resolve a validated `modified` criterion at submission: ages against
/// `now` (unix seconds), calendar ranges in `zone` (see the module docs).
/// A range whose `timezone` is neither `local` nor `zone`'s identifier is
/// refused on `modified.timezone`.
pub fn resolve_modified(
    modified: &FindModified,
    now: i64,
    zone: &dyn ZoneRules,
) -> Result<ResolvedModified> {
    match modified {
        FindModified::Within { amount, unit } => Ok(ResolvedModified {
            after: Some(age_cutoff(now, *amount, *unit)),
            before: None,
            recorded: modified.clone(),
        }),
        FindModified::OlderThan { amount, unit } => Ok(ResolvedModified {
            after: None,
            before: Some(age_cutoff(now, *amount, *unit)),
            recorded: modified.clone(),
        }),
        FindModified::Range { from, to, timezone } => {
            let id = zone.id();
            let recorded_zone = if timezone == LOCAL_TIMEZONE {
                // An identifier the criteria could not carry back (past the
                // zone-name bound, or blank/control characters) is recorded
                // as `local`, which reopens the same zone on this machine.
                id.filter(|id| {
                    id.len() <= quickthorn_api::FIND_TIMEZONE_MAX_BYTES
                        && !id.trim().is_empty()
                        && !id.chars().any(char::is_control)
                })
                .unwrap_or_else(|| LOCAL_TIMEZONE.to_owned())
            } else if id.as_deref() == Some(timezone.as_str()) {
                timezone.clone()
            } else {
                let named = id.map_or_else(String::new, |id| format!(" or `{id}`"));
                return Err(field_error(
                    "modified.timezone",
                    format!(
                        "find takes day boundaries in this machine's local time zone; \
                         send `{LOCAL_TIMEZONE}`{named}"
                    ),
                ));
            };
            let boundary = |field: &str, text: &str, next_day: bool| -> Result<i64> {
                let (year, month, day) = calendar_day(text)
                    .ok_or_else(|| field_error(field, "not a YYYY-MM-DD date"))?;
                let (year, month, day) = if next_day {
                    let (y, m, d) =
                        civil_from_days(days_from_civil(i64::from(year), month, day) + 1);
                    (
                        i32::try_from(y).map_err(|_| field_error(field, "date out of range"))?,
                        m,
                        d,
                    )
                } else {
                    (year, month, day)
                };
                day_start(zone, year, month, day)
                    .ok_or_else(|| field_error(field, "the local time zone cannot place this day"))
            };
            Ok(ResolvedModified {
                after: from
                    .as_deref()
                    .map(|day| boundary("modified.from", day, false))
                    .transpose()?,
                before: to
                    .as_deref()
                    .map(|day| boundary("modified.to", day, true))
                    .transpose()?,
                recorded: FindModified::Range {
                    from: from.clone(),
                    to: to.clone(),
                    timezone: recorded_zone,
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two civil-day conversions invert each other across eras, leap
    /// days and the epoch.
    #[test]
    fn civil_day_conversions_round_trip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        for days in (-800_000..800_000).step_by(997) {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }
}
