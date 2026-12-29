//! Find result preview — bounded text context for one hit (change
//! `workspace-find-redesign`, `find-files` requirement "Result refinement and
//! inspection preserve hit identity": "Preview SHALL use bounded lazy reads
//! for the addressed hit and report changed/unreadable/unsupported files";
//! `desktop-find` requirement "Collected matches can be narrowed and
//! inspected"; task 7.6).
//!
//! Written RED, before the surface existed: the query (`Query::FindPreview`)
//! is driven through the real wire path from JSON, so until it exists every
//! test fails at runtime on the unknown variant rather than on a compile
//! error.
//!
//! Every expected line, number and span is derived from the fixture text
//! built here — never typed in. The only literals are the contract bounds
//! (`CONTEXT_LINES`, `LEADING_LINES`, `SCAN_MAX_BYTES`), which the quickthorn-api
//! find section documents as `FIND_PREVIEW_*`.
//!
//! What each test refuses:
//!
//! * a preview that is not centred on the search's first content match, or
//!   whose line numbers / offsets / spans do not locate it;
//! * an unbounded read (a file four times the scan bound is read at most
//!   once through the bound, never to its end);
//! * presenting a file that changed since the search as the searched file;
//! * text shown for a binary file, an image or a folder, or a read error
//!   swallowed into an empty preview;
//! * a preview answered for a replaced session or for another hit;
//! * a preview that lists (walks) anything.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, Command, PaneSide, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, ListingSession, Registry,
    Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, Metadata, MountTable, ReadHandle, ReadSource, VPath,
    VfsError, VfsProvider, WatchStream,
};
use serde_json::{json, Value};

/// Lines of context on each side of the first matching line.
const CONTEXT_LINES: usize = 3;
/// Lines shown from the top of a file when there is no match to centre on.
const LEADING_LINES: usize = 2 * CONTEXT_LINES + 1;
/// Most bytes of a file one preview scans for the match.
const SCAN_MAX_BYTES: u64 = 256 * 1024;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

// ------------------------------------------------------------ provider ---

/// Counts what could be a walk or a read, and lets a test change or lock a
/// file after the search saw it.
#[derive(Default)]
struct Probe {
    lists: AtomicU64,
    reads: AtomicU64,
    bytes_read: AtomicU64,
    /// Files whose content (and so size / mtime) changed after the search.
    replaced: Mutex<HashMap<VPath, Vec<u8>>>,
    /// Files that can no longer be opened.
    denied: Mutex<HashSet<VPath>>,
}

struct Counting {
    inner: ReadHandle,
    probe: Arc<Probe>,
}

impl ReadSource for Counting {
    fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
        let n = self.inner.read(buf)?;
        self.probe.bytes_read.fetch_add(n as u64, Ordering::SeqCst);
        Ok(n)
    }
}

struct Bytes {
    data: Vec<u8>,
    at: usize,
}

impl ReadSource for Bytes {
    fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
        let n = buf.len().min(self.data.len() - self.at);
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

struct Instrumented {
    inner: Arc<FakeVfs>,
    probe: Arc<Probe>,
}

impl VfsProvider for Instrumented {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.probe.lists.fetch_add(1, Ordering::SeqCst);
        self.inner.list(path, opts)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        let mut meta = self.inner.metadata(path)?;
        if let Some(bytes) = self.probe.replaced.lock().unwrap().get(path) {
            meta.size = bytes.len() as u64;
            meta.mtime = Some(meta.mtime.unwrap_or(0) + 60);
        }
        Ok(meta)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.probe.reads.fetch_add(1, Ordering::SeqCst);
        if self.probe.denied.lock().unwrap().contains(path) {
            return Err(VfsError::Io {
                message: format!("permission denied: {}", path.display()),
            });
        }
        let inner = match self.probe.replaced.lock().unwrap().get(path) {
            Some(bytes) => ReadHandle::new(Box::new(Bytes {
                data: bytes.clone(),
                at: 0,
            })),
            None => self.inner.read(path)?,
        };
        Ok(ReadHandle::new(Box::new(Counting {
            inner,
            probe: Arc::clone(&self.probe),
        })))
    }

    fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<WatchStream> {
        self.inner.watch(path)
    }

    fn case_insensitive_names(&self, path: &VPath) -> bool {
        self.inner.case_insensitive_names(path)
    }
}

// ---------------------------------------------------------------- wire ---

fn wait_listing(session: &ListingSession) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

struct Wire {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    probe: Arc<Probe>,
}

impl Wire {
    fn with(vfs: FakeVfs) -> Self {
        let probe = Arc::new(Probe::default());
        let provider = Instrumented {
            inner: Arc::new(vfs),
            probe: Arc::clone(&probe),
        };
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            Arc::new(provider) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let ws = Workspace::new(table, vp("/work"), vp("/")).expect("workspace");
        let wire = Self {
            ws,
            registry: build_registry().expect("registry"),
            keymap: default_keymap().expect("keymap"),
            probe,
        };
        for side in [PaneSide::Left, PaneSide::Right] {
            wait_listing(
                wire.ws
                    .column(side)
                    .active()
                    .file()
                    .expect("file")
                    .session(),
            );
        }
        wire
    }

    fn run(&mut self, id: &str, args: Value) {
        if let Err(err) = handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args: args.clone(),
            },
        ) {
            panic!("{id} {args} failed: {err:?}");
        }
    }

    fn ask_json(&mut self, query: Value) -> Result<Value, ApiError> {
        let parsed: Query = serde_json::from_value(query.clone())
            .unwrap_or_else(|err| panic!("{query} is not a Query: {err}"));
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, parsed)
            .map(|result| serde_json::to_value(result).expect("result serializes"))
    }

    /// Start a search, wait for it, and return its session id.
    fn search(&mut self, args: Value) -> u64 {
        self.run("find.start", args);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.ws.find_session().expect("session").is_complete() {
            assert!(Instant::now() < deadline, "find never completed");
            std::thread::yield_now();
        }
        self.ws.find_session().expect("session").source_id()
    }

    /// The hit id of `path` in the legacy discovery window.
    fn hit_of(&mut self, path: &str) -> u64 {
        let window = match handle_query(
            Some(&mut self.ws),
            &self.registry,
            &self.keymap,
            Query::Find {
                offset: 0,
                len: 500,
            },
        ) {
            Ok(QueryResult::Find(result)) => result.window,
            other => panic!("Query::Find answered {other:?}"),
        };
        window
            .rows
            .iter()
            .position(|row| row.name == path)
            .unwrap_or_else(|| panic!("{path} is not a hit: {:?}", window.rows)) as u64
    }

    fn preview(&mut self, session: u64, hit: u64) -> Result<Value, ApiError> {
        self.ask_json(json!({ "FindPreview": { "session": session, "hit": hit } }))
            .map(|value| value["FindPreview"].clone())
    }

    fn preview_ok(&mut self, session: u64, hit: u64) -> Value {
        self.preview(session, hit)
            .unwrap_or_else(|err| panic!("FindPreview {session}/{hit} failed: {err:?}"))
    }
}

fn kind_of(err: &ApiError) -> Value {
    serde_json::to_value(&err.kind).expect("kind serializes")
}

/// `(line, text)` of every preview line.
fn lines_of(preview: &Value) -> Vec<(u64, String)> {
    preview["content"]["lines"]
        .as_array()
        .unwrap_or_else(|| panic!("no text lines in {preview}"))
        .iter()
        .map(|line| {
            (
                line["line"].as_u64().expect("line number"),
                line["text"].as_str().expect("line text").to_owned(),
            )
        })
        .collect()
}

/// A text file of `count` numbered lines, `needle` placed in line `at`
/// after a prefix, returned with its lines.
fn numbered(count: usize, at: usize, needle: &str) -> (String, Vec<String>) {
    let lines: Vec<String> = (0..count)
        .map(|index| {
            if index == at {
                format!("line {index} holds the {needle} here")
            } else {
                format!("line {index} is plain")
            }
        })
        .collect();
    (lines.join("\n") + "\n", lines)
}

// ---------------------------------------------------------------- tests ---

/// The preview names its hit, is centred on the search's first content
/// match with that many lines of context, and locates the match by line,
/// byte offset and span.
#[test]
fn preview_is_centred_on_the_first_content_match_with_its_location() {
    let (text, lines) = numbered(40, 21, "needle");
    let mut wire = Wire::with(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/data")
            .file_with_content("/data/notes.txt", text.clone())
            .file_with_content("/data/other.txt", "no match in here\n")
            .build(),
    );
    let session = wire.search(json!({ "name": "", "content": "needle", "root": "/data" }));
    let hit = wire.hit_of("/data/notes.txt");
    let lists = wire.probe.lists.load(Ordering::SeqCst);

    let preview = wire.preview_ok(session, hit);

    assert_eq!(preview["session"].as_u64(), Some(session), "{preview}");
    assert_eq!(preview["hit"].as_u64(), Some(hit));
    assert_eq!(preview["path"].as_str(), Some("/data/notes.txt"));
    assert_eq!(preview["changed"].as_bool(), Some(false));
    let content = &preview["content"];
    assert_eq!(content["kind"].as_str(), Some("text"), "{preview}");
    assert_eq!(content["content_searched"].as_bool(), Some(true));
    let at = lines
        .iter()
        .position(|line| line.contains("needle"))
        .unwrap();
    assert_eq!(content["match_line"].as_u64(), Some(at as u64));
    let expected: Vec<(u64, String)> = (at - CONTEXT_LINES..=at + CONTEXT_LINES)
        .map(|index| (index as u64, lines[index].clone()))
        .collect();
    assert_eq!(lines_of(&preview), expected, "context around the match");

    let shown = content["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|line| line["line"].as_u64() == Some(at as u64))
        .unwrap();
    let line_start: usize = lines[..at].iter().map(|line| line.len() + 1).sum();
    assert_eq!(shown["byte_offset"].as_u64(), Some(line_start as u64));
    let column = lines[at].find("needle").unwrap();
    assert_eq!(
        shown["matches"],
        json!([{ "start": column, "end": column + "needle".len() }]),
        "the match span inside its line"
    );
    let others_without_spans = content["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|line| line["line"].as_u64() != Some(at as u64))
        .all(|line| line["matches"].as_array().is_some_and(Vec::is_empty));
    assert!(others_without_spans, "only the matching line carries spans");
    assert_eq!(
        content["scan_complete"].as_bool(),
        Some(true),
        "the whole small file fit in the scan bound"
    );
    assert_eq!(
        wire.probe.lists.load(Ordering::SeqCst),
        lists,
        "a preview never lists (no second walk)"
    );
}

/// The search's own matching rules decide the match line: case folding
/// and whole words for a literal, line-wise matching for a regex.
#[test]
fn preview_matches_with_the_searchs_own_content_rules() {
    let lines = [
        "the needles are not whole",
        "a Needle in a haystack",
        "needle again",
    ];
    let text = lines.join("\n");
    let mut wire = Wire::with(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/data")
            .file_with_content("/data/hay.txt", text.clone())
            .build(),
    );
    let session = wire.search(json!({
        "content": "needle", "content_whole_word": true, "root": "/data"
    }));
    let hit = wire.hit_of("/data/hay.txt");
    let preview = wire.preview_ok(session, hit);
    // Case-insensitive whole word: "needles" is not whole; "Needle" is.
    let expected_line = lines
        .iter()
        .position(|line| {
            line.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word.eq_ignore_ascii_case("needle"))
        })
        .unwrap();
    assert_eq!(
        preview["content"]["match_line"].as_u64(),
        Some(expected_line as u64),
        "{preview}"
    );
    let column = lines[expected_line].to_lowercase().find("needle").unwrap();
    let spans = &preview["content"]["lines"][expected_line]["matches"];
    assert_eq!(spans, &json!([{ "start": column, "end": column + 6 }]));

    let session = wire.search(json!({
        "content": "^needle\\s+a", "content_mode": "regex", "root": "/data"
    }));
    let hit = wire.hit_of("/data/hay.txt");
    let preview = wire.preview_ok(session, hit);
    let regex_line = lines
        .iter()
        .position(|line| line.starts_with("needle a"))
        .unwrap();
    assert_eq!(
        preview["content"]["match_line"].as_u64(),
        Some(regex_line as u64),
        "{preview}"
    );
}

/// A name-only search has no match to centre on: the preview shows the top
/// of the file and says no content was searched.
#[test]
fn name_only_preview_shows_the_top_of_the_file() {
    let (text, lines) = numbered(30, 12, "needle");
    let mut wire = Wire::with(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/data")
            .file_with_content("/data/readme.txt", text)
            .build(),
    );
    let session = wire.search(json!({ "name": "readme", "root": "/data" }));
    let hit = wire.hit_of("/data/readme.txt");
    let preview = wire.preview_ok(session, hit);
    assert_eq!(preview["content"]["kind"].as_str(), Some("text"));
    assert_eq!(
        preview["content"]["content_searched"].as_bool(),
        Some(false)
    );
    assert!(preview["content"]["match_line"].is_null(), "{preview}");
    let expected: Vec<(u64, String)> = lines[..LEADING_LINES]
        .iter()
        .enumerate()
        .map(|(index, line)| (index as u64, line.clone()))
        .collect();
    assert_eq!(lines_of(&preview), expected);
}

/// A file far larger than the scan bound is never read to its end: a match
/// past the bound is reported as not found within it, and the bytes read
/// stay near the bound.
#[test]
fn preview_reads_are_bounded() {
    let filler = "x".repeat(99) + "\n";
    let lines_before = (4 * SCAN_MAX_BYTES as usize) / filler.len();
    let mut text = filler.repeat(lines_before);
    text.push_str("the needle at the very end\n");
    let file_size = text.len() as u64;
    let mut wire = Wire::with(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/data")
            .file_with_content("/data/huge.log", text)
            .build(),
    );
    let session = wire.search(json!({ "content": "needle", "root": "/data" }));
    let hit = wire.hit_of("/data/huge.log");
    let before = wire.probe.bytes_read.load(Ordering::SeqCst);

    let preview = wire.preview_ok(session, hit);

    let read = wire.probe.bytes_read.load(Ordering::SeqCst) - before;
    let content = &preview["content"];
    assert_eq!(content["kind"].as_str(), Some("text"), "{preview}");
    assert!(content["match_line"].is_null(), "match is past the bound");
    assert_eq!(content["content_searched"].as_bool(), Some(true));
    assert_eq!(content["scan_complete"].as_bool(), Some(false));
    let scanned = content["scanned_bytes"].as_u64().expect("scanned_bytes");
    assert!(scanned <= SCAN_MAX_BYTES, "scanned {scanned}");
    assert!(
        read < file_size / 2,
        "read {read} of a {file_size}-byte file: the preview must stay bounded"
    );
    assert_eq!(lines_of(&preview).len(), LEADING_LINES);
}

/// A file that changed after the search is flagged: what the preview shows
/// is the file as it is now, never passed off as what was searched.
#[test]
fn a_file_changed_since_the_search_is_flagged() {
    let (text, _) = numbered(10, 4, "needle");
    let mut wire = Wire::with(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/data")
            .file_with_content("/data/notes.txt", text)
            .build(),
    );
    let session = wire.search(json!({ "content": "needle", "root": "/data" }));
    let hit = wire.hit_of("/data/notes.txt");
    assert_eq!(
        wire.preview_ok(session, hit)["changed"].as_bool(),
        Some(false)
    );

    let now = "rewritten after the search\nno longer matching\n";
    wire.probe
        .replaced
        .lock()
        .unwrap()
        .insert(vp("/data/notes.txt"), now.as_bytes().to_vec());
    let preview = wire.preview_ok(session, hit);
    assert_eq!(preview["changed"].as_bool(), Some(true), "{preview}");
    let shown: Vec<String> = lines_of(&preview)
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    let current: Vec<String> = now.lines().map(str::to_owned).collect();
    assert_eq!(shown, current, "the current content, flagged as changed");
    assert!(preview["content"]["match_line"].is_null());
}

/// Binary files, images and folders get an explanation, never text; a file
/// that cannot be read reports its typed failure.
#[test]
fn unsupported_and_unreadable_hits_are_explained() {
    let mut png = vec![0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
    png.extend_from_slice(&[0u8; 64]);
    let mut binary = b"match me".to_vec();
    binary.extend_from_slice(&[0u8; 512]);
    // One NUL in otherwise plain text: too sparse for the viewer's hex
    // sniff, but find's own binary probe rejects it — so must the preview.
    let mut sparse = "match me
"
    .repeat(64)
    .into_bytes();
    sparse[100] = 0;
    let mut wire = Wire::with(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/data")
            .dir("/data/match-folder")
            .file_with_content("/data/match.png", png)
            .file_with_content("/data/match.bin", binary)
            .file_with_content("/data/match.dat", sparse)
            .file_with_content("/data/match.txt", "match me\n")
            .build(),
    );
    let session = wire.search(json!({ "name": "match*", "root": "/data" }));

    let reads = wire.probe.reads.load(Ordering::SeqCst);
    let folder = wire.hit_of("/data/match-folder");
    let preview = wire.preview_ok(session, folder);
    assert_eq!(
        preview["content"],
        json!({ "kind": "unsupported", "reason": "folder" })
    );
    assert_eq!(
        wire.probe.reads.load(Ordering::SeqCst),
        reads,
        "a folder is never opened for reading"
    );

    let image = wire.hit_of("/data/match.png");
    assert_eq!(
        wire.preview_ok(session, image)["content"],
        json!({ "kind": "unsupported", "reason": "image" })
    );
    let bin = wire.hit_of("/data/match.bin");
    assert_eq!(
        wire.preview_ok(session, bin)["content"],
        json!({ "kind": "unsupported", "reason": "binary" })
    );

    let dat = wire.hit_of("/data/match.dat");
    assert_eq!(
        wire.preview_ok(session, dat)["content"],
        json!({ "kind": "unsupported", "reason": "binary" })
    );

    let text = wire.hit_of("/data/match.txt");
    wire.probe
        .denied
        .lock()
        .unwrap()
        .insert(vp("/data/match.txt"));
    let preview = wire.preview_ok(session, text);
    assert_eq!(
        preview["content"]["kind"].as_str(),
        Some("unreadable"),
        "{preview}"
    );
    assert_eq!(
        preview["content"]["failure"]["kind"].as_str(),
        Some("Vfs"),
        "the provider's typed failure: {preview}"
    );
    assert!(
        preview["content"]["failure"]["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "the failure says why: {preview}"
    );
    assert!(preview["content"].get("lines").is_none(), "no text for it");
}

/// A preview names its session and hit: a replaced session and an id past
/// the collected hits are typed refusals, never another file's context.
#[test]
fn preview_of_a_replaced_session_or_unknown_hit_is_refused() {
    let mut wire = Wire::with(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/data")
            .file_with_content("/data/a.txt", "alpha\n")
            .file_with_content("/data/b.txt", "beta\n")
            .build(),
    );
    let old = wire.search(json!({ "name": "*.txt", "root": "/data" }));
    let new = wire.search(json!({ "name": "b*", "root": "/data" }));
    assert_ne!(old, new);

    let err = wire
        .preview(old, 0)
        .expect_err("a replaced session is refused");
    assert_eq!(
        kind_of(&err),
        json!({ "StaleFindSession": { "expected": old, "actual": new } })
    );
    let err = wire.preview(new, 5).expect_err("an unknown hit is refused");
    assert_eq!(kind_of(&err), json!("FindHitOutOfRange"));
}
