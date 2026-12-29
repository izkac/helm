//! The suite never reads or writes the developer's real data directory (F40).
//!
//! `ShellState::open` resolves its queue, settings, connections, and hotlist
//! paths from the environment and falls back to the platform data directory
//! for any one that is unset. This package's test binaries used to roll their
//! own helper and their own `static ENV_LOCK`; two tests holding *different*
//! locks are not serialised at all, and one helper pinned only the settings
//! file — so a run created and deleted a write probe in the developer's real
//! `~/.local/share/quickthorn/queue` and replayed their real `queue.jsonl`.
//!
//! The fix is `tests/support/mod.rs`. This is the test that keeps it fixed:
//! one behavioural (the real queue directory is left alone) and one structural
//! (no test binary may open a shell any other way).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use crate::support;

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("marker.txt"), b"x").expect("write");
    dir
}

/// The user's real queue directory is not read or written by opening a shell
/// in this suite.
///
/// Asserted on the directory itself rather than on the environment: the
/// environment is the mechanism, the directory is the claim. `ensure_queue_dir`
/// proves writability by creating and deleting `.quickthorn-queue-write-probe`,
/// which moves the directory's mtime — so mtime is exactly the right witness.
///
/// Runs whether or not it exists: a developer with no Quickthorn data yet must not
/// acquire some by running the tests.
#[test]
fn opening_a_shell_never_touches_the_real_queue_dir() {
    let real = quickthorn_platform::paths::default_queue_dir().expect("platform default queue dir");

    fn fingerprint(path: &std::path::Path) -> Option<std::time::SystemTime> {
        std::fs::metadata(path)
            .ok()
            .map(|meta| meta.modified().expect("mtime"))
    }

    let before = fingerprint(&real);

    let dir = fixture();
    let state = support::open_isolated(dir.path());
    assert!(
        state.writes_available(),
        "the isolated queue must attach an engine, or this test would pass for the wrong reason"
    );
    drop(state);

    let after = fingerprint(&real);
    assert_eq!(
        before.is_some(),
        after.is_some(),
        "the suite must not create or remove {}",
        real.display()
    );
    assert!(
        before == after,
        "opening a shell in this suite must not touch {} — its mtime moved, which means          `ensure_queue_dir` wrote its probe there. Every open must go through          tests/support/mod.rs.",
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
         queue, settings, connections, and hotlist stores — an unisolated open writes \
         a probe into the developer's real ~/.local/share/quickthorn/queue, replays their \
         real journal and favorites, and races every other test in the binary (F40). \
         Aliasing the type or \
         qualifying the call does not change that. \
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
