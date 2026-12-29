//! The negative content rule and truthful content coverage (change
//! `workspace-find-redesign`, task 6.6; `find-files` "Content coverage is
//! truthful": "Unreadable text is not a negative match", "Name-only search
//! does not inspect content").
//!
//! A `not_contains` hit needs a successful, complete read of valid UTF-8
//! text without a match. Everything else a content criterion cannot judge —
//! a failed open or read, invalid UTF-8, a binary file, a file past the scan
//! limit — is skipped and counted by reason, never a hit. Every expected hit
//! set and counter here is computed from the fixture bytes by a reference
//! rule written in this file ([`judge`]), independently of the engine.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    Capabilities, DirEntry, FileType, ListOptions, ListingStream, Metadata, ReadHandle, ReadSource,
    VPath, VfsError, VfsName, VfsProvider, WatchStream,
};
use serde_json::{json, Value};

use super::content::BINARY_PROBE;
use super::roots_tests::{vp, wait_until, Wire};
use super::{FindFilters, FindOptions, FindQuery, FindSession};
use crate::clock::test_support::LocalTestClock;
use crate::listing_deadline::ListingDeadlinePolicy;
use crate::Clock;

const NEEDLE: &str = "needle";

/// The skip counters of `coverage`, by reason.
const SKIP_COUNTERS: [&str; 4] = [
    "skipped_unreadable",
    "skipped_invalid_encoding",
    "skipped_binary",
    "skipped_over_limit",
];

// ------------------------------------------------------ reference rule ---

/// How the reference rule judges one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Hit,
    NotHit,
    /// Skipped, counted under this `coverage` counter.
    Skip(&'static str),
}

/// ASCII case-insensitive substring (the `contains` folding rule).
fn has_needle(bytes: &[u8], needle: &str) -> bool {
    let needle = needle.as_bytes();
    needle.is_empty()
        || bytes
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// The documented rule, written independently of the engine:
///
/// * `not_contains` — a file larger than the scan limit is skipped before it
///   is opened; then an unreadable file is skipped; a NUL in the first
///   [`BINARY_PROBE`] bytes makes it binary (skipped); a file holding the
///   needle is not a hit; one that is not valid UTF-8 is skipped; the rest
///   are hits.
/// * `contains` — unreadable and binary files are skipped; the needle within
///   the first `limit` bytes is a hit; a longer file is skipped (it could
///   not be read to its end); invalid UTF-8 without a match is skipped;
///   the rest are not hits.
fn judge(bytes: &[u8], readable: bool, negated: bool, limit: Option<usize>) -> Verdict {
    let over = limit.is_some_and(|limit| bytes.len() > limit);
    if negated && over {
        return Verdict::Skip("skipped_over_limit");
    }
    if !readable {
        return Verdict::Skip("skipped_unreadable");
    }
    if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        return Verdict::Skip("skipped_binary");
    }
    let inspected = &bytes[..limit.map_or(bytes.len(), |limit| limit.min(bytes.len()))];
    if has_needle(inspected, NEEDLE) {
        return if negated {
            Verdict::NotHit
        } else {
            Verdict::Hit
        };
    }
    if over {
        return Verdict::Skip("skipped_over_limit");
    }
    if std::str::from_utf8(bytes).is_err() {
        return Verdict::Skip("skipped_invalid_encoding");
    }
    if negated {
        Verdict::Hit
    } else {
        Verdict::NotHit
    }
}

/// `(path, bytes, readable)` judged: the sorted hit paths and every skip
/// counter.
fn expected(
    files: &[(String, Vec<u8>, bool)],
    negated: bool,
    limit: Option<usize>,
) -> (Vec<String>, BTreeMap<&'static str, u64>) {
    let mut hits = Vec::new();
    let mut skipped: BTreeMap<&'static str, u64> =
        SKIP_COUNTERS.iter().map(|name| (*name, 0)).collect();
    for (path, bytes, readable) in files {
        match judge(bytes, *readable, negated, limit) {
            Verdict::Hit => hits.push(path.clone()),
            Verdict::NotHit => {}
            Verdict::Skip(counter) => *skipped.get_mut(counter).expect("known counter") += 1,
        }
    }
    hits.sort();
    (hits, skipped)
}

fn skip_counters(status: &Value) -> BTreeMap<&'static str, u64> {
    SKIP_COUNTERS
        .iter()
        .map(|name| {
            let value = status["coverage"][*name]
                .as_u64()
                .unwrap_or_else(|| panic!("status has no `coverage.{name}`: {status}"));
            (*name, value)
        })
        .collect()
}

fn sorted(mut hits: Vec<String>) -> Vec<String> {
    hits.sort();
    hits
}

// ------------------------------------------------------------ fixtures ---

/// A provider over a [`FakeVfs`] that records every content open (`read`)
/// by path — the read counter the name-only and scan-limit guarantees are
/// proven by.
struct Reads {
    inner: FakeVfs,
    opened: Mutex<Vec<String>>,
}

impl Reads {
    fn new(inner: FakeVfs) -> Arc<Self> {
        Arc::new(Self {
            inner,
            opened: Mutex::new(Vec::new()),
        })
    }

    fn opened(&self) -> Vec<String> {
        sorted(self.opened.lock().unwrap().clone())
    }
}

impl VfsProvider for Reads {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.opened.lock().unwrap().push(path.display());
        self.inner.read(path)
    }
    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<WatchStream> {
        self.inner.watch(path)
    }
}

/// `files` under `dir` (plus `dir` and `/`), each unreadable one denied on
/// open by a scheduled fault.
fn fake_tree(dir: &str, files: &[(String, Vec<u8>, bool)]) -> FakeVfs {
    let mut builder = FakeVfs::builder().dir("/").dir(dir);
    for (path, bytes, _) in files {
        let mut parent = path.as_str();
        while let Some((up, _)) = parent.rsplit_once('/') {
            if up.is_empty() {
                break;
            }
            builder = builder.dir(up);
            parent = up;
        }
        builder = builder.file_with_content(path, bytes.clone());
    }
    let fake = builder.build();
    for (path, _, readable) in files {
        if !*readable {
            fake.schedule(
                FaultRule::fail(
                    OpKind::Read,
                    VfsError::Io {
                        message: "access denied".into(),
                    },
                )
                .on_path(&vp(path)),
            );
        }
    }
    fake
}

fn wire_over(provider: Arc<dyn VfsProvider + Send + Sync>, pane: &str) -> Wire {
    Wire::new(vec![("/", provider)], pane, pane)
}

/// Run `query` to completion with `options`; (sorted hits, status JSON).
fn run(
    provider: Arc<dyn VfsProvider + Send + Sync>,
    query: FindQuery,
    options: FindOptions,
) -> (Vec<String>, Value) {
    let session = FindSession::start_with_options(
        provider,
        query,
        options,
        Arc::new(LocalTestClock::new()) as Arc<dyn Clock>,
        ListingDeadlinePolicy::default(),
    )
    .expect("start");
    wait_until(|| session.is_complete(), "find never settled");
    let hits = session
        .query_window(0, u32::MAX)
        .rows
        .into_iter()
        .map(|row| row.name)
        .collect();
    (
        sorted(hits),
        serde_json::to_value(session.status()).expect("status JSON"),
    )
}

fn content_query(dir: &str, negated: bool) -> FindQuery {
    FindQuery::new(vp(dir), "", Some(NEEDLE.to_owned())).with_filters(FindFilters {
        content_negated: negated,
        ..FindFilters::default()
    })
}

// --------------------------------------------------------------- tests ---

/// The spec scenario through the wire: only files read completely as text
/// without the needle are `not_contains` hits; unreadable, invalid UTF-8
/// and binary files are counted by reason and never hits. The same tree
/// under `contains` is judged by the same rule.
#[test]
fn not_contains_hits_only_files_read_completely_as_text_without_a_match() {
    let chunk = FindOptions::default().chunk_size;
    let mut straddle = vec![b'x'; chunk - 3];
    straddle.extend_from_slice(b"needle and more");
    let mut utf8_straddle = vec![b'y'; chunk - 1];
    utf8_straddle.extend_from_slice("é tail".as_bytes());
    let mut invalid_straddle = vec![b'y'; chunk - 1];
    invalid_straddle.extend_from_slice(b"\xC3(");
    let files: Vec<(String, Vec<u8>, bool)> = vec![
        ("/t/plain.txt", b"alpha beta\n".to_vec(), true),
        ("/t/has.txt", b"alpha NEEDLE beta".to_vec(), true),
        ("/t/straddle.txt", straddle, true),
        ("/t/utf8_straddle.txt", utf8_straddle, true),
        ("/t/invalid_straddle.txt", invalid_straddle, true),
        ("/t/latin1.txt", b"caf\xe9 au lait".to_vec(), true),
        ("/t/cut_tail.txt", b"price \xe2\x82".to_vec(), true),
        ("/t/latin1_needle.txt", b"\xe9t\xe9 needle".to_vec(), true),
        ("/t/bin.dat", b"abc\0def".to_vec(), true),
        ("/t/locked.txt", b"plain words".to_vec(), false),
        ("/t/sub/deep.txt", b"deep text".to_vec(), true),
        ("/t/empty.txt", Vec::new(), true),
    ]
    .into_iter()
    .map(|(path, bytes, readable)| (path.to_owned(), bytes, readable))
    .collect();
    let fake = fake_tree("/t", &files);
    let mut wire = wire_over(Arc::new(fake), "/t");

    for (mode, negated) in [("not_contains", true), ("contains", false)] {
        let (want_hits, want_skipped) = expected(&files, negated, None);
        let (hits, status) = wire.search(json!({
            "roots": [{ "path": "/t" }],
            "content": NEEDLE,
            "content_mode": mode,
        }));
        assert_eq!(sorted(hits), want_hits, "{mode}: {status}");
        assert_eq!(skip_counters(&status), want_skipped, "{mode}: {status}");
        assert_eq!(status["outcome"], "exhausted", "{mode}: {status}");
    }
}

/// A file kept online only is counted, named and never opened, whichever way
/// its content was asked for. A search by name alone still finds it.
#[test]
fn online_only_files_are_skipped_and_not_opened() {
    let fake = FakeVfs::builder()
        .dir("/t")
        .file_with_content("/t/cloud.txt", "needle")
        .file_with_content("/t/cloud.zip", "PK")
        .file_with_content("/t/here.txt", "needle")
        .online_only("/t/cloud.txt")
        .online_only("/t/cloud.zip")
        .build();
    let provider = Arc::new(fake);
    for (negated, search_archives) in [(false, false), (true, false), (false, true)] {
        let reads = provider.call_count(OpKind::Read);
        let mut query = content_query("/t", negated);
        query.filters.search_archives = search_archives;
        let (hits, status) = run(Arc::clone(&provider) as _, query, FindOptions::default());
        let want: &[&str] = if negated { &[] } else { &["/t/here.txt"] };
        assert_eq!(hits, want, "{status}");
        assert_eq!(status["coverage"]["skipped_online_only"], 2, "{status}");
        assert_eq!(status["coverage"]["content_reads"], 1, "{status}");
        assert_eq!(status["coverage"]["complete"], false, "{status}");
        assert_eq!(provider.call_count(OpKind::Read) - reads, 1, "{status}");
    }
    let (hits, status) = run(
        provider,
        FindQuery::new(vp("/t"), "cloud", None),
        FindOptions::default(),
    );
    assert_eq!(hits, ["/t/cloud.txt", "/t/cloud.zip"]);
    assert_eq!(status["coverage"]["complete"], true, "{status}");
}

/// The verdict is the whole stream's, whatever the read size: a needle or a
/// multi-byte character split across reads, invalid UTF-8 split across
/// reads, and a sequence cut off at the end of the file.
#[test]
fn not_contains_follows_the_whole_stream_across_every_read_size() {
    let files: Vec<(String, Vec<u8>, bool)> = vec![
        ("/c/a.txt", b"xxneedleyy".to_vec()),
        ("/c/b.txt", b"xxneedlyy".to_vec()),
        ("/c/c.txt", "\u{20ac}uro needl".as_bytes().to_vec()),
        ("/c/d.txt", b"ab\xe2\x82\xacNEEDLE".to_vec()),
        ("/c/e.txt", b"ab\xe2\x82Xcd".to_vec()),
        ("/c/f.txt", b"\xf0\x9f\x98\x80 smile".to_vec()),
        ("/c/g.txt", b"end\xf0\x9f\x98".to_vec()),
        ("/c/h.txt", b"lone \x80 continuation".to_vec()),
        ("/c/i.txt", Vec::new()),
    ]
    .into_iter()
    .map(|(path, bytes)| (path.to_owned(), bytes, true))
    .collect();
    for negated in [true, false] {
        let (want_hits, want_skipped) = expected(&files, negated, None);
        for chunk_size in 1..=12 {
            let (hits, status) = run(
                Arc::new(fake_tree("/c", &files)),
                content_query("/c", negated),
                FindOptions {
                    chunk_size,
                    ..FindOptions::default()
                },
            );
            assert_eq!(hits, want_hits, "negated={negated} chunk={chunk_size}");
            assert_eq!(
                skip_counters(&status),
                want_skipped,
                "negated={negated} chunk={chunk_size}: {status}"
            );
        }
    }
}

/// A file the scan limit stops short of its end is skipped `over_limit`,
/// never a negative hit — and under `not_contains` one whose listed size is
/// already past the limit is not even opened. `contains` still finds a
/// needle inside the limit.
#[test]
fn the_content_scan_limit_skips_files_it_cannot_finish() {
    const LIMIT: usize = 64;
    let pad = |n: usize| vec![b'a'; n];
    let mut early = b"needle".to_vec();
    early.extend(pad(100));
    let mut late = pad(100);
    late.extend_from_slice(b"needle");
    let mut edge = pad(LIMIT - NEEDLE.len());
    edge.extend_from_slice(b"needlea");
    let files: Vec<(String, Vec<u8>, bool)> = vec![
        ("/l/exact.txt", pad(LIMIT)),
        ("/l/big.txt", pad(LIMIT + 1)),
        ("/l/early.txt", early),
        ("/l/late.txt", late),
        ("/l/edge.txt", edge),
    ]
    .into_iter()
    .map(|(path, bytes)| (path.to_owned(), bytes, true))
    .collect();
    for negated in [true, false] {
        let (want_hits, want_skipped) = expected(&files, negated, Some(LIMIT));
        let reads = Reads::new(fake_tree("/l", &files));
        let (hits, status) = run(
            Arc::clone(&reads) as Arc<dyn VfsProvider + Send + Sync>,
            content_query("/l", negated),
            FindOptions {
                chunk_size: 16,
                content_scan_limit: LIMIT as u64,
                ..FindOptions::default()
            },
        );
        assert_eq!(hits, want_hits, "negated={negated}");
        assert_eq!(skip_counters(&status), want_skipped, "negated={negated}");
        if negated {
            let within: Vec<String> = sorted(
                files
                    .iter()
                    .filter(|(_, bytes, _)| bytes.len() <= LIMIT)
                    .map(|(path, _, _)| path.clone())
                    .collect(),
            );
            assert_eq!(
                reads.opened(),
                within,
                "files past the limit are not opened"
            );
        }
    }
}

/// A read that fails part-way is an unreadable skip, not a negative hit.
#[test]
fn a_read_failing_mid_file_is_skipped_as_unreadable() {
    struct FailingSource {
        served: usize,
    }
    impl ReadSource for FailingSource {
        fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
            if self.served > 0 {
                return Err(VfsError::Io {
                    message: "device went away".into(),
                });
            }
            let take = buf.len().min(4);
            buf[..take].fill(b'a');
            self.served += take;
            Ok(take)
        }
    }
    struct Failing(FakeVfs);
    impl VfsProvider for Failing {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.0.capabilities()
            }
        }
        fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            self.0.list(path, opts)
        }
        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            if path.display() == "/r/fails.txt" {
                return Ok(ReadHandle::new(Box::new(FailingSource { served: 0 })));
            }
            self.0.read(path)
        }
    }
    let fake = FakeVfs::builder()
        .dir("/")
        .dir("/r")
        .file_with_content("/r/fails.txt", vec![b'a'; 64])
        .file_with_content("/r/fine.txt", b"fine".to_vec())
        .build();
    let (hits, status) = run(
        Arc::new(Failing(fake)),
        content_query("/r", true),
        FindOptions {
            chunk_size: 4,
            ..FindOptions::default()
        },
    );
    assert_eq!(hits, ["/r/fine.txt"], "{status}");
    assert_eq!(status["coverage"]["skipped_unreadable"], 1, "{status}");
}

/// Cancelling during a long negative read stops reading at the next chunk
/// (counted in reads, not time) and lands neither a hit nor a skip.
#[test]
fn a_cancel_during_a_long_negative_read_stops_reading() {
    const SERVE_BEFORE_GATE: usize = 3;
    struct Endless {
        served: Arc<AtomicUsize>,
        entered_gate: Arc<AtomicBool>,
        gate: Mutex<Option<mpsc::Receiver<()>>>,
    }
    struct EndlessSource {
        served: Arc<AtomicUsize>,
        entered_gate: Arc<AtomicBool>,
        gate: Option<mpsc::Receiver<()>>,
    }
    impl ReadSource for EndlessSource {
        fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
            if self.served.fetch_add(1, Ordering::SeqCst) == SERVE_BEFORE_GATE {
                self.entered_gate.store(true, Ordering::SeqCst);
                if let Some(gate) = self.gate.take() {
                    let _ = gate.recv();
                }
            }
            buf.fill(b'a');
            Ok(buf.len())
        }
    }
    impl VfsProvider for Endless {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                read: true,
                ..Capabilities::default()
            }
        }
        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            let entries = if path.segments().is_empty() {
                vec![DirEntry {
                    name: VfsName::from("huge.log"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: false,
                        size: 1 << 20,
                        mtime: None,
                        extras: None,
                    },
                }]
            } else {
                Vec::new()
            };
            Ok(ListingStream::from_entries(entries))
        }
        fn read(&self, _path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            Ok(ReadHandle::new(Box::new(EndlessSource {
                served: Arc::clone(&self.served),
                entered_gate: Arc::clone(&self.entered_gate),
                gate: self.gate.lock().unwrap().take(),
            })))
        }
    }
    let (release, gate) = mpsc::channel();
    let provider = Arc::new(Endless {
        served: Arc::new(AtomicUsize::new(0)),
        entered_gate: Arc::new(AtomicBool::new(false)),
        gate: Mutex::new(Some(gate)),
    });
    let session = FindSession::start_with_options(
        Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
        content_query("/", true),
        FindOptions {
            chunk_size: 16,
            ..FindOptions::default()
        },
        Arc::new(LocalTestClock::new()) as Arc<dyn Clock>,
        ListingDeadlinePolicy::default(),
    )
    .expect("start");
    wait_until(
        || provider.entered_gate.load(Ordering::SeqCst),
        "the read never reached the gate",
    );
    session.cancel();
    release.send(()).expect("release the gated read");
    wait_until(|| session.is_complete(), "cancel never settled the walk");
    // The chunk in flight when cancel arrived is the last one read.
    let served = provider.served.load(Ordering::SeqCst);
    let status = serde_json::to_value(session.status()).expect("status");
    assert_eq!(served, SERVE_BEFORE_GATE + 1, "{status}");
    assert_eq!(session.query_window(0, 10).total, 0, "{status}");
    assert_eq!(status["outcome"], "stopped", "{status}");
    assert!(
        skip_counters(&status).values().all(|count| *count == 0),
        "a cancelled read is not a skip: {status}"
    );
}

/// The spec scenario "Name-only search does not inspect content": name and
/// metadata criteria open no file, and a binary file is an ordinary hit.
#[test]
fn a_name_only_search_reads_no_content_and_skips_no_binary_file() {
    let files: Vec<(String, Vec<u8>, bool)> = vec![
        ("/n/report.bin", b"\0\0binary".to_vec(), true),
        ("/n/report.txt", b"report".to_vec(), true),
        ("/n/other.txt", b"other".to_vec(), true),
    ]
    .into_iter()
    .map(|(path, bytes, readable)| (path.to_owned(), bytes, readable))
    .collect();
    let reads = Reads::new(fake_tree("/n", &files));
    let mut wire = wire_over(
        Arc::clone(&reads) as Arc<dyn VfsProvider + Send + Sync>,
        "/n",
    );
    let (hits, status) = wire.search(json!({
        "roots": [{ "path": "/n" }],
        "name": "report",
        "size_min": 1,
    }));
    let want: Vec<String> = sorted(
        files
            .iter()
            .filter(|(path, bytes, _)| path.contains("report") && !bytes.is_empty())
            .map(|(path, _, _)| path.clone())
            .collect(),
    );
    assert_eq!(sorted(hits), want, "{status}");
    assert!(reads.opened().is_empty(), "opened {:?}", reads.opened());
    assert!(
        skip_counters(&status).values().all(|count| *count == 0),
        "{status}"
    );
}

/// `not_contains` negates the literal text only — `content_mode` is one
/// choice, so a regex is never negated and the regex 1 MiB piece limit
/// cannot turn a missed match into a negative hit.
#[test]
fn not_contains_text_is_literal() {
    let fake = FakeVfs::builder()
        .dir("/")
        .dir("/x")
        .file_with_content("/x/literal.txt", b"a+ literally".to_vec())
        .file_with_content("/x/repeated.txt", b"aaa".to_vec())
        .build();
    let mut wire = wire_over(Arc::new(fake), "/x");
    let (hits, status) = wire.search(json!({
        "roots": [{ "path": "/x" }],
        "content": "a+",
        "content_mode": "not_contains",
    }));
    assert_eq!(sorted(hits), ["/x/repeated.txt"], "{status}");
}
