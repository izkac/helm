//! archive-content-search 2.1: end-to-end CLI and headless workspace product
//! loop for searching inside archives (`--search-archives`,
//! `--max-archive-depth`, truthful archive coverage/skipped JSON, and
//! on-demand mount on `find.jump` and `find.feed_to_listbox` -> `file.copy`).
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            writer.start_file(*name, opts).expect("start zip entry");
            writer.write_all(data).expect("write zip entry");
        }
        writer.finish().expect("finish zip");
    }
    cursor.into_inner()
}

/// Minimal valid zip whose single member carries the ZipCrypto encryption flag
/// (general purpose bit 0) so `quickthorn-vfs` classifies it as encrypted.
fn build_encrypted_zip(name: &str, payload: &[u8]) -> Vec<u8> {
    let mut raw = build_zip(&[(name, payload)]);
    // Local file header general purpose bit flag at offset 6..8 -> set bit 0.
    raw[6] |= 0x01;
    // Central directory header general purpose bit flag: locate PK\x01\x02.
    if let Some(pos) = raw.windows(4).position(|w| w == b"PK\x01\x02") {
        raw[pos + 8] |= 0x01;
    }
    raw
}

/// Minimal valid ustar `.tar` archive containing regular files.
fn build_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in entries {
        let mut header = [0u8; 512];
        let name_bytes = name.as_bytes();
        assert!(name_bytes.len() <= 100, "tar test name fits in 100 bytes");
        header[..name_bytes.len()].copy_from_slice(name_bytes);
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size_oct.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let checksum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        let chk_str = format!("{checksum:06o}\0 ");
        header[148..156].copy_from_slice(chk_str.as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            out.extend(std::iter::repeat_n(0u8, 512 - rem));
        }
    }
    out.extend(std::iter::repeat_n(0u8, 1024));
    out
}

fn hit_paths(stdout: &str) -> Vec<String> {
    let mut hits: Vec<String> = stdout
        .lines()
        .take_while(|line| !line.starts_with("total: "))
        .map(|row| row.split('\t').next().expect("row path").replace('\\', "/"))
        .collect();
    hits.sort();
    hits
}

fn line_json(stdout: &str, prefix: &str) -> serde_json::Value {
    let line = stdout
        .lines()
        .find_map(|line| line.strip_prefix(prefix))
        .unwrap_or_else(|| panic!("missing `{prefix}` line:\n{stdout}"));
    serde_json::from_str(line).expect("valid JSON line")
}

#[test]
fn one_shot_find_search_archives_matches_zip_and_tar_and_reports_coverage() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("plain.toml"), b"port = 8080\n").expect("plain.toml");
    fs::write(
        dir.path().join("bundle.zip"),
        build_zip(&[
            ("conf/app.toml", b"port = 8080\n"),
            ("notes.txt", b"unrelated"),
        ]),
    )
    .expect("bundle.zip");
    fs::write(
        dir.path().join("release.tar"),
        build_tar(&[("etc/service.toml", b"port = 8080\n")]),
    )
    .expect("release.tar");
    fs::write(dir.path().join("broken.zip"), b"PK\x03\x04corrupt-archive").expect("broken.zip");
    fs::write(
        dir.path().join("secret.zip"),
        build_encrypted_zip("hidden.toml", b"port = 8080\n"),
    )
    .expect("secret.zip");

    // Disabled by default: only plain.toml matches, zero archive inspections.
    let disabled = quickthorn_cli()
        .arg("find")
        .arg("--root")
        .arg(dir.path())
        .args(["--name", "*.toml", "--content", "port = 8080"])
        .output()
        .expect("quickthorn-cli find default");
    assert!(disabled.status.success(), "stderr:\n{}", stderr(&disabled));
    let disabled_out = String::from_utf8_lossy(&disabled.stdout);
    let disabled_hits = hit_paths(&disabled_out);
    assert_eq!(disabled_hits.len(), 1, "{disabled_out}");
    assert!(disabled_hits[0].ends_with("/plain.toml"), "{disabled_out}");
    let disabled_query = line_json(&disabled_out, "query: ");
    assert_eq!(disabled_query["search_archives"], false, "{disabled_out}");
    let disabled_cov = line_json(&disabled_out, "coverage: ");
    assert_eq!(disabled_cov["archives_inspected"], 0, "{disabled_out}");
    assert_eq!(
        disabled_cov["skipped_archives_corrupt"], 0,
        "{disabled_out}"
    );
    assert_eq!(
        disabled_cov["skipped_archives_encrypted"], 0,
        "{disabled_out}"
    );
    assert_eq!(disabled_cov["complete"], true, "{disabled_out}");

    // Enabled: matches plain.toml, bundle.zip/conf/app.toml, release.tar/etc/service.toml,
    // and reports corrupt + encrypted archives honestly in coverage and skipped details.
    let enabled = quickthorn_cli()
        .arg("find")
        .arg("--root")
        .arg(dir.path())
        .args([
            "--name",
            "*.toml",
            "--content",
            "port = 8080",
            "--search-archives",
        ])
        .output()
        .expect("quickthorn-cli find --search-archives");
    assert!(enabled.status.success(), "stderr:\n{}", stderr(&enabled));
    let enabled_out = String::from_utf8_lossy(&enabled.stdout);
    let hits = hit_paths(&enabled_out);
    assert_eq!(hits.len(), 3, "{enabled_out}");
    assert!(
        hits.iter().any(|p| p.ends_with("/plain.toml")),
        "missing plain.toml: {hits:?}"
    );
    assert!(
        hits.iter()
            .any(|p| p.ends_with("/bundle.zip/conf/app.toml")),
        "missing zip hit: {hits:?}"
    );
    assert!(
        hits.iter()
            .any(|p| p.ends_with("/release.tar/etc/service.toml")),
        "missing tar hit: {hits:?}"
    );

    let query = line_json(&enabled_out, "query: ");
    assert_eq!(query["search_archives"], true, "{enabled_out}");
    assert_eq!(query["max_archive_depth"], 2, "{enabled_out}");

    let coverage = line_json(&enabled_out, "coverage: ");
    assert!(
        coverage["archives_inspected"].as_u64().unwrap_or(0) >= 2,
        "{enabled_out}"
    );
    assert_eq!(coverage["skipped_archives_corrupt"], 1, "{enabled_out}");
    assert_eq!(coverage["skipped_archives_encrypted"], 1, "{enabled_out}");
    assert_eq!(coverage["complete"], false, "{enabled_out}");

    let skipped = line_json(&enabled_out, "skipped: ");
    let mut skip_pairs: Vec<(String, String)> = skipped["entries"]
        .as_array()
        .expect("skipped entries")
        .iter()
        .map(|entry| {
            let path = entry["path"]["text"].as_str().expect("skip path");
            let leaf = path.rsplit(['/', '\\']).next().expect("leaf").to_owned();
            let reason = entry["reason"].as_str().expect("reason").to_owned();
            (leaf, reason)
        })
        .collect();
    skip_pairs.sort();
    assert_eq!(
        skip_pairs,
        vec![
            ("broken.zip".to_owned(), "archive_corrupt".to_owned()),
            ("secret.zip".to_owned(), "archive_encrypted".to_owned()),
        ],
        "{enabled_out}"
    );
}

#[test]
fn one_shot_find_max_archive_depth_controls_nested_archives_and_validates_bounds() {
    let dir = tempfile::tempdir().expect("tempdir");
    let inner = build_zip(&[("deep/needle.txt", b"hello nested archive\n")]);
    let outer = build_zip(&[("inner.zip", &inner)]);
    fs::write(dir.path().join("outer.zip"), outer).expect("outer.zip");

    // Depth 1: outer.zip inspected, inner.zip skipped as truncated.
    let d1 = quickthorn_cli()
        .arg("find")
        .arg("--root")
        .arg(dir.path())
        .args([
            "--content",
            "hello nested",
            "--search-archives",
            "--max-archive-depth",
            "1",
        ])
        .output()
        .expect("quickthorn-cli find depth 1");
    assert!(d1.status.success(), "stderr:\n{}", stderr(&d1));
    let d1_out = String::from_utf8_lossy(&d1.stdout);
    assert!(hit_paths(&d1_out).is_empty(), "{d1_out}");
    assert_eq!(line_json(&d1_out, "query: ")["max_archive_depth"], 1);
    let d1_cov = line_json(&d1_out, "coverage: ");
    assert_eq!(d1_cov["skipped_archives_truncated"], 1, "{d1_out}");
    assert_eq!(d1_cov["complete"], false, "{d1_out}");

    // Depth 2: finds deep/needle.txt inside inner.zip.
    let d2 = quickthorn_cli()
        .arg("find")
        .arg("--root")
        .arg(dir.path())
        .args([
            "--content",
            "hello nested",
            "--search-archives",
            "--max-archive-depth",
            "2",
        ])
        .output()
        .expect("quickthorn-cli find depth 2");
    assert!(d2.status.success(), "stderr:\n{}", stderr(&d2));
    let d2_out = String::from_utf8_lossy(&d2.stdout);
    let hits = hit_paths(&d2_out);
    assert_eq!(hits.len(), 1, "{d2_out}");
    assert!(
        hits[0].ends_with("/outer.zip/inner.zip/deep/needle.txt"),
        "{hits:?}"
    );
    assert_eq!(line_json(&d2_out, "query: ")["max_archive_depth"], 2);
    let d2_cov = line_json(&d2_out, "coverage: ");
    assert_eq!(d2_cov["skipped_archives_truncated"], 0, "{d2_out}");
    assert_eq!(d2_cov["complete"], true, "{d2_out}");

    // Depth > 8 is rejected by core validation.
    let invalid = quickthorn_cli()
        .arg("find")
        .arg("--root")
        .arg(dir.path())
        .args(["--search-archives", "--max-archive-depth", "9"])
        .output()
        .expect("quickthorn-cli find invalid depth");
    assert!(
        !invalid.status.success(),
        "depth 9 must be refused, stdout:\n{}",
        String::from_utf8_lossy(&invalid.stdout)
    );
    assert!(
        stderr(&invalid).contains("max_archive_depth"),
        "expected max_archive_depth error, got:\n{}",
        stderr(&invalid)
    );
}

struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    _store: tempfile::TempDir,
}

impl Session {
    fn open(root: &Path) -> Self {
        let store = tempfile::tempdir().expect("session store dir");
        let mut child = quickthorn_cli()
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
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{line}").expect("write directive");
        stdin.flush().expect("flush directive");
    }

    fn read_until(&mut self, prefix: &str) -> Vec<String> {
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).expect("read stdout");
            assert!(
                read > 0,
                "workspace ended before `{prefix}`: {}",
                self.finish_stderr()
            );
            let trimmed = line.trim_end().to_owned();
            let done = trimmed.starts_with(prefix);
            lines.push(trimmed);
            if done {
                return lines;
            }
        }
    }

    fn line(&mut self, directive: &str, prefix: &str) -> String {
        self.send(directive);
        let last = self.read_until(prefix).pop().expect("answer line");
        last[prefix.len()..].to_owned()
    }

    fn json(&mut self, directive: &str, prefix: &str) -> serde_json::Value {
        let text = self.line(directive, prefix);
        serde_json::from_str(&text).expect("answer is JSON")
    }

    fn window_names(&mut self, pane: &str) -> Vec<String> {
        self.send(&format!("query window {pane}"));
        self.read_until("window: ")
            .into_iter()
            .filter_map(|line| line.split_once('\t').map(|(name, _)| name.to_owned()))
            .collect()
    }

    fn finish_stderr(&mut self) -> String {
        drop(self.stdin.take());
        let _ = self.child.wait();
        let mut stderr = String::new();
        if let Some(mut err) = self.child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut err, &mut stderr);
        }
        stderr
    }

    fn finish_ok(mut self) {
        drop(self.stdin.take());
        let status = self.child.wait().expect("wait child");
        let mut stderr = String::new();
        if let Some(mut err) = self.child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut err, &mut stderr);
        }
        assert!(status.success(), "workspace stderr:\n{stderr}");
    }
}

fn index_of(rows: &[String], name: &str) -> usize {
    rows.iter()
        .position(|r| r == name)
        .unwrap_or_else(|| panic!("row `{name}` not found in {rows:?}"))
}

#[test]
fn workspace_archive_search_jump_and_feed_copy_product_loop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    let out = dir.path().join("out");
    fs::create_dir_all(&src).expect("src");
    fs::create_dir_all(&out).expect("out");
    fs::write(
        src.join("bundle.zip"),
        build_zip(&[("conf/app.toml", b"port = 8080\n")]),
    )
    .expect("bundle.zip");

    let mut session = Session::open(dir.path());

    // Right pane -> `out` (copy destination).
    session.send("exec panel.switch");
    let right_rows = session.window_names("right");
    session.send(&format!(
        r#"exec cursor.to {{"index":{}}}"#,
        index_of(&right_rows, "out")
    ));
    session.send("exec nav.enter");
    session.send("exec panel.switch");

    // Left pane -> `src`.
    let left_rows = session.window_names("left");
    session.send(&format!(
        r#"exec cursor.to {{"index":{}}}"#,
        index_of(&left_rows, "src")
    ));
    session.send("exec nav.enter");

    // Search inside archives via workspace command.
    session.send(
        r#"exec find.start {"name":"*.toml","content":"port = 8080","search_archives":true}"#,
    );
    let status = session.json("query find-status", "find-status: ");
    assert_eq!(status["query"]["search_archives"], true, "{status}");
    assert_eq!(status["coverage"]["archives_inspected"], 1, "{status}");
    assert_eq!(status["coverage"]["complete"], true, "{status}");

    // Jump mounts bundle.zip on demand and lands cursor on conf/app.toml.
    session.send(r#"exec find.jump {"index":0}"#);
    let cursor_path_res = session.json(r#"query-api "CursorPath""#, "result: ");
    let cursor_path = cursor_path_res["CursorPath"]
        .as_str()
        .expect("cursor path")
        .replace('\\', "/");
    assert!(
        cursor_path.ends_with("/bundle.zip/conf/app.toml"),
        "expected jump inside mounted archive, got {cursor_path_res}"
    );

    // Feed archive hit to listbox and copy it out to `out/`.
    session.send("exec find.feed_to_listbox");
    session.send("exec file.copy");
    session.finish_ok();

    let copied = out.join("app.toml");
    assert!(
        copied.exists(),
        "expected extracted archive hit at {}",
        copied.display()
    );
    assert_eq!(
        fs::read_to_string(&copied).expect("read copied file"),
        "port = 8080\n"
    );
}
