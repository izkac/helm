//! Tasks 3.1–3.3: suggestion decay, the v1 store, and corruption recovery.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_api::FavoritePathSegment;
use quickthorn_core::suggestions::{
    SuggestionPath, HALF_LIFE_DAYS, SCORE_FLOOR, VISIT_ROUNDING, VISIT_SATURATION,
};

fn text_path(parts: &[&str]) -> SuggestionPath {
    SuggestionPath::Local {
        segments: parts
            .iter()
            .map(|value| FavoritePathSegment::Text {
                value: (*value).to_owned(),
            })
            .collect(),
    }
}

fn visit_steps(value: f64) -> i64 {
    (value / VISIT_ROUNDING).round() as i64
}

mod rank {
    use super::*;
    use std::cmp::Ordering;
    use std::time::{SystemTime, UNIX_EPOCH};

    use proptest::prelude::*;
    use quickthorn_core::suggestions::{
        admit_visit, cmp_rank, prune_expired, record_visit, round_visits, score, AdmitOutcome,
        FixedUtcDay, SystemUtcDaySource, UtcDaySource, VisitRecord,
    };

    fn day_from_system(time: SystemTime) -> i64 {
        match time.duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX) / 86_400,
            Err(before) => {
                let seconds = i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX);
                -seconds.div_euclid(86_400)
            }
        }
    }

    #[test]
    fn system_day_source_matches_unix_days() {
        let before = SystemTime::now();
        let got = SystemUtcDaySource.utc_day();
        let after = SystemTime::now();
        let low = day_from_system(before);
        let high = day_from_system(after);
        assert!(
            got == low || got == high,
            "day source returned {got}, system clock spanned {low}..={high}"
        );
    }

    #[test]
    fn fixed_day_source_returns_the_injected_day() {
        assert_eq!(FixedUtcDay(12_345).utc_day(), 12_345);
        assert_eq!(FixedUtcDay(-40).utc_day(), -40);
    }

    #[test]
    fn civil_dates_round_trip_known_anchors_and_reject_impossible_days() {
        use quickthorn_core::suggestions::SuggestionDay;

        let epoch = SuggestionDay {
            year: 1970,
            month: 1,
            day: 1,
        };
        assert_eq!(epoch.to_utc_day(), Some(0));
        assert_eq!(SuggestionDay::from_utc_day(0), Some(epoch));

        let leap = SuggestionDay {
            year: 2024,
            month: 2,
            day: 29,
        };
        let leap_day = leap.to_utc_day().expect("2024-02-29 is a real day");
        assert_eq!(SuggestionDay::from_utc_day(leap_day), Some(leap));

        assert_eq!(
            SuggestionDay {
                year: 2023,
                month: 2,
                day: 29,
            }
            .to_utc_day(),
            None
        );
        assert_eq!(
            SuggestionDay {
                year: 1900,
                month: 2,
                day: 29,
            }
            .to_utc_day(),
            None
        );
        assert!(SuggestionDay {
            year: 2000,
            month: 2,
            day: 29,
        }
        .to_utc_day()
        .is_some());
        assert_eq!(
            SuggestionDay {
                year: 2026,
                month: 0,
                day: 1,
            }
            .to_utc_day(),
            None
        );
        assert_eq!(
            SuggestionDay {
                year: 2026,
                month: 13,
                day: 1,
            }
            .to_utc_day(),
            None
        );
        assert_eq!(
            SuggestionDay {
                year: 2026,
                month: 1,
                day: 0,
            }
            .to_utc_day(),
            None
        );
    }

    #[test]
    fn age_zero_score_is_the_stored_visits_and_a_future_day_does_not_panic() {
        let today = 10_000i64;
        let unchanged = score(4.0, today, today).expect("finite");
        assert_eq!(visit_steps(unchanged), visit_steps(4.0));
        let skewed = score(4.0, today + 9, today).expect("future last visit");
        assert_eq!(visit_steps(skewed), visit_steps(4.0));
        let next = record_visit(4.0, today + 9, today).expect("visit");
        assert_eq!(next.last_visit, today);
        assert_eq!(visit_steps(next.visits), visit_steps(5.0));
    }

    #[test]
    fn three_visits_on_one_day_store_exactly_three() {
        let today = FixedUtcDay(50_000);
        let path = text_path(&["work"]);
        let mut records = Vec::new();
        assert_eq!(
            admit_visit(&mut records, path.clone(), &today).expect("first"),
            AdmitOutcome::Inserted
        );
        assert_eq!(
            admit_visit(&mut records, path.clone(), &today).expect("second"),
            AdmitOutcome::Updated
        );
        assert_eq!(
            admit_visit(&mut records, path, &today).expect("third"),
            AdmitOutcome::Updated
        );
        assert_eq!(records.len(), 1);
        assert_eq!(visit_steps(records[0].visits), visit_steps(3.0));
        assert_eq!(records[0].last_visit, today.utc_day());
    }

    #[test]
    fn a_stale_history_does_not_inflate_a_revisit() {
        let today = 80_000i64;
        let updated = record_visit(500.0, today - 240, today).expect("revisit");
        let decay = 2f64.powf(-240.0 / f64::from(HALF_LIFE_DAYS));
        let raw = 500.0 * decay + 1.0;
        let expect = (raw / VISIT_ROUNDING).round() as i64;
        assert_eq!(visit_steps(updated.visits), expect);
        assert!(expect < visit_steps(2.0));
        assert_ne!(visit_steps(updated.visits), visit_steps(501.0));
        assert_eq!(updated.last_visit, today);
    }

    #[test]
    fn recent_regular_use_outranks_stale_heavy_use() {
        let today = 90_000i64;
        let stale = VisitRecord {
            path: text_path(&["stale"]),
            visits: 40.0,
            last_visit: today - 120,
        };
        let mut records = Vec::new();
        let recent_path = text_path(&["recent"]);
        admit_visit(&mut records, recent_path.clone(), &FixedUtcDay(today - 6)).expect("visit");
        admit_visit(&mut records, recent_path.clone(), &FixedUtcDay(today - 3)).expect("visit");
        admit_visit(&mut records, recent_path, &FixedUtcDay(today)).expect("visit");
        let recent = records.pop().expect("recent record");
        let stale_score = score(stale.visits, stale.last_visit, today).expect("stale score");
        let recent_score = score(recent.visits, recent.last_visit, today).expect("recent score");
        assert!(recent_score > stale_score);
        assert_eq!(cmp_rank(&recent, &stale, today), Ordering::Less);
    }

    #[test]
    fn rounding_snaps_to_one_hundredth_and_same_day_visits_saturate() {
        assert_eq!(visit_steps(round_visits(1.004).expect("round")), 100);
        assert_eq!(visit_steps(round_visits(1.006).expect("round")), 101);
        assert!(round_visits(f64::NAN).is_none());
        assert!(round_visits(f64::INFINITY).is_none());

        let mut visits = 1.0;
        for _ in 0..20_000 {
            let next = record_visit(visits, 0, 0).expect("same day");
            assert!(next.visits <= f64::from(VISIT_SATURATION));
            visits = next.visits;
        }
        assert_eq!(visit_steps(visits), i64::from(VISIT_SATURATION) * 100);
    }

    #[test]
    fn two_visits_one_half_life_apart_match_the_undecayed_sum() {
        // After one half-life the first visit contributes 0.5; the second adds 1.
        let updated = record_visit(1.0, 0, i64::from(HALF_LIFE_DAYS)).expect("second visit");
        assert_eq!(visit_steps(updated.visits), visit_steps(1.5));
    }

    /// Each stored update rounds to the nearest `VISIT_ROUNDING`, so one step
    /// misses the real sum by at most half a step (0.005). That error is
    /// multiplied by a later decay of at most 1, and every later visit can add
    /// another half step. After N visits the absolute gap is therefore at most
    /// `N * (VISIT_ROUNDING / 2)`. The extra 1e-6 covers `f64` `exp2` for the
    /// ages this strategy draws (0..400).
    fn exponential_tolerance(visits: usize) -> f64 {
        (VISIT_ROUNDING / 2.0) * (visits as f64) + 1e-6
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, .. ProptestConfig::default() })]

        #[test]
        fn civil_days_round_trip(day in -700_000i64..2_900_000i64) {
            use quickthorn_core::suggestions::SuggestionDay;
            let date = SuggestionDay::from_utc_day(day).expect("day fits a u16 year");
            prop_assert_eq!(date.to_utc_day(), Some(day));
        }

        #[test]
        fn incremental_updates_match_the_exponential_sum(
            count in 1usize..25,
            offsets in proptest::collection::vec(0i64..400, 24),
        ) {
            let mut days = offsets[..count].to_vec();
            days.sort_unstable();
            let today = *days.last().expect("at least one visit");
            let mut visits = 0.0;
            let mut last = 0i64;
            for (index, day) in days.iter().copied().enumerate() {
                if index == 0 {
                    visits = 1.0;
                    last = day;
                } else {
                    let updated = record_visit(visits, last, day).expect("visit");
                    visits = updated.visits;
                    last = updated.last_visit;
                }
            }
            let half = f64::from(HALF_LIFE_DAYS);
            let truth: f64 = days
                .iter()
                .map(|day| 2f64.powf(-((today - *day) as f64) / half))
                .sum();
            let gap = (visits - truth).abs();
            let tolerance = exponential_tolerance(days.len());
            prop_assert!(
                gap <= tolerance,
                "stored {visits} sum {truth} gap {gap} tolerance {tolerance}"
            );
        }

        #[test]
        fn rank_order_is_total_and_stable_under_shuffle(
            count in 1usize..12,
            seed in 0usize..32,
            lasts in proptest::collection::vec(0i64..80, 12),
            steps in proptest::collection::vec(1i64..500, 12),
        ) {
            let today = 100i64;
            let records: Vec<VisitRecord> = (0..count)
                .map(|index| VisitRecord {
                    path: text_path(&["p", &format!("{index}")]),
                    visits: (steps[index] as f64) * VISIT_ROUNDING,
                    last_visit: lasts[index],
                })
                .collect();
            let mut rotated = records.clone();
            rotated.rotate_left(seed % count);
            let mut reversed = records.clone();
            reversed.reverse();
            rotated.sort_by(|left, right| cmp_rank(left, right, today));
            reversed.sort_by(|left, right| cmp_rank(left, right, today));
            prop_assert_eq!(rotated, reversed);
            for left in 0..records.len() {
                for right in 0..records.len() {
                    let forward = cmp_rank(&records[left], &records[right], today);
                    let backward = cmp_rank(&records[right], &records[left], today);
                    prop_assert_eq!(forward, backward.reverse());
                    if left != right {
                        prop_assert_ne!(forward, Ordering::Equal);
                    }
                }
            }
        }
    }

    fn single_visit_expiry_age() -> i64 {
        let mut age = 1i64;
        loop {
            let dropped = score(1.0, 0, age).expect("score");
            let kept = score(1.0, 0, age - 1).expect("score");
            if dropped < SCORE_FLOOR {
                assert!(
                    kept >= SCORE_FLOOR,
                    "day {age} is below the floor but the previous day is too"
                );
                return age;
            }
            age += 1;
            assert!(age < 10_000, "a single visit never dropped under the floor");
        }
    }

    #[test]
    fn one_off_visit_expires_on_the_derived_day_and_not_the_day_before() {
        let age = single_visit_expiry_age();
        let today = 100_000i64;
        let mut records = vec![
            VisitRecord {
                path: text_path(&["expired"]),
                visits: 1.0,
                last_visit: today - age,
            },
            VisitRecord {
                path: text_path(&["kept"]),
                visits: 1.0,
                last_visit: today - (age - 1),
            },
        ];
        prune_expired(&mut records, today);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].path, text_path(&["kept"]));
    }

    #[test]
    fn a_saturated_store_keeps_repeat_visits_and_drops_a_weaker_newcomer() {
        let today = FixedUtcDay(40_000);
        let mut records: Vec<VisitRecord> = (0..quickthorn_core::suggestions::RECORD_CAP)
            .map(|index| VisitRecord {
                path: text_path(&["used", &format!("{index:04}")]),
                visits: 2.0,
                last_visit: today.utc_day(),
            })
            .collect();
        let before = records.clone();
        let outcome = admit_visit(&mut records, text_path(&["one-off"]), &today).expect("admit");
        assert_eq!(outcome, AdmitOutcome::Rejected);
        assert_eq!(records, before);
    }

    #[test]
    fn a_full_store_evicts_the_lowest_ranked_record_when_the_newcomer_ranks_higher() {
        let today = FixedUtcDay(40_000);
        let mut records: Vec<VisitRecord> = (0..quickthorn_core::suggestions::RECORD_CAP - 1)
            .map(|index| VisitRecord {
                path: text_path(&["used", &format!("{index:04}")]),
                visits: 2.0,
                last_visit: today.utc_day(),
            })
            .collect();
        let weak = text_path(&["zzz-weak"]);
        records.push(VisitRecord {
            path: weak.clone(),
            visits: 1.0,
            last_visit: today.utc_day(),
        });
        let outcome = admit_visit(&mut records, text_path(&["aaa-new"]), &today).expect("admit");
        match outcome {
            AdmitOutcome::Evicted { removed } => assert_eq!(removed, weak),
            other => panic!("expected eviction of the weak record, got {other:?}"),
        }
        assert_eq!(records.len(), quickthorn_core::suggestions::RECORD_CAP);
        assert!(records
            .iter()
            .any(|record| record.path == text_path(&["aaa-new"])));
        assert!(records.iter().all(|record| record.path != weak));
        assert!(records
            .iter()
            .any(|record| record.path == text_path(&["used", "0000"]) && record.visits == 2.0));
    }

    #[test]
    fn a_newcomer_that_ranks_last_is_not_inserted() {
        let today = FixedUtcDay(40_000);
        let mut records: Vec<VisitRecord> = (0..quickthorn_core::suggestions::RECORD_CAP - 1)
            .map(|index| VisitRecord {
                path: text_path(&["used", &format!("{index:04}")]),
                visits: 2.0,
                last_visit: today.utc_day(),
            })
            .collect();
        let kept = text_path(&["mmm-kept"]);
        records.push(VisitRecord {
            path: kept.clone(),
            visits: 1.0,
            last_visit: today.utc_day(),
        });
        let before = records.clone();
        let outcome = admit_visit(&mut records, text_path(&["zzz-weaker"]), &today).expect("admit");
        assert_eq!(outcome, AdmitOutcome::Rejected);
        assert_eq!(records, before);
        assert!(records.iter().any(|record| record.path == kept));
    }

    #[test]
    fn non_finite_visits_do_not_panic() {
        assert!(score(f64::NAN, 0, 1).is_none());
        assert!(score(f64::NEG_INFINITY, 0, 1).is_none());
        assert!(record_visit(f64::NAN, 0, 1).is_none());
        assert!(record_visit(f64::INFINITY, 0, 1).is_none());
        let mut records = vec![VisitRecord {
            path: text_path(&["bad"]),
            visits: f64::NAN,
            last_visit: 0,
        }];
        assert!(admit_visit(&mut records, text_path(&["bad"]), &FixedUtcDay(1)).is_none());
    }
}

mod persist {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    use quickthorn_core::suggestions::{
        encoded_path_len, new_instance_id, read_store, score, write_store, CorruptReason,
        ReadStore, StoreSnapshot, SuggestionDay, VisitRecord, FILE_NAME, MAX_ENCODED_PATH_BYTES,
        MAX_FILE_BYTES, RECORD_CAP,
    };
    use quickthorn_core::FavoriteStore;
    use quickthorn_vfs::VPath;

    fn temp_store() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join(FILE_NAME);
        (dir, path)
    }

    fn snapshot(records: Vec<VisitRecord>) -> StoreSnapshot {
        StoreSnapshot {
            instance: "fs-7f3c9a1e".into(),
            epoch: 3,
            records,
        }
    }

    fn folder_toml(name: &str, visits: &str, date: &str) -> String {
        format!(
            "[[folder]]\nvisits = {visits}\nlast_visit = {date}\n[folder.path]\nkind = \"local\"\n[[folder.path.segments]]\nkind = \"text\"\nvalue = \"{name}\"\n"
        )
    }

    fn write_raw(path: &std::path::Path, body: &str) -> Vec<u8> {
        let text = format!("version = 1\ninstance = \"fs-test\"\nepoch = 0\n{body}");
        fs::write(path, &text).expect("write");
        text.into_bytes()
    }

    fn expiry_age() -> i64 {
        let mut age = 1i64;
        loop {
            let dropped = score(1.0, 0, age).expect("score");
            if dropped < SCORE_FLOOR {
                return age;
            }
            age += 1;
            assert!(age < 10_000, "floor never reached");
        }
    }

    #[test]
    fn a_missing_file_loads_as_empty_and_creates_nothing() {
        let (_dir, path) = temp_store();
        assert!(matches!(read_store(&path, 0), ReadStore::Missing));
        assert!(!path.exists());
        assert_eq!(fs::read_dir(_dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn records_round_trip_with_two_decimals_and_a_local_date() {
        let (_dir, path) = temp_store();
        let day = SuggestionDay {
            year: 2026,
            month: 9,
            day: 29,
        };
        let today = day.to_utc_day().expect("date");
        let mut saved = snapshot(vec![
            VisitRecord {
                path: text_path(&["home", "user", "projects"]),
                visits: 12.43,
                last_visit: today,
            },
            VisitRecord {
                path: text_path(&["var", "log"]),
                visits: 1.0,
                last_visit: today,
            },
        ]);
        write_store(&path, &mut saved, today).expect("write");
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.contains("visits = 12.43"), "{text}");
        assert!(text.contains("visits = 1.00"), "{text}");
        assert!(text.contains("last_visit = 2026-09-29"), "{text}");
        assert!(text.contains("kind = \"local\""), "{text}");
        assert!(text.contains("kind = \"text\""), "{text}");
        assert!(!text.contains('T'), "{text}");
        match read_store(&path, today) {
            ReadStore::Ready(loaded) => {
                assert_eq!(loaded.instance, "fs-7f3c9a1e");
                assert_eq!(loaded.epoch, 3);
                assert_eq!(loaded.records.len(), 2);
                assert_eq!(
                    loaded.records[0].path,
                    text_path(&["home", "user", "projects"])
                );
                assert_eq!(loaded.records[0].last_visit, today);
                assert_eq!(visit_steps(loaded.records[0].visits), visit_steps(12.43));
                assert_eq!(visit_steps(loaded.records[1].visits), visit_steps(1.0));
            }
            other => panic!("expected the saved document, got {other:?}"),
        }
        let names: Vec<_> = fs::read_dir(_dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from(FILE_NAME)]);
    }

    #[test]
    fn a_new_instance_uses_the_favorites_id_generator_and_epoch_starts_at_zero() {
        let id = new_instance_id();
        assert_eq!(id.len(), 17, "{id}");
        assert!(id.starts_with('c'), "{id}");
        assert!(id.chars().skip(1).all(|ch| ch.is_ascii_hexdigit()), "{id}");
        assert_ne!(new_instance_id(), id);
        let (_dir, path) = temp_store();
        let today = 20_000i64;
        let mut saved = StoreSnapshot {
            instance: id.clone(),
            epoch: 0,
            records: vec![VisitRecord {
                path: text_path(&["work"]),
                visits: 1.0,
                last_visit: today,
            }],
        };
        write_store(&path, &mut saved, today).expect("write");
        match read_store(&path, today) {
            ReadStore::Ready(loaded) => {
                assert_eq!(loaded.instance, id);
                assert_eq!(loaded.epoch, 0);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn load_ignores_a_stale_temp_sibling() {
        let (dir, path) = temp_store();
        let today = 20_000i64;
        let mut saved = snapshot(vec![VisitRecord {
            path: text_path(&["real"]),
            visits: 2.0,
            last_visit: today,
        }]);
        write_store(&path, &mut saved, today).expect("write");
        let mut sibling_name = path.file_name().unwrap().to_os_string();
        sibling_name.push(format!(".{}-0.tmp", std::process::id()));
        let sibling = path.with_file_name(sibling_name);
        fs::write(
            &sibling,
            b"version = 1\ninstance = \"from-temp\"\nepoch = 9\n",
        )
        .unwrap();
        match read_store(&path, today) {
            ReadStore::Ready(loaded) => assert_eq!(loaded.instance, "fs-7f3c9a1e"),
            other => panic!("temp sibling was not ignored: {other:?}"),
        }
        assert_eq!(
            fs::read(&sibling).unwrap(),
            b"version = 1\ninstance = \"from-temp\"\nepoch = 9\n"
        );
        let only_temp = dir.path().join("absent.toml");
        let mut only_name = only_temp.file_name().unwrap().to_os_string();
        only_name.push(".1-0.tmp");
        fs::write(
            dir.path().join(only_name),
            b"version = 1\ninstance = \"only-temp\"\nepoch = 0\n",
        )
        .unwrap();
        assert!(matches!(read_store(&only_temp, today), ReadStore::Missing));
    }

    #[test]
    fn the_example_file_loads_through_the_production_parser() {
        let example =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("folder-suggestions.toml.example");
        let bytes = fs::read(&example).expect("example");
        let (_dir, path) = temp_store();
        fs::write(&path, &bytes).unwrap();
        let today = SuggestionDay {
            year: 2026,
            month: 9,
            day: 29,
        }
        .to_utc_day()
        .expect("example date");
        match read_store(&path, today) {
            ReadStore::Ready(loaded) => {
                assert_eq!(loaded.instance, "fs-7f3c9a1e");
                assert_eq!(loaded.epoch, 3);
                assert_eq!(loaded.records.len(), 1);
                assert_eq!(
                    loaded.records[0].path,
                    text_path(&["home", "user", "projects"])
                );
                assert_eq!(loaded.records[0].last_visit, today);
                assert_eq!(visit_steps(loaded.records[0].visits), visit_steps(12.43));
            }
            other => panic!("example did not load: {other:?}"),
        }
    }

    #[test]
    fn load_drops_an_expired_record_without_rewriting_the_file() {
        let (_dir, path) = temp_store();
        let written_on = 30_000i64;
        let mut saved = snapshot(vec![VisitRecord {
            path: text_path(&["once"]),
            visits: 1.0,
            last_visit: written_on,
        }]);
        write_store(&path, &mut saved, written_on).expect("write");
        let before = fs::read(&path).unwrap();
        match read_store(&path, written_on + expiry_age()) {
            ReadStore::Ready(loaded) => assert!(loaded.records.is_empty()),
            other => panic!("{other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn write_drops_an_expired_record_from_the_file() {
        let (_dir, path) = temp_store();
        let today = 30_000i64;
        let age = expiry_age();
        let mut saved = snapshot(vec![
            VisitRecord {
                path: text_path(&["expired-folder"]),
                visits: 1.0,
                last_visit: today - age,
            },
            VisitRecord {
                path: text_path(&["kept-folder"]),
                visits: 1.0,
                last_visit: today,
            },
        ]);
        write_store(&path, &mut saved, today).expect("write");
        assert_eq!(saved.records.len(), 1);
        assert_eq!(saved.records[0].path, text_path(&["kept-folder"]));
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("expired-folder"), "{text}");
        assert!(text.contains("kept-folder"), "{text}");
    }

    #[test]
    fn an_oversize_file_is_rejected_from_its_length() {
        let (_dir, path) = temp_store();
        let file = fs::File::create(&path).unwrap();
        file.set_len(MAX_FILE_BYTES + 1).unwrap();
        match read_store(&path, 0) {
            ReadStore::Corrupt(CorruptReason::Oversize { bytes }) => {
                assert_eq!(bytes, MAX_FILE_BYTES + 1);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(fs::metadata(&path).unwrap().len(), MAX_FILE_BYTES + 1);
    }

    #[test]
    fn invalid_documents_keep_a_distinct_reason_and_their_bytes() {
        let (_dir, path) = temp_store();
        let original = write_raw(&path, "note = \"extra\"\n");
        match read_store(&path, 0) {
            ReadStore::Corrupt(CorruptReason::UnknownField { .. }) => {}
            other => panic!("unknown field: {other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), original);

        let original = write_raw(
            &path,
            "[[folder]]\nvisits = 1\nlast_visit = 2026-01-02\nnote = \"x\"\n[folder.path]\nkind = \"local\"\n[[folder.path.segments]]\nkind = \"text\"\nvalue = \"a\"\n",
        );
        match read_store(&path, 0) {
            ReadStore::Corrupt(CorruptReason::UnknownField { .. }) => {}
            other => panic!("unknown folder field: {other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), original);

        let original = write_raw(&path, &too_many_folders());
        match read_store(&path, 0) {
            ReadStore::Corrupt(CorruptReason::TooManyRecords { count }) => {
                assert_eq!(count, RECORD_CAP + 1);
            }
            other => panic!("too many: {other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), original);

        let original = write_raw(
            &path,
            &format!(
                "{}{}",
                folder_toml("same", "1.00", "2026-01-02"),
                folder_toml("same", "2.00", "2026-01-02")
            ),
        );
        match read_store(&path, 40_000) {
            ReadStore::Corrupt(CorruptReason::DuplicatePath) => {}
            other => panic!("duplicate: {other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), original);

        let original = write_raw(&path, &folder_toml("day", "1.00", "2026-02-31"));
        match read_store(&path, 0) {
            ReadStore::Corrupt(CorruptReason::InvalidDate {
                year: 2026,
                month: 2,
                day: 31,
            }) => {}
            other => panic!("bad date: {other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), original);

        for (visits, label) in [("0", "zero"), ("-1", "negative"), ("10000.01", "above cap")] {
            let original = write_raw(&path, &folder_toml("n", visits, "2026-01-02"));
            match read_store(&path, 0) {
                ReadStore::Corrupt(CorruptReason::VisitsOutOfRange) => {}
                other => panic!("{label}: {other:?}"),
            }
            assert_eq!(fs::read(&path).unwrap(), original);
        }
        let original = write_raw(&path, &folder_toml("n", "nan", "2026-01-02"));
        match read_store(&path, 0) {
            ReadStore::Corrupt(CorruptReason::VisitsNotFinite) => {}
            other => panic!("nan: {other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), original);

        let original = write_raw(&path, &folder_toml("..", "1.00", "2026-01-02"));
        match read_store(&path, 0) {
            ReadStore::Corrupt(CorruptReason::PathNotLocal { .. }) => {}
            other => panic!("dotdot: {other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), original);

        let too_long = "a".repeat(chars_over_path_limit());
        let original = write_raw(&path, &folder_toml(&too_long, "1.00", "2026-01-02"));
        match read_store(&path, 0) {
            ReadStore::Corrupt(CorruptReason::PathTooLong { bytes }) => {
                assert!(bytes > MAX_ENCODED_PATH_BYTES);
            }
            other => panic!("long path: {other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), original);

        let original = b"version = 0\ninstance = \"old\"\nepoch = 0\n".to_vec();
        fs::write(&path, &original).unwrap();
        match read_store(&path, 0) {
            ReadStore::Corrupt(CorruptReason::InvalidVersion { found: 0 }) => {}
            other => panic!("version 0: {other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn a_newer_version_is_not_corruption_and_is_left_unread_as_a_rewrite() {
        let (_dir, path) = temp_store();
        let original = b"version = 2\ninstance = \"future\"\nepoch = 4\nextra = true\n".to_vec();
        fs::write(&path, &original).unwrap();
        match read_store(&path, 0) {
            ReadStore::Newer { version: 2 } => {}
            other => panic!("{other:?}"),
        }
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn a_path_inside_the_encoded_limit_loads() {
        let (_dir, path) = temp_store();
        let chars = chars_over_path_limit() - 1;
        let name = "b".repeat(chars);
        let day = 20_000i64;
        let date = SuggestionDay::from_utc_day(day).unwrap();
        let date = format!("{:04}-{:02}-{:02}", date.year, date.month, date.day);
        write_raw(&path, &folder_toml(&name, "1.00", &date));
        match read_store(&path, day) {
            ReadStore::Ready(loaded) => {
                assert_eq!(loaded.records.len(), 1);
                let encoded = encoded_path_len(&loaded.records[0].path).unwrap();
                assert!(encoded <= MAX_ENCODED_PATH_BYTES);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn saving_favorites_does_not_read_or_write_suggestions() {
        let dir = tempfile::tempdir().expect("directory");
        let suggestions = dir.path().join(FILE_NAME);
        let marker = b"version = 1\ninstance = \"untouched\"\nepoch = 1\n";
        fs::write(&suggestions, marker).unwrap();
        let favorites = FavoriteStore::at(dir.path().join("hotlist.toml"));
        favorites
            .upsert("Projects", VPath::parse("/projects").expect("path"))
            .expect("save favorite");
        assert_eq!(fs::read(&suggestions).unwrap(), marker);
        let hotlist = fs::read_to_string(favorites.path()).unwrap();
        assert!(!hotlist.contains("folder-suggestions"), "{hotlist}");
        assert!(!hotlist.contains("visits"), "{hotlist}");
        let snapshot = favorites.load().unwrap();
        assert_eq!(snapshot.entries().len(), 1);
    }

    fn too_many_folders() -> String {
        (0..=RECORD_CAP)
            .map(|index| folder_toml(&format!("f{index}"), "1.00", "2026-01-02"))
            .collect()
    }

    fn chars_over_path_limit() -> usize {
        let mut count = 1usize;
        loop {
            let path = text_path(&[&"a".repeat(count)]);
            let encoded = encoded_path_len(&path).expect("encode");
            if encoded > MAX_ENCODED_PATH_BYTES {
                return count;
            }
            count += 1;
            assert!(count < 20_000, "encoded length never exceeded the cap");
        }
    }
}

mod recover {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    use proptest::prelude::*;
    use quickthorn_api::FolderSuggestionsStatus;
    use quickthorn_core::suggestions::{
        open_store, CorruptReason, FixedUtcDay, StoreStatus, StoreWriteError, SuggestionDay,
        VisitRecord, CORRUPT_FILE_NAME, FILE_NAME, MAX_FILE_BYTES,
    };

    fn temp_store() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join(FILE_NAME);
        (dir, path)
    }

    fn backup_of(path: &Path) -> PathBuf {
        path.parent().expect("parent").join(CORRUPT_FILE_NAME)
    }

    fn write_valid(path: &Path, today: i64) {
        let mut snapshot = quickthorn_core::suggestions::StoreSnapshot {
            instance: "fs-live".into(),
            epoch: 2,
            records: vec![VisitRecord {
                path: text_path(&["kept"]),
                visits: 1.0,
                last_visit: today,
            }],
        };
        quickthorn_core::suggestions::write_store(path, &mut snapshot, today).expect("write");
    }

    #[test]
    fn garbage_is_backed_up_and_the_store_starts_empty() {
        let (_dir, path) = temp_store();
        let payload = b"not-toml-suggestions";
        fs::write(&path, payload).unwrap();
        let mut opened = open_store(&path, 0);
        let backup = backup_of(&path);
        match opened.status() {
            StoreStatus::RecoveredFromCorruption {
                backup: saved,
                reason,
            } => {
                assert_eq!(saved, &backup);
                assert!(matches!(reason, CorruptReason::Toml { .. }));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(fs::read(&backup).unwrap(), payload);
        assert!(!path.exists());
        assert!(opened.records().is_empty());
        assert_eq!(opened.epoch(), 0);
        let instance = opened.instance().expect("new instance").to_owned();
        assert!(
            instance.starts_with('c') && instance.len() == 17,
            "{instance}"
        );
        assert_eq!(
            opened.wire_status(),
            Some(FolderSuggestionsStatus::RecoveredFromCorruption {
                backup: backup.display().to_string(),
            })
        );
        opened
            .record_visit(text_path(&["later"]), &FixedUtcDay(100))
            .expect("record");
        opened.save(&FixedUtcDay(100)).expect("save");
        match quickthorn_core::suggestions::read_store(&path, 100) {
            quickthorn_core::suggestions::ReadStore::Ready(loaded) => {
                assert_eq!(loaded.instance, instance);
                assert_eq!(loaded.records.len(), 1);
                assert_eq!(loaded.records[0].path, text_path(&["later"]));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn recovery_replaces_the_single_backup() {
        let (_dir, path) = temp_store();
        let backup = backup_of(&path);
        fs::write(&backup, b"previous-backup").unwrap();
        fs::write(&path, b"fresh-garbage").unwrap();
        let _opened = open_store(&path, 0);
        assert_eq!(fs::read(&backup).unwrap(), b"fresh-garbage");
        assert!(!path.exists());
        let names: Vec<_> = fs::read_dir(_dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1);
    }

    /// The corrupt file is held open without delete sharing, so `rename` fails
    /// on Windows. The previous backup must still be there afterwards.
    #[cfg(windows)]
    #[test]
    fn fix_backup_rename_failure_keeps_the_previous_backup() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_dir, path) = temp_store();
        let backup = backup_of(&path);
        let original = b"fresh-garbage";
        let previous = b"previous-backup";
        fs::write(&path, original).unwrap();
        fs::write(&backup, previous).unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .open(&path)
            .expect("hold the store");
        let opened = open_store(&path, 0);
        assert!(matches!(
            opened.status(),
            StoreStatus::InactiveBackupFailed { .. }
        ));
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(
            fs::read(&backup).expect("previous backup must survive a failed rename"),
            previous
        );
        drop(held);
    }

    #[test]
    fn an_oversize_file_is_moved_aside_without_being_rewritten() {
        let (_dir, path) = temp_store();
        let file = fs::File::create(&path).unwrap();
        file.set_len(MAX_FILE_BYTES + 1).unwrap();
        let opened = open_store(&path, 0);
        assert!(matches!(
            opened.status(),
            StoreStatus::RecoveredFromCorruption {
                reason: CorruptReason::Oversize { bytes },
                ..
            } if *bytes == MAX_FILE_BYTES + 1
        ));
        assert!(!path.exists());
        assert_eq!(
            fs::metadata(backup_of(&path)).unwrap().len(),
            MAX_FILE_BYTES + 1
        );
    }

    #[test]
    fn duplicate_bad_date_and_bad_number_are_backed_up() {
        let cases = [
            (
                "[[folder]]\nvisits = 1.00\nlast_visit = 2026-01-02\n[folder.path]\nkind = \"local\"\n[[folder.path.segments]]\nkind = \"text\"\nvalue = \"same\"\n[[folder]]\nvisits = 2.00\nlast_visit = 2026-01-02\n[folder.path]\nkind = \"local\"\n[[folder.path.segments]]\nkind = \"text\"\nvalue = \"same\"\n",
                "duplicate",
            ),
            (
                "[[folder]]\nvisits = 1.00\nlast_visit = 2026-02-31\n[folder.path]\nkind = \"local\"\n[[folder.path.segments]]\nkind = \"text\"\nvalue = \"day\"\n",
                "date",
            ),
            (
                "[[folder]]\nvisits = 0\nlast_visit = 2026-01-02\n[folder.path]\nkind = \"local\"\n[[folder.path.segments]]\nkind = \"text\"\nvalue = \"n\"\n",
                "zero",
            ),
            (
                "[[folder]]\nvisits = nan\nlast_visit = 2026-01-02\n[folder.path]\nkind = \"local\"\n[[folder.path.segments]]\nkind = \"text\"\nvalue = \"n\"\n",
                "nan",
            ),
        ];
        for (body, label) in cases {
            let (_dir, path) = temp_store();
            let text = format!("version = 1\ninstance = \"fs-old\"\nepoch = 4\n{body}");
            fs::write(&path, &text).unwrap();
            let opened = open_store(&path, 0);
            match opened.status() {
                StoreStatus::RecoveredFromCorruption { .. } => {}
                other => panic!("{label}: {other:?}"),
            }
            assert_eq!(
                fs::read(backup_of(&path)).unwrap(),
                text.as_bytes(),
                "{label}"
            );
            assert!(!path.exists(), "{label}");
            assert!(opened.records().is_empty(), "{label}");
            assert_ne!(opened.instance(), Some("fs-old"), "{label}");
        }
    }

    #[test]
    fn a_newer_version_is_left_byte_for_byte_and_stays_inactive() {
        let (_dir, path) = temp_store();
        let original = b"version = 2\ninstance = \"future\"\nepoch = 4\nextra = true\n".to_vec();
        fs::write(&path, &original).unwrap();
        let mut opened = open_store(&path, 0);
        assert!(matches!(
            opened.status(),
            StoreStatus::InactiveNewerVersion { version: 2 }
        ));
        assert_eq!(
            opened.wire_status(),
            Some(FolderSuggestionsStatus::InactiveNewerVersion {})
        );
        assert!(matches!(
            opened.record_visit(text_path(&["x"]), &FixedUtcDay(1)),
            Err(StoreWriteError::Inactive)
        ));
        assert!(matches!(
            opened.save(&FixedUtcDay(1)),
            Err(StoreWriteError::Inactive)
        ));
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(opened.records().is_empty());
    }

    /// `rename` of a file onto a directory fails on Windows and on Linux.
    /// A read-only directory does not reliably deny the owner on Windows, so
    /// the backup path is occupied by a non-empty directory instead.
    #[test]
    fn a_denied_backup_rename_leaves_the_original_and_goes_inactive() {
        let (_dir, path) = temp_store();
        let original = b"still-corrupt";
        fs::write(&path, original).unwrap();
        let backup = backup_of(&path);
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("occupied.txt"), b"keep").unwrap();
        let mut opened = open_store(&path, 0);
        assert!(matches!(
            opened.status(),
            StoreStatus::InactiveBackupFailed { .. }
        ));
        assert_eq!(
            opened.wire_status(),
            Some(FolderSuggestionsStatus::InactiveBackupFailed {})
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read(backup.join("occupied.txt")).unwrap(), b"keep");
        assert!(opened
            .record_visit(text_path(&["x"]), &FixedUtcDay(1))
            .is_err());
        assert!(opened.save(&FixedUtcDay(1)).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn truncations_of_a_valid_file_do_not_panic() {
        let (_dir, path) = temp_store();
        let today = SuggestionDay {
            year: 2026,
            month: 1,
            day: 2,
        }
        .to_utc_day()
        .expect("day");
        write_valid(&path, today);
        let bytes = fs::read(&path).unwrap();
        for len in 0..=bytes.len() {
            fs::write(&path, &bytes[..len]).unwrap();
            let mut opened = open_store(&path, today);
            match opened.status() {
                StoreStatus::Ready
                | StoreStatus::RecoveredFromCorruption { .. }
                | StoreStatus::InactiveNewerVersion { .. }
                | StoreStatus::InactiveBackupFailed { .. } => {}
            }
            let _ = opened.wire_status();
            let _ = opened.record_visit(text_path(&["x"]), &FixedUtcDay(today));
            let _ = opened.save(&FixedUtcDay(today));
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, ..ProptestConfig::default() })]

        #[test]
        fn random_bytes_return_a_typed_outcome(bytes in proptest::collection::vec(any::<u8>(), 0..240)) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(FILE_NAME);
            fs::write(&path, &bytes).unwrap();
            let before = fs::read(&path).unwrap();
            let mut opened = open_store(&path, 0);
            let newer = matches!(opened.status(), StoreStatus::InactiveNewerVersion { .. });
            match opened.status() {
                StoreStatus::Ready
                | StoreStatus::RecoveredFromCorruption { .. }
                | StoreStatus::InactiveNewerVersion { .. }
                | StoreStatus::InactiveBackupFailed { .. } => {}
            }
            let _ = opened.save(&FixedUtcDay(0));
            if newer {
                prop_assert_eq!(fs::read(&path).unwrap(), before);
            }
        }
    }
}
