//! workspace-find-redesign 7.4: the CLI's minimal exposure of the refined
//! find result view — `exec find.refine` and `query find-results` — so the
//! headless product loop (7.5) can page core's filtered/sorted collected set.
//!
//! Drives the built binary against a real temp tree; every expected count,
//! path and order is derived from the files on disk.
//!
//! 7.5 adds the closed refinement product loop (filter past the first page,
//! every sort key in both directions with deterministic ties, paging, a
//! cursor that keeps its hit across re-sorts, jump by hit id, legacy index
//! jumps under an active refinement, a stale session refused) and the fed
//! pane's unchanged restrictions.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::time::{Duration, SystemTime};

fn run_workspace(root: &std::path::Path, script: &str) -> Output {
    let session_dir = tempfile::tempdir().expect("session store dir");
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(session_dir.path().join("session.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write script");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion")
}

/// `find-results: <json>` records, in output order.
fn records(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("find-results: "))
        .map(|json| serde_json::from_str(json).expect("find-results record is JSON"))
        .collect()
}

#[test]
fn query_find_results_pages_the_refined_collected_set() {
    let dir = tempfile::tempdir().expect("tempdir");
    let files: Vec<(String, usize)> = (0..7)
        .map(|index| {
            (
                format!("dir{}/file{index}.txt", index % 3),
                (index * 5) % 11,
            )
        })
        .chain([("dir1/the-needle.txt".to_owned(), 3)])
        .collect();
    for (path, size) in &files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, vec![b'x'; *size]).expect("write fixture file");
    }

    let output = run_workspace(
        dir.path(),
        "exec find.start {\"name\":\"*.txt\"}\n\
         exec find.refine {\"filter\":\"NEEDLE\",\"sort\":\"name\",\"descending\":true}\n\
         query find-results --len 5\n\
         exec find.refine {\"sort\":\"size\"}\n\
         query find-results --offset 1 --len 2\n",
    );
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let pages = records(&stdout);
    assert_eq!(pages.len(), 2, "two find-results records, got:\n{stdout}");

    let filtered = &pages[0];
    assert_eq!(filtered["collected"], files.len() as u64);
    assert_eq!(filtered["filtered"], 1);
    let needle = filtered["hits"][0]["path"].as_str().expect("hit path");
    assert!(needle.ends_with("the-needle.txt"), "got {needle}");
    assert_eq!(filtered["session"], pages[1]["session"], "one session");

    let mut sizes: Vec<usize> = files.iter().map(|(_, size)| *size).collect();
    sizes.sort_unstable();
    let by_size = &pages[1];
    assert_eq!(by_size["filtered"], files.len() as u64);
    assert_eq!(by_size["offset"], 1);
    let page_sizes: Vec<u64> = by_size["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .map(|hit| hit["size"].as_u64().expect("size"))
        .collect();
    assert_eq!(
        page_sizes,
        sizes[1..3]
            .iter()
            .map(|size| *size as u64)
            .collect::<Vec<_>>(),
        "the second and third hits by ascending size"
    );
    assert_ne!(
        filtered["view_generation"], by_size["view_generation"],
        "a refine moves the view generation on"
    );
}

#[test]
fn query_find_results_rejects_an_unknown_flag() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("a.txt"), b"a").expect("write");
    let output = run_workspace(
        dir.path(),
        "exec find.start {\"name\":\"*.txt\"}\nquery find-results --sort name\n",
    );
    assert!(!output.status.success(), "an unknown flag must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("query find-results: unknown flag `--sort`"),
        "stderr names the directive and the flag: {stderr}"
    );
}

// ------------------------------------------------ 7.5 refinement product loop

/// An interactive `quickthorn-cli workspace`: every directive's output is flushed,
/// so a test reads one answer before sending the next directive.
struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    _store: tempfile::TempDir,
}

impl Session {
    fn open(root: &Path) -> Self {
        let store = tempfile::tempdir().expect("session store dir");
        let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .arg("workspace")
            .arg("--root")
            .arg(root)
            .arg("--session-store")
            .arg(store.path().join("session.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("quickthorn-cli workspace must spawn");
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
            _store: store,
        }
    }

    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        writeln!(stdin, "{line}").expect("write directive");
        stdin.flush().expect("flush directive");
    }

    /// Lines up to and including the first starting with `prefix`.
    fn read_until(&mut self, prefix: &str) -> Vec<String> {
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).expect("read stdout");
            assert!(
                read > 0,
                "workspace ended before printing `{prefix}`; got {lines:?}; stderr:\n{}",
                self.finish().1
            );
            let line = line.trim_end_matches(['\r', '\n']).to_owned();
            let done = line.starts_with(prefix);
            lines.push(line);
            if done {
                return lines;
            }
        }
    }

    /// The text after `prefix` on `directive`'s answer line.
    fn line(&mut self, directive: &str, prefix: &str) -> String {
        self.send(directive);
        let last = self.read_until(prefix).pop().expect("answer line");
        last[prefix.len()..].to_owned()
    }

    fn json(&mut self, directive: &str, prefix: &str) -> serde_json::Value {
        serde_json::from_str(&self.line(directive, prefix)).expect("answer is JSON")
    }

    /// `exec` a command whose success prints nothing; the `query path`
    /// behind it proves the command ran before the next directive.
    fn exec(&mut self, id: &str, args: &serde_json::Value) {
        self.send(&format!("exec {id} {args}"));
        self.line("query path left", "path: ");
    }

    fn page(&mut self, offset: u64, len: u32) -> serde_json::Value {
        self.json(
            &format!("query find-results --offset {offset} --len {len}"),
            "find-results: ",
        )
    }

    /// `query window <pane>` row names, without sizes or the summary line.
    fn window_rows(&mut self, pane: &str) -> Vec<String> {
        self.send(&format!("query window {pane}"));
        self.read_until("window: ")
            .into_iter()
            .filter(|line| line.contains('\t'))
            .map(|line| line.split('\t').next().unwrap_or_default().to_owned())
            .collect()
    }

    /// Close stdin and wait: (success, stderr).
    fn finish(&mut self) -> (bool, String) {
        drop(self.stdin.take());
        let mut rest = String::new();
        let _ = std::io::Read::read_to_string(&mut self.stdout, &mut rest);
        let status = self.child.wait().expect("workspace exits");
        let mut stderr = String::new();
        if let Some(mut err) = self.child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut err, &mut stderr);
        }
        (status.success(), stderr)
    }
}

/// One fixture file: relative path, size in bytes, days before the base time.
struct FixtureFile {
    path: String,
    size: usize,
    age_days: u64,
}

const NEEDLE: &str = "needle";

/// Six folders of ten `fileNN.txt` (sizes and ages cycle, so both tie across
/// files), plus two needles one level deeper in the last folder: the
/// breadth-first walk reaches them only after every folder's own files.
fn refine_fixture(root: &Path) -> Vec<FixtureFile> {
    let mut files: Vec<FixtureFile> = (0..60)
        .map(|index| FixtureFile {
            path: format!("f{}/file{:02}.txt", index / 10, index % 10),
            size: (index * 7) % 13,
            age_days: (index % 5) as u64,
        })
        .collect();
    files.push(FixtureFile {
        path: format!("f5/deep/{NEEDLE}-2.txt"),
        size: 4,
        age_days: 9,
    });
    files.push(FixtureFile {
        path: format!("f5/deep/{NEEDLE}-1.txt"),
        size: 12,
        age_days: 0,
    });
    let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for file in &files {
        let path = root.join(&file.path);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, vec![b'x'; file.size]).expect("write fixture file");
        fs::File::options()
            .write(true)
            .open(&path)
            .expect("open fixture file")
            .set_modified(base - Duration::from_secs(file.age_days * 86_400))
            .expect("set fixture mtime");
    }
    files
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parent(path: &str) -> &str {
    &path[..path.rfind('/').expect("hit has a folder")]
}

/// One discovered hit: its id (discovery number), full path and the
/// fixture's size and age for that file.
#[derive(Clone)]
struct Hit {
    id: u64,
    path: String,
    size: usize,
    age_days: u64,
}

/// Every hit in discovery order (the legacy unfiltered window), joined to
/// the fixture file it names, and the session id.
fn discovery(session: &mut Session, files: &[FixtureFile]) -> (u64, Vec<Hit>) {
    let find = session.json(r#"query-api {"Find":{"offset":0,"len":500}}"#, "result: ");
    let window = &find["Find"]["window"];
    let hits = window["rows"]
        .as_array()
        .expect("find rows")
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let path = row["name"].as_str().expect("hit path").to_owned();
            let file = files
                .iter()
                .find(|file| path.ends_with(&format!("/{}", file.path)))
                .unwrap_or_else(|| panic!("{path} is not a fixture file"));
            Hit {
                id: index as u64,
                path,
                size: file.size,
                age_days: file.age_days,
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(
        window["total"],
        hits.len() as u64,
        "one window holds them all"
    );
    (window["source_id"].as_u64().expect("session id"), hits)
}

/// `(hit id, path)` of a results page.
fn page_hits(page: &serde_json::Value) -> Vec<(u64, String)> {
    page["hits"]
        .as_array()
        .unwrap_or_else(|| panic!("page has no hits: {page}"))
        .iter()
        .map(|hit| {
            (
                hit["hit"].as_u64().expect("hit id"),
                hit["path"].as_str().expect("hit path").to_owned(),
            )
        })
        .collect()
}

/// The whole refined view, paged `len` rows at a time.
fn all_pages(session: &mut Session, len: u32) -> Vec<(u64, String)> {
    let mut hits = Vec::new();
    loop {
        let page = session.page(hits.len() as u64, len);
        assert_eq!(page["offset"], hits.len() as u64);
        let rows = page_hits(&page);
        assert!(rows.len() <= len as usize, "a page is bounded by --len");
        let filtered = page["filtered"].as_u64().expect("filtered") as usize;
        hits.extend(rows);
        if hits.len() >= filtered {
            assert_eq!(hits.len(), filtered);
            return hits;
        }
    }
}

fn ids_and_paths(hits: &[Hit]) -> Vec<(u64, String)> {
    hits.iter().map(|hit| (hit.id, hit.path.clone())).collect()
}

/// Sort key of one hit, as the fixture knows it.
type SortKey = fn(&Hit) -> (String, usize, u64);

/// The closed refinement loop on real disk: a filter reaches hits past the
/// first page, every sort key pages deterministically in both directions, the
/// cursor keeps its hit across re-sorts, `find.jump` by hit id and by legacy
/// index both land on the right file while a refinement is active, and a
/// replaced session is refused.
#[test]
fn refine_sort_page_cursor_and_jump_product_loop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let files = refine_fixture(dir.path());
    let mut session = Session::open(dir.path());

    session.send(r#"exec find.start {"name":"*.txt"}"#);
    let (id, hits) = discovery(&mut session, &files);
    assert_eq!(hits.len(), files.len(), "every fixture file is a hit");
    let needles: Vec<Hit> = hits
        .iter()
        .filter(|hit| basename(&hit.path).starts_with(NEEDLE))
        .cloned()
        .collect();
    assert_eq!(needles.len(), 2, "fixture: two needles");
    assert!(
        needles.iter().all(|hit| hit.id >= 50),
        "fixture: the needles are found after the first page of 50"
    );

    // The default page: 50 rows of the unfiltered view, discovery order.
    let first = session.json("query find-results", "find-results: ");
    assert_eq!(first["session"], id);
    assert_eq!(first["collected"], hits.len() as u64);
    assert_eq!(first["filtered"], hits.len() as u64);
    assert_eq!(page_hits(&first), ids_and_paths(&hits[..50]));

    // A filter reaches the late hits: they are the whole first page.
    session.exec(
        "find.refine",
        &serde_json::json!({ "session": id, "filter": NEEDLE.to_uppercase() }),
    );
    let refined = session.page(0, 50);
    assert_eq!(refined["collected"], hits.len() as u64);
    assert_eq!(refined["filtered"], needles.len() as u64);
    assert_eq!(page_hits(&refined), ids_and_paths(&needles));

    // Every sort key, both directions, paged 25 at a time; ties by hit id
    // in both directions (so descending is not reversed ascending).
    let name: SortKey = |hit| (basename(&hit.path).to_lowercase(), 0, 0);
    let size: SortKey = |hit| (String::new(), hit.size, 0);
    // An older file has a larger age: ascending modified = descending age.
    let modified: SortKey = |hit| (String::new(), 0, u64::MAX - hit.age_days);
    for (sort, key) in [("name", name), ("size", size), ("modified", modified)] {
        for descending in [false, true] {
            let mut expected = hits.clone();
            expected.sort_by(|a, b| {
                let order = key(a).cmp(&key(b));
                let order = if descending { order.reverse() } else { order };
                order.then(a.id.cmp(&b.id))
            });
            if descending {
                let mut reversed = hits.clone();
                reversed.sort_by(|a, b| key(a).cmp(&key(b)).then(a.id.cmp(&b.id)));
                reversed.reverse();
                assert_ne!(
                    ids_and_paths(&expected),
                    ids_and_paths(&reversed),
                    "fixture: {sort} must have ties"
                );
            }
            session.exec(
                "find.refine",
                &serde_json::json!({ "session": id, "sort": sort, "descending": descending }),
            );
            assert_eq!(
                all_pages(&mut session, 25),
                ids_and_paths(&expected),
                "{sort} descending={descending}"
            );
        }
    }

    // The cursor is a hit id: re-sorting moves its position, not its hit.
    let target = &hits[37];
    session.exec(
        "find.set_cursor",
        &serde_json::json!({ "session": id, "hit": target.id }),
    );
    let mut positions = Vec::new();
    for (sort, descending) in [("name", false), ("size", true), ("modified", false)] {
        session.exec(
            "find.refine",
            &serde_json::json!({ "session": id, "sort": sort, "descending": descending }),
        );
        let position = all_pages(&mut session, 100)
            .iter()
            .position(|(hit, _)| *hit == target.id)
            .expect("target in view") as u64;
        let page = session.page(0, 1);
        assert_eq!(page["cursor"]["hit"], target.id, "{sort}");
        assert_eq!(page["cursor"]["position"], position, "{sort}");
        positions.push(position);
    }
    assert!(
        positions.windows(2).any(|pair| pair[0] != pair[1]),
        "fixture: the re-sorts must move the target's position {positions:?}"
    );

    // Jump by hit id lands the pane on that file.
    let needle = &needles[1];
    session.exec(
        "find.jump",
        &serde_json::json!({ "session": id, "hit": needle.id }),
    );
    assert_eq!(
        session.line("query path left", "path: "),
        parent(&needle.path)
    );
    assert_eq!(
        session.line("query cursor left", "cursor: "),
        basename(&needle.path)
    );

    // Legacy `{index}` is discovery order of the unfiltered session, even
    // while the refined view shows another hit at that row.
    session.exec(
        "find.refine",
        &serde_json::json!({ "session": id, "filter": NEEDLE, "sort": "name", "descending": true }),
    );
    let refined_first = page_hits(&session.page(0, 1));
    let legacy = &hits[0];
    assert_ne!(
        refined_first[0].0, legacy.id,
        "fixture: refined row 0 must differ from discovery hit 0"
    );
    session.exec("find.jump", &serde_json::json!({ "index": 0 }));
    assert_eq!(
        session.line("query path left", "path: "),
        parent(&legacy.path)
    );
    assert_eq!(
        session.line("query cursor left", "cursor: "),
        basename(&legacy.path)
    );
    assert_eq!(
        session.page(0, 1)["cursor"]["hit"],
        legacy.id,
        "the legacy jump moves the result cursor to that hit"
    );

    // A second search replaces the session: the old id is refused, typed.
    session.send(r#"exec find.start {"name":"needle*"}"#);
    let replaced = session.json("query find-status", "find-status: ");
    let second = replaced["session"].as_u64().expect("session id");
    assert_ne!(second, id);
    session.send(&format!(
        "exec find.jump {}",
        serde_json::json!({ "session": id, "hit": needle.id })
    ));
    let (success, stderr) = session.finish();
    assert!(!success, "a jump into a replaced session must fail");
    assert!(
        stderr.contains("StaleFindSession")
            && stderr.contains(&format!("expected: {id}"))
            && stderr.contains(&format!("actual: {second}")),
        "stderr names the typed stale-session refusal:\n{stderr}"
    );
}

/// "Show in pane" with a filter active feeds every collected hit, and a
/// `find.refine` never reorders the fed pane. The pane's own sort and marks
/// (UX-10) act on the hits only: nothing leaks into the folder listing
/// underneath, which Close results shows exactly as before the feed.
#[test]
fn a_fed_pane_ignores_refinement_and_sorts_and_marks_only_its_hits() {
    let dir = tempfile::tempdir().expect("tempdir");
    let files = refine_fixture(dir.path());
    let mut session = Session::open(dir.path());

    let folder_rows = session.window_rows("left");
    session.send(r#"exec find.start {"name":"*.txt"}"#);
    let (id, hits) = discovery(&mut session, &files);
    let discovery_paths: Vec<String> = hits.iter().map(|hit| hit.path.clone()).collect();
    session.exec(
        "find.refine",
        &serde_json::json!({ "session": id, "filter": NEEDLE, "sort": "size" }),
    );
    assert_eq!(session.page(0, 50)["filtered"], 2);

    session.exec("find.feed_to_listbox", &serde_json::Value::Null);
    assert_eq!(
        session.window_rows("left"),
        discovery_paths,
        "the fed pane holds every collected hit in discovery order"
    );

    session.exec(
        "find.refine",
        &serde_json::json!({ "session": id, "sort": "name", "descending": true }),
    );
    let refined: Vec<String> = all_pages(&mut session, 100)
        .into_iter()
        .map(|(_, path)| path)
        .collect();
    assert_ne!(
        refined, discovery_paths,
        "fixture: the refined order differs from discovery order"
    );
    assert_eq!(
        session.window_rows("left"),
        discovery_paths,
        "find.refine never reorders a fed pane"
    );

    // Name descending last: leaked into the listing it would reverse the
    // folders, which the close below would show.
    for (command, args) in [
        ("view.sort", serde_json::json!({ "key": "Size" })),
        (
            "view.sort",
            serde_json::json!({ "key": "Name", "direction": "Desc" }),
        ),
        ("select.all", serde_json::Value::Null),
        ("select.toggle", serde_json::Value::Null),
    ] {
        session.exec(command, &args);
        let mut rows = session.window_rows("left");
        rows.sort();
        let mut hits = discovery_paths.clone();
        hits.sort();
        assert_eq!(rows, hits, "{command} {args}: the fed pane keeps every hit");
    }
    // `select.all` then `select.toggle` (Insert on the first row) leaves
    // every hit but one marked, as full paths.
    let marked = session.line("query selection left", "selection: ");
    let marked_hits = discovery_paths
        .iter()
        .filter(|path| marked.contains(path.as_str()))
        .count();
    assert_eq!(marked_hits, discovery_paths.len() - 1, "{marked}");

    // Nothing leaked into the folder listing underneath: closing the
    // results shows it exactly as before the feed, unselected.
    session.exec("find.close_results", &serde_json::Value::Null);
    assert_eq!(session.window_rows("left"), folder_rows);
    assert_eq!(
        session.line("query selection left", "selection: "),
        "(none)"
    );
    let (success, stderr) = session.finish();
    assert!(success, "stderr:\n{stderr}");
}
