//! Day headings for the TUI History list (quickthorn-tui spec "TUI History can be
//! filtered, grouped by day and acted on"), with the desktop's label rules
//! (`apps/quickthorn-desktop/frontend/src/queue/historyGroups.ts`): "Today",
//! "Yesterday", the weekday for the rest of the last seven days, then the day
//! and month, with the year added for other years; jobs without a finish time
//! go under "Time unknown".
//!
//! Pure: finish times in window order in, headings and row indexes out. Days
//! are local calendar days; the caller passes "now" and the zone's UTC offset
//! at an instant, so tests pin both. The TUI pages History, so grouping follows
//! the window order and a page that starts inside a day does not repeat that
//! day's heading: the caller passes the finish time of the job just above the
//! page.

/// One drawn line of the History list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HistoryLine {
    /// A day heading; never selectable.
    Heading(String),
    /// The job at this index of the page.
    Job(usize),
}

/// Headings and rows for one History page.
///
/// `previous` is `None` on the first page and otherwise the finish time of the
/// job just above the page (itself `None` when that job has no time).
/// `utc_offset` answers the local zone's offset in seconds at a Unix second.
pub(crate) fn history_lines(
    previous: Option<Option<u64>>,
    finishes: &[Option<u64>],
    now_ms: i64,
    utc_offset: &dyn Fn(i64) -> i32,
) -> Vec<HistoryLine> {
    let day_of = |finish: Option<u64>| {
        finish.map(|ms| local_day(i64::try_from(ms).unwrap_or(i64::MAX), utc_offset))
    };
    let today = local_day(now_ms, utc_offset);
    let mut current = previous.map(day_of);
    let mut lines = Vec::with_capacity(finishes.len() + 2);
    for (index, finish) in finishes.iter().enumerate() {
        let day = day_of(*finish);
        if current != Some(day) {
            lines.push(HistoryLine::Heading(day.map_or_else(
                || "Time unknown".to_string(),
                |day| heading(day, today),
            )));
            current = Some(day);
        }
        lines.push(HistoryLine::Job(index));
    }
    lines
}

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Today, yesterday and five more days are named by weekday; older days by date.
const WEEKDAY_DAYS: i64 = 7;

/// The local calendar day of `ms`, counted in days since 1970-01-01.
fn local_day(ms: i64, utc_offset: &dyn Fn(i64) -> i32) -> i64 {
    let secs = ms.div_euclid(1_000);
    secs.saturating_add(i64::from(utc_offset(secs)))
        .div_euclid(86_400)
}

/// Gregorian (year, month 1..=12, day) of days since 1970-01-01.
fn civil(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

fn heading(day: i64, today: i64) -> String {
    let (year, month, date) = civil(day);
    let weekday = usize::try_from((day + 4).rem_euclid(7))
        .ok()
        .and_then(|index| WEEKDAYS.get(index))
        .copied()
        .unwrap_or_default();
    let month = usize::try_from(month - 1)
        .ok()
        .and_then(|index| MONTHS.get(index))
        .copied()
        .unwrap_or_default();
    let mut day_month = format!("{date} {month}");
    if year != civil(today).0 {
        day_month.push_str(&format!(" {year}"));
    }
    match today - day {
        0 => format!("Today · {weekday} {day_month}"),
        1 => format!("Yesterday · {weekday} {day_month}"),
        age if age > 1 && age < WEEKDAY_DAYS => format!("{weekday} · {day_month}"),
        _ => day_month,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    /// Unix milliseconds of a UTC civil date and hour.
    fn utc(year: i64, month: i64, day: i64, hour: i64) -> i64 {
        let y = if month <= 2 { year - 1 } else { year };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        days * 24 * HOUR + hour * HOUR
    }

    fn at(ms: i64) -> Option<u64> {
        Some(u64::try_from(ms).expect("after the epoch"))
    }

    fn utc_zone(_: i64) -> i32 {
        0
    }

    fn headings(lines: &[HistoryLine]) -> Vec<String> {
        lines
            .iter()
            .filter_map(|line| match line {
                HistoryLine::Heading(label) => Some(label.clone()),
                HistoryLine::Job(_) => None,
            })
            .collect()
    }

    fn h(label: &str) -> HistoryLine {
        HistoryLine::Heading(label.to_string())
    }

    #[test]
    fn history_view_headings_today_yesterday_and_weekday_newest_first() {
        // Sunday 6 December 2026, 15:00.
        let now = utc(2026, 12, 6, 15);
        let finishes = [
            at(utc(2026, 12, 6, 14)),
            at(utc(2026, 12, 6, 9)),
            at(utc(2026, 12, 5, 20)),
            at(utc(2026, 12, 1, 8)),
        ];

        let lines = history_lines(None, &finishes, now, &utc_zone);

        assert_eq!(
            lines,
            vec![
                h("Today · Sunday 6 December"),
                HistoryLine::Job(0),
                HistoryLine::Job(1),
                h("Yesterday · Saturday 5 December"),
                HistoryLine::Job(2),
                h("Tuesday · 1 December"),
                HistoryLine::Job(3),
            ]
        );
    }

    #[test]
    fn history_view_heading_weekday_up_to_six_days_then_day_and_month() {
        let now = utc(2026, 12, 6, 15);
        let finishes = [at(utc(2026, 11, 30, 23)), at(utc(2026, 11, 29, 12))];

        assert_eq!(
            headings(&history_lines(None, &finishes, now, &utc_zone)),
            ["Monday · 30 November", "29 November"]
        );
    }

    #[test]
    fn history_view_heading_adds_the_year_for_other_years() {
        // Saturday 2 January 2027.
        let now = utc(2027, 1, 2, 10);
        let finishes = [
            at(utc(2027, 1, 1, 0)),
            at(utc(2026, 12, 31, 23)),
            at(utc(2026, 12, 20, 12)),
            at(utc(2025, 12, 28, 12)),
        ];

        assert_eq!(
            headings(&history_lines(None, &finishes, now, &utc_zone)),
            [
                "Yesterday · Friday 1 January",
                "Thursday · 31 December 2026",
                "20 December 2026",
                "28 December 2025",
            ]
        );
    }

    #[test]
    fn history_view_heading_uses_the_local_day_at_each_instant() {
        // UTC+1 in winter, UTC+2 from 29 March 2026 01:00 UTC (spring forward).
        let zone = |unix_secs: i64| {
            if unix_secs >= utc(2026, 3, 29, 1) / 1000 {
                7_200
            } else {
                3_600
            }
        };
        let now = utc(2026, 3, 29, 10);
        let finishes = [
            // 01:30 UTC is 03:30 local after the change: still Sunday.
            at(utc(2026, 3, 29, 1) + HOUR / 2),
            // 23:30 UTC on Saturday is 00:30 local on Sunday.
            at(utc(2026, 3, 28, 23) + HOUR / 2),
            // 22:30 UTC on Saturday is 23:30 local on Saturday.
            at(utc(2026, 3, 28, 22) + HOUR / 2),
        ];

        assert_eq!(
            history_lines(None, &finishes, now, &zone),
            vec![
                h("Today · Sunday 29 March"),
                HistoryLine::Job(0),
                HistoryLine::Job(1),
                h("Yesterday · Saturday 28 March"),
                HistoryLine::Job(2),
            ]
        );
    }

    #[test]
    fn history_view_rows_without_a_time_go_under_time_unknown() {
        let now = utc(2026, 12, 6, 15);
        let finishes = [at(utc(2026, 12, 6, 14)), None, None];

        assert_eq!(
            history_lines(None, &finishes, now, &utc_zone),
            vec![
                h("Today · Sunday 6 December"),
                HistoryLine::Job(0),
                h("Time unknown"),
                HistoryLine::Job(1),
                HistoryLine::Job(2),
            ]
        );
    }

    #[test]
    fn history_view_a_page_inside_a_day_does_not_repeat_its_heading() {
        let now = utc(2026, 12, 6, 15);
        let today = at(utc(2026, 12, 6, 14));
        let finishes = [at(utc(2026, 12, 6, 9)), at(utc(2026, 12, 5, 20))];

        assert_eq!(
            history_lines(Some(today), &finishes, now, &utc_zone),
            vec![
                HistoryLine::Job(0),
                h("Yesterday · Saturday 5 December"),
                HistoryLine::Job(1),
            ]
        );
        // The job above is from another day: this page starts a new heading.
        assert_eq!(
            headings(&history_lines(
                Some(at(utc(2026, 12, 7, 1))),
                &finishes,
                now,
                &utc_zone
            )),
            [
                "Today · Sunday 6 December",
                "Yesterday · Saturday 5 December"
            ]
        );
        // Unknown times continue across pages the same way.
        assert_eq!(
            history_lines(Some(None), &[None], now, &utc_zone),
            vec![HistoryLine::Job(0)]
        );
    }
}
