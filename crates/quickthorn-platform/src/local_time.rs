//! The machine's local time zone: its identifier and its UTC offset at any
//! instant, straight from the OS — no bundled zone database.
//!
//! Callers: `quickthorn_core::OsLocalZone` (find's calendar date ranges resolve
//! local day boundaries through [`local_utc_offset_seconds`] and record
//! [`local_zone_id`]).
//!
//! - **Windows:** `GetDynamicTimeZoneInformation` names the zone (its
//!   registry key name, e.g. `Central Europe Standard Time`) and
//!   `SystemTimeToTzSpecificLocalTimeEx` converts a UTC instant with that
//!   zone's (dynamic, per-year) rules.
//! - **Unix:** `localtime_r`'s `tm_gmtoff` gives the offset (the C library
//!   reads `TZ` / `/etc/localtime`); the identifier is `TZ` when set,
//!   otherwise the zone name `/etc/localtime` links to below `zoneinfo/`,
//!   otherwise `/etc/timezone`, otherwise `localtime`.

/// Identifier of the machine's current local time zone, or `None` when the
/// OS does not report one.
pub fn local_zone_id() -> Option<String> {
    imp::zone_id()
}

/// Offset from UTC, in seconds east (UTC+1 → `3600`), of the machine's local
/// time zone at the instant `unix_seconds` — daylight saving included.
/// `None` when the OS cannot convert that instant.
pub fn local_utc_offset_seconds(unix_seconds: i64) -> Option<i32> {
    imp::offset_at(unix_seconds)
}

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{
        FileTimeToSystemTime, GetDynamicTimeZoneInformation, SystemTimeToFileTime,
        SystemTimeToTzSpecificLocalTimeEx, DYNAMIC_TIME_ZONE_INFORMATION,
    };

    /// `GetDynamicTimeZoneInformation`'s failure value.
    const TIME_ZONE_ID_INVALID: u32 = u32::MAX;
    /// 100 ns ticks between 1601-01-01 (FILETIME) and 1970-01-01.
    const EPOCH_TICKS: i64 = 116_444_736_000_000_000;
    const TICKS_PER_SECOND: i64 = 10_000_000;

    fn dynamic_zone() -> Option<DYNAMIC_TIME_ZONE_INFORMATION> {
        let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
        // SAFETY: `zone` is a valid, writable DYNAMIC_TIME_ZONE_INFORMATION.
        let result = unsafe { GetDynamicTimeZoneInformation(&mut zone) };
        (result != TIME_ZONE_ID_INVALID).then_some(zone)
    }

    fn wide(text: &[u16]) -> String {
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        String::from_utf16_lossy(&text[..end])
    }

    pub(super) fn zone_id() -> Option<String> {
        let zone = dynamic_zone()?;
        let key = wide(&zone.TimeZoneKeyName);
        let id = if key.trim().is_empty() {
            wide(&zone.StandardName)
        } else {
            key
        };
        (!id.trim().is_empty()).then_some(id)
    }

    fn to_filetime(ticks: i64) -> Option<FILETIME> {
        let ticks = u64::try_from(ticks).ok()?;
        Some(FILETIME {
            dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        })
    }

    fn ticks_of(time: &SYSTEMTIME) -> Option<i64> {
        let mut file = FILETIME::default();
        // SAFETY: both pointers are valid for the call.
        unsafe { SystemTimeToFileTime(time, &mut file) }.ok()?;
        i64::try_from((u64::from(file.dwHighDateTime) << 32) | u64::from(file.dwLowDateTime)).ok()
    }

    pub(super) fn offset_at(unix_seconds: i64) -> Option<i32> {
        let zone = dynamic_zone()?;
        let utc_ticks = unix_seconds
            .checked_mul(TICKS_PER_SECOND)?
            .checked_add(EPOCH_TICKS)?;
        let file = to_filetime(utc_ticks)?;
        let mut utc = SYSTEMTIME::default();
        // SAFETY: both pointers are valid for the call.
        unsafe { FileTimeToSystemTime(&file, &mut utc) }.ok()?;
        let mut local = SYSTEMTIME::default();
        // SAFETY: `zone`, `utc` and `local` are valid for the call.
        unsafe { SystemTimeToTzSpecificLocalTimeEx(Some(&zone), &utc, &mut local) }.ok()?;
        // Both SYSTEMTIMEs carry whole seconds of the same instant, so the
        // difference is the offset.
        let offset = (ticks_of(&local)? - ticks_of(&utc)?) / TICKS_PER_SECOND;
        i32::try_from(offset).ok()
    }
}

#[cfg(unix)]
mod imp {
    pub(super) fn zone_id() -> Option<String> {
        if let Ok(tz) = std::env::var("TZ") {
            let tz = tz.trim_start_matches(':').trim();
            if !tz.is_empty() {
                return Some(tz.to_owned());
            }
        }
        if let Ok(target) = std::fs::read_link("/etc/localtime") {
            let target = target.to_string_lossy().into_owned();
            if let Some((_, name)) = target.split_once("zoneinfo/") {
                if !name.is_empty() {
                    return Some(name.to_owned());
                }
            }
        }
        if let Ok(name) = std::fs::read_to_string("/etc/timezone") {
            let name = name.trim();
            if !name.is_empty() {
                return Some(name.to_owned());
            }
        }
        Some("localtime".to_owned())
    }

    pub(super) fn offset_at(unix_seconds: i64) -> Option<i32> {
        let time = libc::time_t::try_from(unix_seconds).ok()?;
        let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
        // SAFETY: `time` is a valid time_t and `tm` a writable tm buffer;
        // `localtime_r` is the reentrant variant.
        let result = unsafe { libc::localtime_r(&time, tm.as_mut_ptr()) };
        if result.is_null() {
            return None;
        }
        // SAFETY: `localtime_r` succeeded, so it filled `tm`.
        let tm = unsafe { tm.assume_init() };
        i32::try_from(tm.tm_gmtoff).ok()
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    pub(super) fn zone_id() -> Option<String> {
        None
    }

    pub(super) fn offset_at(_unix_seconds: i64) -> Option<i32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On this host the OS reports a zone and a plausible offset — for now,
    /// and for both halves of a year (either side of any DST change).
    #[test]
    fn the_host_reports_its_local_zone_and_offsets() {
        let id = local_zone_id();
        assert!(
            id.as_deref().is_some_and(|id| !id.trim().is_empty()),
            "{id:?}"
        );
        for instant in [0_i64, 1_768_478_400, 1_784_116_800] {
            let offset = local_utc_offset_seconds(instant);
            assert!(
                offset.is_some_and(|offset| offset.abs() <= 14 * 3_600 && offset % 60 == 0),
                "{instant}: {offset:?}"
            );
        }
    }
}
