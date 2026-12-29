//! `RarArchiveProvider` — compiled only with `--features unrar`.

#![cfg(feature = "unrar")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Arc;

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    is_archive_extension, sniff_archive, ArchiveKind, DeleteMode, FileType, ListOptions,
    RarArchiveProvider, RenameOptions, VPath, VfsError, VfsProvider, WriteOptions,
};

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid path")
}

fn fixture_rar_bytes() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/version.rar"
    ))
    .expect("checked-in version.rar fixture")
}

fn read_all(provider: &dyn VfsProvider, path: &VPath) -> Vec<u8> {
    let mut handle = provider.read(path).expect("open read");
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = handle.read(&mut buf).expect("read chunk");
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

fn list_names(provider: &dyn VfsProvider, path: &VPath) -> Vec<String> {
    provider
        .list(path, ListOptions::default())
        .expect("list")
        .map(|e| e.expect("entry").name.display())
        .collect()
}

fn open_rar_on_fake() -> (Arc<FakeVfs>, RarArchiveProvider) {
    let rar_bytes = fixture_rar_bytes();
    assert_eq!(
        &rar_bytes[..7],
        b"Rar!\x1a\x07\x00",
        "fixture must be RAR magic"
    );
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/version.rar", rar_bytes)
            .build(),
    );
    let rar = RarArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/version.rar"),
    );
    (parent, rar)
}

#[test]
fn feature_on_allowlists_and_sniffs_rar() {
    assert!(is_archive_extension("version.rar"));
    assert!(is_archive_extension("VERSION.RAR"));
    let (parent, rar) = open_rar_on_fake();
    let kind = sniff_archive(parent.as_ref(), rar.archive_path()).expect("sniff");
    assert_eq!(kind, ArchiveKind::Rar);
}

#[test]
fn list_and_read_a_rar_member() {
    let (_parent, rar) = open_rar_on_fake();

    let root = list_names(&rar, &vp("/"));
    assert_eq!(root, vec!["VERSION".to_string()], "fixture root children");

    let meta = rar.metadata(&vp("/VERSION")).expect("meta");
    assert_eq!(meta.file_type, FileType::File);

    let got = read_all(&rar, &vp("/VERSION"));
    assert_eq!(
        got, b"unrar-0.4.0",
        "member bytes must match version.rar fixture"
    );
}

#[test]
fn rar_walk_delivers_chunks_before_enforcing_the_uncompressed_limit() {
    let (parent, rar) = open_rar_on_fake();
    let payload = read_all(&rar, &vp("/VERSION"));
    let limit = payload.len() / 2;
    let limits = quickthorn_vfs::ArchiveInspectLimits {
        max_archive_bytes: limit as u64,
        chunk_size: limit,
        ..Default::default()
    };
    let mut walk = quickthorn_vfs::ArchiveWalk::open(
        parent,
        rar.archive_path().clone(),
        ArchiveKind::Rar,
        limits,
        || false,
        |_, link| !link,
    )
    .expect("open archive walk");
    let member = walk
        .next_member(|_| {})
        .expect("read header")
        .expect("fixture member");
    let mut source = member.read(&VPath::root()).expect("open member");
    let mut chunk = vec![0; limit];
    assert_eq!(source.read(&mut chunk).expect("first chunk"), limit);
    assert_eq!(chunk, payload[..limit]);
    assert!(matches!(
        source.read(&mut chunk),
        Err(VfsError::InvalidInput { .. })
    ));
}

#[test]
fn watch_is_unsupported_and_caps_report_watch_false() {
    let (_parent, rar) = open_rar_on_fake();
    let caps = rar.capabilities();
    assert!(!caps.watch, "archive providers must not claim watch");
    assert!(caps.list && caps.read && caps.metadata);
    assert!(
        !caps.write && !caps.mkdir && !caps.delete && !caps.rename,
        "rar is read-only"
    );

    let err = rar.watch(&vp("/")).expect_err("watch must refuse");
    assert!(
        matches!(err, VfsError::Unsupported { op: "watch" }),
        "expected Unsupported(watch), got {err:?}"
    );
}

#[test]
fn write_into_rar_is_unsupported() {
    let (_parent, rar) = open_rar_on_fake();
    let err = rar
        .write(&vp("/new.txt"), WriteOptions::default())
        .expect_err("write must refuse");
    assert!(
        matches!(err, VfsError::Unsupported { op: "write" }),
        "expected Unsupported(write), got {err:?}"
    );
}

#[test]
fn mutations_into_rar_are_unsupported() {
    let (_parent, rar) = open_rar_on_fake();

    let err = rar.mkdir(&vp("/extra")).expect_err("mkdir");
    assert!(
        matches!(err, VfsError::Unsupported { op: "mkdir" }),
        "{err:?}"
    );

    let err = rar
        .delete(&vp("/VERSION"), DeleteMode::Single)
        .expect_err("delete");
    assert!(
        matches!(err, VfsError::Unsupported { op: "delete" }),
        "{err:?}"
    );

    let err = rar
        .rename(&vp("/VERSION"), &vp("/RENAMED"), RenameOptions::default())
        .expect_err("rename");
    assert!(
        matches!(err, VfsError::Unsupported { op: "rename" }),
        "{err:?}"
    );
}

#[test]
fn rar_extension_with_wrong_magic_fails() {
    let garbage = b"not a rar archive".to_vec();
    assert_ne!(
        &garbage[..4],
        b"Rar!",
        "fixture must not look like rar magic"
    );
    let parent = FakeVfs::builder()
        .dir("/data")
        .file_with_content("/data/fake.rar", garbage)
        .build();
    let err = sniff_archive(&parent, &vp("/data/fake.rar")).expect_err("wrong magic");
    assert!(
        matches!(err, VfsError::InvalidInput { .. }),
        "wrong magic must be typed InvalidInput, got {err:?}"
    );
}
