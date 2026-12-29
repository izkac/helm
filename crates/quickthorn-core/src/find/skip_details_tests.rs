//! Paged skipped-reason details and truthful per-root coverage (change
//! `workspace-find-redesign`, task 6.7; `find-files` "Content coverage is
//! truthful": counts and paged reasons distinguish intentional exclusions
//! from incomplete coverage and root failure).
//!
//! Driven through the wire (`find.start`, `Query::FindStatus`,
//! `Query::FindSkipped`) over a [`FakeVfs`]. Every expected entry, count and
//! flag is derived from the fixture declared here:
//!
//! * `Query::FindSkipped` pages every skipped entry — content skips, missing
//!   metadata, unlistable folders, failed roots — with its typed reason, in
//!   walk order, bounded per page and in total (counts continue past the
//!   retention cap, which is flagged);
//! * `coverage.complete` is false whenever any root failed or is partial or
//!   anything was skipped, while `outcome` keeps its 2.3 meaning;
//! * `coverage.content_reads` tells a name-only search (no reads) from a
//!   content search.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Arc;

use quickthorn_api::{Query, QueryResult, FIND_SKIPPED_PAGE_MAX, FIND_SKIPPED_RETAINED_MAX};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VfsError, VfsProvider};
use serde_json::{json, Value};

use super::roots_tests::{root_states, vp, Wire};

const NEEDLE: &str = "needle";

fn wire_over(fake: FakeVfs) -> Wire {
    Wire::new(
        vec![("/", Arc::new(fake) as Arc<dyn VfsProvider + Send + Sync>)],
        "/",
        "/",
    )
}

/// One `Query::FindSkipped` answer as JSON, or the refusal's kind.
fn skipped_page(
    wire: &mut Wire,
    session: Option<u64>,
    offset: u64,
    len: u32,
) -> Result<Value, Value> {
    let query: Query = serde_json::from_value(json!({
        "FindSkipped": { "session": session, "offset": offset, "len": len }
    }))
    .unwrap_or_else(|err| panic!("Query::FindSkipped is not on the wire: {err}"));
    match wire.query(query) {
        Ok(result) => {
            let result = serde_json::to_value(result).expect("result JSON");
            Ok(result
                .get("FindSkipped")
                .unwrap_or_else(|| panic!("Query::FindSkipped answered {result}"))
                .clone())
        }
        Err(err) => Err(serde_json::to_value(&err.kind).expect("kind JSON")),
    }
}

/// Every retained entry as `(path, reason)`, paged `page` at a time.
fn all_entries(wire: &mut Wire, page: u32) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    loop {
        let answer = skipped_page(wire, None, entries.len() as u64, page).expect("page");
        let rows = answer["entries"].as_array().expect("entries").clone();
        assert!(rows.len() <= page as usize, "{answer}");
        if rows.is_empty() {
            return entries;
        }
        for row in rows {
            entries.push((
                row["path"]["text"].as_str().expect("path").to_owned(),
                row["reason"].as_str().expect("reason").to_owned(),
            ));
        }
    }
}

fn counter(status: &Value, name: &str) -> u64 {
    status["coverage"][name]
        .as_u64()
        .unwrap_or_else(|| panic!("status has no `coverage.{name}`: {status}"))
}

fn io(message: &str) -> VfsError {
    VfsError::Io {
        message: message.into(),
    }
}

/// `(path, bytes, readable)` content files of the mixed-roots tree.
fn mixed_files() -> Vec<(&'static str, &'static [u8], bool)> {
    vec![
        ("/w/app/plain.txt", b"plain text", true),
        ("/w/app/hit.txt", b"a needle", true),
        ("/w/app/bin.dat", b"\0needle", true),
        ("/w/app/locked.txt", b"needle", false),
        ("/w/app/latin.txt", b"caf\xe9", true),
        ("/w/lib/ok.txt", b"needle", true),
        ("/w/lib/deep/x.txt", b"needle", true),
    ]
}

/// Folders of the mixed tree whose listing fails.
const UNLISTABLE: [&str; 1] = ["/w/lib/deep"];
/// Roots searched, in order; `/w/missing` does not exist.
const MIXED_ROOTS: [&str; 3] = ["/w/app", "/w/missing", "/w/lib"];

fn mixed_tree() -> FakeVfs {
    let mut builder = FakeVfs::builder()
        .dir("/")
        .dir("/w")
        .dir("/w/app")
        .dir("/w/lib")
        .dir("/w/lib/deep");
    for (path, bytes, _) in mixed_files() {
        builder = builder.file_with_content(path, bytes.to_vec());
    }
    let fake = builder.build();
    for (path, _, readable) in mixed_files() {
        if !readable {
            fake.schedule(FaultRule::fail(OpKind::Read, io("denied")).on_path(&vp(path)));
        }
    }
    for folder in UNLISTABLE {
        fake.schedule(FaultRule::fail(OpKind::List, io("denied")).on_path(&vp(folder)));
    }
    fake
}

/// The documented reasons for the mixed tree under `contains NEEDLE`:
/// sorted `(path, reason)`.
fn mixed_expected() -> Vec<(String, String)> {
    let mut expected = Vec::new();
    for (path, bytes, readable) in mixed_files() {
        if UNLISTABLE
            .iter()
            .any(|folder| path.starts_with(&format!("{folder}/")))
        {
            continue; // never listed, so never judged
        }
        let has = bytes
            .windows(NEEDLE.len())
            .any(|window| window.eq_ignore_ascii_case(NEEDLE.as_bytes()));
        let reason = if !readable {
            Some("unreadable")
        } else if bytes[..bytes.len().min(8192)].contains(&0) {
            Some("binary")
        } else if !has && std::str::from_utf8(bytes).is_err() {
            Some("invalid_encoding")
        } else {
            None
        };
        if let Some(reason) = reason {
            expected.push((path.to_owned(), reason.to_owned()));
        }
    }
    for folder in UNLISTABLE {
        expected.push((folder.to_owned(), "listing_failed".to_owned()));
    }
    expected.push(("/w/missing".to_owned(), "root_failed".to_owned()));
    expected.sort();
    expected
}

/// Mixed root failures: the walk is still `exhausted` (the 2.3 contract),
/// but coverage says it is incomplete, per root and in total, and every
/// skipped entry is listed with its reason — in walk (root) order, the same
/// whatever the page size.
#[test]
fn mixed_root_failures_are_incomplete_coverage_with_paged_reasons() {
    let mut wire = wire_over(mixed_tree());
    let roots: Vec<Value> = MIXED_ROOTS
        .iter()
        .map(|root| json!({ "path": root }))
        .collect();
    let (_, status) = wire.search(json!({ "roots": roots, "content": NEEDLE }));
    assert_eq!(status["outcome"], "exhausted", "{status}");
    assert_eq!(
        root_states(&status),
        ["complete", "failed", "partial"],
        "{status}"
    );
    assert_eq!(status["coverage"]["complete"], false, "{status}");

    let expected = mixed_expected();
    let one_page = all_entries(&mut wire, FIND_SKIPPED_PAGE_MAX);
    let mut sorted = one_page.clone();
    sorted.sort();
    assert_eq!(sorted, expected);
    assert_eq!(all_entries(&mut wire, 2), one_page, "paging is stable");
    // Walk order: every entry of a root before any of a later root.
    let root_of = |path: &str| {
        MIXED_ROOTS
            .iter()
            .position(|root| path == *root || path.starts_with(&format!("{root}/")))
            .expect("entry under a root")
    };
    let order: Vec<usize> = one_page.iter().map(|(path, _)| root_of(path)).collect();
    let mut in_order = order.clone();
    in_order.sort_unstable();
    assert_eq!(order, in_order, "{one_page:?}");

    let head = skipped_page(&mut wire, None, 0, 1).expect("page");
    assert_eq!(head["total"], expected.len() as u64, "{head}");
    assert_eq!(head["retained"], expected.len() as u64, "{head}");
    assert_eq!(head["more_not_retained"], false, "{head}");

    // Per-reason counters agree with the entries.
    let mut by_reason: BTreeMap<String, u64> = BTreeMap::new();
    for (_, reason) in &expected {
        *by_reason.entry(reason.clone()).or_default() += 1;
    }
    for (reason, counter_name) in [
        ("unreadable", "skipped_unreadable"),
        ("invalid_encoding", "skipped_invalid_encoding"),
        ("binary", "skipped_binary"),
        ("listing_failed", "skipped_listing_failures"),
    ] {
        assert_eq!(
            counter(&status, counter_name),
            by_reason.get(reason).copied().unwrap_or(0),
            "{counter_name}: {status}"
        );
    }
    // Failures carry their cause; content skips of readable files do not.
    let full = skipped_page(&mut wire, None, 0, FIND_SKIPPED_PAGE_MAX).expect("page");
    for entry in full["entries"].as_array().expect("entries") {
        let has_cause = matches!(
            entry["reason"].as_str(),
            Some("unreadable" | "listing_failed" | "root_failed")
        );
        assert_eq!(entry["failure"].is_object(), has_cause, "{entry}");
    }
}

/// `complete` and `content_reads` tell apart: a name-only search (reads
/// nothing, a binary file is just a hit), a content search that judged
/// every file, and one that had to skip a binary file.
#[test]
fn coverage_complete_and_content_reads_distinguish_name_only_from_content_searches() {
    let files: [(&str, &[u8]); 3] = [
        ("/c/a.txt", b"needle here"),
        ("/c/b.txt", b"nothing"),
        ("/c/img.bin", b"\0\0"),
    ];
    let mut builder = FakeVfs::builder().dir("/").dir("/c");
    for (path, bytes) in files {
        builder = builder.file_with_content(path, bytes.to_vec());
    }
    let mut wire = wire_over(builder.build());
    let count = |filter: &dyn Fn(&str) -> bool| {
        files.iter().filter(|(path, _)| filter(path)).count() as u64
    };

    let (hits, status) = wire.search(json!({ "roots": [{ "path": "/c" }], "name": "*" }));
    assert_eq!(hits.len() as u64, count(&|_| true), "{status}");
    assert_eq!(counter(&status, "content_reads"), 0, "{status}");
    assert_eq!(status["coverage"]["complete"], true, "{status}");
    assert_eq!(skipped_page(&mut wire, None, 0, 10).unwrap()["total"], 0);

    let (_, status) = wire.search(json!({
        "roots": [{ "path": "/c" }], "name": "*.txt", "content": NEEDLE,
    }));
    assert_eq!(
        counter(&status, "content_reads"),
        count(&|path| path.ends_with(".txt")),
        "{status}"
    );
    assert_eq!(status["coverage"]["complete"], true, "{status}");

    let (_, status) = wire.search(json!({ "roots": [{ "path": "/c" }], "content": NEEDLE }));
    assert_eq!(
        counter(&status, "content_reads"),
        count(&|_| true),
        "{status}"
    );
    assert_eq!(status["coverage"]["complete"], false, "{status}");
}

/// A single root with an unlistable folder is `partial`, and a failed root
/// next to a good one fails alone: both searches still end `exhausted`, but
/// neither is complete coverage. A repeated root is not a gap.
#[test]
fn a_partial_or_failed_root_is_not_complete_coverage() {
    let fake = FakeVfs::builder()
        .dir("/")
        .dir("/p")
        .dir("/p/sub")
        .dir("/q")
        .file("/p/top.txt", 1)
        .file("/p/sub/in.txt", 1)
        .file("/q/only.txt", 1)
        .build();
    fake.schedule(FaultRule::fail(OpKind::List, io("denied")).on_path(&vp("/p/sub")));
    let mut wire = wire_over(fake);
    let (_, status) = wire.search(json!({ "roots": [{ "path": "/p" }], "name": "*" }));
    assert_eq!(status["outcome"], "exhausted", "{status}");
    assert_eq!(root_states(&status), ["partial"], "{status}");
    assert_eq!(status["coverage"]["complete"], false, "{status}");
    assert_eq!(counter(&status, "skipped_listing_failures"), 1, "{status}");

    // Nothing is skipped under `/q`; only the missing root is a gap.
    let (hits, status) = wire.search(json!({
        "roots": [{ "path": "/q" }, { "path": "/missing" }], "name": "*",
    }));
    assert_eq!(hits, ["/q/only.txt"], "{status}");
    assert_eq!(status["outcome"], "exhausted", "{status}");
    assert_eq!(root_states(&status), ["complete", "failed"], "{status}");
    assert_eq!(status["coverage"]["complete"], false, "{status}");

    let (_, status) = wire.search(json!({
        "roots": [{ "path": "/q" }, { "path": "/q" }], "name": "*",
    }));
    assert_eq!(root_states(&status), ["complete", "duplicate"], "{status}");
    assert_eq!(status["coverage"]["complete"], true, "{status}");
}

/// Details are bounded: a page holds at most `FIND_SKIPPED_PAGE_MAX`
/// entries, a session retains at most `FIND_SKIPPED_RETAINED_MAX`; past
/// that, counts go on and the answer says more were not retained.
#[test]
fn skip_details_are_bounded_while_counts_continue() {
    let extra = 25;
    let total = FIND_SKIPPED_RETAINED_MAX + extra;
    let mut builder = FakeVfs::builder().dir("/").dir("/big");
    for index in 0..total {
        builder = builder.file(&format!("/big/f{index:05}.txt"), 1);
    }
    let mut wire = wire_over(builder.build());
    // FakeVfs reports no modified time: every file is skipped for the date.
    let (_, status) = wire.search(json!({
        "roots": [{ "path": "/big" }],
        "modified": { "kind": "within", "amount": 1, "unit": "days" },
    }));
    assert_eq!(counter(&status, "skipped_unknown_metadata"), total as u64);

    let head = skipped_page(&mut wire, None, 0, u32::MAX).expect("page");
    assert_eq!(head["total"], total as u64, "{}", head["total"]);
    assert_eq!(head["retained"], FIND_SKIPPED_RETAINED_MAX as u64);
    assert_eq!(head["more_not_retained"], true);
    assert_eq!(
        head["entries"].as_array().expect("entries").len(),
        FIND_SKIPPED_PAGE_MAX as usize
    );
    let tail = skipped_page(&mut wire, None, FIND_SKIPPED_RETAINED_MAX as u64 - 3, 10).unwrap();
    assert_eq!(tail["entries"].as_array().expect("entries").len(), 3);
    assert_eq!(tail["entries"][0]["reason"], "unknown_metadata");
}

/// The details belong to one session: naming a replaced one is refused,
/// and with no session there is nothing to page.
#[test]
fn skip_details_refuse_a_replaced_or_missing_session() {
    let fake = FakeVfs::builder()
        .dir("/")
        .dir("/s")
        .file("/s/a.txt", 1)
        .build();
    let mut wire = wire_over(fake);
    let refused = skipped_page(&mut wire, None, 0, 1).expect_err("no session yet");
    assert_eq!(refused, json!("NoFindSession"));

    let (_, first) = wire.search(json!({ "roots": [{ "path": "/s" }] }));
    let first_session = first["session"].as_u64().expect("session id");
    assert!(skipped_page(&mut wire, Some(first_session), 0, 1).is_ok());
    wire.search(json!({ "roots": [{ "path": "/s" }] }));
    let refused = skipped_page(&mut wire, Some(first_session), 0, 1).expect_err("stale");
    assert!(
        refused.to_string().contains("StaleFindSession"),
        "{refused}"
    );
}

/// `failure` is the cause of a *failed search* only, the same way for one
/// root or several: a folder that could not be listed below a root, or one
/// failed root among good ones, leaves it empty (the search is `exhausted`;
/// `coverage.roots` and `Query::FindSkipped` carry those causes); a search
/// whose every root failed reports its first root's cause.
#[test]
fn failure_is_set_only_when_the_search_itself_failed() {
    let fake = FakeVfs::builder()
        .dir("/")
        .dir("/p")
        .dir("/p/sub")
        .dir("/q")
        .file("/q/only.txt", 1)
        .build();
    fake.schedule(FaultRule::fail(OpKind::List, io("denied")).on_path(&vp("/p/sub")));
    let mut wire = wire_over(fake);
    for roots in [
        json!([{ "path": "/p" }]),
        json!([{ "path": "/q" }, { "path": "/missing" }]),
    ] {
        let (_, status) = wire.search(json!({ "roots": roots, "name": "*" }));
        assert_eq!(status["outcome"], "exhausted", "{status}");
        assert!(status["failure"].is_null(), "{status}");
        match wire.query(Query::Find { offset: 0, len: 1 }) {
            Ok(QueryResult::Find(found)) => {
                assert!(found.window.listing_error.is_none(), "{roots}");
            }
            other => panic!("Query::Find answered {other:?}"),
        }
    }
    for roots in [
        json!([{ "path": "/missing" }]),
        json!([{ "path": "/missing" }, { "path": "/gone" }]),
    ] {
        let (_, status) = wire.search(json!({ "roots": roots, "name": "*" }));
        assert_eq!(status["outcome"], "failed", "{status}");
        assert_eq!(
            status["failure"], status["coverage"]["roots"][0]["failure"],
            "the first root's cause: {status}"
        );
    }
}
