//! Authoritative find outcome, submitted-query metadata, session identity and
//! the row-free status query (change `workspace-find-redesign`, task 2.3;
//! `frontend-api` "Find results are readable over the wire API").
//!
//! Every test drives the real wire path (`find.start`/`find.stop` through the
//! registry, `Query::Find` / `Query::FindStatus` through `handle_query`) and
//! derives its expected values from the fixture it builds.
//!
//! * A stopped walk must not read as exhausted: the hung subdirectory holds
//!   hits the stopped walk never reaches, so a handler that settles a stop as
//!   `Exhausted` (or never records an outcome) fails.
//! * Session identity: the status of a replaced session is a typed stale
//!   error, never the replacement's status.
//! * Row-free status: `FindSession::rows_served` counts every hit row a query
//!   materialises; the status query must leave it unchanged while a find
//!   window of the same session moves it.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, EnumerationPhase, FindOutcome, FindQueryInfo, FindQueryTarget,
    FindQueryText, FindResult, FindStatus, PaneSide, Query, QueryResult, FIND_QUERY_TEXT_MAX_BYTES,
};
use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind};
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use serde_json::{json, Value};

use crate::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};

const SEARCH: &str = "/search";
const DEEP: &str = "/search/deep";
const PATTERN: &str = "*.txt";

/// Root-level hits the walk publishes before it ever lists [`DEEP`].
const ROOT_HITS: [&str; 2] = ["/search/alpha.txt", "/search/bravo.txt"];
/// Hits only a walk that lists [`DEEP`] can find.
const DEEP_HITS: [&str; 2] = ["/search/deep/charlie.txt", "/search/deep/delta.txt"];

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn fixture() -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder().dir("/").dir(SEARCH).dir(DEEP);
    for hit in ROOT_HITS.iter().chain(DEEP_HITS.iter()) {
        builder = builder.file_with_content(hit, b"needle in text".to_vec());
    }
    Arc::new(builder.file("/search/other.md", 3).build())
}

struct Wire {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    vfs: Arc<FakeVfs>,
}

impl Wire {
    fn new() -> Self {
        let vfs = fixture();
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let ws = Workspace::new(table, vp("/"), vp("/")).expect("workspace");
        for side in [PaneSide::Left, PaneSide::Right] {
            let session = ws.column(side).active().file().expect("file tab").session();
            wait_until(|| session.is_complete(), "listing never completed");
        }
        Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
            vfs,
        }
    }

    fn exec(&mut self, id: &str, args: Value) -> Result<Option<QueryResult>, ApiError> {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args,
            },
        )
    }

    fn run(&mut self, id: &str, args: Value) {
        if let Err(err) = self.exec(id, args.clone()) {
            panic!("{id} {args} failed: {err:?}");
        }
    }

    fn ask(&mut self, query: Query) -> Result<QueryResult, ApiError> {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
    }

    fn find(&mut self, len: u32) -> FindResult {
        match self.ask(Query::Find { offset: 0, len }) {
            Ok(QueryResult::Find(result)) => result,
            other => panic!("Query::Find answered {other:?}"),
        }
    }

    fn status(&mut self, session: Option<u64>) -> Result<FindStatus, ApiError> {
        self.ask(Query::FindStatus { session })
            .map(|result| match result {
                QueryResult::FindStatus(status) => status,
                other => panic!("Query::FindStatus answered {other:?}"),
            })
    }

    fn start(&mut self, args: Value) {
        self.run("find.start", args);
    }

    fn wait_find(&self) {
        let session = self.ws.find_session().expect("find session");
        wait_until(|| session.is_complete(), "find never settled");
    }

    /// Park the next listing of `path` until the returned gate is released.
    fn hang_listing(&self, path: &str) -> HangGate {
        let (rule, gate) = FaultRule::hang(OpKind::List);
        self.vfs.schedule(rule.on_path(&vp(path)));
        gate
    }
}

fn wait_until(mut done: impl FnMut() -> bool, message: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(done(), "{message}");
}

fn hit_names(result: &FindResult) -> Vec<String> {
    result
        .window
        .rows
        .iter()
        .map(|row| row.name.clone())
        .collect()
}

fn text(value: &str) -> FindQueryText {
    FindQueryText {
        text: value.to_owned(),
        truncated: false,
    }
}

// ------------------------------------------------------------ outcomes ---

#[test]
fn find_outcome_exhausted_walk_reports_exhausted_and_keeps_legacy_fields() {
    let mut wire = Wire::new();
    wire.start(json!({ "name": PATTERN, "root": SEARCH }));
    wire.wait_find();

    let result = wire.find(100);
    let expected: Vec<&str> = ROOT_HITS.iter().chain(DEEP_HITS.iter()).copied().collect();
    assert_eq!(hit_names(&result), expected, "the walk found every hit");
    assert_eq!(result.outcome, FindOutcome::Exhausted);
    assert!(
        result.window.complete,
        "complete keeps meaning: poller may stop"
    );
    assert_eq!(result.window.enumeration_phase, EnumerationPhase::Complete);
    assert_eq!(result.window.listing_error, None);
}

#[test]
fn find_outcome_running_walk_reports_running() {
    let mut wire = Wire::new();
    let gate = wire.hang_listing(SEARCH);
    wire.start(json!({ "name": PATTERN, "root": SEARCH }));
    assert!(
        gate.wait_until_entered(Duration::from_secs(2)),
        "worker must enter the hung root listing"
    );

    let result = wire.find(100);
    assert_eq!(result.outcome, FindOutcome::Running);
    assert!(!result.window.complete);
    let status = wire.status(None).expect("status of a running walk");
    assert_eq!(status.outcome, FindOutcome::Running);
    assert!(!status.complete);

    gate.release();
    wire.wait_find();
}

#[test]
fn find_outcome_stop_remains_distinguishable_after_requery() {
    let mut wire = Wire::new();
    let gate = wire.hang_listing(DEEP);
    wire.start(json!({ "name": PATTERN, "root": SEARCH, "content": "needle" }));
    assert!(
        gate.wait_until_entered(Duration::from_secs(2)),
        "worker must enter the hung subdirectory listing"
    );
    // Other workers read the contents, so the root's hits may still be coming.
    wait_until(
        || wire.find(100).window.rows.len() == ROOT_HITS.len(),
        "the root's hits never arrived",
    );
    wire.run("find.stop", Value::Null);
    gate.release();
    wire.wait_find();

    // A fresh controller knows nothing but the wire.
    let result = wire.find(100);
    assert_eq!(
        hit_names(&result),
        ROOT_HITS.to_vec(),
        "partial results kept"
    );
    assert_eq!(
        result.outcome,
        FindOutcome::Stopped,
        "a stopped walk must not claim successful exhaustion"
    );
    // Legacy mapping, unchanged: a stop settles Complete / complete=true.
    assert!(result.window.complete);
    assert_eq!(result.window.enumeration_phase, EnumerationPhase::Complete);
    let query = result.query.expect("submitted criteria on the observation");
    assert_eq!(query.root, text(SEARCH));
    assert_eq!(query.name, text(PATTERN));
    assert_eq!(query.content, Some(text("needle")));

    let status = wire.status(None).expect("status of a stopped walk");
    assert_eq!(status.outcome, FindOutcome::Stopped);
    assert_eq!(status.total, ROOT_HITS.len() as u64);
}

#[test]
fn find_outcome_stop_after_exhaustion_stays_exhausted() {
    let mut wire = Wire::new();
    wire.start(json!({ "name": PATTERN, "root": SEARCH }));
    wire.wait_find();
    wire.run("find.stop", Value::Null);

    assert_eq!(wire.find(100).outcome, FindOutcome::Exhausted);
}

#[test]
fn find_outcome_failed_root_reports_failed_with_cause() {
    let mut wire = Wire::new();
    wire.start(json!({ "name": PATTERN, "root": "/no-such-root" }));
    wire.wait_find();

    let result = wire.find(10);
    assert_eq!(result.outcome, FindOutcome::Failed);
    assert_eq!(result.window.enumeration_phase, EnumerationPhase::Failed);
    let window_cause = result
        .window
        .listing_error
        .expect("failure cause on window");

    let status = wire.status(None).expect("status of a failed walk");
    assert_eq!(status.outcome, FindOutcome::Failed);
    assert_eq!(status.failure, Some(window_cause));
}

// ------------------------------------------------- submitted-query info ---

#[test]
fn find_outcome_submitted_query_records_every_find_start_criterion() {
    let mut wire = Wire::new();
    let args = json!({
        "name": "al.*",
        "content": "needle",
        "root": SEARCH,
        "match_case": true,
        "regex": true,
        "whole_words": true,
        "target": "files",
        "size_min": 2,
        "size_max": 4096,
        "modified_within_days": 30,
        "max_depth": 1,
    });
    wire.start(args.clone());
    wire.wait_find();

    let expected = FindQueryInfo {
        skip_git_ignored: false,
        index: quickthorn_api::FindIndexMode::Auto,
        root: text(SEARCH),
        name: text("al.*"),
        content: Some(text("needle")),
        match_case: true,
        regex: true,
        whole_words: true,
        target: FindQueryTarget::Files,
        size_min: Some(2),
        size_max: Some(4096),
        modified_within_days: Some(30),
        max_depth: Some(1),
        // Task 6.1: the same legacy arguments, as the typed model maps them.
        scope: quickthorn_api::FindScope::Custom,
        roots: vec![quickthorn_api::FindQueryRoot {
            source: quickthorn_api::FindSource::Walk,
            fallback_reason: Some(quickthorn_api::FindIndexFallbackReason::CriteriaNotSupported),
            path: text(SEARCH),
            remote: None,
        }],
        name_mode: quickthorn_api::FindNameMode::Regex,
        name_target: quickthorn_api::FindNameTarget::Name,
        name_match_case: true,
        content_mode: quickthorn_api::FindContentMode::Contains,
        content_match_case: true,
        content_whole_word: true,
        extension_groups: Vec::new(),
        modified: Some(quickthorn_api::FindModified::Within {
            amount: 30,
            unit: quickthorn_api::FindAgeUnit::Days,
        }),
        hidden: quickthorn_api::FindHidden::Include,
        exclude_files: Vec::new(),
        exclude_folders: Vec::new(),
        search_archives: false,
        max_archive_depth: quickthorn_api::FIND_ARCHIVE_DEPTH_DEFAULT,
    };
    assert_eq!(wire.find(10).query, Some(expected.clone()));
    assert_eq!(wire.status(None).expect("status").query, Some(expected));
}

#[test]
fn find_outcome_submitted_query_resolves_defaults_to_what_the_walk_used() {
    let mut wire = Wire::new();
    // Root omitted → the active pane's path; empty content → no content.
    wire.start(json!({ "name": PATTERN, "content": "" }));
    wire.wait_find();

    let query = wire.find(10).query.expect("submitted criteria");
    let active = wire
        .ws
        .column(wire.ws.active_side())
        .active()
        .file()
        .expect("file tab")
        .path()
        .display();
    assert_eq!(query.root, text(&active));
    assert_eq!(query.content, None);
    assert_eq!(query.target, FindQueryTarget::All);
    assert!(!query.match_case && !query.regex && !query.whole_words);
    assert_eq!(
        (
            query.size_min,
            query.size_max,
            query.modified_within_days,
            query.max_depth
        ),
        (None, None, None, None)
    );
}

#[test]
fn find_outcome_submitted_text_is_bounded_with_a_truncation_marker() {
    let mut wire = Wire::new();
    // Two-byte characters so a byte cut can land inside one.
    let long: String = "é".repeat(FIND_QUERY_TEXT_MAX_BYTES);
    wire.start(json!({ "name": PATTERN, "root": SEARCH, "content": long }));
    wire.wait_find();

    let content = wire
        .find(10)
        .query
        .expect("submitted criteria")
        .content
        .expect("content criterion");
    assert!(content.truncated, "an over-long criterion says it was cut");
    assert!(content.text.len() <= FIND_QUERY_TEXT_MAX_BYTES);
    assert!(
        content.text.len() > FIND_QUERY_TEXT_MAX_BYTES - "é".len(),
        "the cut keeps as much as fits"
    );
    assert!(long.starts_with(&content.text), "a prefix of what was sent");
}

// ------------------------------------------- session identity / staleness ---

#[test]
fn find_outcome_replaced_session_is_rejected_as_stale() {
    let mut wire = Wire::new();
    wire.start(json!({ "name": PATTERN, "root": SEARCH }));
    wire.wait_find();
    let first = wire.status(None).expect("first status").session;
    assert_eq!(
        wire.find(1).window.source_id,
        first,
        "one identity per session"
    );

    wire.start(json!({ "name": "*.md", "root": SEARCH }));
    wire.wait_find();
    let second = wire.status(None).expect("second status");
    assert_ne!(second.session, first, "each find.start is a new session");
    assert_eq!(wire.find(1).window.source_id, second.session);

    let err = wire
        .status(Some(first))
        .expect_err("a status for the replaced session must be refused");
    assert_eq!(
        err.kind,
        ApiErrorKind::StaleFindSession {
            expected: first,
            actual: second.session,
        }
    );
    let current = wire
        .status(Some(second.session))
        .expect("the live session answers");
    assert_eq!(current.total, 1, "the replacement's own hit count");
}

#[test]
fn find_outcome_status_without_a_session_is_typed() {
    let mut wire = Wire::new();
    let err = wire.status(None).expect_err("no session");
    assert_eq!(err.kind, ApiErrorKind::NoFindSession);
}

// ------------------------------------------------------ row-free status ---

#[test]
fn find_outcome_background_status_builds_no_result_rows() {
    let mut wire = Wire::new();
    wire.start(json!({ "name": PATTERN, "root": SEARCH }));
    wire.wait_find();
    let all_hits = (ROOT_HITS.len() + DEEP_HITS.len()) as u64;

    let before = wire.ws.find_session().expect("session").rows_served();
    let status = wire.status(None).expect("status");
    assert_eq!(status.total, all_hits);
    assert_eq!(status.outcome, FindOutcome::Exhausted);
    assert_eq!(
        wire.ws.find_session().expect("session").rows_served(),
        before,
        "status must not materialise any hit row"
    );

    // The counter is live: a window of the same session moves it.
    wire.find(1);
    assert_eq!(
        wire.ws.find_session().expect("session").rows_served(),
        before + 1
    );
}

// ------------------------------------------------------ legacy decoding ---

#[test]
fn find_outcome_missing_legacy_metadata_reads_as_unknown() {
    let mut wire = Wire::new();
    wire.start(json!({ "name": PATTERN, "root": SEARCH }));
    wire.wait_find();

    let mut legacy = serde_json::to_value(wire.find(10)).expect("serialize");
    let object = legacy.as_object_mut().expect("object");
    assert!(object.remove("outcome").is_some(), "outcome is on the wire");
    assert!(object.remove("query").is_some(), "query is on the wire");
    let decoded: FindResult = serde_json::from_value(legacy).expect("legacy decodes");
    assert!(decoded.window.complete);
    assert_eq!(
        decoded.outcome,
        FindOutcome::Unknown,
        "missing outcome is unknown, never proof of exhaustion"
    );
    assert_eq!(decoded.query, None);
}
