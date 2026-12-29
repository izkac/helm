//! The no-replace rename in the shapes `LocalProvider`'s publish uses it:
//! a staged file whose handle is still open, and `\\?\` paths past the
//! legacy Windows length limit.

#![allow(clippy::expect_used)]

use std::fs;
use std::io::Write;

use quickthorn_platform::{rename_no_replace, rename_no_replace_supported};

/// The streaming publish renames its staging file while still holding the
/// handle it wrote through (the handle later answers `metadata` for the
/// proof). The no-replace rename must accept that, as `fs::rename` does.
#[test]
fn a_source_with_an_open_handle_publishes_and_an_occupant_refuses_it() {
    if !rename_no_replace_supported() {
        return;
    }
    let dir = tempfile::tempdir().expect("temporary directory");
    let staging = dir.path().join(".staging");
    let free = dir.path().join("free.bin");
    let mut handle = fs::File::create_new(&staging).expect("create staging");
    handle.write_all(b"staged").expect("write staging");
    handle.flush().expect("flush");

    rename_no_replace(&staging, &free).expect("publish with the handle still open");
    drop(handle);
    assert_eq!(fs::read(&free).expect("read published"), b"staged");

    let second = dir.path().join(".staging-2");
    let mut handle = fs::File::create_new(&second).expect("create second staging");
    handle.write_all(b"second").expect("write second");
    let error = rename_no_replace(&second, &free).expect_err("occupied destination");
    drop(handle);
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&free).expect("occupant survives"), b"staged");
    assert_eq!(fs::read(&second).expect("source survives"), b"second");
}

/// `LocalProvider` hands the rename `\\?\`-prefixed paths; past 260
/// characters those are the only form Win32 accepts.
#[cfg(windows)]
#[test]
fn verbatim_paths_past_the_legacy_limit_are_accepted() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut deep = dir.path().to_path_buf();
    for _ in 0..10 {
        deep.push("v".repeat(30));
    }
    let verbatim_root = std::path::PathBuf::from(format!(r"\\?\{}", deep.display()));
    fs::create_dir_all(&verbatim_root).expect("create deep directories");
    let source = verbatim_root.join("source.bin");
    let destination = verbatim_root.join("destination.bin");
    assert!(
        destination.as_os_str().len() > 260,
        "the fixture must exceed the legacy limit"
    );
    fs::write(&source, b"first").expect("write source");

    rename_no_replace(&source, &destination).expect("vacant long destination");
    assert_eq!(fs::read(&destination).expect("read destination"), b"first");

    fs::write(&source, b"second").expect("rewrite source");
    let error = rename_no_replace(&source, &destination).expect_err("occupied long destination");
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&destination).expect("occupant survives"), b"first");
    assert_eq!(fs::read(&source).expect("source survives"), b"second");
}
