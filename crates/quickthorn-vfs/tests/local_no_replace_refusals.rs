//! What a no-replace write or fast copy on `LocalProvider` refuses, and how.
//!
//! The runner asks for a no-replace publish on every destination its plan
//! found free, so this is the shape nearly every local copy takes. On Windows
//! that path does not stat before acting (task 6b.1 of
//! `copy-engine-throughput`): the platform's own refusal — `CopyFileExW` or
//! the staging open failing on a missing or non-directory parent, the
//! no-replace rename refusing any occupant — is what stops it, and a stat
//! afterwards types the error. These tests pin that the typed outcome a
//! caller sees is the one it saw when the provider looked first: the same
//! error variant naming the same path, the occupant untouched, no staging
//! artefact left on disk, nothing published.
//!
//! A directory at a streaming write's destination is the one case whose
//! timing may differ by platform: refused at `write` as `IsADirectory` where
//! the provider looks first, or at `finish` as `AlreadyExists` where the
//! rename finds it — both mean "occupied" to the runner, which then reads the
//! occupant's kind itself.
//!
//! Every test owns a `TempDir` and removes it (`AGENTS.md`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use quickthorn_vfs::{FastCopyOptions, LocalProvider, VPath, VfsError, VfsProvider, WriteOptions};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid path")
}

fn no_replace_copy() -> FastCopyOptions {
    FastCopyOptions {
        no_replace: true,
        ..FastCopyOptions::default()
    }
}

fn no_replace_write() -> WriteOptions {
    WriteOptions {
        no_replace: true,
        ..WriteOptions::default()
    }
}

/// Every name in `dir` on disk, read beneath the VFS so a staging artefact
/// the provider hides from its own listing still shows up.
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

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

/// A root holding a copy source, a file where a parent directory is
/// expected, a directory and an occupied file; returns the root listing that
/// every refusal must leave exactly as it was.
fn fixture(root: &Path) -> Vec<String> {
    std::fs::write(root.join("source.bin"), b"source bytes").expect("source");
    std::fs::write(root.join("file-parent"), b"not a directory").expect("file parent");
    std::fs::create_dir(root.join("taken-dir")).expect("directory occupant");
    std::fs::write(root.join("taken-dir").join("inner.txt"), b"inner").expect("inner file");
    std::fs::write(root.join("occupied.bin"), b"occupant bytes").expect("file occupant");
    std::fs::create_dir(root.join("source-dir")).expect("directory source");
    names(&[
        "file-parent",
        "occupied.bin",
        "source-dir",
        "source.bin",
        "taken-dir",
    ])
}

fn assert_untouched(root: &Path, listing: &[String]) {
    assert_eq!(
        raw_names(root),
        listing,
        "a refusal must publish nothing and leave no staging artefact"
    );
    assert_eq!(
        raw_names(&root.join("taken-dir")),
        names(&["inner.txt"]),
        "the directory occupant must keep its content"
    );
    assert_eq!(
        std::fs::read(root.join("occupied.bin")).expect("occupant"),
        b"occupant bytes",
        "the file occupant must keep its content"
    );
    assert_eq!(
        std::fs::read(root.join("file-parent")).expect("file parent"),
        b"not a directory"
    );
}

#[test]
fn a_no_replace_fast_copy_types_each_refusal_as_before() {
    let dir = tempfile::tempdir().expect("tempdir");
    let listing = fixture(dir.path());
    let provider = LocalProvider::new(dir.path().to_path_buf());
    if !provider.capabilities().fast_copy {
        return;
    }
    let copy = |source: &str, dest: &str| {
        provider.fast_copy(&vp(source), &vp(dest), no_replace_copy(), &mut |_| true)
    };

    match copy("/source.bin", "/missing/destination.bin") {
        Err(VfsError::NotFound { path }) => assert!(
            Path::new(&path).ends_with("missing"),
            "a missing parent is named: {path}"
        ),
        other => panic!("missing parent: expected NotFound, got {other:?}"),
    }
    match copy("/source.bin", "/file-parent/destination.bin") {
        Err(VfsError::NotADirectory { path }) => assert!(
            Path::new(&path).ends_with("file-parent"),
            "a file parent is named: {path}"
        ),
        other => panic!("file parent: expected NotADirectory, got {other:?}"),
    }
    match copy("/source.bin", "/taken-dir") {
        Err(VfsError::AlreadyExists { path }) => assert_eq!(path, "/taken-dir"),
        other => panic!("directory occupant: expected AlreadyExists, got {other:?}"),
    }
    match copy("/source.bin", "/occupied.bin") {
        Err(VfsError::AlreadyExists { path }) => assert_eq!(path, "/occupied.bin"),
        other => panic!("file occupant: expected AlreadyExists, got {other:?}"),
    }
    match copy("/source-dir", "/destination.bin") {
        Err(VfsError::IsADirectory { path }) => assert_eq!(path, "/source-dir"),
        other => panic!("directory source: expected IsADirectory, got {other:?}"),
    }
    match copy("/absent.bin", "/destination.bin") {
        Err(VfsError::NotFound { path }) => assert_eq!(path, "/absent.bin"),
        other => panic!("missing source: expected NotFound, got {other:?}"),
    }

    assert_untouched(dir.path(), &listing);
}

#[test]
fn a_no_replace_streaming_write_types_each_refusal_as_before() {
    let dir = tempfile::tempdir().expect("tempdir");
    let listing = fixture(dir.path());
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let write = |dest: &str| -> Result<(), VfsError> {
        let mut handle = provider.write(&vp(dest), no_replace_write())?;
        handle.write_all(b"new bytes")?;
        handle.finish()
    };

    match provider.write(&vp("/missing/destination.bin"), no_replace_write()) {
        Err(VfsError::NotFound { path }) => assert_eq!(path, "/missing"),
        other => panic!("missing parent: expected NotFound at write, got {other:?}"),
    }
    match provider.write(&vp("/file-parent/destination.bin"), no_replace_write()) {
        Err(VfsError::NotADirectory { path }) => assert_eq!(path, "/file-parent"),
        other => panic!("file parent: expected NotADirectory at write, got {other:?}"),
    }
    match write("/taken-dir") {
        Err(VfsError::IsADirectory { path } | VfsError::AlreadyExists { path }) => {
            assert_eq!(path, "/taken-dir");
        }
        other => panic!("directory occupant: expected an occupied refusal, got {other:?}"),
    }
    match write("/occupied.bin") {
        Err(VfsError::AlreadyExists { path }) => assert_eq!(path, "/occupied.bin"),
        other => panic!("file occupant: expected AlreadyExists, got {other:?}"),
    }

    assert_untouched(dir.path(), &listing);
}

/// The refusals above are refusals, not a provider that stopped publishing:
/// a no-replace copy and write to free names in the same root still land.
#[test]
fn no_replace_to_free_names_still_publishes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut listing = fixture(dir.path());
    let provider = LocalProvider::new(dir.path().to_path_buf());

    let mut handle = provider
        .write(&vp("/written.bin"), no_replace_write())
        .expect("open a free destination");
    handle.write_all(b"written bytes").expect("stream");
    handle.finish().expect("publish to a free destination");
    listing.push("written.bin".to_owned());

    if provider.capabilities().fast_copy {
        let report = provider
            .fast_copy(
                &vp("/source.bin"),
                &vp("/copied.bin"),
                no_replace_copy(),
                &mut |_| true,
            )
            .expect("fast copy to a free destination");
        assert_eq!(report.bytes_copied, b"source bytes".len() as u64);
        assert_eq!(
            std::fs::read(dir.path().join("copied.bin")).expect("copy"),
            b"source bytes"
        );
        listing.push("copied.bin".to_owned());
    }
    listing.sort();

    assert_eq!(
        std::fs::read(dir.path().join("written.bin")).expect("write"),
        b"written bytes"
    );
    assert_untouched(dir.path(), &listing);
}
