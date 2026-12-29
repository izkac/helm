#![allow(clippy::expect_used)]

use std::fs;

use quickthorn_platform::{rename_no_replace, rename_no_replace_supported};

#[test]
fn occupied_destination_is_never_replaced() {
    if !rename_no_replace_supported() {
        return;
    }
    let dir = tempfile::tempdir().expect("temporary directory");
    let source = dir.path().join("source.txt");
    let destination = dir.path().join("destination.txt");
    fs::write(&source, b"source bytes").expect("write source");
    fs::write(&destination, b"destination bytes").expect("write destination");

    let error = rename_no_replace(&source, &destination).expect_err("occupied destination");

    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&source).expect("source survives"), b"source bytes");
    assert_eq!(
        fs::read(&destination).expect("destination survives"),
        b"destination bytes"
    );
}

#[test]
fn vacant_destination_receives_the_exact_source() {
    if !rename_no_replace_supported() {
        return;
    }
    let dir = tempfile::tempdir().expect("temporary directory");
    let source = dir.path().join("source.txt");
    let destination = dir.path().join("destination.txt");
    fs::write(&source, b"source bytes").expect("write source");

    rename_no_replace(&source, &destination).expect("rename onto vacant destination");

    assert!(!source.exists());
    assert_eq!(
        fs::read(destination).expect("read destination"),
        b"source bytes"
    );
}
