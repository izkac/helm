//! Calendar cutoffs for one bounded Timeline window. Resolve local midnights
//! once per group, including on days with a daylight-saving transition.

use chrono::{DateTime, Datelike, Days, Months};
use quickthorn_api::{Row, TimelineGroup as Group};

use crate::find::{day_start, ZoneRules};

pub(crate) type Bounds = [(i64, Group); 7];

pub(crate) fn cutoffs(now: i64, zone: &dyn ZoneRules) -> Option<Bounds> {
    let local = now.checked_add(i64::from(zone.utc_offset_seconds(now)?))?;
    let today = DateTime::from_timestamp(local, 0)?.date_naive();
    let monday =
        today.checked_sub_days(Days::new(today.weekday().num_days_from_monday().into()))?;
    let month = today.with_day(1)?;
    let start = |d: chrono::NaiveDate| day_start(zone, d.year(), d.month(), d.day());
    // Test in priority order. Yesterday can belong to last week, and
    // last week can extend into the previous month.
    Some([
        (start(today.succ_opt()?)?, Group::Future),
        (start(today)?, Group::Today),
        (start(today.pred_opt()?)?, Group::Yesterday),
        (start(monday)?, Group::ThisWeek),
        (
            start(monday.checked_sub_days(Days::new(7))?)?,
            Group::LastWeek,
        ),
        (start(month)?, Group::ThisMonth),
        (
            start(month.checked_sub_months(Months::new(1))?)?,
            Group::LastMonth,
        ),
    ])
}

pub(crate) fn classify(bounds: Option<&Bounds>, mtime: Option<i64>) -> Group {
    let (Some(bounds), Some(time)) = (bounds, mtime) else {
        return Group::Unknown;
    };
    bounds
        .iter()
        .find_map(|&(start, group)| (time >= start).then_some(group))
        .unwrap_or(Group::Older)
}

pub(super) fn groups(rows: &[Row], bounds: Option<&Bounds>) -> Vec<Group> {
    rows.iter()
        .map(|row| {
            if row.is_parent {
                Group::Parent
            } else if row.is_dir {
                Group::Folders
            } else {
                classify(bounds, row.mtime)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Zone;
    impl ZoneRules for Zone {
        fn id(&self) -> Option<String> {
            None
        }
        fn utc_offset_seconds(&self, utc: i64) -> Option<i32> {
            Some(if utc < at("2026-03-29T01:00:00Z") {
                3600
            } else {
                7200
            })
        }
    }

    fn at(s: &str) -> i64 {
        DateTime::parse_from_rfc3339(s)
            .expect("fixture timestamp")
            .timestamp()
    }

    #[test]
    fn calendar_groups_use_local_dates_and_monday_weeks() {
        let groups = cutoffs(at("2026-04-23T12:00:00Z"), &Zone);
        for (date, expected) in [
            ("2026-04-23T22:00:00Z", Group::Future),
            ("2026-04-22T22:00:00Z", Group::Today),
            ("2026-04-22T21:59:59Z", Group::Yesterday),
            ("2026-04-19T22:00:00Z", Group::ThisWeek),
            ("2026-04-19T21:59:59Z", Group::LastWeek),
            ("2026-03-31T22:00:00Z", Group::ThisMonth),
            ("2026-02-28T23:00:00Z", Group::LastMonth),
            ("2026-02-28T22:59:59Z", Group::Older),
        ] {
            assert_eq!(
                classify(groups.as_ref(), Some(at(date))),
                expected,
                "{date}"
            );
        }
        assert_eq!(classify(groups.as_ref(), None), Group::Unknown);
    }

    #[test]
    fn yesterday_precedes_last_week_after_a_short_sunday() {
        let groups = cutoffs(at("2026-03-30T10:00:00Z"), &Zone);
        assert_eq!(
            classify(groups.as_ref(), Some(at("2026-03-28T23:00:00Z"))),
            Group::Yesterday
        );
        assert_eq!(
            classify(groups.as_ref(), Some(at("2026-03-28T22:59:59Z"))),
            Group::LastWeek
        );
    }
}
