use std::{fs, sync::Arc};

use crate::sftp_fixture::FixtureServer;
use crate::*;

struct UnsupportedSink;

impl WriteSink for UnsupportedSink {
    fn write_chunk(&mut self, buf: &[u8]) -> Result<usize> {
        if buf == b"fail" {
            return Err(VfsError::Io {
                message: "injected failed write".into(),
            });
        }
        Ok(buf.len())
    }

    fn finish(&mut self) -> Result<()> {
        panic!("this sink must never publish");
    }

    fn abandon(&mut self) {}
}

#[test]
fn staged_readback_is_unsupported_by_default() {
    assert!(!Capabilities::default().staged_readback);
    let mut handle = WriteHandle::new(Box::new(UnsupportedSink));
    handle.write_all(b"staged").unwrap();
    assert!(matches!(
        handle.finish_after_check(|_| panic!("unsupported read-back invoked the check")),
        Err(CheckedWriteError::Readback(VfsError::Unsupported {
            op: "staged_readback"
        }))
    ));
}

#[test]
fn staged_readback_refuses_poisoned_handles() {
    let dir = tempfile::tempdir().unwrap();
    let local = LocalProvider::new(dir.path().into());
    let path = VPath::parse("/copy").unwrap();
    let mut handle = WriteHandle::new(Box::new(UnsupportedSink));
    assert!(handle.write_all(b"fail").is_err());
    assert!(matches!(
        handle.finish_after_check(|_| panic!("poisoned handle invoked the check")),
        Err(CheckedWriteError::Publication(VfsError::Other { .. }))
    ));
    assert!(matches!(
        local.metadata(&path),
        Err(VfsError::NotFound { .. })
    ));
}

fn check_bytes(source: &mut dyn ReadSource, expected: &[u8]) -> Result<CheckVerdict> {
    let mut actual = Vec::new();
    let mut buf = [0; 3];
    loop {
        let n = source.read_chunk(&mut buf)?;
        if n == 0 {
            break;
        }
        actual.extend_from_slice(&buf[..n]);
    }
    assert_eq!(actual, expected);
    Ok(CheckVerdict::Match)
}

#[test]
fn staged_readback_local_checks_before_publish_and_returns_proof() {
    let dir = tempfile::tempdir().unwrap();
    let local = LocalProvider::new(dir.path().into());
    let path = VPath::parse("/copy").unwrap();
    assert!(local.capabilities_at(&path).unwrap().staged_readback);
    let bytes = b"staged file contents";
    let mut handle = local
        .write(
            &path,
            WriteOptions {
                require_proof: true,
                ..WriteOptions::default()
            },
        )
        .unwrap();
    handle.write_all(bytes).unwrap();
    let publication = handle
        .finish_after_check(|source| {
            assert!(!dir.path().join("copy").exists());
            assert_eq!(
                local
                    .list(&VPath::parse("/").unwrap(), ListOptions::default())?
                    .count(),
                0
            );
            check_bytes(source, bytes)
        })
        .unwrap();
    // A proof exists only where the platform gives stable file identities.
    let CheckedWrite::Published(WritePublication { proof }) = publication else {
        panic!("a matching check must publish");
    };
    assert_eq!(
        proof.is_some(),
        local.capabilities_at(&path).unwrap().strong_mutation_proof
    );
    assert_eq!(fs::read(dir.path().join("copy")).unwrap(), bytes);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn staged_readback_local_rejection_and_interruption_keep_occupant() {
    let dir = tempfile::tempdir().unwrap();
    let local = LocalProvider::new(dir.path().into());
    let path = VPath::parse("/copy").unwrap();
    let occupant = b"existing bytes";
    fs::write(dir.path().join("copy"), occupant).unwrap();

    for result in [
        Ok(CheckVerdict::Mismatch),
        Err(VfsError::Other {
            message: "interrupted".into(),
        }),
    ] {
        let mut handle = local.write(&path, WriteOptions::default()).unwrap();
        handle.write_all(b"unpublished bytes").unwrap();
        let finished = handle.finish_after_check(|_| result.clone());
        match result {
            Ok(_) => assert!(matches!(finished, Ok(CheckedWrite::Mismatch))),
            Err(expected) => assert!(
                matches!(finished, Err(CheckedWriteError::Readback(actual)) if actual == expected)
            ),
        }
        assert_eq!(fs::read(dir.path().join("copy")).unwrap(), occupant);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn staged_readback_local_match_obeys_no_replace() {
    let dir = tempfile::tempdir().unwrap();
    let local = LocalProvider::new(dir.path().into());
    let path = VPath::parse("/copy").unwrap();
    let occupant = b"racing occupant";
    let mut handle = local
        .write(
            &path,
            WriteOptions {
                no_replace: true,
                ..WriteOptions::default()
            },
        )
        .unwrap();
    let bytes = b"staged bytes";
    handle.write_all(bytes).unwrap();
    let outcome = handle.finish_after_check(|source| {
        fs::write(dir.path().join("copy"), occupant).unwrap();
        check_bytes(source, bytes)
    });
    assert!(matches!(
        outcome,
        Err(CheckedWriteError::Publication(
            VfsError::AlreadyExists { .. }
        ))
    ));
    assert_eq!(fs::read(dir.path().join("copy")).unwrap(), occupant);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn staged_readback_sftp_reads_remote_staging_before_publishing() {
    let fixture = FixtureServer::start(&[]);
    let sftp = fixture.connect_provider();
    let path = VPath::parse("/copy").unwrap();
    assert!(sftp.capabilities_at(&path).unwrap().staged_readback);
    let bytes = b"remote staged file contents";
    let mut handle = sftp.write(&path, WriteOptions::default()).unwrap();
    handle.write_all(bytes).unwrap();
    let result = handle
        .finish_after_check(|source| {
            assert!(!fixture.root_path().join("copy").exists());
            assert_eq!(
                sftp.list(&VPath::parse("/").unwrap(), ListOptions::default())?
                    .count(),
                0
            );
            check_bytes(source, bytes)
        })
        .unwrap();
    assert!(matches!(result, CheckedWrite::Published(_)));
    assert_eq!(fs::read(fixture.root_path().join("copy")).unwrap(), bytes);

    let mut replacement = sftp.write(&path, WriteOptions::default()).unwrap();
    let rejected = b"remote replacement";
    replacement.write_all(rejected).unwrap();
    let result = replacement
        .finish_after_check(|source| {
            check_bytes(source, rejected)?;
            Ok(CheckVerdict::Mismatch)
        })
        .unwrap();
    assert!(matches!(result, CheckedWrite::Mismatch));
    assert_eq!(fs::read(fixture.root_path().join("copy")).unwrap(), bytes);
    assert_eq!(fs::read_dir(fixture.root_path()).unwrap().count(), 1);
}

#[test]
fn staged_readback_mounted_capability_tracks_destination() {
    struct UnsupportedProvider;
    impl VfsProvider for UnsupportedProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::parse("/").unwrap(),
        Arc::new(LocalProvider::new(dir.path().into())),
    );
    mounts.mount(
        VPath::parse("/unsupported").unwrap(),
        Arc::new(UnsupportedProvider),
    );
    let mounted = MountedProvider::new(mounts);
    assert!(!mounted.capabilities().staged_readback);
    assert!(
        mounted
            .capabilities_at(&VPath::parse("/copy").unwrap())
            .unwrap()
            .staged_readback
    );
    assert!(
        !mounted
            .capabilities_at(&VPath::parse("/unsupported/copy").unwrap())
            .unwrap()
            .staged_readback
    );
}
