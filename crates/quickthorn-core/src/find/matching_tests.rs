//! Name modes, relative-path target, independent case flags and content
//! regex (change `workspace-find-redesign`, task 6.4; `find-files` "Search
//! scope and criteria are explicit shared state", "Content coverage is
//! truthful").
//!
//! Driven through the real wire (`find.start` → `Query::Find`), so what is
//! pinned is what a frontend gets. Every expected hit set is computed from
//! the fixture by a small reference rule written here, independently of the
//! engine:
//!
//! * `text` / `wildcard` / `exact` / `regex` each select a different subset
//!   of one fixture;
//! * `relative_path` matches the path below the root each hit was found
//!   under, `/`-separated, across several (and nested) roots;
//! * name and content case flags are independent;
//! * Unicode case rules are the documented ones (lowercase mapping for the
//!   non-regex modes, the regex crate's simple case folding for regex);
//! * content regex is matched line by line, across read chunks, with a
//!   field-local `content` error when it does not compile.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::VfsProvider;
use serde_json::{json, Value};

use super::roots_tests::Wire;

/// A workspace over `vfs` with both panes at `pane`.
fn wire(vfs: FakeVfs, pane: &str) -> Wire {
    Wire::new(
        vec![("/", Arc::new(vfs) as Arc<dyn VfsProvider + Send + Sync>)],
        pane,
        pane,
    )
}

fn sorted(mut hits: Vec<String>) -> Vec<String> {
    hits.sort();
    hits
}

fn search(wire: &mut Wire, args: Value) -> Vec<String> {
    sorted(wire.search(args).0)
}

fn field_error(field: &str, kind: &str) -> Value {
    json!({ "InvalidFindCriteria": { "field": field, "problem": { "kind": kind } } })
}

/// Whole-string wildcard over chars: `*` any run, `?` one char.
fn wildcard(pattern: &[char], name: &[char]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some('*'), _) => {
            wildcard(&pattern[1..], name) || (!name.is_empty() && wildcard(pattern, &name[1..]))
        }
        (Some('?'), Some(_)) => wildcard(&pattern[1..], &name[1..]),
        (Some(p), Some(n)) if p == n => wildcard(&pattern[1..], &name[1..]),
        _ => false,
    }
}

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

// ------------------------------------------------------------ name modes ---

const MODES_DIR: &str = "/m";

/// Names chosen so the four modes disagree: a bare stem, a literal `?`, an
/// embedded match, a longer suffix, a digit variant and a case variant.
const MODE_NAMES: [&str; 8] = [
    "report",
    "report.txt",
    "Report.txt",
    "my report.txt",
    "report1.txt",
    "report?.txt",
    "report.txt.bak",
    "notes.txt",
];

fn modes_fixture() -> FakeVfs {
    let mut builder = FakeVfs::builder().dir("/").dir(MODES_DIR);
    for name in MODE_NAMES {
        builder = builder.file(&format!("{MODES_DIR}/{name}"), 1);
    }
    builder.build()
}

/// Reference rule for one case-insensitive, non-regex mode over
/// [`MODE_NAMES`]: every `;` part is tried (OR).
fn reference(mode: &str, pattern: &str) -> Vec<String> {
    let parts: Vec<String> = pattern
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_lowercase)
        .collect();
    let names = MODE_NAMES.iter().filter(|name| {
        let name = name.to_lowercase();
        parts.iter().any(|part| match mode {
            "text" if part.contains(['*', '?']) => wildcard(&chars(part), &chars(&name)),
            "text" => name.contains(part.as_str()),
            "wildcard" => wildcard(&chars(part), &chars(&name)),
            "exact" => name == *part,
            other => panic!("no reference for {other}"),
        })
    });
    sorted(
        names
            .map(|name| format!("{MODES_DIR}/{name}"))
            .collect::<Vec<_>>(),
    )
}

#[test]
fn name_modes_each_select_their_own_subset_of_one_fixture() {
    let mut wire = wire(modes_fixture(), MODES_DIR);
    let mut seen: Vec<(String, String, Vec<String>)> = Vec::new();
    for pattern in ["report", "report?.txt", "report.txt", "report; report1.txt"] {
        for mode in ["text", "wildcard", "exact"] {
            let hits = search(&mut wire, json!({ "name": pattern, "name_mode": mode }));
            assert_eq!(hits, reference(mode, pattern), "{mode} {pattern:?}");
            seen.push((mode.to_owned(), pattern.to_owned(), hits));
        }
    }
    // Discriminating: the fixture really separates the modes.
    let hits = |mode: &str, pattern: &str| {
        seen.iter()
            .find(|(m, p, _)| m == mode && p == pattern)
            .map(|(_, _, hits)| hits.clone())
            .expect("searched")
    };
    assert_ne!(hits("text", "report"), hits("wildcard", "report"));
    assert_ne!(
        hits("wildcard", "report?.txt"),
        hits("exact", "report?.txt")
    );
    assert_ne!(hits("text", "report.txt"), hits("exact", "report.txt"));
    assert_eq!(
        hits("exact", "report?.txt"),
        vec![format!("{MODES_DIR}/report?.txt")],
        "exact treats `?` literally"
    );

    // Regex: a pattern no other mode reads the same way.
    let regex_hits = search(
        &mut wire,
        json!({ "name": r"^report\d", "name_mode": "regex" }),
    );
    let expected: Vec<String> = sorted(
        MODE_NAMES
            .iter()
            .filter(|name| {
                name.strip_prefix("report")
                    .and_then(|rest| rest.chars().next())
                    .is_some_and(|c| c.is_ascii_digit())
            })
            .map(|name| format!("{MODES_DIR}/{name}"))
            .collect(),
    );
    assert_eq!(regex_hits, expected);
    for mode in ["text", "wildcard", "exact"] {
        assert_ne!(
            search(
                &mut wire,
                json!({ "name": r"^report\d", "name_mode": mode })
            ),
            regex_hits,
            "{mode} must not read the pattern as a regex"
        );
    }
}

#[test]
fn name_modes_follow_the_name_case_flag() {
    let mut wire = wire(modes_fixture(), MODES_DIR);
    for mode in ["wildcard", "exact"] {
        let hits = search(
            &mut wire,
            json!({ "name": "Report.txt", "name_mode": mode, "name_match_case": true }),
        );
        assert_eq!(hits, vec![format!("{MODES_DIR}/Report.txt")], "{mode}");
        let hits = search(
            &mut wire,
            json!({ "name": "Report.txt", "name_mode": mode }),
        );
        assert_eq!(
            hits,
            sorted(vec![
                format!("{MODES_DIR}/Report.txt"),
                format!("{MODES_DIR}/report.txt"),
            ]),
            "{mode} folds case by default"
        );
    }
}

// ----------------------------------------------------------- case flags ---

const CASE_DIR: &str = "/c";

/// `(name, content)`: name case × content case.
const CASE_FILES: [(&str, &str); 4] = [
    ("alpha1.txt", "a needle"),
    ("alpha2.txt", "a NEEDLE"),
    ("ALPHA3.txt", "a needle"),
    ("ALPHA4.txt", "a NEEDLE"),
];

#[test]
fn name_and_content_case_flags_are_independent() {
    let mut builder = FakeVfs::builder().dir("/").dir(CASE_DIR);
    for (name, content) in CASE_FILES {
        builder = builder.file_with_content(&format!("{CASE_DIR}/{name}"), content);
    }
    let mut wire = wire(builder.build(), CASE_DIR);
    let expected = |name_case: bool, content_case: bool| -> Vec<String> {
        sorted(
            CASE_FILES
                .iter()
                .filter(|(name, content)| {
                    let name_ok = if name_case {
                        name.contains("alpha")
                    } else {
                        name.to_lowercase().contains("alpha")
                    };
                    let content_ok = if content_case {
                        content.contains("needle")
                    } else {
                        content.to_lowercase().contains("needle")
                    };
                    name_ok && content_ok
                })
                .map(|(name, _)| format!("{CASE_DIR}/{name}"))
                .collect(),
        )
    };
    let mut results = Vec::new();
    for (name_case, content_case) in [(true, false), (false, true), (true, true), (false, false)] {
        let hits = search(
            &mut wire,
            json!({
                "name": "alpha",
                "content": "needle",
                "name_match_case": name_case,
                "content_match_case": content_case,
            }),
        );
        assert_eq!(
            hits,
            expected(name_case, content_case),
            "{name_case} {content_case}"
        );
        results.push(hits);
    }
    assert_ne!(results[0], results[1], "the two mixed settings must differ");

    // The legacy shared flag still sets both.
    let legacy = search(
        &mut wire,
        json!({ "name": "alpha", "content": "needle", "match_case": true }),
    );
    assert_eq!(legacy, expected(true, true));
}

// -------------------------------------------------------- relative path ---

/// Two roots plus a folder of the first that is itself a root.
fn relative_fixture() -> FakeVfs {
    FakeVfs::builder()
        .dir("/")
        .dir("/r1")
        .dir("/r1/src")
        .file("/r1/src/main.rs", 1)
        .file("/r1/main.rs", 1)
        .dir("/r1/other")
        .dir("/r1/other/src")
        .file("/r1/other/src/main.rs", 1)
        .dir("/r2")
        .dir("/r2/src")
        .file("/r2/src/main.rs", 1)
        .dir("/r2/lib")
        .dir("/r2/lib/src")
        .file("/r2/lib/src/main.rs", 1)
        .build()
}

const RELATIVE_ROOTS: [&str; 3] = ["/r1", "/r2", "/r1/other"];

/// Every file of [`relative_fixture`] with the root it is found under: the
/// deepest of [`RELATIVE_ROOTS`] containing it.
fn relative_paths() -> Vec<(String, String)> {
    [
        "/r1/src",
        "/r1/src/main.rs",
        "/r1/main.rs",
        "/r1/other",
        "/r1/other/src",
        "/r1/other/src/main.rs",
        "/r2/src",
        "/r2/src/main.rs",
        "/r2/lib",
        "/r2/lib/src",
        "/r2/lib/src/main.rs",
    ]
    .iter()
    .map(|path| {
        let root = RELATIVE_ROOTS
            .iter()
            .filter(|root| path.starts_with(&format!("{root}/")))
            .max_by_key(|root| root.len())
            .expect("under a root");
        // `/r1/other` itself is an entry of `/r1`, not of its own root.
        ((*path).to_owned(), path[root.len() + 1..].to_owned())
    })
    .collect()
}

#[test]
fn relative_path_target_matches_below_the_root_each_hit_was_found_under() {
    let mut wire = wire(relative_fixture(), "/r1");
    let roots: Vec<Value> = RELATIVE_ROOTS
        .iter()
        .map(|root| json!({ "path": root }))
        .collect();
    let run = |wire: &mut Wire, name: &str, mode: &str, target: &str| {
        search(
            wire,
            json!({ "name": name, "name_mode": mode, "name_target": target, "roots": roots }),
        )
    };
    let expected = |keep: &dyn Fn(&str) -> bool| -> Vec<String> {
        sorted(
            relative_paths()
                .into_iter()
                .filter(|(_, relative)| keep(relative))
                .map(|(path, _)| path)
                .collect(),
        )
    };

    let exact = run(&mut wire, "src/main.rs", "exact", "relative_path");
    assert_eq!(exact, expected(&|relative| relative == "src/main.rs"));
    assert!(
        exact.contains(&"/r1/other/src/main.rs".to_owned()),
        "relative to the nested root it was found under: {exact:?}"
    );
    assert!(!exact.contains(&"/r2/lib/src/main.rs".to_owned()));

    // `*` runs across `/` in a relative path…
    let wild = run(&mut wire, "*/main.rs", "wildcard", "relative_path");
    assert_eq!(wild, expected(&|relative| relative.ends_with("/main.rs")));
    // …while a name never holds a `/`.
    assert_eq!(
        run(&mut wire, "*/main.rs", "wildcard", "name"),
        Vec::<String>::new()
    );

    let regex = run(&mut wire, "^src/", "regex", "relative_path");
    assert_eq!(regex, expected(&|relative| relative.starts_with("src/")));
    let text = run(&mut wire, "lib/src", "text", "relative_path");
    assert_eq!(text, expected(&|relative| relative.contains("lib/src")));
}

// -------------------------------------------------------------- Unicode ---

const UNICODE_DIR: &str = "/u";
const UNICODE_NAMES: [&str; 5] = [
    "Straße.txt",
    "STRAẞE.txt",
    "STRASSE.txt",
    "İstanbul.txt",
    "istanbul.txt",
];

/// Documented rules: text / wildcard / exact compare `str::to_lowercase`
/// of pattern and name (no full case folding: `ß` never equals `ss`); `?`
/// is one `char` of that lowercased text, and `İ` lowercases to two
/// (`i` + U+0307). Regex uses the regex crate's simple case folding on the
/// original name (`ẞ` ≡ `ß`; `İ` folds to nothing else).
#[test]
fn unicode_case_rules_are_the_documented_ones() {
    let mut builder = FakeVfs::builder().dir("/").dir(UNICODE_DIR);
    for name in UNICODE_NAMES {
        builder = builder.file(&format!("{UNICODE_DIR}/{name}"), 1);
    }
    let mut wire = wire(builder.build(), UNICODE_DIR);
    let paths = |names: &[&str]| -> Vec<String> {
        sorted(
            names
                .iter()
                .map(|name| format!("{UNICODE_DIR}/{name}"))
                .collect(),
        )
    };

    assert_eq!(
        search(&mut wire, json!({ "name": "straße", "name_mode": "text" })),
        paths(&["Straße.txt", "STRAẞE.txt"]),
        "ẞ lowercases to ß; ß is not ss"
    );
    assert_eq!(
        search(
            &mut wire,
            json!({ "name": "STRASSE.TXT", "name_mode": "exact" })
        ),
        paths(&["STRASSE.txt"])
    );
    assert_eq!(
        search(
            &mut wire,
            json!({ "name": "?stanbul.txt", "name_mode": "wildcard" })
        ),
        paths(&["istanbul.txt"]),
        "case-insensitively `İ` is two chars, so one `?` does not cover it"
    );
    assert_eq!(
        search(
            &mut wire,
            json!({ "name": "?stanbul.txt", "name_mode": "wildcard", "name_match_case": true }),
        ),
        paths(&["İstanbul.txt", "istanbul.txt"]),
        "case-sensitively `?` is one char of the name"
    );
    assert_eq!(
        search(
            &mut wire,
            json!({ "name": "^straße", "name_mode": "regex" })
        ),
        paths(&["Straße.txt", "STRAẞE.txt"]),
        "regex simple case folding: ẞ ≡ ß"
    );
    assert_eq!(
        search(
            &mut wire,
            json!({ "name": "^istanbul", "name_mode": "regex" })
        ),
        paths(&["istanbul.txt"]),
        "no Turkic folding: İ is not i"
    );
}

// -------------------------------------------------------- content regex ---

const CONTENT_DIR: &str = "/t";
/// Read chunk the wire path uses (`FindOptions::default().chunk_size`).
const CHUNK: usize = 64 * 1024;
/// Documented longest line a content regex sees at once (1 MiB).
const REGEX_LINE: usize = 1024 * 1024;

#[test]
fn content_regex_matches_lines_across_chunks_with_its_own_case_and_word_rules() {
    // A match straddling the first 64 KiB read.
    let mut straddle = "x".repeat(CHUNK - 4);
    straddle.push_str(" id-4242 end\n");
    // A match past the 1 MiB line window on an over-long line; and one
    // straddling that window's edge, which the documented limit misses.
    let mut long_line = "y".repeat(REGEX_LINE + 10);
    long_line.push_str(" id-77 ");
    let mut across_window = "z".repeat(REGEX_LINE - 3);
    across_window.push_str("id-99 ");
    let files: Vec<(&str, String)> = vec![
        ("plain.txt", "first line\nsee id-1 here\n".to_owned()),
        ("split.txt", "id-\n12\n".to_owned()),
        ("upper.txt", "ID-5\n".to_owned()),
        ("glued.txt", "xid-6\n".to_owned()),
        ("straddle.txt", straddle),
        ("long.txt", long_line),
        ("window.txt", across_window),
        ("binary.bin", "id-3\0".to_owned()),
    ];
    let mut builder = FakeVfs::builder().dir("/").dir(CONTENT_DIR);
    for (name, content) in &files {
        builder = builder.file_with_content(
            &format!("{CONTENT_DIR}/{name}"),
            content.as_bytes().to_vec(),
        );
    }
    let mut wire = wire(builder.build(), CONTENT_DIR);
    let paths = |names: &[&str]| -> Vec<String> {
        sorted(
            names
                .iter()
                .map(|name| format!("{CONTENT_DIR}/{name}"))
                .collect(),
        )
    };

    let base = json!({ "content": r"id-\d+", "content_mode": "regex" });
    assert_eq!(
        search(&mut wire, base.clone()),
        paths(&[
            "plain.txt",
            "upper.txt",
            "glued.txt",
            "straddle.txt",
            "long.txt"
        ]),
        "line by line (split.txt spans a line break), across reads, never binary"
    );
    let mut sensitive = base.clone();
    sensitive["content_match_case"] = json!(true);
    assert_eq!(
        search(&mut wire, sensitive),
        paths(&["plain.txt", "glued.txt", "straddle.txt", "long.txt"])
    );
    let mut word = base.clone();
    word["content_whole_word"] = json!(true);
    assert_eq!(
        search(&mut wire, word),
        paths(&["plain.txt", "upper.txt", "straddle.txt", "long.txt"]),
        "whole word: ASCII word bytes around the match"
    );
    assert_eq!(
        search(
            &mut wire,
            json!({ "content": "^see", "content_mode": "regex" })
        ),
        paths(&["plain.txt"]),
        "`^` anchors at each line"
    );
    // The literal mode reads the same text literally.
    assert_eq!(
        search(&mut wire, json!({ "content": r"id-\d+" })),
        Vec::<String>::new()
    );
}

#[test]
fn content_regex_case_folding_is_unicode_aware_where_literal_is_ascii_only() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir(CONTENT_DIR)
        .file_with_content(&format!("{CONTENT_DIR}/big.txt"), "STRAẞE")
        .build();
    let mut wire = wire(vfs, CONTENT_DIR);
    assert_eq!(
        search(
            &mut wire,
            json!({ "content": "straße", "content_mode": "regex" })
        ),
        vec![format!("{CONTENT_DIR}/big.txt")]
    );
    assert_eq!(
        search(&mut wire, json!({ "content": "straße" })),
        Vec::<String>::new(),
        "literal content folds ASCII only"
    );
}

#[test]
fn regex_errors_are_local_to_their_field() {
    let mut wire = wire(modes_fixture(), MODES_DIR);
    assert_eq!(
        wire.refusal(json!({ "content": "(", "content_mode": "regex" })),
        field_error("content", "invalid_regex")
    );
    assert_eq!(
        wire.refusal(json!({ "name": "(", "name_mode": "regex", "name_target": "relative_path" })),
        field_error("name", "invalid_regex")
    );
    // A literal content text with regex syntax is fine.
    wire.search(json!({ "content": "(" }));
}
