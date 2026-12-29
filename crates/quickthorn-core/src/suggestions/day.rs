//! UTC day numbers and proleptic Gregorian conversion.
//!
//! A day number is days since 1970-01-01. Production reads [`SystemWallClock`];
//! tests pass [`FixedUtcDay`]. The civil conversion is Howard Hinnant's
//! `civil_from_days` / `days_from_civil`, so this crate does not take a date
//! library.

use crate::clock::{SystemWallClock, WallClock};

use super::SuggestionDay;

/// Yields today's UTC day number.
pub trait UtcDaySource: Send + Sync {
    fn utc_day(&self) -> i64;
}

/// Today's UTC day from [`std::time::SystemTime`], via [`SystemWallClock`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemUtcDaySource;

impl UtcDaySource for SystemUtcDaySource {
    fn utc_day(&self) -> i64 {
        SystemWallClock.now_unix_seconds().div_euclid(86_400)
    }
}

/// A day number chosen by the caller. Tests use this instead of the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedUtcDay(pub i64);

impl UtcDaySource for FixedUtcDay {
    fn utc_day(&self) -> i64 {
        self.0
    }
}

impl SuggestionDay {
    /// The civil date of a UTC day number, when the year fits in `u16`.
    pub fn from_utc_day(day: i64) -> Option<Self> {
        let (year, month, day_of_month) = civil_from_days(day);
        Some(Self {
            year: u16::try_from(year).ok()?,
            month: u8::try_from(month).ok()?,
            day: u8::try_from(day_of_month).ok()?,
        })
    }

    /// Days since 1970-01-01, or `None` when this is not a real calendar day.
    pub fn to_utc_day(self) -> Option<i64> {
        let year = i64::from(self.year);
        let month = u32::from(self.month);
        let day = u32::from(self.day);
        if !is_valid_civil(year, month, day) {
            return None;
        }
        Some(days_from_civil(year, month, day))
    }
}

fn is_valid_civil(year: i64, month: u32, day: u32) -> bool {
    (1..=12).contains(&month) && (1..=month_length(year, month)).contains(&day)
}

fn month_length(year: i64, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 31,
    }
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let (month, day) = (i64::from(month), i64::from(day));
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Inverse of [`days_from_civil`]. `month` is 1..=12 and `day` is 1..=31.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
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
    (year, month as u32, day as u32)
}
