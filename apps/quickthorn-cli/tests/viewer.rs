//! Integration tests for `quickthorn-cli view` (Phase 6 internal-viewer product loop).
//!
//! Drives the built binary against real temp files — text / hex / image meta
//! domain output (not exit 0 alone), plus workspace `exec view.*` / `query view`.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn run(args: &[&std::ffi::OsStr]) -> Output {
    quickthorn_cli()
        .args(args)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion")
}

fn run_workspace(root: &std::path::Path, script: &str) -> Output {
    // Path must not exist yet — an empty NamedTempFile would be treated as a
    // present store and open_from_session would fall back to VFS `/`.
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(&session_path)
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

struct InteractiveWorkspace {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_lines: Receiver<String>,
    _session_dir: tempfile::TempDir,
}

impl InteractiveWorkspace {
    fn spawn(root: &std::path::Path) -> Self {
        let session_dir = tempfile::tempdir().expect("session store dir");
        let session_path = session_dir.path().join("session.toml");
        let mut child = quickthorn_cli()
            .arg("workspace")
            .arg("--root")
            .arg(root)
            .arg("--session-store")
            .arg(&session_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("interactive workspace must spawn");
        let stdin = child.stdin.take().expect("workspace stdin");
        let stdout = child.stdout.take().expect("workspace stdout");
        let (send, stdout_lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if send
                    .send(line.unwrap_or_else(|error| format!("stdout read failed: {error}")))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            stdout_lines,
            _session_dir: session_dir,
        }
    }

    fn send(&mut self, directive: &str) {
        let stdin = self.stdin.as_mut().expect("workspace stdin remains open");
        stdin
            .write_all(format!("{directive}\n").as_bytes())
            .expect("write directive");
        stdin.flush().expect("flush directive");
    }

    fn wait_for_line(&mut self, expected: &str) -> String {
        let mut seen = Vec::new();
        loop {
            match self.stdout_lines.recv_timeout(Duration::from_secs(10)) {
                Ok(line) => {
                    if line.contains(expected) {
                        return line;
                    }
                    seen.push(line);
                }
                Err(error) => {
                    let _ = self.child.kill();
                    panic!(
                        "timed out waiting for stdout containing `{expected}` ({error}); seen:\n{}",
                        seen.join("\n")
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    fn assert_no_stdout(&mut self, context: &str) {
        match self.stdout_lines.recv_timeout(Duration::from_secs(1)) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("workspace stdout disconnected while {context}")
            }
            Ok(line) => panic!("workspace produced stdout while {context}: {line}"),
        }
    }

    fn finish(mut self) -> Output {
        drop(self.stdin.take());
        let status = self.child.wait().expect("workspace exits");
        let mut stderr = Vec::new();
        self.child
            .stderr
            .take()
            .expect("workspace stderr")
            .read_to_end(&mut stderr)
            .expect("read workspace stderr");
        Output {
            status,
            stdout: Vec::new(),
            stderr,
        }
    }
}

/// Minimal valid 2×3 PNG (IHDR + IEND) — mirrors quickthorn-core viewer fixture.
fn minimal_png_2x3() -> Vec<u8> {
    fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(tag);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
        out
    }

    let mut png = Vec::new();
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.extend_from_slice(&3u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png.extend(chunk(b"IHDR", &ihdr));
    png.extend(chunk(b"IEND", &[]));
    png
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

/// The workspace API speaks VFS paths (`/C/...` on Windows), not OS paths.
fn vfs_path(path: &std::path::Path) -> String {
    quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).expect("canonicalize"))
        .expect("fixture path must map to a VFS path")
        .display()
        .to_string()
}

fn fixture_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("notes.txt"), b"alpha\nbeta\ngamma\n").expect("notes");
    fs::write(dir.path().join("bin.dat"), b"ABC").expect("bin");
    fs::write(dir.path().join("tiny.png"), minimal_png_2x3()).expect("png");
    dir
}

#[test]
fn view_text_prints_line_content() {
    let dir = fixture_dir();
    let path = dir.path().join("notes.txt");
    let output = run(&[
        "view".as_ref(),
        path.as_os_str(),
        "--mode".as_ref(),
        "text".as_ref(),
        "--offset".as_ref(),
        "0".as_ref(),
        "--len".as_ref(),
        "10".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("alpha") && stdout.contains("beta") && stdout.contains("gamma"),
        "text view must include domain line content, got:\n{stdout}"
    );
}

#[test]
fn viewer_alias_also_works() {
    let dir = fixture_dir();
    let path = dir.path().join("notes.txt");
    let output = run(&[
        "viewer".as_ref(),
        path.as_os_str(),
        "--mode".as_ref(),
        "text".as_ref(),
        "--len".as_ref(),
        "2".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "viewer alias must succeed, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("alpha"),
        "viewer alias must print text content, got:\n{stdout}"
    );
}

#[test]
fn view_hex_prints_offset_and_hex_bytes() {
    let dir = fixture_dir();
    let path = dir.path().join("bin.dat");
    let output = run(&[
        "view".as_ref(),
        path.as_os_str(),
        "--mode".as_ref(),
        "hex".as_ref(),
        "--len".as_ref(),
        "1".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    // 'A' 'B' 'C' → 41 42 43
    assert!(
        stdout.contains("41") && stdout.contains("42") && stdout.contains("43"),
        "hex view must show byte values, got:\n{stdout}"
    );
    assert!(
        stdout.contains('A') || stdout.contains("00000000") || stdout.contains("0x"),
        "hex view should expose offset and/or ASCII gutter, got:\n{stdout}"
    );
}

#[test]
fn view_image_prints_format_and_dimensions() {
    let dir = fixture_dir();
    let path = dir.path().join("tiny.png");
    let output = run(&[
        "view".as_ref(),
        path.as_os_str(),
        "--mode".as_ref(),
        "image".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
    assert!(
        stdout.contains("png"),
        "image view must report format, got:\n{stdout}"
    );
    assert!(
        stdout.contains('2') && stdout.contains('3'),
        "image view must report 2×3 dimensions, got:\n{stdout}"
    );
}

#[test]
fn workspace_view_open_and_query_view_surfaces_text() {
    let dir = fixture_dir();
    let path_json = vfs_path(&dir.path().join("notes.txt"));
    let script =
        format!("exec view.open {{\"path\":\"{path_json}\",\"mode\":\"text\"}}\nquery view\n");
    let output = run_workspace(dir.path(), &script);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("alpha") && stdout.contains("beta"),
        "query view must print text window content, got:\n{stdout}"
    );
}

#[test]
fn workspace_view_set_mode_hex_then_query() {
    let dir = fixture_dir();
    let path_json = vfs_path(&dir.path().join("bin.dat"));
    let script = format!(
        "exec view.open {{\"path\":\"{path_json}\"}}\n\
         exec view.set_mode {{\"mode\":\"hex\"}}\n\
         query view\n"
    );
    let output = run_workspace(dir.path(), &script);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("41") && stdout.contains("42") && stdout.contains("43"),
        "query view after set_mode hex must show hex bytes, got:\n{stdout}"
    );
}

#[test]
fn workspace_quick_toggle_and_query_quick_view_surfaces_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let unique = "qv-preview-unique-line\nsecond\n";
    fs::write(dir.path().join("solo.txt"), unique.as_bytes()).expect("solo.txt");
    // Single file → the parent entry is index 0, so solo.txt is index 1.
    let script = "exec cursor.to {\"index\":1}\n\
                  exec view.quick_toggle\n\
                  query quick-view\n";
    let output = run_workspace(dir.path(), script);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("qv-preview-unique-line"),
        "query quick-view must print quick-view session content, got:\n{stdout}"
    );
}

/// UX-28 product loop: quick view on a folder reports a recursive summary
/// (files, subfolders, bytes) instead of refusing with "no preview".
#[test]
fn workspace_quick_view_on_a_folder_reports_its_summary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let docs = dir.path().join("docs");
    fs::create_dir_all(docs.join("img")).expect("docs/img");
    fs::write(docs.join("a.txt"), b"12345").expect("a.txt");
    fs::write(docs.join("img").join("b.png"), b"123").expect("b.png");
    // Only `docs` → the parent entry is index 0, so `docs` is index 1.
    let script = "exec cursor.to {\"index\":1}\n\
                  exec view.quick_toggle\n\
                  wait\n\
                  query quick-view\n";
    let output = run_workspace(dir.path(), script);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let record = stdout
        .lines()
        .find(|line| line.starts_with("folder "))
        .unwrap_or_else(|| panic!("expected a folder summary record, got:\n{stdout}"));
    assert!(
        record.ends_with("files=2 folders=1 bytes=8 state=complete"),
        "folder summary must count the tree, got: {record}"
    );
    assert!(record.contains("docs"), "record names the folder: {record}");
}

/// Product-loop: live cursor sync while QV is on, then restore listings after
/// toggle off. Fixture contents differ so a stuck-on-A or always-B failure
/// cannot pass; listing names come from the fixture, not a brief claim.
#[test]
fn workspace_quick_view_live_sync_then_restore_listings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker_a = "qv-live-sync-file-A-body";
    let marker_b = "qv-live-sync-file-B-body";
    fs::write(dir.path().join("a.txt"), format!("{marker_a}\n").as_bytes()).expect("a.txt");
    fs::write(dir.path().join("b.txt"), format!("{marker_b}\n").as_bytes()).expect("b.txt");
    // Name-ascending view order → parent at 0, index 1 = a.txt, cursor.down → b.txt.

    let script = "exec cursor.to {\"index\":1}\n\
                  exec view.quick_toggle\n\
                  query quick-view\n\
                  exec cursor.down\n\
                  query quick-view\n\
                  exec view.quick_toggle\n\
                  query window left\n\
                  query window right\n";
    let output = run_workspace(dir.path(), script);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    let pos_a = stdout
        .find(marker_a)
        .expect("first query quick-view must show file A content");
    let pos_b = stdout
        .find(marker_b)
        .expect("query quick-view after cursor.down must show file B content");
    assert!(
        pos_a < pos_b,
        "A preview must appear before B (toggle on → down → sync), got:\n{stdout}"
    );
    assert_eq!(
        stdout.matches(marker_a).count(),
        1,
        "file A must appear exactly once (first QV query only), got:\n{stdout}"
    );
    assert_eq!(
        stdout.matches(marker_b).count(),
        1,
        "file B must appear exactly once (second QV query only), got:\n{stdout}"
    );

    // After toggle off, both pane listings remain queryable (overlay restore).
    let after_toggle_off = &stdout[pos_b + marker_b.len()..];
    for name in ["a.txt", "b.txt"] {
        let left_and_right = after_toggle_off.matches(name).count();
        assert_eq!(
            left_and_right, 2,
            "after QV off, both panes must still list `{name}` \
             (left + right window queries), remainder:\n{after_toggle_off}"
        );
    }
}

#[test]
fn viewer_search_cli_default_target_reports_matches_navigation_and_spans() {
    let dir = tempfile::tempdir().expect("tempdir");
    let content = "alpha NEEDLE omega\nsecond plain\nthird needle tail\n";
    let needle = "needle";
    let path = dir.path().join("search.txt");
    fs::write(&path, content.as_bytes()).expect("search fixture");
    let path_json = serde_json::to_string(&vfs_path(&path)).expect("path JSON");

    let first_byte = content
        .to_ascii_lowercase()
        .find(needle)
        .expect("first fixture match");
    let second_byte = content
        .to_ascii_lowercase()
        .rfind(needle)
        .expect("second fixture match");
    assert_ne!(first_byte, second_byte, "fixture needs distinct matches");
    let second_line = content[..second_byte]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count();
    let second_column = second_byte
        - content[..second_byte]
            .rfind('\n')
            .map_or(0, |newline| newline + 1);

    let script = format!(
        "exec view.open {{\"path\":{path_json},\"mode\":\"text\"}}\n\
         exec view.search {{\"needle\":\"{needle}\",\"match_case\":false}}\n\
         query view\n\
         exec view.search_next\n\
         query view\n\
         exec view.search_previous\n\
         query view\n\
         exec view.goto_line {{\"line\":{}}}\n\
         query view\n",
        second_line + 1
    );
    let output = run_workspace(dir.path(), &script);
    assert!(
        output.status.success(),
        "viewer search script must succeed, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.lines().any(|line| {
            line.starts_with("viewer_search: generation=")
                && line.contains(&format!(
                    "phase=found bytes_scanned={} total_bytes={} direction=forward match_case=false wrapped=false needle=\"{needle}\"",
                    content.len(),
                    content.len()
                ))
        }),
        "normal exec must await a settled, criteria-rich first search; got:\n{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "viewer_match: byte_start={first_byte} byte_end={} line_zero_based=0 line_one_based=1 byte_column=6",
            first_byte + needle.len()
        )),
        "first match must expose its fixture-derived byte and line position; got:\n{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "viewer_match: byte_start={second_byte} byte_end={} line_zero_based={second_line} line_one_based={} byte_column={second_column}",
            second_byte + needle.len(),
            second_line + 1
        )),
        "search_next must land on the second fixture match; got:\n{stdout}"
    );
    assert!(
        stdout.contains("direction=backward"),
        "search_previous must be script-visible; got:\n{stdout}"
    );
    assert!(
        stdout.lines().any(|line| {
            line.starts_with("viewer_navigation: revision=")
                && line.contains(&format!(
                    "target_line_zero_based={second_line} target_line_one_based={}",
                    second_line + 1
                ))
        }),
        "one-based goto must expose its zero-based domain target; got:\n{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "viewer_match_span: line_zero_based={second_line} line_one_based={} byte_start={second_column} byte_end={} active=true",
            second_line + 1,
            second_column + needle.len()
        )),
        "the bounded text window must expose its active fixture match span; got:\n{stdout}"
    );
}

#[test]
fn viewer_regex_bom_reports_content_column_and_absolute_range() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("bom.txt");
    fs::write(&path, "\u{feff}éhit\n").expect("BOM fixture");
    for regex in [false, true] {
        let mut command = quickthorn_cli();
        command.args(["view", "--search", "hit"]);
        if regex {
            command.arg("--regex");
        }
        let output = command.arg(&path).output().expect("run viewer");
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("viewer_match: byte_start=5 byte_end=8 line_zero_based=0 line_one_based=1 byte_column=2"), "regex={regex}: {stdout}");
    }
}

#[test]
fn viewer_regex_crosses_read_chunks_and_lands_outside_first_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("regex.txt");
    let mut input = "err-001\n".repeat(60);
    let line_start = input.len();
    let match_start = 64 * 1024 - 2;
    input.push_str(&"a".repeat(match_start - line_start));
    input.push_str("ERR-042\n");
    fs::write(&path, input).expect("regex fixture");
    let output = quickthorn_cli()
        .args([
            "view",
            "--search",
            "ERR-[0-9]{3}",
            "--regex",
            "--case-sensitive",
        ])
        .arg(&path)
        .output()
        .expect("run viewer");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(&format!(
        "viewer_match: byte_start={match_start} byte_end={} line_zero_based=60 line_one_based=61 byte_column={}",
        match_start + 7, match_start - line_start
    )), "{stdout}");
    assert!(stdout.contains(&format!(
        "viewer_match_span: line_zero_based=60 line_one_based=61 byte_start={} byte_end={} active=true",
        match_start - line_start, match_start + 7 - line_start
    )), "{stdout}");
}

#[test]
fn viewer_regex_is_opt_in_and_zero_width_results_do_not_land() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("regex.txt");
    fs::write(&path, "err-013\nERR-042\nERR-[0-9]{3}\n").expect("regex fixture");
    let cli_search = |pattern, regex| {
        let mut command = quickthorn_cli();
        command.args(["view", "--search", pattern]).arg(&path);
        if regex {
            command.arg("--regex");
        }
        let output = command.output().expect("run viewer");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("UTF-8 viewer output")
    };
    let folded = cli_search("ERR-[0-9]{3}", true);
    assert!(
        folded.contains("viewer_match: byte_start=0 byte_end=7 line_zero_based=0"),
        "{folded}"
    );
    let literal = cli_search("ERR-[0-9]{3}", false);
    assert!(
        literal.contains("viewer_match: byte_start=16 byte_end=28 line_zero_based=2"),
        "{literal}"
    );
    let empty = cli_search("^", true);
    assert!(
        empty.contains("phase=not-found") && !empty.contains("viewer_match:"),
        "{empty}"
    );
}

#[test]
fn viewer_search_cli_quick_view_reports_no_match_and_targeted_goto() {
    let dir = tempfile::tempdir().expect("tempdir");
    let content = "quick first\nquick second\nquick third\n";
    fs::write(dir.path().join("solo.txt"), content.as_bytes()).expect("quick fixture");
    let target_line = content.lines().count();
    let script = format!(
        "exec cursor.to {{\"index\":1}}\n\
         exec view.quick_toggle\n\
         exec view.search {{\"target\":\"quick-view\",\"needle\":\"quick\"}}\n\
         exec view.search_next {{\"target\":\"quick-view\"}}\n\
         exec view.search_previous {{\"target\":\"quick-view\"}}\n\
         query quick-view\n\
         exec view.search {{\"target\":\"quick-view\",\"needle\":\"absent\"}}\n\
         query quick-view\n\
         exec view.goto_line {{\"target\":\"quick-view\",\"line\":{target_line}}}\n\
         query quick-view\n"
    );
    let output = run_workspace(dir.path(), &script);
    assert!(
        output.status.success(),
        "quick-view search script must succeed, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("direction=backward")
            && stdout.contains("line_zero_based=0 line_one_based=1 byte_column=0"),
        "targeted quick-view next/previous must land back on the first fixture match; got:\n{stdout}"
    );
    assert!(
        stdout.lines().any(|line| {
            line.starts_with("viewer_search: generation=")
                && line.contains(&format!(
                    "phase=not-found bytes_scanned={} total_bytes={} direction=forward match_case=false wrapped=false needle=\"absent\"",
                    content.len(),
                    content.len()
                ))
        }),
        "no match must be a settled quick-view state, not a command failure; got:\n{stdout}"
    );
    assert!(
        !&stdout[stdout
            .find("needle=\"absent\"")
            .expect("not-found search record")..]
            .contains("viewer_match:"),
        "not-found state must not invent an active match; got:\n{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "target_line_zero_based={} target_line_one_based={target_line}",
            target_line - 1
        )),
        "quick-view goto must publish the fixture-derived target line; got:\n{stdout}"
    );
}

#[test]
fn viewer_search_cli_immediate_failures_are_typed_and_nonzero() {
    let dir = fixture_dir();
    let text_json =
        serde_json::to_string(&vfs_path(&dir.path().join("notes.txt"))).expect("text JSON");
    let binary_json =
        serde_json::to_string(&vfs_path(&dir.path().join("bin.dat"))).expect("binary JSON");
    let cases = [
        (
            format!(
                "exec view.open {{\"path\":{text_json},\"mode\":\"text\"}}\n\
                 exec view.search {{\"needle\":\"\"}}\n"
            ),
            "InvalidViewerSearchNeedle",
            "must not be empty",
        ),
        (
            format!(
                "exec view.open {{\"path\":{text_json},\"mode\":\"text\"}}\n\
                 exec view.search {{\"needle\":\"two\\nlines\"}}\n"
            ),
            "InvalidViewerSearchNeedle",
            "multiline literals are not supported",
        ),
        (
            format!(
                "exec view.open {{\"path\":{binary_json},\"mode\":\"hex\"}}\n\
                 exec view.search {{\"needle\":\"ABC\"}}\n"
            ),
            "UnsupportedViewerSearchMode",
            "not supported in hex mode",
        ),
        (
            format!(
                "exec view.open {{\"path\":{text_json},\"mode\":\"text\"}}\n\
                 exec view.goto_line {{\"line\":99}}\n"
            ),
            "ViewerLineOutOfRange",
            "out of range",
        ),
        (
            "exec view.search {\"needle\":\"missing\"}\n".to_owned(),
            "NoViewerSession",
            "no viewer session",
        ),
    ];

    for (script, kind, reason) in cases {
        let output = run_workspace(dir.path(), &script);
        assert!(
            !output.status.success(),
            "{kind} must remain a non-zero command failure"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(kind) && stderr.contains(reason),
            "typed failure must name kind and reason; got:\n{stderr}"
        );
    }
}

#[test]
fn viewer_search_review_cli_requests_and_reports_real_wrap() {
    let dir = tempfile::tempdir().expect("tempdir");
    let content = "first hit\nmiddle\nlast hit\n";
    let path = dir.path().join("wrap.txt");
    fs::write(&path, content.as_bytes()).expect("wrap fixture");
    let path_json = serde_json::to_string(&vfs_path(&path)).expect("path JSON");
    let first_match = content.find("hit").expect("first fixture match");
    let last_match = content.rfind("hit").expect("last fixture match");
    assert_ne!(first_match, last_match, "fixture needs a boundary to cross");
    let script = format!(
        "exec view.open {{\"path\":{path_json},\"mode\":\"text\"}}\n\
         exec view.search {{\"needle\":\"hit\"}}\n\
         exec view.search_previous {{\"wrap\":true}}\n\
         query view\n\
         exec view.search_next {{\"wrap\":true}}\n\
         query view\n"
    );
    let output = run_workspace(dir.path(), &script);
    assert!(
        output.status.success(),
        "wrapped navigation script must succeed, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!(
            "wrapped=true needle=\"hit\"\nviewer_match: byte_start={last_match}"
        )),
        "wrapped previous must cross to the last fixture match; got:\n{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "wrapped=true needle=\"hit\"\nviewer_match: byte_start={first_match}"
        )),
        "wrapped next must cross back to the first fixture match; got:\n{stdout}"
    );
}

#[test]
fn viewer_search_review_cli_quick_view_requests_and_reports_real_wrap() {
    let dir = tempfile::tempdir().expect("tempdir");
    let content = "first quick\nmiddle\nlast quick\n";
    fs::write(dir.path().join("quick-wrap.txt"), content.as_bytes()).expect("wrap fixture");
    let first_match = content.find("quick").expect("first fixture match");
    let last_match = content.rfind("quick").expect("last fixture match");
    assert_ne!(first_match, last_match, "fixture needs a boundary to cross");
    let script = "exec cursor.to {\"index\":1}\n\
                  exec view.quick_toggle\n\
                  exec view.search {\"target\":\"quick-view\",\"needle\":\"quick\"}\n\
                  exec view.search_previous {\"target\":\"quick-view\",\"wrap\":true}\n\
                  query quick-view\n\
                  exec view.search_next {\"target\":\"quick-view\",\"wrap\":true}\n\
                  query quick-view\n";
    let output = run_workspace(dir.path(), script);
    assert!(
        output.status.success(),
        "quick-view wrapped navigation script must succeed, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!(
            "wrapped=true needle=\"quick\"\nviewer_match: byte_start={last_match}"
        )),
        "quick-view wrapped previous must cross to the last fixture match; got:\n{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "wrapped=true needle=\"quick\"\nviewer_match: byte_start={first_match}"
        )),
        "quick-view wrapped next must cross back to the first fixture match; got:\n{stdout}"
    );
}

#[cfg(unix)]
#[test]
fn viewer_search_review_cli_exec_nowait_exposes_searching_then_wait_settles() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("progress.txt");
    let content = b"progress-ready-marker\nsecond line\n";
    fs::write(&path, content).expect("progress fixture");
    let canonical = fs::canonicalize(&path).expect("canonical progress path");
    let path_json = serde_json::to_string(&canonical.display().to_string()).expect("path JSON");
    let mut workspace = InteractiveWorkspace::spawn(dir.path());
    workspace.send(&format!(
        "exec view.open {{\"path\":{path_json},\"mode\":\"text\"}}"
    ));
    workspace.send("query view");
    workspace.wait_for_line("progress-ready-marker");

    fs::remove_file(&path).expect("replace fixture with FIFO");
    let mkfifo = Command::new("mkfifo")
        .arg(&path)
        .status()
        .expect("mkfifo must run");
    assert!(mkfifo.success(), "mkfifo must create the search gate");
    let writer_path = path.clone();
    let (writer_ready_send, writer_ready_recv) = mpsc::channel();
    let (release_send, release_recv) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(&writer_path)
            .expect("FIFO writer opens after search reader");
        writer_ready_send
            .send(())
            .expect("report FIFO writer ready");
        release_recv.recv().expect("release FIFO writer");
        drop(file);
    });

    workspace.send("exec-nowait view.search {\"needle\":\"absent\"}");
    writer_ready_recv
        .recv_timeout(Duration::from_secs(10))
        .expect("search worker must open the FIFO");
    fs::remove_file(&path).expect("unlink FIFO while worker retains its handle");
    fs::write(&path, content).expect("restore queryable fixture path");
    workspace.send("query view");
    workspace.wait_for_line("phase=searching");

    workspace.send("wait");
    workspace.send("query view");
    workspace.assert_no_stdout("wait must remain blocked on the FIFO search worker");

    release_send.send(()).expect("release search worker");
    writer.join().expect("FIFO writer exits");
    workspace.wait_for_line("phase=not-found");
    let output = workspace.finish();
    assert!(
        output.status.success(),
        "progress workspace must exit cleanly, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn viewer_search_review_cli_surfaces_async_read_failure_after_state_wait() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("failure.txt");
    let content = b"failure-ready-marker\nsecond line\n";
    fs::write(&path, content).expect("failure fixture");
    let path_json = serde_json::to_string(&vfs_path(&path)).expect("path JSON");
    let mut workspace = InteractiveWorkspace::spawn(dir.path());
    workspace.send(&format!(
        "exec view.open {{\"path\":{path_json},\"mode\":\"text\"}}"
    ));
    workspace.send("query view");
    workspace.wait_for_line("failure-ready-marker");

    fs::remove_file(&path).expect("remove opened file before async read");
    workspace.send("exec-nowait view.search {\"needle\":\"absent\"}");
    workspace.send("wait");
    workspace.send("query path left");
    workspace.wait_for_line("path:");
    fs::write(&path, content).expect("restore payload after worker failure settles");
    workspace.send("query view");
    workspace.wait_for_line("phase=failed");
    let failure = workspace.wait_for_line("viewer_search_failure:");
    assert!(
        failure.contains("kind=Vfs") && failure.contains("reason="),
        "async failure must retain API kind and reason; got: {failure}"
    );
    let output = workspace.finish();
    assert!(
        output.status.success(),
        "failed search is queryable state, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
