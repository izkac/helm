use quickthorn_vfs::{
    CheckVerdict, CheckedWrite, CheckedWriteError, VPath, VfsError, VfsProvider, WriteOptions,
};

use super::{FakeVfs, FaultRule, OpKind};

#[test]
fn staged_readback_counts_only_bytes_the_check_reads() {
    let source = VPath::parse("/source").unwrap();
    let dest = VPath::parse("/copy").unwrap();
    let payload = b"staged payload";
    let fake = FakeVfs::builder()
        .file_with_content("/source", payload.to_vec())
        .build();
    assert!(fake.capabilities().staged_readback);

    let data = fake.read(&source).unwrap().read_to_end().unwrap();
    assert_eq!(fake.staged_readback_bytes(), 0);
    let mut write = fake.write(&dest, WriteOptions::default()).unwrap();
    write.write_all(&data).unwrap();
    let outcome = write
        .finish_after_check(|reader| {
            assert!(matches!(
                fake.metadata(&dest),
                Err(VfsError::NotFound { .. })
            ));
            let mut buf = [0; 3];
            let mut actual = Vec::new();
            loop {
                let count = reader.read_chunk(&mut buf)?;
                if count == 0 {
                    break;
                }
                actual.extend_from_slice(&buf[..count]);
                assert_eq!(fake.staged_readback_bytes(), actual.len() as u64);
            }
            assert_eq!(actual, payload);
            Ok(CheckVerdict::Match)
        })
        .unwrap();

    assert!(matches!(outcome, CheckedWrite::Published(_)));
    assert_eq!(fake.call_count(OpKind::Read), 1);
    assert_eq!(fake.call_count(OpKind::StagedReadback), 1);
    assert_eq!(fake.staged_readback_bytes(), payload.len() as u64);
    assert_eq!(fake.read(&dest).unwrap().read_to_end().unwrap(), payload);
    assert!(fake
        .inspect(&VPath::parse("/").unwrap())
        .unwrap()
        .staged
        .is_empty());
}

#[test]
fn staged_readback_corruption_changes_the_requested_byte_once() {
    let dest = VPath::parse("/dst/a.bin").unwrap();
    let other = VPath::parse("/dst/b.bin").unwrap();
    let fake = FakeVfs::builder().dir("/dst").build();
    let original = b"staged bytes";
    let offset = 0;
    fake.schedule(FaultRule::corrupt_staged_byte(offset).on_path(&dest));

    for (path, corrupt) in [(&other, false), (&dest, true), (&dest, false)] {
        let mut write = fake.write(path, WriteOptions::default()).unwrap();
        write.write_all(original).unwrap();
        let outcome = write
            .finish_after_check(|reader| {
                let mut observed = [0; 1];
                assert_eq!(reader.read_chunk(&mut observed)?, observed.len());
                if corrupt {
                    assert_ne!(observed[0], original[offset]);
                    Ok(CheckVerdict::Mismatch)
                } else {
                    assert_eq!(observed[0], original[offset]);
                    let mut tail = [0; 32];
                    let count = reader.read_chunk(&mut tail)?;
                    assert_eq!(&tail[..count], &original[1..]);
                    assert_eq!(reader.read_chunk(&mut tail)?, 0);
                    Ok(CheckVerdict::Match)
                }
            })
            .unwrap();
        if corrupt {
            assert!(matches!(outcome, CheckedWrite::Mismatch));
            assert!(matches!(
                fake.metadata(path),
                Err(VfsError::NotFound { .. })
            ));
        } else {
            assert!(matches!(outcome, CheckedWrite::Published(_)));
        }
        assert!(fake
            .inspect(&VPath::parse("/dst").unwrap())
            .unwrap()
            .staged
            .is_empty());
    }
    assert!(fake.unfired_faults().is_empty());
}

#[test]
fn staged_readback_error_keeps_existing_bytes() {
    let fake = FakeVfs::builder()
        .file_with_content("/copy", b"occupant".to_vec())
        .build();
    let dest = VPath::parse("/copy").unwrap();
    let error = VfsError::Io {
        message: "injected staged read error".into(),
    };
    fake.schedule(FaultRule::fail(OpKind::StagedReadback, error.clone()).on_path(&dest));
    let mut write = fake.write(&dest, WriteOptions::default()).unwrap();
    write.write_all(b"replacement").unwrap();

    let result = write.finish_after_check(|_| panic!("the staged file failed to open"));
    assert!(matches!(result, Err(CheckedWriteError::Readback(actual)) if actual == error));
    assert_eq!(
        fake.read(&dest).unwrap().read_to_end().unwrap(),
        b"occupant"
    );
    assert_eq!(fake.staged_readback_bytes(), 0);
    assert!(fake
        .inspect(&VPath::parse("/").unwrap())
        .unwrap()
        .staged
        .is_empty());
    assert!(fake.unfired_faults().is_empty());
}

#[test]
fn staged_readback_can_be_disabled_per_instance() {
    let fake = FakeVfs::builder().with_staged_readback(false).build();
    let dest = VPath::parse("/copy").unwrap();
    assert!(!fake.capabilities_at(&dest).unwrap().staged_readback);
    assert!(FakeVfs::empty().capabilities().staged_readback);
    let mut write = fake.write(&dest, WriteOptions::default()).unwrap();
    write.write_all(b"staged").unwrap();

    let result = write.finish_after_check(|_| panic!("read-back disabled"));
    assert!(matches!(
        result,
        Err(CheckedWriteError::Readback(VfsError::Unsupported {
            op: "staged_readback"
        }))
    ));
    assert!(matches!(
        fake.metadata(&dest),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(fake.call_count(OpKind::StagedReadback), 0);
    assert!(fake
        .inspect(&VPath::parse("/").unwrap())
        .unwrap()
        .staged
        .is_empty());
}
