//! One checked local calendar snapshot per explicit resolution. Reuses Find's
//! wall-clock, zone rules and Gregorian conversion without a second OS clock.
use std::sync::Arc;

use crate::clock::{SystemWallClock, WallClock};
use crate::find::{civil_from_days, month_length, OsLocalZone, ZoneRules};

/// A real Gregorian date with a four-digit year, including year 0000.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDate {
    year: u16,
    month: u8,
    day: u8,
}

impl LocalDate {
    /// Validate injected dates as well as native snapshots.
    pub fn new(year: u16, month: u8, day: u8) -> Result<Self, LocalDateError> {
        if year > 9999
            || !(1..=12).contains(&month)
            || day == 0
            || u32::from(day) > month_length(i64::from(year), u32::from(month))
        {
            return Err(LocalDateError::Unavailable);
        }
        Ok(Self { year, month, day })
    }

    pub fn year(self) -> u16 {
        self.year
    }
    pub fn month(self) -> u8 {
        self.month
    }
    pub fn day(self) -> u8 {
        self.day
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LocalDateError {
    #[error("local calendar date is unavailable")]
    Unavailable,
}

/// Injectable date boundary. Snapshot once and retain it for the whole request.
pub trait LocalCalendar: Send + Sync {
    fn snapshot(&self) -> Result<LocalDate, LocalDateError>;
}

/// Native defaults are lazy: only `snapshot` reads a clock or asks the OS.
pub struct SystemLocalCalendar {
    wall: Arc<dyn WallClock>,
    zone: Arc<dyn ZoneRules>,
}

impl Default for SystemLocalCalendar {
    fn default() -> Self {
        Self::new(Arc::new(SystemWallClock), Arc::new(OsLocalZone))
    }
}

impl SystemLocalCalendar {
    pub fn new(wall: Arc<dyn WallClock>, zone: Arc<dyn ZoneRules>) -> Self {
        Self { wall, zone }
    }
}

impl LocalCalendar for SystemLocalCalendar {
    fn snapshot(&self) -> Result<LocalDate, LocalDateError> {
        let unavailable = LocalDateError::Unavailable;
        let instant = self.wall.now_unix_seconds();
        let offset = self.zone.utc_offset_seconds(instant).ok_or(unavailable)?;
        let local = instant.checked_add(i64::from(offset)).ok_or(unavailable)?;
        // Dividing seconds first bounds the day number to +/- 107 trillion,
        // so every intermediate in Find's existing Gregorian helper fits i64.
        // Euclidean division keeps pre-epoch instants on the preceding day.
        let (year, month, day) = civil_from_days(local.div_euclid(86_400));
        LocalDate::new(
            u16::try_from(year).map_err(|_| unavailable)?,
            u8::try_from(month).map_err(|_| unavailable)?,
            u8::try_from(day).map_err(|_| unavailable)?,
        )
    }
}
