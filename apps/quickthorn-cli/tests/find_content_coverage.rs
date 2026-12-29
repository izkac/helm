//! workspace-find-redesign 6.6 / 6.7: content coverage is truthful through
//! the CLI entry point. On a real temp tree, a `not_contains` search hits
//! only the file read completely as text without the needle; an unreadable
//! file (read denied by the OS), an invalid UTF-8 file and a binary file are
//! counted as skipped by reason on the one-shot `coverage:` line and are
//! never hits.
//!
//! With a second root that cannot be listed, the search still ends
//! `exhausted`, but `coverage.complete` is false and the skipped entries —
//! including the failed root — are listed with their reasons: on the
//! one-shot `skipped:` line and, paged, by workspace `query find-skipped`.
//!
//! Unreadable on Windows: `icacls <path> /deny <user>:(RD)` denies reading a
//! file's data or listing a folder (attributes still work) and is removed
//! again when the test ends. On Unix: mode `000`.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

const NEEDLE: &str = "needle";

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Denies reading one file's data (or listing one folder) for as long as it
/// lives.
struct ReadDenied {
    path: PathBuf,
}

impl ReadDenied {
    /// `None` — and the calling test skips, saying why — when the OS still
    /// lets this user read the path (on Unix, root ignores mode `000`). On
    /// Windows the ACL deny must take effect.
    fn new(path: &Path) -> Option<Self> {
        #[cfg(windows)]
        {
            let user = std::env::var("USERNAME").expect("USERNAME is set on Windows");
            let status = Command::new("icacls")
                .arg(path)
                .arg("/deny")
                .arg(format!("{user}:(RD)"))
                .output()
                .expect("icacls runs");
            assert!(status.status.success(), "icacls /deny: {}", stderr(&status));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        }
        let guard = Self {
            path: path.to_owned(),
        };
        let denied = if path.is_dir() {
            fs::read_dir(path).is_err()
        } else {
            fs::read(path).is_err()
        };
        if !denied {
            if cfg!(windows) {
                panic!("{} must be unreadable for this test", path.display());
            }
            eprintln!(
                "SKIPPED: {} stays readable after chmod 000 — running as root? \
                 This test needs a user the OS can deny reading.",
                path.display()
            );
            return None;
        }
        Some(guard)
    }
}

impl Drop for ReadDenied {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let user = std::env::var("USERNAME").unwrap_or_default();
            let _ = Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(user)
                .output();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if self.path.is_dir() { 0o755 } else { 0o644 };
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(mode));
        }
    }
}

/// `(name, bytes, deny read)`: one file per way content can be judged.
const FILES: [(&str, &[u8], bool); 5] = [
    ("plain.txt", b"alpha beta gamma", false),
    ("has.txt", b"this one has the needle", false),
    ("locked.txt", b"plain words, no match", true),
    ("latin1.txt", b"caf\xe9 au lait", false),
    ("image.bin", b"PNG\0\0\x01\x02", false),
];

/// The documented `not_contains` rule over [`FILES`]: `(hit names, skip
/// counter per reason)`.
fn expected_not_contains() -> (Vec<String>, Vec<(&'static str, u64)>) {
    let mut hits = Vec::new();
    let (mut unreadable, mut invalid, mut binary) = (0, 0, 0);
    for (name, bytes, denied) in FILES {
        if denied {
            unreadable += 1;
        } else if bytes.contains(&0) {
            binary += 1;
        } else if bytes
            .windows(NEEDLE.len())
            .any(|w| w.eq_ignore_ascii_case(NEEDLE.as_bytes()))
        {
            // Read completely and the needle is there: not a hit.
        } else if std::str::from_utf8(bytes).is_err() {
            invalid += 1;
        } else {
            hits.push(name.to_owned());
        }
    }
    hits.sort();
    (
        hits,
        vec![
            ("skipped_unreadable", unreadable),
            ("skipped_invalid_encoding", invalid),
            ("skipped_binary", binary),
            ("skipped_over_limit", 0),
            ("skipped_online_only", 0),
        ],
    )
}

/// `None` when the OS cannot deny reading here (see [`ReadDenied::new`]).
fn content_tree() -> Option<(tempfile::TempDir, Vec<ReadDenied>)> {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut denied = Vec::new();
    for (name, bytes, deny) in FILES {
        let path = dir.path().join(name);
        fs::write(&path, bytes).expect("write fixture file");
        if deny {
            denied.push(ReadDenied::new(&path)?);
        }
    }
    Some((dir, denied))
}

/// Hit basenames (rows before `total:`) and the `coverage:` JSON line.
fn hits_and_coverage(stdout: &str) -> (Vec<String>, serde_json::Value) {
    let mut hits: Vec<String> = stdout
        .lines()
        .take_while(|line| !line.starts_with("total: "))
        .map(|row| {
            let path = row.split('\t').next().expect("row path");
            path.rsplit(['/', '\\']).next().expect("name").to_owned()
        })
        .collect();
    hits.sort();
    let coverage = stdout
        .lines()
        .find_map(|line| line.strip_prefix("coverage: "))
        .unwrap_or_else(|| panic!("the one-shot output has a coverage line:\n{stdout}"));
    (hits, serde_json::from_str(coverage).expect("coverage JSON"))
}

/// The spec scenario "Unreadable text is not a negative match" through the
/// CLI: only the readable text file without the needle is a hit.
#[test]
fn one_shot_not_contains_never_turns_unreadable_or_undecodable_files_into_hits() {
    let Some((dir, _denied)) = content_tree() else {
        return;
    };
    let output = quickthorn_cli()
        .arg("find")
        .arg("--root")
        .arg(dir.path())
        .args(["--content", NEEDLE, "--content-mode", "not-contains"])
        .output()
        .expect("quickthorn-cli find runs");
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (hits, coverage) = hits_and_coverage(&stdout);
    let (want_hits, want_skips) = expected_not_contains();
    assert_eq!(hits, want_hits, "{stdout}");
    for (counter, want) in want_skips {
        assert_eq!(coverage[counter], want, "{counter}: {stdout}");
    }
    assert!(stdout.contains("outcome: exhausted\n"), "{stdout}");
}

/// The documented `contains` rule over [`FILES`]: sorted `(name, reason)`
/// of every skipped file.
fn expected_contains_skips() -> Vec<(String, String)> {
    let mut skips = Vec::new();
    for (name, bytes, denied) in FILES {
        let has = bytes
            .windows(NEEDLE.len())
            .any(|w| w.eq_ignore_ascii_case(NEEDLE.as_bytes()));
        let reason = if denied {
            Some("unreadable")
        } else if bytes.contains(&0) {
            Some("binary")
        } else if !has && std::str::from_utf8(bytes).is_err() {
            Some("invalid_encoding")
        } else {
            None
        };
        if let Some(reason) = reason {
            skips.push((name.to_owned(), reason.to_owned()));
        }
    }
    skips
}

/// `parent/content` holds [`FILES`]; `parent/unlistable` is a folder that
/// cannot be listed. The guards restore both before the temp dir goes.
/// `None` when the OS cannot deny reading here (see [`ReadDenied::new`]).
fn two_roots() -> Option<(tempfile::TempDir, PathBuf, PathBuf, Vec<ReadDenied>)> {
    let parent = tempfile::tempdir().expect("tempdir");
    let content = parent.path().join("content");
    let unlistable = parent.path().join("unlistable");
    fs::create_dir_all(&content).expect("content dir");
    fs::create_dir_all(&unlistable).expect("unlistable dir");
    fs::write(unlistable.join("inside.txt"), "needle").expect("inside");
    let mut denied = Vec::new();
    for (name, bytes, deny) in FILES {
        let path = content.join(name);
        fs::write(&path, bytes).expect("write fixture file");
        if deny {
            denied.push(ReadDenied::new(&path)?);
        }
    }
    denied.push(ReadDenied::new(&unlistable)?);
    Some((parent, content, unlistable, denied))
}

/// The skipped files plus the failed root, as `(basename, reason)`, sorted.
fn expected_with_failed_root() -> Vec<(String, String)> {
    let mut want = expected_contains_skips();
    want.push(("unlistable".to_owned(), "root_failed".to_owned()));
    want.sort();
    want
}

/// `(basename, reason)` of skipped-detail entries, sorted.
fn entry_names(entries: &serde_json::Value) -> Vec<(String, String)> {
    let mut names: Vec<(String, String)> = entries
        .as_array()
        .expect("entries array")
        .iter()
        .map(|entry| {
            let path = entry["path"]["text"].as_str().expect("path");
            (
                path.rsplit(['/', '\\']).next().expect("name").to_owned(),
                entry["reason"].as_str().expect("reason").to_owned(),
            )
        })
        .collect();
    names.sort();
    names
}

fn line_json(stdout: &str, prefix: &str) -> serde_json::Value {
    let line = stdout
        .lines()
        .find_map(|line| line.strip_prefix(prefix))
        .unwrap_or_else(|| panic!("no `{prefix}` line:\n{stdout}"));
    serde_json::from_str(line).expect("line JSON")
}

/// Mixed roots through the one-shot entry point: the good root is complete,
/// the unlistable one failed, the walk is still `exhausted` — and the output
/// says coverage is incomplete and lists every skipped entry with its reason.
#[test]
fn one_shot_find_lists_skip_details_and_incomplete_coverage_with_a_failing_root() {
    let Some((_parent, content, unlistable, _denied)) = two_roots() else {
        return;
    };
    let output = quickthorn_cli()
        .arg("find")
        .args(["--root".as_ref(), content.as_os_str()])
        .args(["--root".as_ref(), unlistable.as_os_str()])
        .args(["--content", NEEDLE])
        .output()
        .expect("quickthorn-cli find runs");
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("outcome: exhausted\n"), "{stdout}");
    let states: Vec<String> = line_json(&stdout, "roots: ")
        .as_array()
        .expect("roots")
        .iter()
        .map(|root| root["state"].as_str().expect("state").to_owned())
        .collect();
    assert_eq!(states, ["complete", "failed"], "{stdout}");
    let coverage = line_json(&stdout, "coverage: ");
    assert_eq!(coverage["complete"], false, "{stdout}");
    assert_eq!(coverage["content_reads"], FILES.len() as u64, "{stdout}");

    let skipped = line_json(&stdout, "skipped: ");
    let want = expected_with_failed_root();
    assert_eq!(entry_names(&skipped["entries"]), want, "{stdout}");
    assert_eq!(skipped["total"], want.len() as u64, "{stdout}");
    assert_eq!(skipped["more_not_retained"], false, "{stdout}");
}

/// An interactive `quickthorn-cli workspace`.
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
        let stdin = self.stdin.as_mut().expect("stdin still open");
        writeln!(stdin, "{line}").expect("write directive");
        stdin.flush().expect("flush directive");
    }

    fn json(&mut self, directive: &str, prefix: &str) -> serde_json::Value {
        self.send(directive);
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).expect("read stdout");
            assert!(
                read > 0,
                "workspace ended before `{prefix}`: {}",
                self.finish()
            );
            if let Some(json) = line.trim_end().strip_prefix(prefix) {
                return serde_json::from_str(json).expect("answer is JSON");
            }
        }
    }

    fn finish(&mut self) -> String {
        drop(self.stdin.take());
        let _ = self.child.wait();
        let mut stderr = String::new();
        if let Some(mut err) = self.child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut err, &mut stderr);
        }
        stderr
    }
}

/// The same details paged through workspace `query find-skipped`: pages of
/// two cover every entry once, in the same order as one big page.
#[test]
fn workspace_query_find_skipped_pages_the_details() {
    let Some((_parent, content, _unlistable, _denied)) = two_roots() else {
        return;
    };
    let mut session = Session::open(&content);
    session.send(r#"exec find.start {"name":"*"}"#);
    let status = session.json("query find-status", "find-status: ");
    let content_root = status["query"]["roots"][0]["path"]["text"]
        .as_str()
        .expect("content root")
        .to_owned();
    let unlistable_root = format!(
        "{}/unlistable",
        content_root.rsplit_once('/').expect("parent").0
    );
    let args = serde_json::json!({
        "roots": [{ "path": content_root }, { "path": unlistable_root }],
        "content": NEEDLE,
    });
    session.send(&format!("exec find.start {args}"));
    let status = session.json("query find-status", "find-status: ");
    assert_eq!(status["coverage"]["complete"], false, "{status}");

    let whole = session.json("query find-skipped --len 200", "find-skipped: ");
    let mut paged = Vec::new();
    loop {
        let page = session.json(
            &format!("query find-skipped --offset {} --len 2", paged.len()),
            "find-skipped: ",
        );
        let entries = page["entries"].as_array().expect("entries").clone();
        assert!(entries.len() <= 2, "{page}");
        if entries.is_empty() {
            break;
        }
        paged.extend(entries);
    }
    assert_eq!(serde_json::Value::Array(paged), whole["entries"], "{whole}");
    assert_eq!(
        entry_names(&whole["entries"]),
        expected_with_failed_root(),
        "{whole}"
    );
    session.finish();
}

/// A file marked offline, as OneDrive marks one it keeps online only, is
/// counted and named, not opened. Both ways of walking a folder agree.
#[cfg(windows)]
#[test]
fn content_find_does_not_open_an_offline_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    for name in ["cloud.txt", "here.txt"] {
        fs::write(dir.path().join(name), "needle").expect("fixture");
    }
    let done = Command::new("attrib")
        .arg("+O")
        .arg(dir.path().join("cloud.txt"))
        .status()
        .expect("attrib runs");
    assert!(done.success());
    for more in [&[][..], &["--search-archives"][..]] {
        let output = quickthorn_cli()
            .arg("find")
            .arg("--root")
            .arg(dir.path())
            .args(["--content", NEEDLE])
            .args(more)
            .output()
            .expect("quickthorn-cli runs");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(text.contains("\"skipped_online_only\":1"), "{text}");
        assert!(text.contains("\"content_reads\":1"), "{text}");
        assert!(text.contains("\"reason\":\"online_only\""), "{text}");
    }
}
