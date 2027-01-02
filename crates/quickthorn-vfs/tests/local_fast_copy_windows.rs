//! `LocalProvider` fast copy on Windows runs `CopyFileExW` into the staged
//! artefact (design D2 of `copy-engine-throughput`).
//!
//! The source's last-write time and read-only attribute must arrive on the
//! copy, as `CopyFileExW` and every other local path carry them. Around that,
//! the staged-then-publish contract must hold exactly as it did for the stream
//! copy it replaces: segment-cadence progress, a cancel that leaves neither a
//! staging file nor a destination, a no-replace refusal that removes its
//! staging file even when that file is read-only, and paths past the legacy
//! 260-character limit.
//!
//! Every test owns a `TempDir` and removes it (`AGENTS.md`); read-only files
//! are made writable again first, or the directory could not be removed.

#![cfg(windows)]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use quickthorn_vfs::{
    FastCopyMechanism, FastCopyOptions, LocalProvider, VPath, VfsError, VfsName, VfsProvider,
};

/// The provider's segment size (`local_fast_copy::FAST_COPY_SEGMENT_BYTES`).
const SEGMENT: u64 = 64 * 1024 * 1024;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid path")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

/// A last-write time no copy made *now* could carry by accident.
fn old_mtime() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)
}

fn write_source(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).expect("write source fixture");
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("reopen source fixture");
    file.set_modified(old_mtime()).expect("age source fixture");
}

fn mtime(path: &Path) -> SystemTime {
    fs::metadata(path).expect("stat").modified().expect("mtime")
}

fn set_readonly(path: &Path, readonly: bool) {
    let mut permissions = fs::metadata(path).expect("stat").permissions();
    permissions.set_readonly(readonly);
    fs::set_permissions(path, permissions).expect("set read-only attribute");
}

/// Every name in `dir` on disk, read beneath the VFS so a staging artefact
/// the provider hides from its own listing still shows up.
fn raw_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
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

fn is_interrupted(err: &VfsError) -> bool {
    matches!(err, VfsError::Other { message } if message == "operation interrupted")
}

#[test]
fn copyfileex_reports_its_mechanism_and_copies_bytes_exactly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = payload(3 * 1024 * 1024 + 17);
    write_source(&dir.path().join("source.bin"), &bytes);
    let provider = LocalProvider::new(dir.path().to_path_buf());

    let report = provider
        .fast_copy(
            &vp("/source.bin"),
            &vp("/copy.bin"),
            FastCopyOptions::default(),
            &mut |_| true,
        )
        .expect("fast copy");

    assert_eq!(report.mechanism, FastCopyMechanism::CopyFileEx);
    assert_eq!(report.bytes_copied, bytes.len() as u64);
    assert_eq!(fs::read(dir.path().join("copy.bin")).expect("read"), bytes);
    assert_eq!(
        mtime(&dir.path().join("copy.bin")),
        old_mtime(),
        "CopyFileExW carries the source's last-write time; a byte stream does not"
    );
    assert_eq!(
        raw_names(dir.path()),
        vec!["copy.bin".to_owned(), "source.bin".to_owned()],
        "no staging artefact may remain after publish"
    );
}

/// Progress reaches the segment callback at the segment cadence -- at least a
/// segment apart, ending on the full length -- and a callback that answers
/// `false` mid-copy stops it there: interrupted, no later tick, no staging
/// file, no destination.
#[test]
fn progress_follows_the_segment_cadence_and_a_cancel_leaves_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let len = 2 * SEGMENT + 12_345;
    let source = dir.path().join("big.bin");
    {
        let file = fs::File::create(&source).expect("create big source");
        file.set_len(len).expect("size big source");
    }
    let provider = LocalProvider::new(dir.path().to_path_buf());

    let mut seen: Vec<u64> = Vec::new();
    let report = provider
        .fast_copy(
            &vp("/big.bin"),
            &vp("/full.bin"),
            FastCopyOptions::default(),
            &mut |progress| {
                seen.push(progress.bytes_copied);
                true
            },
        )
        .expect("full fast copy");
    assert_eq!(report.bytes_copied, len);
    assert_eq!(
        seen.last().copied(),
        Some(len),
        "the last tick is the whole file"
    );
    let mut previous = 0u64;
    for (index, &bytes) in seen.iter().enumerate() {
        assert!(bytes > previous, "progress is cumulative: {seen:?}");
        if index + 1 < seen.len() {
            assert!(
                bytes - previous >= SEGMENT,
                "ticks before the last are at least a segment apart: {seen:?}"
            );
        }
        previous = bytes;
    }
    assert!(
        seen.len() >= 2,
        "a multi-segment copy ticks mid-copy: {seen:?}"
    );
    fs::remove_file(dir.path().join("full.bin")).expect("remove full copy");

    let mut ticks: Vec<u64> = Vec::new();
    let err = provider
        .fast_copy(
            &vp("/big.bin"),
            &vp("/cancelled.bin"),
            FastCopyOptions::default(),
            &mut |progress| {
                ticks.push(progress.bytes_copied);
                false
            },
        )
        .expect_err("a callback answering false stops the copy");

    let first = *ticks.first().expect("the callback ran");
    assert!(
        first < len,
        "the cancel must land mid-copy to test anything, first tick at {first} of {len}"
    );
    assert_eq!(
        ticks.len(),
        1,
        "the copy stops at the first `false`, not after copying the rest: {ticks:?}"
    );
    assert!(is_interrupted(&err), "got {err:?}");
    assert!(!err.is_fast_copy_fallback(), "a cancel is not a fallback");
    assert_eq!(
        raw_names(dir.path()),
        vec!["big.bin".to_owned()],
        "neither a staging file nor a destination may survive a cancel"
    );
}

/// `CopyFileExW` copies the read-only attribute, so the staged file is
/// read-only too. Publishing must still work, and every path that removes a
/// staged file -- a refused no-replace publish, a cancel after the bytes are
/// in -- must still remove it.
#[test]
fn a_read_only_source_copies_publishes_and_leaves_no_staging_behind() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = payload(64 * 1024 + 5);
    let source = dir.path().join("locked.bin");
    write_source(&source, &bytes);
    set_readonly(&source, true);
    let provider = LocalProvider::new(dir.path().to_path_buf());

    provider
        .fast_copy(
            &vp("/locked.bin"),
            &vp("/copy.bin"),
            FastCopyOptions::default(),
            &mut |_| true,
        )
        .expect("a read-only source copies and publishes");
    let copy = dir.path().join("copy.bin");
    assert_eq!(fs::read(&copy).expect("read copy"), bytes);
    assert!(
        fs::metadata(&copy)
            .expect("stat copy")
            .permissions()
            .readonly(),
        "CopyFileExW carries the read-only attribute onto the copy"
    );

    let err = provider
        .fast_copy(
            &vp("/locked.bin"),
            &vp("/copy.bin"),
            FastCopyOptions {
                no_replace: true,
                ..FastCopyOptions::default()
            },
            &mut |_| true,
        )
        .expect_err("occupied destination under no-replace");
    assert!(matches!(err, VfsError::AlreadyExists { .. }), "got {err:?}");

    let err = provider
        .fast_copy(
            &vp("/locked.bin"),
            &vp("/late-cancel.bin"),
            FastCopyOptions::default(),
            &mut |_| false,
        )
        .expect_err("a cancel on the final tick still stops before publish");
    assert!(is_interrupted(&err), "got {err:?}");

    assert_eq!(
        raw_names(dir.path()),
        vec!["copy.bin".to_owned(), "locked.bin".to_owned()],
        "a read-only staging file must still be removed"
    );

    set_readonly(&copy, false);
    set_readonly(&source, false);
}

/// The provider hands `CopyFileExW` `\\?\` paths, so a destination past the
/// legacy 260-character limit copies like any other.
#[test]
fn copyfileex_copies_past_the_legacy_windows_path_limit() {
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
    let resolved_len = dir.path().to_string_lossy().len() + deep.display().len();
    assert!(
        resolved_len > 260,
        "the fixture must exceed the legacy limit to test anything, got {resolved_len}"
    );

    let bytes = payload(200_003);
    write_source(&dir.path().join("source.bin"), &bytes);

    let report = provider
        .fast_copy(
            &vp("/source.bin"),
            &deep,
            FastCopyOptions::default(),
            &mut |_| true,
        )
        .expect("fast copy to a long path");

    assert_eq!(report.mechanism, FastCopyMechanism::CopyFileEx);
    let deep_parent = segments
        .iter()
        .fold(dir.path().to_path_buf(), |path, name| {
            path.join(name.display())
        });
    assert_eq!(raw_names(&deep_parent), vec!["deep.bin".to_owned()]);
    let published = provider
        .read(&deep)
        .expect("open long copy")
        .read_to_end()
        .expect("read long copy");
    assert_eq!(published, bytes);
    let modified = provider.metadata(&deep).expect("stat long copy").mtime;
    let expected = old_mtime()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("epoch")
        .as_secs();
    assert_eq!(
        modified,
        Some(expected as i64),
        "CopyFileExW ran at the long path (it carries the last-write time)"
    );
}

/// A file with gaps keeps them, whether it is staged or written in place, and
/// everything else the other ways carry and promise.
#[test]
fn a_file_with_gaps_is_copied_without_filling_them() {
    use std::os::windows::fs::FileExt as _;

    let dir = tempfile::tempdir().expect("tempdir");
    let len = 2 * SEGMENT + 12_345;
    let source = dir.path().join("disk.img");
    {
        let file = fs::File::create(&source).expect("create source");
        if quickthorn_platform::sparse_copy::allow_gaps(&file).is_err() {
            eprintln!("this drive keeps no gaps");
            return;
        }
        file.set_len(len).expect("size source");
        for at in [0, SEGMENT + 77, len - 4] {
            file.seek_write(b"data", at).expect("write source");
        }
        file.set_modified(old_mtime()).expect("age source");
    }
    set_readonly(&source, true);
    let provider = LocalProvider::new(dir.path().to_path_buf());

    for direct_new_file in [false, true] {
        let options = || FastCopyOptions {
            direct_new_file,
            no_replace: true,
            ..FastCopyOptions::default()
        };
        let mut last = 0;
        let report = provider
            .fast_copy(
                &vp("/disk.img"),
                &vp("/copy.img"),
                options(),
                &mut |progress| {
                    assert!(progress.bytes_copied > last, "progress is cumulative");
                    last = progress.bytes_copied;
                    true
                },
            )
            .expect("fast copy");
        assert_eq!(report.mechanism, FastCopyMechanism::AllocatedRanges);
        assert_eq!((report.bytes_copied, last), (len, len));
        let copy = dir.path().join("copy.img");
        assert!(
            fs::read(&copy).expect("read copy") == fs::read(&source).expect("read source"),
            "the same bytes"
        );
        assert_eq!(mtime(&copy), old_mtime());
        assert!(fs::metadata(&copy).expect("stat").permissions().readonly());
        let opened = fs::File::open(&copy).expect("open copy");
        let metadata = opened.metadata().expect("stat copy");
        assert!(
            quickthorn_platform::sparse_copy::worth_it(&opened, &metadata),
            "the copy has gaps too"
        );
        drop(opened);

        let err = provider
            .fast_copy(&vp("/disk.img"), &vp("/copy.img"), options(), &mut |_| true)
            .expect_err("occupied destination");
        assert!(matches!(err, VfsError::AlreadyExists { .. }), "got {err:?}");
        let err = provider
            .fast_copy(
                &vp("/disk.img"),
                &vp("/cancelled.img"),
                options(),
                &mut |_| false,
            )
            .expect_err("cancelled");
        assert!(is_interrupted(&err), "got {err:?}");
        assert_eq!(
            raw_names(dir.path()),
            vec!["copy.img".to_owned(), "disk.img".to_owned()],
            "nothing else is left"
        );
        set_readonly(&copy, false);
        fs::remove_file(&copy).expect("remove copy");
    }
    set_readonly(&source, false);
}

/// A large file takes the way with several threads where the drive allows it,
/// and the ordinary one elsewhere. Either way it keeps what every other copy
/// promises, also once Windows has written the pages to the drive.
#[test]
fn a_large_file_is_copied_whole_and_can_be_undone_later() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = payload(SEGMENT as usize + 12_345);
    let source = dir.path().join("big.bin");
    write_source(&source, &bytes);
    let copy = dir.path().join("copy.bin");
    let provider = LocalProvider::new(dir.path().to_path_buf());

    // Staged into a free name, staged over an old file, and written in place.
    // Last, half of a move: it must not leave that much unwritten.
    for (no_replace, direct_new_file, source_stays) in [
        (true, false, true),
        (false, false, true),
        (true, true, true),
        (true, false, false),
    ] {
        let options = || FastCopyOptions {
            no_replace,
            direct_new_file,
            source_stays,
            require_proof: !direct_new_file,
            ..FastCopyOptions::default()
        };
        if !no_replace {
            fs::write(&copy, b"old").expect("write old copy");
        }
        let mut last = 0;
        let report = provider
            .fast_copy(&vp("/big.bin"), &vp("/copy.bin"), options(), &mut |tick| {
                assert!(tick.bytes_copied > last, "progress is cumulative");
                last = tick.bytes_copied;
                true
            })
            .expect("fast copy");
        eprintln!("copied with {:?}", report.mechanism);
        assert!(matches!(
            report.mechanism,
            FastCopyMechanism::MappedPages | FastCopyMechanism::CopyFileEx
        ));
        assert!(source_stays || report.mechanism == FastCopyMechanism::CopyFileEx);
        let len = bytes.len() as u64;
        assert_eq!((report.bytes_copied, last), (len, len));
        assert!(fs::read(&copy).expect("read copy") == bytes, "same bytes");

        // Have Windows write what it still holds back. Undo must still know
        // the copy afterwards.
        fs::OpenOptions::new()
            .write(true)
            .open(&copy)
            .and_then(|file| file.sync_all())
            .expect("flush copy");
        assert_eq!(mtime(&copy), old_mtime());
        if let Some(proof) = &report.proof {
            assert!(provider
                .mutation_proof_matches(&vp("/copy.bin"), proof)
                .expect("check proof"));
        }
        // That way is only taken where such a proof can be had.
        if report.mechanism == FastCopyMechanism::MappedPages {
            assert_eq!(report.proof.is_some(), !direct_new_file);
        }

        if no_replace {
            let err = provider
                .fast_copy(&vp("/big.bin"), &vp("/copy.bin"), options(), &mut |_| true)
                .expect_err("occupied destination");
            assert!(matches!(err, VfsError::AlreadyExists { .. }), "got {err:?}");
        }
        let err = provider
            .fast_copy(&vp("/big.bin"), &vp("/new.bin"), options(), &mut |_| false)
            .expect_err("cancelled");
        assert!(is_interrupted(&err), "got {err:?}");
        assert_eq!(
            raw_names(dir.path()),
            vec!["big.bin".to_owned(), "copy.bin".to_owned()],
            "nothing else is left"
        );
        fs::remove_file(&copy).expect("remove copy");
    }
}
