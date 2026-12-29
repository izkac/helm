use std::sync::Arc;

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::VPath;
use serde_json::Value;

use super::{FindOptions, FindQuery, FindSession};
use crate::clock::test_support::LocalTestClock;
use crate::listing_deadline::ListingDeadlinePolicy;

fn check(before: &str, matching: &str, chunk_size: usize, query: impl FnOnce(&mut FindQuery)) {
    let file = format!("{before}{matching}");
    let vfs = FakeVfs::builder()
        .dir("/")
        .file_with_content("/sample.txt", file.into_bytes())
        .build();
    let mut criteria = FindQuery::new(VPath::parse("/").unwrap(), "*.txt", None);
    query(&mut criteria);
    let expected = if criteria.content_pattern.is_some() && !criteria.filters.content_negated {
        let line = before.bytes().filter(|&b| b == b'\n').count() + 1;
        let content = before.strip_prefix('\u{feff}').unwrap_or(before);
        let column = content.rsplit('\n').next().unwrap().chars().count() + 1;
        (Value::from(line), Value::from(column))
    } else {
        (Value::Null, Value::Null)
    };
    let mut session = FindSession::start_with_options(
        Arc::new(vfs),
        criteria,
        FindOptions {
            chunk_size,
            ..FindOptions::default()
        },
        Arc::new(LocalTestClock::new()),
        ListingDeadlinePolicy::default(),
    )
    .unwrap();
    super::roots_tests::wait_until(|| session.is_complete(), "find completed");
    assert_eq!(session.hit_at(0).unwrap().path.display(), "/sample.txt");
    let window = session.query_window(0, 1);
    let page = session.results_page(None, 0, Some(1)).unwrap();
    let modern = serde_json::to_value(&page.hits[0]).unwrap();
    if expected.0.is_null() {
        assert!(modern.get("match_excerpt").is_none());
    } else {
        let excerpt = &modern["match_excerpt"];
        let matched = matching.split_whitespace().next().unwrap();
        assert_eq!(excerpt["matched"], matched);
        assert!(!excerpt["before"].as_str().unwrap().contains('\n'));
    }
    for row in [
        serde_json::to_value(&window.rows[0]).unwrap(),
        serde_json::to_value(&page.hits[0]).unwrap(),
    ] {
        assert_eq!(
            (row["match_line"].clone(), row["match_column"].clone()),
            expected
        );
    }
}

#[test]
fn multiline_literals_report_scalar_columns_for_lf_and_crlf() {
    for newline in ["\n", "\r\n"] {
        check(&format!("one{newline}é "), "needle", 64, |q| {
            q.content_pattern = Some("needle".into());
        });
    }
}

#[test]
fn match_start_survives_the_chunk_boundary() {
    let before = "one\né ";
    check(before, "needle", before.len() + 2, |q| {
        q.content_pattern = Some("needle".into());
    });
}

#[test]
fn whole_words_skip_partial_matches_on_the_same_line() {
    check("needles é ", "NEEDLE", 4, |q| {
        q.content_pattern = Some("needle".into());
        q.filters.whole_words = true;
    });
}

#[test]
fn regex_position_is_the_first_match_on_the_first_matching_line() {
    check("1\r\né ", "42 77", 3, |q| {
        q.content_pattern = Some(r"\d{2}".into());
        q.filters.content_regex = true;
    });
}

#[test]
fn leading_utf8_bom_is_excluded_from_literal_and_regex_columns() {
    for chunk_size in [1, 2, 64] {
        for regex in [false, true] {
            check("\u{feff}", "needle\n", chunk_size, |q| {
                q.content_pattern = Some("needle".into());
                q.filters.content_regex = regex;
            });
        }
    }
}

#[test]
fn negated_and_name_only_hits_omit_positions() {
    for negated in [false, true] {
        check("", "ordinary", 3, |q| {
            q.filters.content_negated = negated;
            q.content_pattern = negated.then(|| "needle".into());
        });
    }
}
