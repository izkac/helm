//! Hostile-filename suite against [`LocalProvider`] (task 3.4).
//!
//! Materializes every hostile fixture applicable on the current OS as a real
//! file (via `quickthorn_testkit::materialize`, the `hostile` module's public,
//! crate-root re-export), then drives
//! `LocalProvider` through its public `VfsProvider` API to verify `list` and
//! `metadata` handle them without loss:
//!
//! - `list("/")` yields every materialized name byte-exactly (`VfsName`
//!   round-trip against the `AppliedFixture` names `materialize` reports).
//! - `metadata` succeeds on each materialized name (built via
//!   `VPath::from_segments`/`push` — non-UTF-8 names can't survive
//!   `VPath::parse`, which only accepts `&str`).
//! - Fixtures inapplicable on the current OS are absent from both the
//!   materialized set and the listing (skip semantics, not a failure).
//!
//! This is an integration test (lives in `tests/`, not `#[cfg(test)]`) so it
//! exercises `LocalProvider` only through its public surface — the same path
//! engine/CLI code will use.

use std::collections::BTreeSet;

use quickthorn_testkit::{fixtures, materialize, AppliedFixture};
use quickthorn_vfs::{DirEntry, ListOptions, LocalProvider, VPath, VfsName, VfsProvider};

/// Build a single-segment [`VPath`] for a materialized fixture living
/// directly under the provider root — cannot go through `VPath::parse`
/// because several fixture names are not valid UTF-8 / contain bytes
/// `parse`'s `&str` input could never carry (e.g. the non-UTF-8 Linux
/// fixture, or an unpaired UTF-16 surrogate on Windows).
fn vpath_for(name: &VfsName) -> VPath {
    VPath::from_segments(vec![name.clone()])
}

#[test]
fn hostile_fixtures_list_byte_exactly_and_stat_through_local_provider() {
    let dir = tempfile::tempdir().expect("tempdir");
    let applied: Vec<AppliedFixture> =
        materialize(dir.path()).expect("materialize must succeed for applicable fixtures");
    assert!(
        !applied.is_empty(),
        "current OS should apply at least one hostile fixture"
    );

    let provider = LocalProvider::new(dir.path().to_path_buf());
    let provider: &dyn VfsProvider = &provider;

    // --- list("/") yields every materialized name, byte-exactly ----------
    let root = VPath::from_segments(Vec::new());
    let stream = provider
        .list(&root, ListOptions::default())
        .expect("list root must succeed");
    let entries: Vec<DirEntry> = stream
        .map(|r| r.expect("every hostile entry must classify without error"))
        .collect();

    assert_eq!(
        entries.len(),
        applied.len(),
        "list() must yield exactly the materialized fixtures, no more, no fewer"
    );

    let listed_names: BTreeSet<&VfsName> = entries.iter().map(|e| &e.name).collect();
    for fixture in &applied {
        assert!(
            listed_names.contains(&fixture.name),
            "materialized fixture {:?} missing (or not byte-exact) from list() output",
            fixture.name,
        );
    }

    // --- metadata succeeds on each materialized name ----------------------
    for fixture in &applied {
        let path = vpath_for(&fixture.name);
        provider
            .metadata(&path)
            .unwrap_or_else(|err| panic!("metadata({:?}) must succeed: {err}", fixture.name));
    }

    // --- inapplicable fixtures are absent (skip semantics respected) -----
    let inapplicable: Vec<_> = fixtures()
        .into_iter()
        .filter(|f| !f.applicability.applies_now())
        .collect();
    for fixture in &inapplicable {
        assert!(
            !listed_names.contains(&fixture.name),
            "fixture {:?} is inapplicable on this OS and must not appear in list() output",
            fixture.name,
        );
    }
}
