//! The suite never reads or writes the developer's real session store (F62).
//!
//! `ShellState::open` falls back to the platform data directory for its
//! session, settings, keymap, hotlist and queue paths. Integration tests that opened a
//! shell without overriding those attached the developer's real
//! `session.toml`: `Workspace::open_from_session` restored *their* tabs
//! instead of the fixture root, and the shell's `Drop` flushed the fixture's
//! `/tmp` paths back into that file. The next run then failed against tabs
//! pointing at directories that no longer existed — the suite poisoned the
//! machine and then tripped over its own poison, so `cargo test --workspace`
//! passed on a clean checkout and failed everywhere else (P4).
//!
//! The fix is `tests/support/mod.rs`. These are the tests that keep it fixed:
//! two behavioural (an isolated open sees the fixture, and leaves the real
//! file alone) and one structural (no test binary may open a shell any other
//! way).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_api::{PaneSide, Query, QueryResult, WorkspaceSnapshot};

use crate::support;

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("marker.txt"), b"x").expect("write");
    dir
}

fn snapshot(state: &quickthorn_desktop::ShellState) -> WorkspaceSnapshot {
    match state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Workspace).expect("workspace query")
    }) {
        QueryResult::Workspace(ws) => ws,
        other => panic!("expected a workspace snapshot, got {other:?}"),
    }
}

/// An isolated open starts on the fixture root, with the two tabs a fresh
/// workspace has — not a session restored from somewhere else.
///
/// This is the observable that broke: with the real store attached, both
/// panes came up on the developer's saved tabs and a fixture file the test
/// had just written was nowhere in the listing.
#[test]
fn an_isolated_open_starts_on_the_fixture_root() {
    let dir = fixture();
    let state = support::open_isolated(dir.path());
    let ws = snapshot(&state);

    let expected = quickthorn_vfs::VPath::from_os_path(
        &std::fs::canonicalize(dir.path()).expect("canonicalize fixture"),
    )
    .expect("fixture root must convert to a VPath")
    .to_string();

    for (side, pane) in [(PaneSide::Left, &ws.left), (PaneSide::Right, &ws.right)] {
        assert_eq!(
            pane.tabs.len(),
            1,
            "{side:?} must open with exactly the one fresh tab, not a restored session: {:?}",
            pane.tabs
                .iter()
                .map(|t| t.path.as_ref().map(quickthorn_api::VPathRepr::as_str))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            pane.tabs[0]
                .path
                .as_ref()
                .expect("a file route reports its path")
                .as_str(),
            expected,
            "{side:?} must open on the fixture root"
        );
    }
}

/// The user's real `session.toml` is not written by opening and dropping a
/// shell in this suite.
///
/// Asserted on the file itself rather than on the environment, because the
/// environment is the mechanism and the file is the claim. `Drop` is what
/// used to write it, so the shell is dropped before the second reading is
/// taken.
///
/// Runs whether or not the file exists: a developer with no Quickthorn data yet
/// must not acquire one by running the tests.
#[test]
fn opening_a_shell_never_writes_the_real_session_file() {
    let real = quickthorn_core::session_default_path().expect("platform default session path");

    fn fingerprint(path: &std::path::Path) -> Option<(std::time::SystemTime, u64, Vec<u8>)> {
        let meta = std::fs::metadata(path).ok()?;
        Some((
            meta.modified().expect("mtime"),
            meta.len(),
            std::fs::read(path).unwrap_or_default(),
        ))
    }

    let before = fingerprint(&real);

    let dir = fixture();
    let state = support::open_isolated(dir.path());
    // Enough of a workspace mutation that a flush would have something new to
    // write — an open that changed nothing could pass this by writing an
    // identical file.
    state
        .with_workspace_mut(
            quickthorn_api::Command::Execute {
                binding_chord: None,
                id: "tab.new".to_owned(),
                args: serde_json::Value::Null,
            },
            quickthorn_core::handle_command,
        )
        .expect("tab.new must dispatch");
    drop(state);

    let after = fingerprint(&real);
    assert_eq!(
        before.is_some(),
        after.is_some(),
        "the suite must not create or delete {}",
        real.display()
    );
    assert!(
        before == after,
        "opening a shell in this suite must not touch {} — its mtime, size or \
         contents moved. Every open must go through tests/support/mod.rs.",
        real.display()
    );
}

/// Structural: `tests/support/mod.rs` is the only place in this package's
/// integration tests that can construct a shell.
///
/// Without this, F62 comes back the first time someone adds a test binary and
/// reaches for the obvious constructor — and it comes back silently, because
/// the damage only shows up on the *next* run, on a machine that has already
/// run the app. Guard 2 above cannot backstop it either: cargo runs test
/// binaries sequentially, so a fingerprint taken in *this* binary never sees a
/// write made by a different one.
///
/// # Why the rule is a total ban rather than a pattern match
///
/// The first version of this scanned for one literal, `ShellState` + `::open(`,
/// and a review found four ways past it in as many minutes:
/// `use quickthorn_desktop::ShellState as Shell; Shell::open(dir)`, the qualified
/// `<ShellState>::open(`, extra spacing around the path separator, and binding
/// the constructor as a function pointer. Enumerating spellings is a losing
/// game, so the rule here is not "do not call this one function" but **the
/// token `::open` may not appear in these files at all**. Composed with
/// whitespace removal, that covers every alias, turbofish, fully-qualified and
/// line-broken form, because all of them must still name the associated
/// function somewhere.
///
/// The cost is that a future test wanting an unrelated `File::open` fails
/// here. That is the intended direction: it fails loudly, at the guard, with
/// this comment attached — as against an isolation hole that fails silently on
/// somebody else's machine a week later.
///
/// Rooted at `CARGO_MANIFEST_DIR` because the working directory differs
/// between `cargo test` and some runners, and the tree is walked so a file
/// added tomorrow is covered without anyone remembering to list it here.
#[test]
fn only_the_isolation_helper_opens_a_shell() {
    let tests = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests"));
    let helper = tests.join("support").join("mod.rs");

    // Assembled from parts so that this line — and the search itself — is not
    // an offender in its own scan. Skipping this file instead would make it
    // the one place the rule does not apply.
    let needle = concat!("::", "open");
    // The one sanctioned continuation: `support::open_isolated`,
    // `::open_isolated_with_queue` and `::open_isolated_with_queue_env` are the
    // helper's own API and all share this prefix. Anything else spelled
    // `::open…` — `::open(`, `::open;`, `::open_default(`,
    // `::open_from_session(` — is a way to get a store attached behind the
    // helper's back.
    let sanctioned = "_isolated";

    let mut offenders = Vec::new();
    let mut scanned = 0usize;
    let mut saw_helper = false;

    let mut stack = vec![tests.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("the package must have a tests directory") {
            let entry = entry.expect("readable directory entry");
            let path = entry.path();
            if entry.file_type().expect("file type").is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            if path == helper {
                saw_helper = true;
                continue;
            }

            scanned += 1;
            let text = std::fs::read_to_string(&path).expect("readable test file");
            let dense = code_only(&text);
            let mut hits: Vec<String> = Vec::new();
            let mut rest = dense.as_str();
            while let Some(at) = rest.find(needle) {
                let after = &rest[at + needle.len()..];
                if !after.starts_with(sanctioned) {
                    hits.push(format!(
                        "{needle}{}",
                        after.chars().take(24).collect::<String>()
                    ));
                }
                rest = &rest[at + needle.len()..];
            }
            if !hits.is_empty() {
                offenders.push(format!(
                    "{}: {hits:?}",
                    path.strip_prefix(tests).unwrap_or(&path).display()
                ));
            }
        }
    }

    assert!(
        saw_helper,
        "the scan never found tests/support/mod.rs under {}",
        tests.display()
    );
    assert!(
        scanned > 1,
        "the package has more than one test binary; the scan found {scanned}"
    );
    assert!(
        offenders.is_empty(),
        "these files name an `{needle}` associated function. Integration tests must \
         construct shells only through `support::open_isolated*`, which isolates the \
         session, settings, keymap, hotlist and queue stores — an unisolated open attaches the \
         developer's real ~/.local/share/quickthorn/session.toml and flushes tempdir paths back \
         into it (F62). Aliasing the type or qualifying the call does not change that. \
         Found: {offenders:?}"
    );
}

/// Executable source only: comments, string literals and whitespace removed.
///
/// Three removals, each load-bearing:
///
/// - **Comments**, because the prose in these files discusses the very token
///   being searched for, and naming a hazard is not the hazard. Both line and
///   block forms, so neither a trailing `// …` nor a wrapped `/* … */` can
///   raise a false alarm.
/// - **String literals**, because assertion messages do the same thing — one
///   in `engine_attach.rs` names `Engine::open` while explaining what the
///   desktop must pass into it. A shell cannot be constructed from inside a
///   string, so nothing is lost by ignoring their contents.
/// - **Whitespace**, which is what makes the scan indifferent to spacing
///   (`ShellState :: open (`) and to a call broken across lines.
///
/// Char literals are not tracked: an apostrophe in Rust is far more often a
/// lifetime than a literal, and mis-reading `'a` as an open quote would be
/// worse than the case it guards against. The consequence is bounded — a
/// literal `'"'` would confuse the string state and the guard would report
/// something obviously wrong rather than quietly pass.
fn code_only(text: &str) -> String {
    #[derive(PartialEq)]
    enum State {
        Code,
        LineComment,
        BlockComment,
        Str,
        RawStr(usize),
    }

    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(chars.len());
    let mut state = State::Code;
    let mut index = 0usize;

    while index < chars.len() {
        let here = chars[index];
        let next = chars.get(index + 1).copied();
        match state {
            State::LineComment => {
                if here == '\n' {
                    state = State::Code;
                }
                index += 1;
            }
            State::BlockComment => {
                if here == '*' && next == Some('/') {
                    state = State::Code;
                    index += 2;
                } else {
                    index += 1;
                }
            }
            State::Str => {
                if here == '\\' {
                    index += 2;
                } else {
                    if here == '"' {
                        state = State::Code;
                    }
                    index += 1;
                }
            }
            State::RawStr(hashes) => {
                let closes = here == '"'
                    && chars[index + 1..]
                        .iter()
                        .take(hashes)
                        .filter(|c| **c == '#')
                        .count()
                        == hashes;
                if closes {
                    state = State::Code;
                    index += 1 + hashes;
                } else {
                    index += 1;
                }
            }
            State::Code => {
                if here == '/' && next == Some('/') {
                    state = State::LineComment;
                    index += 2;
                } else if here == '/' && next == Some('*') {
                    state = State::BlockComment;
                    index += 2;
                } else if here == 'r'
                    && chars[index + 1..]
                        .iter()
                        .position(|c| *c != '#')
                        .is_some_and(|offset| chars.get(index + 1 + offset) == Some(&'"'))
                {
                    let hashes = chars[index + 1..]
                        .iter()
                        .position(|c| *c != '#')
                        .unwrap_or(0);
                    state = State::RawStr(hashes);
                    index += hashes + 2;
                } else if here == '"' {
                    state = State::Str;
                    index += 1;
                } else {
                    if !here.is_whitespace() {
                        out.push(here);
                    }
                    index += 1;
                }
            }
        }
    }
    out
}
