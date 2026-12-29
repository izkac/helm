//! The hostile-filename library against `LocalProvider`'s **write** side.
//!
//! `hostile_local.rs` already proves such names *list* and *stat* correctly,
//! but it creates them with `std::fs` and only reads them back. Creating one
//! is a different problem: a name that enumerates perfectly may be
//! uncreatable, may be silently normalised into a different name, or may
//! collide with an entry already there. A file manager that renames a user's
//! file behind their back while reporting success has done something worse
//! than refusing.
//!
//! The rule every test here enforces is therefore not "hostile names work" —
//! some genuinely cannot on some platforms — but **never silently altered**:
//! a write either round-trips the name byte-for-byte, or fails with a typed
//! error. Succeeding under a different name is the one outcome ruled out.
//!
//! Fixtures inapplicable to the current OS are not skipped here the way
//! `materialize` skips them. They are *attempted*, and held to the same rule:
//! the interesting question on Windows is precisely what happens when
//! something tries to create `trailing_space_name `.
//!
//! Every test owns a `TempDir` and removes it (`AGENTS.md`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use quickthorn_testkit::{fixtures, HostileFixture};
use quickthorn_vfs::{
    DeleteMode, ListOptions, LocalProvider, RenameOptions, VPath, VfsName, VfsProvider,
    WriteOptions,
};
use tempfile::TempDir;

fn provider() -> (LocalProvider, TempDir) {
    let dir = tempfile::tempdir().expect("temporary directory");
    (LocalProvider::new(dir.path().to_path_buf()), dir)
}

/// The root-level path for a fixture's name.
fn fixture_path(name: &VfsName) -> VPath {
    VPath::from_segments(vec![name.clone()])
}

/// Names `list("/")` yields, as [`VfsName`]s — compared as names rather than
/// display strings, because a lossy display would render two different byte
/// sequences identically and hide exactly the corruption being hunted.
fn listed_names(provider: &LocalProvider) -> Vec<VfsName> {
    provider
        .list(&VPath::from_segments(Vec::new()), ListOptions::default())
        .expect("list must succeed")
        .map(|entry| entry.expect("entry").name)
        .collect()
}

/// Content unique to each fixture, so a provider that wrote the right bytes
/// to the *wrong* name is caught. Identical payloads would let two entries
/// swap places undetected.
fn payload_for(index: usize, fixture: &HostileFixture) -> Vec<u8> {
    format!("fixture #{index}: {}\n", fixture.description).into_bytes()
}

/// The rule, applied to every fixture: written and round-tripped exactly, or
/// refused. Never stored under some other name.
///
/// Applicability decides which outcome is *expected*, and it is asserted
/// either way rather than used to skip: a fixture the OS claims to support
/// must round-trip, and one it does not must fail — a silent success under a
/// mangled name fails both branches.
#[test]
fn every_hostile_name_either_round_trips_exactly_or_is_refused() {
    let (provider, _dir) = provider();
    let all = fixtures();
    let mut expected_present: Vec<VfsName> = Vec::new();

    for (index, fixture) in all.iter().enumerate() {
        let path = fixture_path(&fixture.name);
        let payload = payload_for(index, fixture);

        let outcome = provider
            .write(&path, WriteOptions::default())
            .and_then(|mut handle| {
                handle.write_all(&payload)?;
                handle.finish()
            });

        match outcome {
            Ok(()) => {
                // Whatever the OS thought of the name, the entry must now be
                // reachable under the *exact* name we asked for — unless this
                // fixture is one the OS folds onto an earlier sibling (case
                // collision on macOS/Windows). That fold is why the fixture is
                // marked inapplicable: a success that does not add a second
                // name is the contract, not a silent rename to something else.
                //
                // The surviving *spelling* may be either sibling (NTFS/APFS
                // case preservation varies), so a listing that contains this
                // fixture's name is still a fold when an earlier case-sibling
                // already exists — not a second creatable entry.
                let listed = listed_names(&provider);
                let folds = folds_onto_an_earlier_fixture(fixture, &all)
                    && !fixture.applicability.applies_now();

                if folds {
                    let lower = fixture.name.display().to_lowercase();
                    let same_case_entry = listed
                        .iter()
                        .any(|name| name.display().to_lowercase() == lower);
                    assert!(
                        same_case_entry,
                        "writing {:?} ({}) reported success but no case-equivalent name is in \
                         the listing — it was silently altered. Listing: {:?}",
                        fixture.name, fixture.description, listed
                    );
                    // Content must be reachable under the spelling we just wrote
                    // (and under the earlier sibling, on a folding FS).
                    let read_back = provider
                        .read(&path)
                        .expect("a folded write must still be readable under the spelling written")
                        .read_to_end()
                        .expect("read to end");
                    assert_eq!(
                        read_back, payload,
                        "content written to {:?} came back different after a case fold",
                        fixture.name
                    );
                    // Keep exactly one expected name for the pair: prefer the
                    // spelling the listing now shows.
                    expected_present.retain(|name| name.display().to_lowercase() != lower);
                    if let Some(surviving) = listed
                        .iter()
                        .find(|name| name.display().to_lowercase() == lower)
                    {
                        expected_present.push(surviving.clone());
                    }
                } else if listed.contains(&fixture.name) {
                    let read_back = provider
                        .read(&path)
                        .expect("a name that listed must be readable")
                        .read_to_end()
                        .expect("read to end");
                    assert_eq!(
                        read_back, payload,
                        "content written to {:?} came back different — two hostile names may have \
                         collided",
                        fixture.name
                    );
                    assert_eq!(
                        provider.metadata(&path).expect("metadata").size,
                        payload.len() as u64
                    );
                    expected_present.push(fixture.name.clone());

                    assert!(
                        fixture.applicability.applies_now(),
                        "{:?} ({}) is declared inapplicable on this OS but was created and read \
                         back as its own entry — the fixture's applicability flags are wrong, \
                         which would let a real regression hide behind a skip",
                        fixture.name,
                        fixture.description
                    );
                } else {
                    panic!(
                        "writing {:?} ({}) reported success but the name is not in the listing — \
                         it was silently altered. Listing: {:?}",
                        fixture.name, fixture.description, listed
                    );
                }
            }
            Err(err) => {
                assert!(
                    !fixture.applicability.applies_now(),
                    "{:?} ({}) is declared applicable on this OS but the write failed: {err}",
                    fixture.name,
                    fixture.description
                );
            }
        }
    }

    // Nothing extra, nothing lost: the directory holds exactly the names that
    // reported success, so a write that created a *second* mangled entry
    // alongside the real one is caught too.
    let mut listed = listed_names(&provider);
    listed.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    expected_present.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    assert_eq!(
        listed, expected_present,
        "the directory must hold exactly the hostile names whose writes succeeded"
    );
    assert!(
        !expected_present.is_empty(),
        "no hostile fixture was creatable at all — the suite would be vacuous"
    );
}

/// Task 7.1's other half: `mkdir`, `rename` and `delete` against the same
/// names, since a name that a file can wear a directory may not, and a
/// rename touches two names at once.
#[test]
fn mkdir_rename_and_delete_handle_every_applicable_hostile_name() {
    let (provider, _dir) = provider();
    let applicable: Vec<HostileFixture> = fixtures()
        .into_iter()
        .filter(|fixture| fixture.applicability.applies_now())
        .collect();

    for fixture in &applicable {
        // A case-insensitive filesystem folds the `File.txt`/`file.txt` pair
        // onto one entry, so creating both as directories would fail for a
        // reason that has nothing to do with hostility. That collision is
        // task 7.3's subject and is asserted there deliberately.
        if folds_onto_an_earlier_fixture(fixture, &applicable) {
            continue;
        }
        let dir_path = VPath::from_segments(vec![VfsName::from("dirs"), fixture.name.clone()]);
        provider
            .mkdir(&VPath::from_segments(vec![VfsName::from("dirs")]))
            .or_else(|err| match err {
                quickthorn_vfs::VfsError::AlreadyExists { .. } => Ok(()),
                other => Err(other),
            })
            .expect("the container directory");
        provider.mkdir(&dir_path).unwrap_or_else(|err| {
            panic!(
                "mkdir {:?} ({}) failed: {err}",
                fixture.name, fixture.description
            )
        });

        let listed: Vec<VfsName> = provider
            .list(
                &VPath::from_segments(vec![VfsName::from("dirs")]),
                ListOptions::default(),
            )
            .expect("list")
            .map(|entry| entry.expect("entry").name)
            .collect();
        assert!(
            listed.contains(&fixture.name),
            "mkdir {:?} reported success but the directory is not enumerable under that name",
            fixture.name
        );

        // Rename it away and back, so both the source and the destination of
        // a rename get to be the hostile one.
        let plain = VPath::from_segments(vec![VfsName::from("dirs"), VfsName::from("plain")]);
        provider
            .rename(&dir_path, &plain, RenameOptions::default())
            .unwrap_or_else(|err| panic!("rename {:?} -> plain failed: {err}", fixture.name));
        provider
            .rename(&plain, &dir_path, RenameOptions::default())
            .unwrap_or_else(|err| panic!("rename plain -> {:?} failed: {err}", fixture.name));

        provider
            .delete(&dir_path, DeleteMode::Single)
            .unwrap_or_else(|err| panic!("delete {:?} failed: {err}", fixture.name));
        let after: Vec<VfsName> = provider
            .list(
                &VPath::from_segments(vec![VfsName::from("dirs")]),
                ListOptions::default(),
            )
            .expect("list")
            .map(|entry| entry.expect("entry").name)
            .collect();
        assert!(
            !after.contains(&fixture.name),
            "delete {:?} reported success but the entry is still enumerable",
            fixture.name
        );
    }
}

/// Does an earlier applicable fixture differ from this one only by case?
///
/// Only meaningful where the filesystem folds case; elsewhere the two are
/// genuinely distinct names and both are exercised.
fn folds_onto_an_earlier_fixture(fixture: &HostileFixture, all: &[HostileFixture]) -> bool {
    if !cfg!(any(target_os = "macos", target_os = "windows")) {
        return false;
    }
    let lower = fixture.name.display().to_lowercase();
    all.iter()
        .take_while(|other| other.name != fixture.name)
        .any(|other| other.name.display().to_lowercase() == lower)
}

/// Task 7.3: two names differing only in case, written through the provider.
///
/// The fixture library ships exactly this pair (`File.txt` and `file.txt`)
/// because it is the collision a user actually hits when moving a directory
/// between a Linux box and a Mac. What must not happen is the same on both:
/// a write reporting success while quietly replacing an unrelated file.
#[test]
fn a_case_only_collision_matches_the_platform_contract_and_never_lies() {
    let (provider, _dir) = provider();
    let upper = VPath::from_segments(vec![VfsName::from("File.txt")]);
    let lower = VPath::from_segments(vec![VfsName::from("file.txt")]);

    let mut handle = provider
        .write(&upper, WriteOptions::default())
        .expect("write File.txt");
    handle.write_all(b"upper").expect("write");
    handle.finish().expect("finish");

    let mut handle = provider
        .write(&lower, WriteOptions::default())
        .expect("write file.txt");
    handle
        .write_all(b"lower content, deliberately longer")
        .expect("write");
    handle.finish().expect("finish");

    let listed = listed_names(&provider);
    let read = |path: &VPath| {
        provider
            .read(path)
            .expect("read")
            .read_to_end()
            .expect("read to end")
    };

    if cfg!(any(target_os = "macos", target_os = "windows")) {
        // Case-insensitive: one entry, holding the second write. The
        // surviving *spelling* is case preservation, which varies, so it is
        // not asserted — but it must be one of the two we asked for, never a
        // third thing.
        assert_eq!(
            listed.len(),
            1,
            "a case-insensitive filesystem must fold these onto one entry, got {listed:?}"
        );
        let name = listed[0].display();
        assert!(
            name == "File.txt" || name == "file.txt",
            "the surviving name must be one of the two spellings written, got {name:?}"
        );
        assert_eq!(
            read(&lower),
            b"lower content, deliberately longer",
            "both spellings must reach the entry, holding the later write"
        );
        assert_eq!(read(&upper), read(&lower));
    } else {
        // Case-sensitive: two entries that never touched each other. The
        // second write must not have disturbed the first — that is the
        // "silent overwrite" this test exists to rule out.
        assert_eq!(
            listed.len(),
            2,
            "these are distinct names here, got {listed:?}"
        );
        assert_eq!(read(&upper), b"upper");
        assert_eq!(read(&lower), b"lower content, deliberately longer");
    }
}

/// Task 7.4: a destination past the legacy Windows `MAX_PATH` limit.
///
/// `LocalProvider::resolve` prefixes every Windows path with `\\?\`
/// unconditionally, which is what makes the read side length-agnostic; this
/// asserts the write side inherited that rather than acquiring its own limit
/// — the staging file sits beside the destination and so is at least as long.
///
/// Unix has no equivalent limit, so there the test is a plain deep-nesting
/// check. It runs everywhere because the failure it guards against — a write
/// path that silently truncates or errors past some length — is not
/// Windows-specific in principle.
#[test]
fn a_destination_past_the_legacy_windows_path_limit_is_writable_and_readable() {
    let (provider, dir) = provider();

    // 12 levels of 30 characters clears 260 comfortably even before the
    // temporary directory's own prefix is counted.
    let segment = "d".repeat(30);
    let mut segments: Vec<VfsName> = Vec::new();
    for _ in 0..12 {
        segments.push(VfsName::from(segment.as_str()));
        provider
            .mkdir(&VPath::from_segments(segments.clone()))
            .expect("each level of a long path must be creatable");
    }
    segments.push(VfsName::from("deep.txt"));
    let deep = VPath::from_segments(segments);

    let resolved_len = dir.path().to_string_lossy().len() + deep.display().len();
    assert!(
        resolved_len > 260,
        "the fixture must actually exceed the legacy limit to be testing anything, got \
         {resolved_len}"
    );

    let payload = b"content at the end of a very long path";
    let mut handle = provider
        .write(&deep, WriteOptions::default())
        .expect("a long destination must be writable");
    handle.write_all(payload).expect("write");
    handle.finish().expect("publish at a long path");

    assert_eq!(
        provider
            .read(&deep)
            .expect("a long destination must be readable")
            .read_to_end()
            .expect("read to end"),
        payload
    );
    assert_eq!(
        provider.metadata(&deep).expect("metadata").size,
        payload.len() as u64
    );
}

/// Names an untrusted remote listing can carry that are not one filename
/// here: joined to a folder they walk out of it, or replace it outright.
/// Each one, if honoured, lands inside `outer` — never outside the test's own
/// temporary directory.
fn names_that_are_really_paths(outer: &std::path::Path) -> Vec<std::ffi::OsString> {
    let mut names = vec![
        "../escaped.txt".into(),
        "sub/escaped.txt".into(),
        "escaped.txt/".into(),
        outer.join("escaped.txt").into_os_string(),
    ];
    if cfg!(windows) {
        names.push(r"..\escaped.txt".into());
        names.push(r"sub\escaped.txt".into());
        names.push(r"escaped.txt\".into());
    }
    names
}

/// F55: a segment is one name, and the provider holds it to that. The caller
/// cannot be relied on to: a folder copied from an SFTP server carries
/// whatever names that server chose to list.
#[test]
fn f55_a_name_that_is_really_a_path_is_refused_and_writes_nothing() {
    let outer = tempfile::tempdir().expect("temporary directory");
    // A verbatim root folds `..` while joining and a plain one does not, so
    // the two escape by different routes.
    let plain = outer.path().join("root");
    std::fs::create_dir_all(plain.join("sub")).expect("root");
    std::fs::write(plain.join("source.txt"), b"source").expect("source");
    let verbatim = std::fs::canonicalize(&plain).expect("canonical root");
    let source = VPath::parse("/source.txt").expect("path");
    let before = tree(outer.path());

    for root in [plain, verbatim] {
        let provider = LocalProvider::new(root);
        for name in names_that_are_really_paths(outer.path()) {
            let path = VPath::from_segments(vec![VfsName::from(name.clone())]);
            let refused = |op: &str, result: Result<(), quickthorn_vfs::VfsError>| {
                assert!(
                    matches!(result, Err(quickthorn_vfs::VfsError::InvalidInput { .. })),
                    "{op} {name:?}: {result:?}"
                );
                assert_eq!(tree(outer.path()), before, "{op} {name:?}");
            };
            refused("resolve", provider.to_os_path(&path).map(drop));
            refused(
                "write",
                provider
                    .write(&path, WriteOptions::default())
                    .and_then(|mut handle| {
                        handle.write_all(b"escaped")?;
                        handle.finish().map(drop)
                    }),
            );
            refused("mkdir", provider.mkdir(&path));
            refused(
                "rename",
                provider.rename(&source, &path, RenameOptions::default()),
            );
        }
    }
}

/// F55 for the batch entry points, which join the leaf name themselves
/// instead of going through the shared resolver.
#[test]
fn f55_batches_do_not_follow_a_name_that_is_really_a_path() {
    let outer = tempfile::tempdir().expect("temporary directory");
    let root = outer.path().join("root");
    std::fs::create_dir_all(root.join("sub")).expect("root");
    std::fs::write(root.join("source.txt"), b"source").expect("source");
    std::fs::write(root.join("sub").join("escaped.txt"), b"keep").expect("bystander");
    std::fs::write(outer.path().join("escaped.txt"), b"keep").expect("bystander");
    let provider = LocalProvider::new(root);
    let source = VPath::parse("/source.txt").expect("path");
    let before = tree(outer.path());

    let mut names = names_that_are_really_paths(outer.path());
    // Same shapes, aimed at a name nothing occupies yet.
    names.push(outer.path().join("fresh.txt").into_os_string());
    names.push("sub/fresh.txt".into());
    for name in names {
        let path = VPath::from_segments(vec![VfsName::from(name.clone())]);
        let deleted = provider.delete_batch(&[&path], DeleteMode::Single, false, &|| false);
        assert!(
            matches!(
                deleted.as_slice(),
                [Some(Err(quickthorn_vfs::VfsError::InvalidInput { .. }))]
            ),
            "delete {name:?}: {deleted:?}"
        );
        assert_eq!(tree(outer.path()), before, "delete {name:?}");

        // A batch hands anything unusual back to the per-item path, which
        // refuses it; what matters here is that it did not act on it.
        let renamed = provider.rename_batch(
            &[quickthorn_vfs::RenameBatchItem {
                source: &source,
                dest: &path,
            }],
            quickthorn_vfs::RenameBatchOptions {
                no_replace: true,
                ..Default::default()
            },
            false,
            &|| false,
        );
        assert!(
            !matches!(renamed.as_deref(), Some([Some(Ok(_))])),
            "rename {name:?}"
        );
        assert_eq!(tree(outer.path()), before, "rename {name:?}");

        let copied = provider.copy_batch(
            &[quickthorn_vfs::CopyBatchItem {
                source: &source,
                dest: &path,
                staging_tag: None,
            }],
            quickthorn_vfs::CopyBatchOptions {
                no_replace: true,
                ..Default::default()
            },
            false,
            &|| false,
        );
        assert!(
            !matches!(copied.as_deref(), Some([Some(Ok(_))])),
            "copy {name:?}"
        );
        assert_eq!(tree(outer.path()), before, "copy {name:?}");
    }
}

/// Every path under `dir`, sorted — what a refused operation must not change.
fn tree(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(next).expect("read directory") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path.clone());
            }
            found.push(path);
        }
    }
    found.sort();
    found
}
