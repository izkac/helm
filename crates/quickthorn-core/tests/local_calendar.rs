use quickthorn_core::{
    LocalCalendar, LocalDate, LocalDateError, OsLocalZone, SystemLocalCalendar, WallClock,
    ZoneRules,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

struct Clock {
    instant: i64,
    reads: AtomicUsize,
}
impl WallClock for Clock {
    fn now_unix_seconds(&self) -> i64 {
        self.instant + self.reads.fetch_add(1, Ordering::SeqCst) as i64
    }
}
struct Zone {
    offset: Option<i32>,
    instants: Mutex<Vec<i64>>,
    id_reads: AtomicUsize,
}
impl ZoneRules for Zone {
    fn id(&self) -> Option<String> {
        self.id_reads.fetch_add(1, Ordering::SeqCst);
        None
    }
    fn utc_offset_seconds(&self, instant: i64) -> Option<i32> {
        self.instants
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(instant);
        self.offset
    }
}
fn inputs(instant: i64, offset: Option<i32>) -> (SystemLocalCalendar, Arc<Clock>, Arc<Zone>) {
    let wall = Arc::new(Clock {
        instant,
        reads: AtomicUsize::new(0),
    });
    let zone = Arc::new(Zone {
        offset,
        instants: Mutex::new(Vec::new()),
        id_reads: AtomicUsize::new(0),
    });
    (
        SystemLocalCalendar::new(wall.clone(), zone.clone()),
        wall,
        zone,
    )
}

#[test]
fn one_instant_and_its_offset_cross_midnight_together() {
    let instant = -1;
    let (calendar, wall, zone) = inputs(instant, Some(0));
    assert_eq!(
        wall.reads.load(Ordering::SeqCst),
        0,
        "constructor must be lazy"
    );
    assert!(zone.instants.lock().unwrap().is_empty());
    assert_eq!(calendar.snapshot(), LocalDate::new(1969, 12, 31));
    assert_eq!(wall.reads.load(Ordering::SeqCst), 1);
    assert_eq!(*zone.instants.lock().unwrap(), vec![instant]);
    assert_eq!(calendar.snapshot(), LocalDate::new(1970, 1, 1));
    assert_eq!(wall.reads.load(Ordering::SeqCst), 2);
    assert_eq!(*zone.instants.lock().unwrap(), vec![instant, instant + 1]);
    assert_eq!(zone.id_reads.load(Ordering::SeqCst), 0);
}

#[test]
fn positive_and_negative_offsets_use_the_local_day() {
    for (instant, offset, expected) in [
        (-3600, 10 * 3600, LocalDate::new(1970, 1, 1)),
        (3600, -10 * 3600, LocalDate::new(1969, 12, 31)),
        (951_782_400, 0, LocalDate::new(2000, 2, 29)),
    ] {
        assert_eq!(inputs(instant, Some(offset)).0.snapshot(), expected);
    }
}

#[test]
fn unavailable_offset_never_falls_back_to_utc() {
    let (calendar, wall, zone) = inputs(0, None);
    assert_eq!(calendar.snapshot(), Err(LocalDateError::Unavailable));
    assert_eq!(wall.reads.load(Ordering::SeqCst), 1);
    assert_eq!(*zone.instants.lock().unwrap(), vec![0]);
}

#[test]
fn overflow_and_unrepresentable_years_are_typed_errors() {
    for (instant, offset) in [
        (i64::MAX, 1),
        (i64::MIN, -1),
        (i64::MAX, 0),
        (i64::MIN, 0),
        (-62_167_219_201, 0),
        (253_402_300_800, 0),
    ] {
        assert_eq!(
            inputs(instant, Some(offset)).0.snapshot(),
            Err(LocalDateError::Unavailable)
        );
    }
    assert_eq!(
        inputs(-62_167_219_200, Some(0)).0.snapshot(),
        LocalDate::new(0, 1, 1)
    );
    assert_eq!(
        inputs(253_402_300_799, Some(0)).0.snapshot(),
        LocalDate::new(9999, 12, 31)
    );
}

#[test]
fn injected_dates_are_checked_gregorian_dates() {
    for (year, month, day) in [
        (1900, 2, 29),
        (2000, 2, 30),
        (2026, 4, 31),
        (2026, 0, 1),
        (2026, 13, 1),
        (2026, 1, 0),
        (10000, 1, 1),
    ] {
        assert_eq!(
            LocalDate::new(year, month, day),
            Err(LocalDateError::Unavailable)
        );
    }
    let leap = LocalDate::new(2000, 2, 29).unwrap();
    assert_eq!((leap.year(), leap.month(), leap.day()), (2000, 2, 29));
}

#[cfg(unix)]
#[test]
fn unix_tz_local_day_differs_from_utc_in_an_isolated_child() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "local_calendar::unix_tz_child"])
        .env("QUICKTHORN_LOCAL_CALENDAR_CHILD", "1")
        .env("TZ", "XXX-10")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[test]
fn unix_tz_child() {
    if std::env::var_os("QUICKTHORN_LOCAL_CALENDAR_CHILD").is_none() {
        return;
    }
    let wall = Arc::new(Clock {
        instant: -3600,
        reads: AtomicUsize::new(0),
    });
    let calendar = SystemLocalCalendar::new(wall.clone(), Arc::new(OsLocalZone));
    let local = calendar.snapshot().unwrap();
    assert_eq!(local, LocalDate::new(1970, 1, 1).unwrap());
    assert_ne!(
        local,
        LocalDate::new(1969, 12, 31).unwrap(),
        "UTC is still the preceding day"
    );
    assert_eq!(wall.reads.load(Ordering::SeqCst), 1);
}

#[cfg(windows)]
#[test]
fn windows_native_calendar_returns_a_valid_date() {
    let date = SystemLocalCalendar::default().snapshot().unwrap();
    assert_eq!(
        LocalDate::new(date.year(), date.month(), date.day()),
        Ok(date)
    );
    assert!((1970..=9999).contains(&date.year()));
    let _ = OsLocalZone;
}
