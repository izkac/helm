//! Task 1.2: bounded, cancellable archive search inside `FindSession`.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{FindOutcome, FindSkipReason};
use quickthorn_core::{
    Clock, FindFilters, FindOptions, FindQuery, FindSession, ListingDeadlinePolicy, SystemClock,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    pack_and_publish, ArchiveKind, Capabilities, ListOptions, ListingStream, Metadata, PackInput,
    ReadHandle, VPath, VfsProvider, WriteOptions,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const POLL_TIMEOUT: Duration = Duration::from_secs(10);

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid VPath")
}

fn wait_complete(session: &FindSession) {
    let deadline = Instant::now() + POLL_TIMEOUT;
    while !session.is_complete() {
        assert!(
            Instant::now() < deadline,
            "find session must complete within poll budget"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn hit_paths(session: &FindSession) -> Vec<String> {
    session
        .query_window(0, u32::MAX)
        .rows
        .into_iter()
        .map(|row| row.name)
        .collect()
}

fn build_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, body) in files {
            writer.start_file(*name, opts).expect("start zip file");
            writer.write_all(body).expect("write zip body");
        }
        writer.finish().expect("finish zip");
    }
    cursor.into_inner()
}

/// Build a valid ZIP whose single entry has the general-purpose encryption bit
/// (bit 0) set in both local file header and central directory header.
fn build_encrypted_zip(name: &str, body: &[u8]) -> Vec<u8> {
    let mut bytes = build_zip(&[(name, body)]);
    // Local file header signature PK\x03\x04 -> general purpose bit flag at offset 6..8.
    assert_eq!(&bytes[0..4], b"PK\x03\x04");
    bytes[6] |= 0x01;
    // Central directory header signature PK\x01\x02 -> flag at +8..+10.
    let cd_pos = bytes
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .expect("central directory header");
    bytes[cd_pos + 8] |= 0x01;
    bytes
}

fn build_tar_via_pack(kind: ArchiveKind, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = FakeVfs::builder().dir("/").dir("/src");
    let mut created_dirs = std::collections::HashSet::new();
    let mut paths: Vec<(VPath, &str)> = Vec::new();
    for (rel, body) in files {
        let parts: Vec<&str> = rel.split('/').collect();
        let mut dir_acc = String::from("/src");
        for dir in &parts[..parts.len().saturating_sub(1)] {
            dir_acc.push('/');
            dir_acc.push_str(dir);
            if created_dirs.insert(dir_acc.clone()) {
                builder = builder.dir(&dir_acc);
            }
        }
        let full = format!("/src/{rel}");
        builder = builder.file_with_content(&full, body.to_vec());
        paths.push((vp(&full), *rel));
    }
    let vfs = builder.build();
    let inputs: Vec<PackInput<'_>> = paths
        .iter()
        .map(|(source, member_name)| PackInput {
            source,
            member_name,
        })
        .collect();
    let ext = match kind {
        ArchiveKind::Tar => "out.tar",
        ArchiveKind::TarGz => "out.tar.gz",
        ArchiveKind::Zip => "out.zip",
        _ => unreachable!(),
    };
    let dest = vp(&format!("/{ext}"));
    pack_and_publish(
        &vfs,
        &inputs,
        &dest,
        kind,
        &|| false,
        None,
        WriteOptions::default(),
    )
    .expect("pack fixture");
    let mut handle = vfs.read(&dest).expect("read packed fixture");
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

fn build_7z(files: &[(&str, &[u8])]) -> Vec<u8> {
    let tmp = tempfile::tempdir().expect("tempdir");
    let src_dir = tmp.path().join("src");
    std::fs::create_dir_all(&src_dir).expect("mkdir src");
    for (rel, body) in files {
        let path = src_dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir parent");
        }
        std::fs::write(&path, body).expect("write 7z source");
    }
    let out_path = tmp.path().join("pack.7z");
    sevenz_rust::compress_to_path(&src_dir, &out_path).expect("compress 7z");
    std::fs::read(&out_path).expect("read 7z bytes")
}

struct ReadCountingProvider {
    inner: Arc<dyn VfsProvider + Send + Sync>,
    reads: Arc<AtomicUsize>,
}

impl VfsProvider for ReadCountingProvider {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.inner.list(path, opts)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read(path)
    }
}

#[test]
fn search_archives_matches_name_and_content_in_zip_tar_targz_and_7z() {
    let zip_bytes = build_zip(&[
        ("conf/app.toml", b"host = \"0.0.0.0\"\nport = 8080\n"),
        ("conf/other.toml", b"port = 9000\n"),
        ("conf/notes.txt", b"port = 8080\n"),
    ]);
    let tar_bytes = build_tar_via_pack(ArchiveKind::Tar, &[("etc/app.toml", b"port = 8080\n")]);
    let tgz_bytes = build_tar_via_pack(ArchiveKind::TarGz, &[("cfg/app.toml", b"port = 8080\n")]);
    let sz_bytes = build_7z(&[("deep/app.toml", b"port = 8080\n")]);

    let vfs = FakeVfs::builder()
        .dir("/")
        .file_with_content("/bundle.zip", zip_bytes)
        .file_with_content("/release.tar", tar_bytes)
        .file_with_content("/archive.tar.gz", tgz_bytes)
        .file_with_content("/pack.7z", sz_bytes)
        .build();

    let query =
        FindQuery::new(vp("/"), "*.toml", Some("port = 8080".into())).with_filters(FindFilters {
            search_archives: true,
            max_archive_depth: 2,
            ..FindFilters::default()
        });
    let session = FindSession::start(Arc::new(vfs), query).expect("start");
    wait_complete(&session);

    let mut hits = hit_paths(&session);
    hits.sort();
    assert_eq!(
        hits,
        vec![
            "/archive.tar.gz/cfg/app.toml",
            "/bundle.zip/conf/app.toml",
            "/pack.7z/deep/app.toml",
            "/release.tar/etc/app.toml",
        ]
    );
    let cov = session.coverage();
    assert_eq!(cov.archives_inspected, 4);
    assert_eq!(cov.skipped_archives_encrypted, 0);
    assert_eq!(cov.skipped_archives_corrupt, 0);
    assert_eq!(cov.skipped_archives_truncated, 0);
    assert!(
        cov.complete,
        "clean archive search must have complete coverage: {cov:?}"
    );
}

#[test]
fn disabled_search_archives_performs_zero_archive_reads() {
    let zip_bytes = build_zip(&[("conf/app.toml", b"port = 8080\n")]);
    let vfs = FakeVfs::builder()
        .dir("/")
        .file_with_content("/bundle.zip", zip_bytes)
        .build();
    let reads = Arc::new(AtomicUsize::new(0));
    let provider = Arc::new(ReadCountingProvider {
        inner: Arc::new(vfs),
        reads: Arc::clone(&reads),
    });

    let session = FindSession::start(
        Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
        FindQuery::new(vp("/"), "*.zip", None),
    )
    .expect("start");
    wait_complete(&session);

    assert_eq!(hit_paths(&session), vec!["/bundle.zip"]);
    assert_eq!(
        reads.load(Ordering::SeqCst),
        0,
        "must not sniff or open archives when disabled"
    );
    assert_eq!(session.coverage().archives_inspected, 0);
}

#[test]
fn corrupt_and_encrypted_archives_are_reported_in_coverage_without_panicking() {
    let good = build_zip(&[("conf/ok.toml", b"port = 8080\n")]);
    let encrypted = build_encrypted_zip("secret/app.toml", b"port = 8080\n");
    let mut corrupt = b"PK\x03\x04".to_vec();
    corrupt.extend_from_slice(b"truncated-garbage-not-a-valid-zip");
    let wrong_magic = b"just plain text pretending to be a zip".to_vec();

    let vfs = FakeVfs::builder()
        .dir("/")
        .file_with_content("/good.zip", good)
        .file_with_content("/secret.zip", encrypted)
        .file_with_content("/broken.zip", corrupt)
        .file_with_content("/fake.zip", wrong_magic)
        .build();

    let query =
        FindQuery::new(vp("/"), "*.toml", Some("port = 8080".into())).with_filters(FindFilters {
            search_archives: true,
            max_archive_depth: 2,
            ..FindFilters::default()
        });
    let session = FindSession::start(Arc::new(vfs), query).expect("start");
    wait_complete(&session);

    assert_eq!(hit_paths(&session), vec!["/good.zip/conf/ok.toml"]);
    let cov = session.coverage();
    assert_eq!(cov.skipped_archives_encrypted, 1, "cov={cov:?}");
    assert_eq!(cov.skipped_archives_corrupt, 1, "cov={cov:?}");
    assert_eq!(cov.skipped_archives_truncated, 0, "cov={cov:?}");
    assert!(
        !cov.complete,
        "skipped archives must mark coverage incomplete"
    );

    let skipped = session.skipped_page(0, 50);
    assert!(
        skipped
            .entries
            .iter()
            .any(|e| e.path.text == "/secret.zip" && e.reason == FindSkipReason::ArchiveEncrypted),
        "expected ArchiveEncrypted skip entry: {:?}",
        skipped.entries
    );
    assert!(
        skipped
            .entries
            .iter()
            .any(|e| e.path.text == "/broken.zip" && e.reason == FindSkipReason::ArchiveCorrupt),
        "expected ArchiveCorrupt skip entry: {:?}",
        skipped.entries
    );
}

#[test]
fn nested_archives_respect_max_archive_depth_and_report_truncation() {
    let inner = build_zip(&[("deep.txt", b"treasure\n")]);
    let mid = build_zip(&[("mid.txt", b"treasure\n"), ("inner.zip", &inner)]);
    let outer = build_zip(&[("mid.zip", &mid)]);

    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .file_with_content("/outer.zip", outer)
            .build(),
    );

    // Depth 2 reaches mid.zip/mid.txt, stops before inner.zip (depth 3).
    let depth2 = FindSession::start(
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        FindQuery::new(vp("/"), "*.txt", Some("treasure".into())).with_filters(FindFilters {
            search_archives: true,
            max_archive_depth: 2,
            ..FindFilters::default()
        }),
    )
    .expect("start depth 2");
    wait_complete(&depth2);
    assert_eq!(hit_paths(&depth2), vec!["/outer.zip/mid.zip/mid.txt"]);
    let cov2 = depth2.coverage();
    assert_eq!(cov2.skipped_archives_truncated, 1, "cov2={cov2:?}");
    assert!(!cov2.complete);

    // Depth 3 reaches both mid.txt and inner.zip/deep.txt cleanly.
    let depth3 = FindSession::start(
        vfs as Arc<dyn VfsProvider + Send + Sync>,
        FindQuery::new(vp("/"), "*.txt", Some("treasure".into())).with_filters(FindFilters {
            search_archives: true,
            max_archive_depth: 3,
            ..FindFilters::default()
        }),
    )
    .expect("start depth 3");
    wait_complete(&depth3);
    let mut hits3 = hit_paths(&depth3);
    hits3.sort();
    assert_eq!(
        hits3,
        vec![
            "/outer.zip/mid.zip/inner.zip/deep.txt",
            "/outer.zip/mid.zip/mid.txt",
        ]
    );
    let cov3 = depth3.coverage();
    assert_eq!(cov3.skipped_archives_truncated, 0, "cov3={cov3:?}");
    assert!(cov3.complete);
}

#[test]
fn archive_uncompressed_byte_cap_truncates_and_records_skip_without_oom() {
    // 256 KiB payload inside a zip, scanned with a 32 KiB per-archive cap.
    let mut payload = vec![b'a'; 256 * 1024];
    payload.extend_from_slice(b"\nNEEDLE\n");
    let zip_bytes = build_zip(&[("big.txt", &payload)]);

    let vfs = FakeVfs::builder()
        .dir("/")
        .file_with_content("/bomb.zip", zip_bytes)
        .build();

    let query = FindQuery::new(vp("/"), "*.txt", Some("NEEDLE".into())).with_filters(FindFilters {
        search_archives: true,
        max_archive_depth: 2,
        ..FindFilters::default()
    });
    let options = FindOptions {
        archive_scan_limit: 32 * 1024,
        ..FindOptions::default()
    };
    let session = FindSession::start_with_options(
        Arc::new(vfs),
        query,
        options,
        Arc::new(SystemClock) as Arc<dyn Clock>,
        ListingDeadlinePolicy::default(),
    )
    .expect("start");
    wait_complete(&session);

    assert!(
        hit_paths(&session).is_empty(),
        "match past cap must not be emitted"
    );
    let cov = session.coverage();
    assert_eq!(cov.skipped_archives_truncated, 1, "cov={cov:?}");
    assert!(!cov.complete);
    let skipped = session.skipped_page(0, 50);
    assert!(skipped
        .entries
        .iter()
        .any(|e| e.path.text == "/bomb.zip" && e.reason == FindSkipReason::ArchiveTruncated));
}

#[test]
fn multi_member_zip_past_ratio_floor_still_matches_later_small_member() {
    // Member 1 decompresses past the 1 MiB ratio floor with low-compressibility
    // text (so it is NOT a zip bomb). Member 2 is a small compressed file whose
    // compressed size is ~50 bytes. Comparing the archive's cumulative
    // uncompressed total against Member 2's small compressed size would falsely
    // trip the 100x ratio guard and drop Member 2.
    let mut big = Vec::with_capacity(1_300_000);
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    while big.len() < 1_300_000 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let ch = b'a' + ((state >> 32) % 26) as u8;
        big.push(ch);
        if big.len() % 80 == 0 {
            big.push(b'\n');
        }
    }
    let small = b"host = \"localhost\"\nport = 8080\n";
    let zip_bytes = build_zip(&[("01_large.txt", &big), ("02_conf/app.toml", small)]);

    let vfs = FakeVfs::builder()
        .dir("/")
        .file_with_content("/multi.zip", zip_bytes)
        .build();

    let query = FindQuery::new(vp("/"), "", Some("port = 8080".into())).with_filters(FindFilters {
        search_archives: true,
        max_archive_depth: 2,
        ..FindFilters::default()
    });
    let session = FindSession::start(Arc::new(vfs), query).expect("start");
    wait_complete(&session);

    assert_eq!(hit_paths(&session), vec!["/multi.zip/02_conf/app.toml"]);
    let cov = session.coverage();
    assert_eq!(cov.archives_inspected, 1);
    assert_eq!(cov.skipped_archives_truncated, 0, "cov={cov:?}");
    assert!(
        cov.complete,
        "ordinary multi-member zip must stay complete: {cov:?}"
    );
}

#[test]
fn corrupt_nested_archive_member_stream_marks_coverage_incomplete() {
    // Build a valid outer zip containing a deflated inner.zip, then flip bytes
    // inside the deflated payload of inner.zip so reading it triggers a real
    // inflate/CRC error inside `FindArchiveVisitor::read_member`.
    let inner = build_zip(&[(
        "deep.txt",
        b"secret needle content repeated for deflate compression 1234567890",
    )]);
    let mut outer = build_zip(&[("inner.zip", &inner)]);
    // Local file header for `inner.zip` is at offset 0: 30 bytes fixed header +
    // 9 bytes filename ("inner.zip") = 39 bytes payload start. Corrupt bytes
    // near the middle of the compressed stream.
    let payload_start = 30 + "inner.zip".len();
    for b in &mut outer[payload_start + 4..payload_start + 16] {
        *b ^= 0xFF;
    }

    let vfs = FakeVfs::builder()
        .dir("/")
        .file_with_content("/outer.zip", outer)
        .build();

    let query = FindQuery::new(vp("/"), "*.txt", Some("needle".into())).with_filters(FindFilters {
        search_archives: true,
        max_archive_depth: 2,
        ..FindFilters::default()
    });
    let session = FindSession::start(Arc::new(vfs), query).expect("start");
    wait_complete(&session);

    let cov = session.coverage();
    assert!(
        !cov.complete,
        "corrupt nested archive stream must not report complete coverage: {cov:?}"
    );
    assert!(
        cov.skipped_archives_corrupt >= 1 || cov.skipped_unreadable >= 1,
        "corrupt nested archive stream must be counted in skips: {cov:?}"
    );
}

#[test]
fn cancelling_session_stops_archive_search_promptly() {
    use quickthorn_vfs::ReadSource;
    use std::sync::{Condvar, Mutex};

    // Gated ReadSource that pauses mid-stream after the archive header has
    // been sniffed, letting the test cancel deterministically mid-archive.
    #[derive(Default)]
    struct Gate {
        // One lock for both: a Mac refuses to wait on one Condvar with two.
        state: Mutex<GateState>,
        cv: Condvar,
    }
    #[derive(Default)]
    struct GateState {
        parked: bool,
        released: bool,
    }
    struct GatedSource {
        data: Vec<u8>,
        pos: usize,
        gate: Arc<Gate>,
        gate_at: usize,
        gated: bool,
    }
    impl ReadSource for GatedSource {
        fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
            if !self.gated && self.pos >= self.gate_at {
                self.gated = true;
                let mut state = self.gate.state.lock().expect("gate");
                state.parked = true;
                self.gate.cv.notify_all();
                while !state.released {
                    state = self.gate.cv.wait(state).expect("wait");
                }
            }
            let remain = self.data.len().saturating_sub(self.pos);
            let n = remain.min(buf.len()).min(4096);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }
    struct GatedProvider {
        inner: Arc<FakeVfs>,
        bytes: Vec<u8>,
        gate: Arc<Gate>,
        reads: AtomicUsize,
    }
    impl VfsProvider for GatedProvider {
        fn capabilities(&self) -> Capabilities {
            self.inner.capabilities()
        }
        fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            self.inner.list(path, opts)
        }
        fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
            self.inner.metadata(path)
        }
        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            let call = self.reads.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                // First read is `sniff_archive` (2 bytes for gzip).
                return self.inner.read(path);
            }
            Ok(ReadHandle::new(Box::new(GatedSource {
                data: self.bytes.clone(),
                pos: 0,
                gate: Arc::clone(&self.gate),
                gate_at: 4096,
                gated: false,
            })))
        }
    }

    let mut payload = Vec::with_capacity(256 * 1024);
    let mut state: u64 = 12345;
    while payload.len() < 256 * 1024 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        payload.push(b'a' + ((state >> 32) % 26) as u8);
    }
    let tgz_bytes = build_tar_via_pack(
        ArchiveKind::TarGz,
        &[("a.txt", &payload), ("b.txt", &payload)],
    );
    assert!(tgz_bytes.len() > 8192, "fixture must span multiple chunks");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .file_with_content("/stream.tar.gz", tgz_bytes.clone())
            .build(),
    );
    let gate = Arc::new(Gate::default());
    let provider = Arc::new(GatedProvider {
        inner: vfs,
        bytes: tgz_bytes,
        gate: Arc::clone(&gate),
        reads: AtomicUsize::new(0),
    });

    let session = FindSession::start_with_options(
        provider as Arc<dyn VfsProvider + Send + Sync>,
        FindQuery::new(vp("/"), "*.txt", Some("never_present".into())).with_filters(FindFilters {
            search_archives: true,
            max_archive_depth: 2,
            ..FindFilters::default()
        }),
        FindOptions {
            chunk_size: 4096,
            ..FindOptions::default()
        },
        Arc::new(SystemClock) as Arc<dyn Clock>,
        ListingDeadlinePolicy::default(),
    )
    .expect("start");

    // Wait until archive decompression is actively parked mid-stream.
    let deadline = Instant::now() + POLL_TIMEOUT;
    {
        let mut state = gate.state.lock().expect("gate");
        while !state.parked {
            assert!(
                Instant::now() < deadline,
                "archive read must park mid-stream"
            );
            let (guard, _) = gate
                .cv
                .wait_timeout(state, Duration::from_millis(20))
                .expect("wait");
            state = guard;
        }
    }

    session.cancel();
    gate.state.lock().expect("gate").released = true;
    gate.cv.notify_all();

    wait_complete(&session);
    assert_eq!(
        session.outcome(),
        FindOutcome::Stopped,
        "cancelling mid-archive must settle Stopped, never Exhausted"
    );
}

/// Damage can turn a nested archive into bytes that no longer look like one, and
/// the error comes only later in the stream. Without reading on, Find took it for
/// an ordinary file and reported that everything was searched.
#[test]
fn damaged_nested_archive_that_no_longer_looks_like_one_marks_coverage_incomplete() {
    for damaged in [false, true] {
        let mut cursor = std::io::Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(&mut cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("inner.zip", stored).expect("start");
        writer.write_all(&[b'x'; 1_000]).expect("body");
        writer.finish().expect("finish");
        let mut outer = cursor.into_inner();
        if damaged {
            // Past the bytes that are looked at to recognize an archive.
            outer[30 + "inner.zip".len() + 900] ^= 0xFF;
        }
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/outer.zip", outer)
            .build();
        let query =
            FindQuery::new(vp("/"), "*.txt", Some("needle".into())).with_filters(FindFilters {
                search_archives: true,
                max_archive_depth: 2,
                ..FindFilters::default()
            });
        let session = FindSession::start(Arc::new(vfs), query).expect("start");
        wait_complete(&session);

        let cov = session.coverage();
        assert_eq!(cov.complete, !damaged, "damaged={damaged}: {cov:?}");
        let skipped = cov.skipped_archives_corrupt + cov.skipped_unreadable;
        assert_eq!(skipped > 0, damaged, "damaged={damaged}: {cov:?}");
    }
}
