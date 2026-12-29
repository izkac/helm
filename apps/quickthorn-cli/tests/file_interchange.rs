//! File handoffs through the real scripted CLI and operation worker.
#![allow(clippy::expect_used, clippy::unwrap_used)]
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

#[test]
fn desktop_file_tools_cli_exports_imports_and_undoes_real_files() {
    for intent in ["Copy", "Move"] {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("src")).unwrap();
        std::fs::create_dir(root.path().join("dst")).unwrap();
        std::fs::write(root.path().join("src/exact name.txt"), b"from CLI handoff").unwrap();
        let session = tempfile::tempdir().unwrap();
        let queue = session.path().join("queue");
        std::fs::create_dir(&queue).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .args(["workspace", "--root"])
            .arg(root.path().join("dst"))
            .arg("--queue")
            .arg(&queue)
            .arg("--session-store")
            .arg(session.path().join("session.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        writeln!(input, "query destination left").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let destination: Value = serde_json::from_str(
            line.strip_prefix("destination: ")
                .expect("destination query must expose an addressed target"),
        )
        .unwrap();
        let command = json!({"ImportFiles":{"destination":destination,"sources":[root.path().join("src/exact name.txt")],"intent":intent,"conflict":"Fail","error":"Stop"}});
        writeln!(
            input,
            // `cursor.first` lands on the parent entry, which is never
            // exported; the imported file is the next row.
            "command {command}\nexec nav.refresh\nexec cursor.first\nexec cursor.down\nquery export left"
        )
        .unwrap();
        drop(input);
        let mut lines = String::new();
        std::io::Read::read_to_string(&mut output, &mut lines).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            std::fs::read(root.path().join("dst/exact name.txt")).unwrap(),
            b"from CLI handoff"
        );
        assert_eq!(
            root.path().join("src/exact name.txt").exists(),
            intent == "Copy"
        );
        let export: Value = serde_json::from_str(
            lines
                .lines()
                .find_map(|line| line.strip_prefix("export: "))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(export["entries"][0]["name"], "exact name.txt");
        assert_eq!(
            quickthorn_vfs::VPath::from_os_path(std::path::Path::new(
                export["entries"][0]["os_path"].as_str().unwrap()
            ))
            .unwrap(),
            quickthorn_vfs::VPath::from_os_path(
                &root
                    .path()
                    .canonicalize()
                    .unwrap()
                    .join("dst/exact name.txt")
            )
            .unwrap()
        );
        // Local undo (stash / mutation proofs) needs Linux or Windows NTFS
        // identity; see `LocalProvider::strong_path_geometry`.
        if !cfg!(any(target_os = "linux", windows)) {
            continue;
        }
        let undo = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .arg("undo")
            .arg("--queue")
            .arg(&queue)
            .output()
            .unwrap();
        assert!(
            undo.status.success(),
            "{}",
            String::from_utf8_lossy(&undo.stderr)
        );
        assert!(!root.path().join("dst/exact name.txt").exists());
        assert_eq!(
            std::fs::read(root.path().join("src/exact name.txt")).unwrap(),
            b"from CLI handoff"
        );
    }
}

#[test]
fn desktop_file_tools_cli_refuses_bad_or_stale_import_and_preserves_conflicts() {
    for case in ["uri", "stale", "conflict"] {
        let root = tempfile::tempdir().unwrap();
        for dir in ["src", "dst"] {
            std::fs::create_dir(root.path().join(dir)).unwrap();
        }
        std::fs::write(root.path().join("src/a.txt"), b"source").unwrap();
        std::fs::write(root.path().join("dst/a.txt"), b"existing").unwrap();
        let session = tempfile::tempdir().unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .args(["workspace", "--root"])
            .arg(root.path().join("dst"))
            .arg("--session-store")
            .arg(session.path().join("session.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        writeln!(input, "query destination left").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let destination: Value =
            serde_json::from_str(line.strip_prefix("destination: ").unwrap()).unwrap();
        if case == "stale" {
            writeln!(
                input,
                "navigate {}",
                serde_json::to_string(
                    &quickthorn_vfs::VPath::from_os_path(&root.path().join("src"))
                        .unwrap()
                        .to_string()
                )
                .unwrap()
            )
            .unwrap();
        }
        let sources = if case == "uri" {
            json!(["https://example.test/download"])
        } else {
            json!([root.path().join("src/a.txt")])
        };
        let command = json!({"ImportFiles":{"destination":destination,"sources":sources,"intent":"Copy","conflict":"Fail","error":"Stop"}});
        writeln!(input, "command {command}").unwrap();
        drop(input);
        let mut lines = String::new();
        std::io::Read::read_to_string(&mut output, &mut lines).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(
            !result.status.success(),
            "{case} must refuse or fail visibly"
        );
        assert_eq!(
            lines.contains("JobQueued"),
            case == "conflict",
            "invalid imports must not submit a job"
        );
        assert_eq!(
            std::fs::read(root.path().join("dst/a.txt")).unwrap(),
            b"existing"
        );
        assert_eq!(
            std::fs::read(root.path().join("src/a.txt")).unwrap(),
            b"source"
        );
    }
}
