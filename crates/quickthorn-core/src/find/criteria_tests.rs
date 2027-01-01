//! The shared typed find criteria model (change `workspace-find-redesign`,
//! task 6.1; `find-files` "Search scope and criteria are explicit shared
//! state", `frontend-api` "Expanded criteria and result views are shared
//! bounded contracts").
//!
//! Every test drives the real wire path — `find.start` through the registry,
//! `Query::FindStatus` / `Query::Find` through `handle_query` — and compares
//! JSON, so what is pinned is the contract a frontend sees:
//!
//! * legacy arguments keep their meaning and are reported in the new fields;
//!   the same search spelled with the new fields finds the same hits;
//! * contradictory legacy + new flags, list/byte limits and malformed values
//!   are refused with a typed error naming the field;
//! * a criterion the engine cannot honour yet is refused, never ignored;
//! * submitted roots carry an identity that reopens the same place.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, Command, PaneSide, Query, QueryResult};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use serde_json::{json, Value};

use crate::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};

const SEARCH: &str = "/search";
const DEEP: &str = "/search/deep";
const DEEPER: &str = "/search/deep/deeper";

/// `(path, content)` — each file differs from the hit in exactly one respect
/// the criteria test (name case, content case, whole word, depth), so a flag
/// that is dropped or mis-mapped changes the hit set.
const FILES: [(&str, &str); 6] = [
    ("/search/alpha.txt", "a needle here"),
    ("/search/Alpha.txt", "a needle here"),
    ("/search/alpha2.txt", "a Needle here"),
    ("/search/alpha3.txt", "needles only"),
    ("/search/deep/alpha4.txt", "one needle"),
    ("/search/deep/deeper/alpha5.txt", "one needle"),
];

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn fixture() -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder()
        .dir("/")
        .dir(SEARCH)
        .dir(DEEP)
        .dir(DEEPER);
    for (path, content) in FILES {
        builder = builder.file_with_content(path, content.as_bytes().to_vec());
    }
    Arc::new(builder.build())
}

/// Hits of "name starts with `alpha` (case-sensitive), content has the
/// whole word `needle` (case-sensitive), at most one level below
/// [`SEARCH`]" — computed from [`FILES`], independently of the engine.
fn expected_strict_hits() -> Vec<String> {
    FILES
        .iter()
        .filter(|(path, content)| {
            let relative = path.strip_prefix("/search/").expect("under search");
            let depth = relative.matches('/').count();
            let name = relative.rsplit('/').next().expect("name");
            name.starts_with("alpha")
                && depth <= 1
                && content
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|word| word == "needle")
        })
        .map(|(path, _)| (*path).to_owned())
        .collect()
}

struct Wire {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
}

impl Wire {
    fn new() -> Self {
        let vfs = fixture();
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let ws = Workspace::new(table, vp(SEARCH), vp("/")).expect("workspace");
        for side in [PaneSide::Left, PaneSide::Right] {
            let session = ws.column(side).active().file().expect("file tab").session();
            wait_until(|| session.is_complete(), "listing never completed");
        }
        Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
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

    /// Start, wait for the walk, and return (hits, submitted query JSON).
    fn search(&mut self, args: Value) -> (Vec<String>, Value) {
        if let Err(err) = self.exec("find.start", args.clone()) {
            panic!("find.start {args} failed: {err:?}");
        }
        let session = self.ws.find_session().expect("find session");
        wait_until(|| session.is_complete(), "find never settled");
        let result = match handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            Query::Find {
                offset: 0,
                len: 100,
            },
        ) {
            Ok(QueryResult::Find(result)) => result,
            other => panic!("Query::Find answered {other:?}"),
        };
        let hits = result
            .window
            .rows
            .iter()
            .map(|row| row.name.clone())
            .collect();
        let query = serde_json::to_value(result.query).expect("query serializes");
        (hits, query)
    }

    /// `find.start` must be refused; the typed error kind as JSON.
    fn refusal(&mut self, args: Value) -> Value {
        match self.exec("find.start", args.clone()) {
            Ok(_) => panic!("find.start {args} must be refused"),
            Err(err) => serde_json::to_value(&err.kind).expect("kind serializes"),
        }
    }

    fn session_id(&mut self) -> Value {
        match handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            Query::FindStatus { session: None },
        ) {
            Ok(QueryResult::FindStatus(status)) => json!(status.session),
            other => panic!("Query::FindStatus answered {other:?}"),
        }
    }
}

fn wait_until(mut done: impl FnMut() -> bool, message: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(done(), "{message}");
}

fn field_error(field: &str, problem: Value) -> Value {
    json!({ "InvalidFindCriteria": { "field": field, "problem": problem } })
}

fn contradicts(field: &str, with: &str) -> Value {
    field_error(field, json!({ "kind": "contradicts", "with": with }))
}

fn invalid(field: &str) -> Value {
    field_error(field, json!({ "kind": "invalid_value" }))
}

fn text(value: &str) -> Value {
    json!({ "text": value, "truncated": false })
}

// ------------------------------------------------------ legacy mapping ---

#[test]
fn find_criteria_legacy_arguments_map_onto_the_new_fields_and_find_the_same_hits() {
    let mut wire = Wire::new();
    let legacy = json!({
        "name": "^alpha",
        "content": "needle",
        "root": SEARCH,
        "match_case": true,
        "regex": true,
        "whole_words": true,
        "target": "files",
        "size_min": 1,
        "size_max": 4096,
        "max_depth": 1,
    });
    let spelled_new = json!({
        "name": "^alpha",
        "content": "needle",
        "scope": "custom",
        "roots": [{ "path": SEARCH }],
        "name_mode": "regex",
        "name_target": "name",
        "name_match_case": true,
        "content_mode": "contains",
        "content_match_case": true,
        "content_whole_word": true,
        "target": "files",
        "size_min": 1,
        "size_max": 4096,
        "hidden": "include",
        "max_depth": 1,
    });

    let (legacy_hits, legacy_query) = wire.search(legacy);
    let expected = expected_strict_hits();
    assert!(!expected.is_empty(), "fixture must select at least one hit");
    assert_eq!(legacy_hits, expected, "legacy flags keep their meaning");

    // The legacy summary reports the new fields it maps onto…
    for (field, value) in [
        ("scope", json!("custom")),
        (
            "roots",
            json!([{ "path": text(SEARCH), "source": { "kind": "walk" }, "fallback_reason": "criteria_not_supported" }]),
        ),
        ("name_mode", json!("regex")),
        ("name_target", json!("name")),
        ("name_match_case", json!(true)),
        ("content_mode", json!("contains")),
        ("content_match_case", json!(true)),
        ("content_whole_word", json!(true)),
        ("modified", Value::Null),
        ("hidden", json!("include")),
        ("extension_groups", json!([])),
        ("exclude_files", json!([])),
        ("exclude_folders", json!([])),
        // …and keeps every legacy field for older readers.
        ("root", text(SEARCH)),
        ("match_case", json!(true)),
        ("regex", json!(true)),
        ("whole_words", json!(true)),
        ("modified_within_days", Value::Null),
    ] {
        assert_eq!(legacy_query[field], value, "{field} in {legacy_query}");
    }

    // The same search spelled only with the new fields is the same search.
    let (new_hits, new_query) = wire.search(spelled_new);
    assert_eq!(new_hits, legacy_hits);
    assert_eq!(new_query, legacy_query);
}

#[test]
fn find_criteria_legacy_modified_days_is_the_new_within_days_age() {
    let mut wire = Wire::new();
    let (undated, _) = wire.search(json!({ "name": "alpha" }));
    assert!(!undated.is_empty());
    let (legacy_hits, legacy_query) =
        wire.search(json!({ "name": "alpha", "modified_within_days": 30 }));
    let (new_hits, new_query) = wire.search(json!({
        "name": "alpha",
        "modified": { "kind": "within", "amount": 30, "unit": "days" },
    }));
    // The fixture reports no mtimes, and a date criterion skips entries
    // without one — so an applied age empties the result, an ignored one
    // would not.
    assert!(legacy_hits.is_empty(), "{legacy_hits:?}");
    assert_eq!(new_hits, legacy_hits);
    assert_eq!(new_query, legacy_query);
    assert_eq!(
        legacy_query["modified"],
        json!({ "kind": "within", "amount": 30, "unit": "days" })
    );
    assert_eq!(legacy_query["modified_within_days"], 30);
}

#[test]
fn find_criteria_omitted_criteria_default_to_todays_search() {
    let mut wire = Wire::new();
    let (mut hits, query) = wire.search(json!({ "name": "alpha" }));
    hits.sort();
    // Default text mode: case-insensitive substring over every depth.
    let mut expected: Vec<String> = FILES
        .iter()
        .map(|(path, _)| (*path).to_owned())
        .filter(|path| {
            path.rsplit('/')
                .next()
                .is_some_and(|name| name.to_lowercase().contains("alpha"))
        })
        .collect();
    expected.sort();
    assert_eq!(hits, expected);
    for (field, value) in [
        ("scope", json!("current_pane")),
        (
            "roots",
            json!([{ "path": text(SEARCH), "source": { "kind": "walk" }, "fallback_reason": "no_backend" }]),
        ),
        ("name_mode", json!("text")),
        ("name_target", json!("name")),
        ("name_match_case", json!(false)),
        ("content_mode", json!("contains")),
        ("content_match_case", json!(false)),
        ("content_whole_word", json!(false)),
        ("modified", Value::Null),
        ("hidden", json!("include")),
        ("max_depth", Value::Null),
    ] {
        assert_eq!(query[field], value, "{field} in {query}");
    }
}

#[test]
fn find_criteria_agreeing_legacy_and_new_flags_are_accepted() {
    let mut wire = Wire::new();
    for args in [
        json!({ "name": "^alpha", "regex": true, "name_mode": "regex" }),
        json!({ "name": "alpha", "match_case": true, "name_match_case": true }),
        json!({
            "name": "alpha",
            "content": "needle",
            "whole_words": true,
            "content_whole_word": true,
        }),
        json!({
            "name": "alpha",
            "modified_within_days": 3,
            "modified": { "kind": "within", "amount": 3, "unit": "days" },
        }),
    ] {
        wire.search(args);
    }
}

// ------------------------------------------------------ contradictions ---

#[test]
fn find_criteria_contradictory_flags_fail_naming_the_field_and_keep_the_running_search() {
    let mut wire = Wire::new();
    wire.search(json!({ "name": "alpha" }));
    let before = wire.session_id();

    for (args, expected) in [
        (
            json!({ "name": "a", "regex": true, "name_mode": "text" }),
            contradicts("name_mode", "regex"),
        ),
        (
            json!({ "name": "a", "match_case": true, "name_match_case": false }),
            contradicts("name_match_case", "match_case"),
        ),
        (
            json!({
                "name": "a",
                "content": "x",
                "match_case": true,
                "content_match_case": false,
            }),
            contradicts("content_match_case", "match_case"),
        ),
        (
            json!({
                "name": "a",
                "content": "x",
                "whole_words": true,
                "content_whole_word": false,
            }),
            contradicts("content_whole_word", "whole_words"),
        ),
        (
            json!({ "name": "a", "root": SEARCH, "roots": [{ "path": SEARCH }] }),
            contradicts("roots", "root"),
        ),
        (
            json!({ "name": "a", "root": SEARCH, "scope": "both_panes" }),
            contradicts("scope", "root"),
        ),
        (
            json!({ "name": "a", "scope": "current_pane", "roots": [{ "path": SEARCH }] }),
            contradicts("roots", "scope"),
        ),
        (
            json!({
                "name": "a",
                "modified_within_days": 3,
                "modified": { "kind": "within", "amount": 4, "unit": "days" },
            }),
            contradicts("modified", "modified_within_days"),
        ),
    ] {
        assert_eq!(wire.refusal(args.clone()), expected, "{args}");
    }
    assert_eq!(
        wire.session_id(),
        before,
        "a refused start must not replace the running search"
    );
}

// ---------------------------------------------------- limits and values ---

#[test]
fn find_criteria_list_and_byte_limits_are_enforced_before_support() {
    let mut wire = Wire::new();
    let roots = |count: usize| -> Value {
        Value::Array(
            (0..count)
                .map(|index| json!({ "path": format!("/search/r{index}") }))
                .collect(),
        )
    };
    let patterns = |count: usize| -> Value {
        Value::Array((0..count).map(|index| json!(format!("p{index}"))).collect())
    };

    // At the limit the shape is fine (16 roots are searched — see
    // `roots_tests`); one past it is a limit error naming the bound.
    assert_eq!(
        wire.refusal(json!({ "roots": roots(17) })),
        field_error("roots", json!({ "kind": "too_many", "max": 16 }))
    );
    wire.search(json!({ "exclude_folders": patterns(64) }));
    assert_eq!(
        wire.refusal(json!({ "exclude_folders": patterns(65) })),
        field_error("exclude_folders", json!({ "kind": "too_many", "max": 64 }))
    );
    assert_eq!(
        wire.refusal(json!({ "exclude_files": patterns(65) })),
        field_error("exclude_files", json!({ "kind": "too_many", "max": 64 }))
    );
    wire.search(json!({ "exclude_files": ["x".repeat(255)] }));
    assert_eq!(
        wire.refusal(json!({ "exclude_files": ["x".repeat(256)] })),
        field_error(
            "exclude_files[0]",
            json!({ "kind": "too_long", "max_bytes": 255 })
        )
    );
    assert_eq!(
        wire.refusal(json!({ "extension_groups": patterns(33) })),
        field_error("extension_groups", json!({ "kind": "too_many", "max": 32 }))
    );
    assert_eq!(
        wire.refusal(json!({ "extension_groups": ["g".repeat(65)] })),
        field_error(
            "extension_groups[0]",
            json!({ "kind": "too_long", "max_bytes": 64 })
        )
    );
    let long_root = format!("/{}", "r".repeat(4096));
    assert_eq!(
        wire.refusal(json!({ "roots": [{ "path": long_root }] })),
        field_error(
            "roots[0].path",
            json!({ "kind": "too_long", "max_bytes": 4096 })
        )
    );
    assert_eq!(
        wire.refusal(json!({
            "modified": { "kind": "range", "from": "2026-09-01", "timezone": "Z".repeat(65) },
        })),
        field_error(
            "modified.timezone",
            json!({ "kind": "too_long", "max_bytes": 64 })
        )
    );
}

#[test]
fn find_criteria_malformed_values_fail_naming_the_field() {
    let mut wire = Wire::new();
    let missing = |field: &str| field_error(field, json!({ "kind": "missing" }));
    for (args, expected) in [
        (json!({ "scope": "custom" }), missing("roots")),
        (json!({ "roots": [] }), missing("roots")),
        (
            json!({ "roots": [{ "path": "" }] }),
            invalid("roots[0].path"),
        ),
        (
            json!({ "name": "a", "content_mode": "not_contains" }),
            missing("content"),
        ),
        (
            json!({ "name": "a", "content_whole_word": true }),
            missing("content"),
        ),
        (
            json!({ "exclude_folders": ["node_modules", ""] }),
            invalid("exclude_folders[1]"),
        ),
        (
            json!({ "exclude_folders": ["a/b"] }),
            invalid("exclude_folders[0]"),
        ),
        (
            json!({ "exclude_files": ["a;b"] }),
            invalid("exclude_files[0]"),
        ),
        (
            json!({ "extension_groups": ["Not An Id"] }),
            invalid("extension_groups[0]"),
        ),
        (
            json!({ "modified": { "kind": "within", "amount": 0, "unit": "days" } }),
            invalid("modified.amount"),
        ),
        (
            json!({ "modified": { "kind": "older_than", "amount": 100_001, "unit": "hours" } }),
            invalid("modified.amount"),
        ),
        (
            json!({ "modified": { "kind": "range", "timezone": "UTC" } }),
            missing("modified.from"),
        ),
        (
            json!({ "modified": { "kind": "range", "from": "2026-02-30", "timezone": "UTC" } }),
            invalid("modified.from"),
        ),
        (
            json!({ "modified": { "kind": "range", "to": "2026-9-01", "timezone": "UTC" } }),
            invalid("modified.to"),
        ),
        (
            json!({
                "modified": {
                    "kind": "range",
                    "from": "2026-09-10",
                    "to": "2026-09-01",
                    "timezone": "UTC",
                },
            }),
            invalid("modified.to"),
        ),
        (
            json!({ "modified": { "kind": "range", "from": "2026-09-01", "timezone": "" } }),
            invalid("modified.timezone"),
        ),
        (
            json!({
                "modified": { "kind": "range", "from": "2026-09-01", "timezone": "Europe/Ljubljana; x" },
            }),
            invalid("modified.timezone"),
        ),
    ] {
        assert_eq!(wire.refusal(args.clone()), expected, "{args}");
    }
    // Discriminating: a real leap day in the local zone is well-formed and
    // searched (6.5); a well-formed zone name that is not this machine's
    // local zone is refused on the zone field only.
    wire.search(json!({
        "modified": { "kind": "range", "from": "2028-02-29", "timezone": "local" },
    }));
    assert_eq!(
        wire.refusal(json!({
            "modified": { "kind": "range", "from": "2028-02-29", "timezone": "Not/This_Zone" },
        })),
        invalid("modified.timezone")
    );
}

#[test]
fn find_criteria_name_regex_errors_are_field_errors() {
    let mut wire = Wire::new();
    let bad = field_error("name", json!({ "kind": "invalid_regex" }));
    assert_eq!(wire.refusal(json!({ "name": "(", "regex": true })), bad);
    assert_eq!(
        wire.refusal(json!({ "name": "ok; (", "name_mode": "regex" })),
        bad
    );
}

// ------------------------------------------------- applied, recorded ---

#[test]
fn find_criteria_the_negative_content_rule_is_applied_and_recorded() {
    let mut wire = Wire::new();
    // Every criterion is applied (the matching, type, date and negative
    // content suites prove each one); here: `not_contains` is accepted and
    // recorded in the submitted query.
    let args = json!({ "content": "x", "content_mode": "not_contains" });
    let (_, query) = wire.search(args.clone());
    assert_eq!(query["content_mode"], "not_contains", "{args}: {query}");
}

#[test]
fn find_criteria_unknown_argument_keys_are_refused() {
    let mut wire = Wire::new();
    // A misspelled criterion must never read as "no criterion".
    let kind = wire.refusal(json!({ "name": "a", "exclude_folder": ["node_modules"] }));
    assert_eq!(kind, json!("InvalidArguments"));
}

// ------------------------------------------------------- root identity ---

#[test]
fn find_criteria_submitted_roots_reopen_the_same_place() {
    let mut wire = Wire::new();
    // Omitted scope → the active pane, resolved at submission.
    let (hits, query) = wire.search(json!({ "name": "alpha" }));
    let roots = query["roots"].as_array().expect("roots").clone();
    assert_eq!(roots.len(), 1, "{query}");

    // Reopen from the observation alone: the submitted root identity (path
    // plus remote identity, when there is one) is resubmitted verbatim.
    let reopen_roots: Vec<Value> = roots
        .iter()
        .map(|root| {
            let mut arg = json!({ "path": root["path"]["text"] });
            if let Some(remote) = root.get("remote").filter(|remote| !remote.is_null()) {
                arg["remote"] = remote.clone();
            }
            arg
        })
        .collect();
    let (reopened_hits, reopened) = wire.search(json!({
        "name": "alpha",
        "scope": "custom",
        "roots": reopen_roots,
    }));
    assert_eq!(reopened_hits, hits);
    assert_eq!(reopened["roots"], query["roots"]);
    assert_eq!(reopened["scope"], "custom");

    // A root whose recorded remote identity no longer matches what that path
    // names is refused, never searched as if it were the same place.
    let stale = json!({
        "protocol": "sftp",
        "host": "files.example",
        "port": 22,
        "username": "me",
        "root": "/",
        "relative_path": "search",
    });
    assert_eq!(
        wire.refusal(json!({ "roots": [{ "path": SEARCH, "remote": stale }] })),
        invalid("roots[0].remote")
    );
}
