//! Dates, sizes and unknown metadata (change `workspace-find-redesign`,
//! task 6.5; `find-files` "Search scope and criteria are explicit shared
//! state": relative dates resolve once at submission, calendar ranges
//! include the last day through the recorded zone's next-day boundary,
//! missing metadata is reported as skipped).
//!
//! Time is always controlled: a stepped wall clock
//! ([`LocalTestWallClock`]) and zones given as explicit offset rules
//! ([`RuleZone`]) are injected into the workspace — this test machine's
//! own zone cannot be forced, so DST boundary math is proven through the
//! injected rules, and one test ([`the_os_local_zone_resolves_day_starts_on_this_host`])
//! proves the OS-backed zone works on the host. Every expected instant is
//! computed here from the rules by [`utc`] (an independent day count), and
//! every expected hit set from the fixture.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Arc;

use quickthorn_api::FindModified;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, Metadata, ReadHandle, VPath, VfsProvider, WatchStream,
};
use serde_json::{json, Value};

use super::roots_tests::Wire;
use super::{day_start, resolve_modified, OsLocalZone, ZoneRules};
use crate::clock::test_support::LocalTestWallClock;

// ---------------------------------------------------------------- time ---

fn leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn month_days(year: i64, month: u32) -> i64 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if leap(year) => 29,
        2 => 28,
        _ => 31,
    }
}

/// Unix seconds of a UTC civil time (years ≥ 1970), by counting days.
fn utc(year: i64, month: u32, day: u32, hour: i64, minute: i64, second: i64) -> i64 {
    let mut days = 0;
    for y in 1970..year {
        days += if leap(y) { 366 } else { 365 };
    }
    for m in 1..month {
        days += month_days(year, m);
    }
    days += i64::from(day) - 1;
    days * 86_400 + hour * 3_600 + minute * 60 + second
}

const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;

/// A zone as explicit rules: `initial` offset, then `(utc instant, offset
/// from then on)` transitions in order.
struct RuleZone {
    id: &'static str,
    initial: i32,
    transitions: Vec<(i64, i32)>,
}

impl ZoneRules for RuleZone {
    fn id(&self) -> Option<String> {
        Some(self.id.to_owned())
    }

    fn utc_offset_seconds(&self, utc: i64) -> Option<i32> {
        Some(
            self.transitions
                .iter()
                .take_while(|(at, _)| *at <= utc)
                .last()
                .map_or(self.initial, |(_, offset)| *offset),
        )
    }
}

/// Central-European rules for 2026: +1h, +2h from 29 March 01:00 UTC to
/// 25 October 01:00 UTC.
fn europe() -> RuleZone {
    RuleZone {
        id: "Test/Europe",
        initial: 3_600,
        transitions: vec![
            (utc(2026, 3, 29, 1, 0, 0), 7_200),
            (utc(2026, 10, 25, 1, 0, 0), 3_600),
        ],
    }
}

/// Local midnight as if it were UTC, minus the offset in force: the instant
/// a day starts when that offset is valid at it.
fn local_midnight(year: i64, month: u32, day: u32, offset: i32) -> i64 {
    utc(year, month, day, 0, 0, 0) - i64::from(offset)
}

// -------------------------------------------------- day-boundary math ---

#[test]
fn dst_days_are_23_and_25_hours_long() {
    let zone = europe();
    let spring = day_start(&zone, 2026, 3, 29).expect("day start");
    let after_spring = day_start(&zone, 2026, 3, 30).expect("day start");
    // Midnight before the change is +1h, the next midnight +2h.
    assert_eq!(spring, local_midnight(2026, 3, 29, 3_600));
    assert_eq!(after_spring, local_midnight(2026, 3, 30, 7_200));
    assert_eq!(after_spring - spring, 23 * HOUR);

    let autumn = day_start(&zone, 2026, 10, 25).expect("day start");
    let after_autumn = day_start(&zone, 2026, 10, 26).expect("day start");
    assert_eq!(autumn, local_midnight(2026, 10, 25, 7_200));
    assert_eq!(after_autumn, local_midnight(2026, 10, 26, 3_600));
    assert_eq!(after_autumn - autumn, 25 * HOUR);

    // An ordinary day is 24 hours.
    let june = day_start(&zone, 2026, 6, 1).expect("day start");
    assert_eq!(day_start(&zone, 2026, 6, 2).expect("day start") - june, DAY);
}

#[test]
fn a_midnight_skipped_by_a_transition_starts_the_day_at_the_transition() {
    // −4h, then −3h from 6 September 04:00 UTC: local 00:00 jumps to 01:00.
    let transition = utc(2026, 9, 6, 4, 0, 0);
    let zone = RuleZone {
        id: "Test/Gap",
        initial: -4 * 3_600,
        transitions: vec![(transition, -3 * 3_600)],
    };
    assert_eq!(day_start(&zone, 2026, 9, 6), Some(transition));
    assert_eq!(
        day_start(&zone, 2026, 9, 5),
        Some(local_midnight(2026, 9, 5, -4 * 3_600))
    );
}

#[test]
fn a_repeated_midnight_starts_the_day_at_its_first_occurrence() {
    // −3h, then −4h from 5 April 04:00 UTC: local 01:00 falls back to 00:00,
    // so 00:00 on 5 April happens twice.
    let zone = RuleZone {
        id: "Test/Overlap",
        initial: -3 * 3_600,
        transitions: vec![(utc(2026, 4, 5, 4, 0, 0), -4 * 3_600)],
    };
    assert_eq!(
        day_start(&zone, 2026, 4, 5),
        Some(local_midnight(2026, 4, 5, -3 * 3_600))
    );
    assert_eq!(
        day_start(&zone, 2026, 4, 6),
        Some(local_midnight(2026, 4, 6, -4 * 3_600))
    );
}

#[test]
fn ages_resolve_against_the_given_now() {
    let zone = europe();
    let resolve = |modified: Value, now: i64| {
        let modified: FindModified = serde_json::from_value(modified).expect("modified");
        let resolved = resolve_modified(&modified, now, &zone).expect("resolves");
        (resolved.after, resolved.before)
    };
    let now = utc(2026, 3, 31, 12, 0, 0);
    assert_eq!(
        resolve(
            json!({ "kind": "within", "amount": 3, "unit": "days" }),
            now
        ),
        (Some(now - 3 * DAY), None),
        "days are 86 400 s (the legacy conversion)"
    );
    assert_eq!(
        resolve(
            json!({ "kind": "older_than", "amount": 2, "unit": "weeks" }),
            now
        ),
        (None, Some(now - 14 * DAY))
    );
    assert_eq!(
        resolve(
            json!({ "kind": "within", "amount": 5, "unit": "hours" }),
            now
        ),
        (Some(now - 5 * HOUR), None)
    );
    assert_eq!(
        resolve(
            json!({ "kind": "within", "amount": 1, "unit": "months" }),
            now
        ),
        (Some(utc(2026, 2, 28, 12, 0, 0)), None),
        "a month back from 31 March clamps to the end of February"
    );
    assert_eq!(
        resolve(
            json!({ "kind": "older_than", "amount": 1, "unit": "years" }),
            utc(2028, 2, 29, 6, 0, 0)
        ),
        (None, Some(utc(2027, 2, 28, 6, 0, 0)))
    );
}

/// The one OS-backed test: on this host, the local zone has an identifier,
/// and every day start it resolves is a local midnight whose day is 23 to
/// 25 hours long.
#[test]
fn the_os_local_zone_resolves_day_starts_on_this_host() {
    let zone = OsLocalZone;
    let id = zone.id().expect("the host reports its local zone");
    assert!(!id.trim().is_empty());
    // Every first-of-month in 2026 (covers both DST changes, if any).
    for month in 1..=12 {
        let start = day_start(&zone, 2026, month, 1).expect("day start");
        let offset = i64::from(zone.utc_offset_seconds(start).expect("offset"));
        assert!(offset.abs() <= 14 * HOUR, "{offset}");
        assert_eq!(
            start + offset,
            utc(2026, month, 1, 0, 0, 0),
            "day start of 2026-{month:02}-01 is local midnight in {id}"
        );
        let next = day_start(&zone, 2026, month, 2).expect("day start");
        assert!((23 * HOUR..=25 * HOUR).contains(&(next - start)));
    }
}

// ------------------------------------------------------------ the wire ---

/// A [`FakeVfs`] whose entries report the modified times in `mtimes`
/// (keyed by full path; absent = unknown, as FakeVfs itself reports).
struct DatedVfs {
    inner: FakeVfs,
    mtimes: BTreeMap<String, i64>,
}

impl DatedVfs {
    fn with(&self, dir: &VPath, mut metadata: Metadata, name: &str) -> Metadata {
        let path = if dir.segments().is_empty() {
            format!("/{name}")
        } else {
            format!("{}/{name}", dir.display())
        };
        metadata.mtime = self.mtimes.get(&path).copied();
        metadata
    }
}

impl VfsProvider for DatedVfs {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        let entries: Vec<_> = self
            .inner
            .list(path, opts)?
            .collect::<quickthorn_vfs::Result<Vec<_>>>()?
            .into_iter()
            .map(|mut entry| {
                entry.metadata = self.with(path, entry.metadata.clone(), &entry.name.display());
                entry
            })
            .collect();
        Ok(ListingStream::from_entries(entries))
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.inner.read(path)
    }
    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<WatchStream> {
        self.inner.watch(path)
    }
}

const DIR: &str = "/d";

/// A workspace over `(name, size, mtime)` files in [`DIR`], with the
/// controlled wall clock at `now` and `zone` injected.
fn dated_wire(
    files: &[(&str, u64, Option<i64>)],
    now: i64,
    zone: RuleZone,
) -> (Wire, LocalTestWallClock) {
    let mut builder = FakeVfs::builder().dir("/").dir(DIR);
    let mut mtimes = BTreeMap::new();
    for (name, size, mtime) in files {
        let path = format!("{DIR}/{name}");
        builder = builder.file(&path, *size);
        if let Some(mtime) = mtime {
            mtimes.insert(path, *mtime);
        }
    }
    let vfs = DatedVfs {
        inner: builder.build(),
        mtimes,
    };
    let mut wire = Wire::new(
        vec![("/", Arc::new(vfs) as Arc<dyn VfsProvider + Send + Sync>)],
        DIR,
        DIR,
    );
    let clock = LocalTestWallClock::at(now);
    wire.ws
        .set_find_time(Arc::new(clock.clone()), Arc::new(zone));
    (wire, clock)
}

fn names(hits: Vec<String>) -> Vec<String> {
    let mut names: Vec<String> = hits
        .into_iter()
        .map(|hit| hit.rsplit('/').next().expect("name").to_owned())
        .collect();
    names.sort();
    names
}

/// The files whose mtime lies in `[from, to)` (either bound optional).
fn in_window(
    files: &[(&str, u64, Option<i64>)],
    from: Option<i64>,
    to: Option<i64>,
) -> Vec<String> {
    let mut names: Vec<String> = files
        .iter()
        .filter(|(_, _, mtime)| {
            mtime.is_some_and(|mtime| {
                from.is_none_or(|from| mtime >= from) && to.is_none_or(|to| mtime < to)
            })
        })
        .map(|(name, _, _)| (*name).to_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_calendar_range_takes_whole_local_days_across_dst_and_records_the_zone() {
    let spring = local_midnight(2026, 3, 29, 3_600);
    let spring_end = local_midnight(2026, 3, 30, 7_200);
    let autumn = local_midnight(2026, 10, 25, 7_200);
    let autumn_end = local_midnight(2026, 10, 26, 3_600);
    let files = [
        ("before.txt", 1, Some(spring - 1)),
        ("first.txt", 1, Some(spring)),
        ("last.txt", 1, Some(spring_end - 1)),
        ("next.txt", 1, Some(spring_end)),
        // Inside a naive 24-hour day, outside the real 23-hour one.
        ("naive.txt", 1, Some(spring + DAY - 1)),
        ("autumn-first.txt", 1, Some(autumn)),
        // Inside the real 25-hour day, outside a naive 24-hour one.
        ("autumn-late.txt", 1, Some(autumn + DAY + HOUR / 2)),
        ("autumn-next.txt", 1, Some(autumn_end)),
    ];
    let (mut wire, _clock) = dated_wire(&files, utc(2026, 11, 1, 0, 0, 0), europe());

    let (hits, status) = wire.search(json!({
        "modified": { "kind": "range", "from": "2026-03-29", "to": "2026-03-29", "timezone": "local" },
    }));
    assert_eq!(
        names(hits),
        in_window(&files, Some(spring), Some(spring_end))
    );
    assert!(!in_window(&files, Some(spring), Some(spring + DAY)).is_empty());
    assert_eq!(
        status["query"]["modified"],
        json!({ "kind": "range", "from": "2026-03-29", "to": "2026-03-29", "timezone": "Test/Europe" }),
        "the local zone's identifier is recorded"
    );

    // Resubmitting the recorded zone is the same search.
    let (hits, _) = wire.search(json!({
        "modified": { "kind": "range", "from": "2026-10-25", "to": "2026-10-25", "timezone": "Test/Europe" },
    }));
    assert_eq!(
        names(hits),
        in_window(&files, Some(autumn), Some(autumn_end))
    );
    assert!(
        in_window(&files, Some(autumn), Some(autumn_end)).contains(&"autumn-late.txt".to_owned())
    );

    // Open-ended ranges.
    let (hits, _) = wire.search(json!({
        "modified": { "kind": "range", "to": "2026-03-29", "timezone": "local" },
    }));
    assert_eq!(names(hits), in_window(&files, None, Some(spring_end)));
    let (hits, _) = wire.search(json!({
        "modified": { "kind": "range", "from": "2026-10-25", "timezone": "local" },
    }));
    assert_eq!(names(hits), in_window(&files, Some(autumn), None));

    // Another zone than the local one is refused on its own field.
    assert_eq!(
        wire.refusal(json!({
            "modified": { "kind": "range", "from": "2026-03-29", "timezone": "Europe/Paris" },
        })),
        json!({
            "InvalidFindCriteria": {
                "field": "modified.timezone",
                "problem": { "kind": "invalid_value" },
            }
        })
    );
}

#[test]
fn ages_split_at_the_cutoff_resolved_from_the_controlled_clock_at_submission() {
    let now = utc(2021, 6, 15, 12, 0, 0);
    let cutoff = now - 3 * DAY;
    let files = [
        ("older.txt", 1, Some(cutoff - 1)),
        ("edge.txt", 1, Some(cutoff)),
        ("newer.txt", 1, Some(cutoff + 1)),
        ("recent.txt", 1, Some(now - HOUR)),
    ];
    let (mut wire, clock) = dated_wire(&files, now, europe());
    let within = json!({ "modified": { "kind": "within", "amount": 3, "unit": "days" } });
    let older = json!({ "modified": { "kind": "older_than", "amount": 3, "unit": "days" } });

    assert_eq!(
        names(wire.search(within.clone()).0),
        in_window(&files, Some(cutoff), None)
    );
    assert_eq!(
        names(wire.search(older.clone()).0),
        in_window(&files, None, Some(cutoff))
    );
    assert_eq!(
        names(
            wire.search(json!({ "modified": { "kind": "within", "amount": 2, "unit": "hours" } }))
                .0
        ),
        in_window(&files, Some(now - 2 * HOUR), None)
    );

    // A later submission resolves against the clock as it is then.
    clock.advance(DAY);
    let later = in_window(&files, Some(cutoff + DAY), None);
    assert_eq!(names(wire.search(within).0), later);
    assert_ne!(
        later,
        in_window(&files, Some(cutoff), None),
        "fixture sanity"
    );
}

#[test]
fn an_unknown_modified_time_is_skipped_and_counted_never_matched() {
    let now = utc(2021, 6, 15, 12, 0, 0);
    let files = [
        ("dated.txt", 1, Some(now - HOUR)),
        ("undated.txt", 1, None),
        ("also-undated.txt", 1, None),
        ("undated.log", 1, None),
    ];
    let (mut wire, _clock) = dated_wire(&files, now, europe());
    let (hits, status) = wire.search(json!({
        "name": "*.txt",
        "modified": { "kind": "within", "amount": 1, "unit": "days" },
    }));
    assert_eq!(names(hits), vec!["dated.txt".to_owned()]);
    // Only entries every other criterion kept are skipped for the date.
    let skipped = files
        .iter()
        .filter(|(name, _, mtime)| name.ends_with(".txt") && mtime.is_none())
        .count() as u64;
    assert_eq!(
        status["coverage"]["skipped_unknown_metadata"], skipped,
        "{status}"
    );

    // Without a date criterion nothing is skipped.
    let (hits, status) = wire.search(json!({ "name": "*.txt" }));
    assert_eq!(hits.len(), 3);
    assert_eq!(status["coverage"]["skipped_unknown_metadata"], 0);
}

#[test]
fn size_bounds_are_inclusive_at_both_ends() {
    let files = [
        ("s9.bin", 9, None),
        ("s10.bin", 10, None),
        ("s15.bin", 15, None),
        ("s20.bin", 20, None),
        ("s21.bin", 21, None),
    ];
    let (mut wire, _clock) = dated_wire(&files, utc(2021, 1, 1, 0, 0, 0), europe());
    let (min, max) = (10, 20);
    let mut expected: Vec<String> = files
        .iter()
        .filter(|(_, size, _)| (min..=max).contains(size))
        .map(|(name, _, _)| (*name).to_owned())
        .collect();
    expected.sort();
    assert_eq!(
        names(wire.search(json!({ "size_min": min, "size_max": max })).0),
        expected
    );
}

/// Whatever the OS names the local zone — a POSIX `TZ` rule with commas
/// and slashes, or a name past the zone-name bound — the query the search
/// records reopens it: resubmitted as recorded, it is accepted and finds the
/// same entries.
#[test]
fn the_recorded_local_zone_always_reopens_the_search() {
    let day = local_midnight(2026, 3, 30, 7_200);
    let files = [
        ("in.txt", 1, Some(day + HOUR)),
        ("out.txt", 1, Some(day - HOUR)),
    ];
    let long_name: &'static str = Box::leak(format!("Zone/{}", "x".repeat(80)).into_boxed_str());
    for id in ["CET-1CEST,M3.5.0,M10.5.0/3", "<+0330>-3:30", long_name] {
        let zone = RuleZone { id, ..europe() };
        let (mut wire, _clock) = dated_wire(&files, utc(2026, 11, 1, 0, 0, 0), zone);
        let (first, status) = wire.search(json!({
            "modified": { "kind": "range", "from": "2026-03-30", "to": "2026-03-30", "timezone": "local" },
        }));
        assert_eq!(names(first.clone()), vec!["in.txt".to_owned()], "{id}");
        let recorded = status["query"]["modified"].clone();
        let reopened = wire
            .exec("find.start", json!({ "modified": recorded }))
            .map(|_| ())
            .map_err(|err| err.kind);
        assert_eq!(reopened, Ok(()), "{id}: recorded {recorded} must reopen");
        wire.wait();
        assert_eq!(names(wire.hits()), names(first), "{id}");
    }
}
