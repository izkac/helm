//! No-replace publication on `LocalProvider`.
//!
//! The shared conformance cases are the contract; this file runs them against
//! the real filesystem on their own — `conformance_local.rs` asserts the whole
//! suite at once, so a platform-specific skip difference elsewhere must not
//! hide whether these four hold — and then carries the same obligation onto
//! the names and paths where a platform rename is most likely to differ:
//! every applicable hostile fixture name, and a destination past the legacy
//! Windows path limit (reached through the `\\?\` form the provider uses).
//!
//! Every test owns a `TempDir` and removes it (`AGENTS.md`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use quickthorn_testkit::conformance::{
    self, CaseSensitivity, CaseStatus, Expectations, ProviderInstance, ProviderUnderTest,
};
use quickthorn_testkit::fixtures;
use quickthorn_vfs::{
    FastCopyOptions, ListOptions, LocalProvider, VPath, VfsError, VfsName, VfsProvider,
    WriteOptions,
};

const NO_REPLACE_CASES: &[&str] = &[
    "a_no_replace_write_reports_an_occupant_created_mid_write",
    "a_no_replace_write_to_a_free_destination_publishes_normally",
    "a_default_write_over_an_existing_file_replaces_it_atomically",
    "a_no_replace_fast_copy_never_replaces_an_occupant",
];

fn no_replace_write() -> WriteOptions {
    WriteOptions {
        no_replace: true,
        ..WriteOptions::default()
    }
}

fn no_replace_copy() -> FastCopyOptions {
    FastCopyOptions {
        no_replace: true,
        ..FastCopyOptions::default()
    }
}

fn write(
    provider: &LocalProvider,
    path: &VPath,
    opts: WriteOptions,
    bytes: &[u8],
) -> Result<(), VfsError> {
    let mut handle = provider.write(path, opts)?;
    handle.write_all(bytes)?;
    handle.finish()
}

fn read(provider: &LocalProvider, path: &VPath) -> Vec<u8> {
    provider
        .read(path)
        .expect("open for read")
        .read_to_end()
        .expect("read to end")
}

/// Every name in `dir` on disk, read with `std::fs` beneath the VFS — so a
/// staging artefact the provider hides from its own listing still shows up.
fn raw_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn local_provider_passes_the_no_replace_conformance_cases() {
    let expectations = Expectations {
        case_sensitivity: if cfg!(any(target_os = "macos", target_os = "windows")) {
            CaseSensitivity::Insensitive
        } else {
            CaseSensitivity::Sensitive
        },
        ..Expectations::default()
    };
    let under_test = ProviderUnderTest::new("LocalProvider", expectations, || {
        let dir = tempfile::tempdir().expect("temporary directory for one case");
        ProviderInstance::owning(Box::new(LocalProvider::new(dir.path().to_path_buf())), dir)
    });
    let report = conformance::run(&under_test);

    for case in NO_REPLACE_CASES {
        let status = report
            .outcomes
            .iter()
            .find(|outcome| outcome.case == *case)
            .map(|outcome| &outcome.status);
        assert_eq!(
            status,
            Some(&CaseStatus::Passed),
            "{case} must pass on LocalProvider\n{}",
            report.render()
        );
    }
}

/// A directory created at the destination while a no-replace write is in
/// flight is an occupant like any other: reported as `AlreadyExists`, left
/// alone, and the staged file removed.
#[test]
fn a_directory_occupant_is_reported_as_already_exists_and_survives() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let dest = VPath::parse("/taken").expect("vpath");

    let mut handle = provider.write(&dest, no_replace_write()).expect("open");
    handle.write_all(b"staged bytes").expect("stage");
    provider
        .mkdir(&dest)
        .expect("the name is free until publication");

    let err = handle
        .finish()
        .expect_err("an occupied destination must refuse");
    assert!(
        matches!(err, VfsError::AlreadyExists { .. }),
        "expected AlreadyExists, got {err:?}"
    );
    assert!(
        dir.path().join("taken").is_dir(),
        "the directory must survive"
    );
    assert_eq!(
        raw_names(dir.path()),
        vec!["taken".to_owned()],
        "no staging left"
    );
}

/// Every hostile fixture name this OS can create: a no-replace publish to it
/// while free succeeds, a second one — streaming or fast copy — is refused as
/// `AlreadyExists`, and the first content survives byte-for-byte with no
/// staging artefact on disk.
#[test]
fn no_replace_holds_for_every_applicable_hostile_name() {
    for (index, fixture) in fixtures().iter().enumerate() {
        if !fixture.applicability.applies_now() {
            continue;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = LocalProvider::new(dir.path().to_path_buf());
        let dest = VPath::from_segments(vec![fixture.name.clone()]);
        let source = VPath::from_segments(vec![VfsName::from("copy-source.bin")]);
        let first = format!("first #{index}: {}", fixture.description).into_bytes();
        let second = format!("second #{index}").into_bytes();
        write(&provider, &source, WriteOptions::default(), &second).expect("source");

        write(&provider, &dest, no_replace_write(), &first).unwrap_or_else(|err| {
            panic!(
                "{:?} ({}) must be publishable under no_replace while free, got {err:?}",
                fixture.name, fixture.description
            )
        });

        let err = write(&provider, &dest, no_replace_write(), &second)
            .expect_err("a no-replace write onto the fixture must be refused");
        assert!(
            matches!(err, VfsError::AlreadyExists { .. }),
            "{:?}: expected AlreadyExists from the streaming publish, got {err:?}",
            fixture.name
        );

        if provider.capabilities().fast_copy {
            let err = provider
                .fast_copy(&source, &dest, no_replace_copy(), &mut |_| true)
                .expect_err("a no-replace fast copy onto the fixture must be refused");
            assert!(
                matches!(err, VfsError::AlreadyExists { .. }),
                "{:?}: expected AlreadyExists from the fast-copy publish, got {err:?}",
                fixture.name
            );
        }

        assert_eq!(
            read(&provider, &dest),
            first,
            "{:?}: occupant changed",
            fixture.name
        );
        let listed: Vec<VfsName> = provider
            .list(&VPath::from_segments(Vec::new()), ListOptions::default())
            .expect("list")
            .map(|entry| entry.expect("entry").name)
            .collect();
        assert_eq!(listed.len(), 2, "{:?}: listing {listed:?}", fixture.name);
        assert_eq!(
            raw_names(dir.path()).len(),
            2,
            "{:?}: a refused publish left a staging artefact on disk: {:?}",
            fixture.name,
            raw_names(dir.path())
        );
    }
}

/// The same obligation past the legacy 260-character Windows limit, which the
/// provider reaches through `\\?\` paths — the form the no-replace rename must
/// accept as well as `fs::rename` does.
#[test]
fn no_replace_holds_past_the_legacy_windows_path_limit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = LocalProvider::new(dir.path().to_path_buf());

    let segment = "n".repeat(30);
    let mut segments: Vec<VfsName> = Vec::new();
    for _ in 0..12 {
        segments.push(VfsName::from(segment.as_str()));
        provider
            .mkdir(&VPath::from_segments(segments.clone()))
            .expect("each level of a long path must be creatable");
    }
    let mut deep_segments = segments.clone();
    deep_segments.push(VfsName::from("deep.bin"));
    let deep = VPath::from_segments(deep_segments);
    let mut source_segments = segments.clone();
    source_segments.push(VfsName::from("source.bin"));
    let source = VPath::from_segments(source_segments);
    let deep_parent = segments
        .iter()
        .fold(dir.path().to_path_buf(), |path, name| {
            path.join(name.display())
        });

    let resolved_len = dir.path().to_string_lossy().len() + deep.display().len();
    assert!(
        resolved_len > 260,
        "the fixture must exceed the legacy limit to test anything, got {resolved_len}"
    );

    write(&provider, &source, WriteOptions::default(), b"copy source").expect("source");
    write(&provider, &deep, no_replace_write(), b"first at depth").expect("free publish");

    let err = write(&provider, &deep, no_replace_write(), b"second")
        .expect_err("occupied long destination");
    assert!(matches!(err, VfsError::AlreadyExists { .. }), "got {err:?}");
    if provider.capabilities().fast_copy {
        let err = provider
            .fast_copy(&source, &deep, no_replace_copy(), &mut |_| true)
            .expect_err("occupied long destination (fast copy)");
        assert!(matches!(err, VfsError::AlreadyExists { .. }), "got {err:?}");
    }

    assert_eq!(read(&provider, &deep), b"first at depth");
    assert_eq!(
        raw_names(&deep_parent),
        vec!["deep.bin".to_owned(), "source.bin".to_owned()],
        "no staging artefact may survive a refused publish at a long path"
    );
}
