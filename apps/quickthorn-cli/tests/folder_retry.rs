//! Addressed folder retry and the existing no-wait script gateway.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

struct RetryCli {
    child: Option<Child>,
    input: Option<ChildStdin>,
    snapshots: Receiver<serde_json::Value>,
    reader: Option<JoinHandle<()>>,
}

impl RetryCli {
    fn start(dir: &Path, configure: impl FnOnce(&mut Command)) -> Self {
        let root = dir.join("root");
        std::fs::create_dir_all(&root).expect("root");
        let queue = dir.join("queue");
        std::fs::create_dir_all(&queue).expect("queue");
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command.env_clear().envs(
            ["SystemRoot", "PATH", "TEMP", "TMP", "TMPDIR"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        );
        command
            .arg("workspace")
            .arg("--root")
            .arg(root)
            .arg("--queue")
            .arg(queue)
            .arg("--fake-credentials")
            .arg("--no-auto-reconnect");
        for (flag, file) in [
            ("--connections-store", "connections.toml"),
            ("--settings-store", "settings.toml"),
            ("--session-store", "session.toml"),
            ("--hotlist-store", "hotlist.toml"),
            ("--saved-searches-store", "saved-searches.json"),
        ] {
            command.arg(flag).arg(dir.join(file));
        }
        configure(&mut command);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("actual CLI");
        let input = child.stdin.take().expect("stdin");
        let output = child.stdout.take().expect("stdout");
        let (tx, snapshots) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let Ok(line) = line else {
                    break;
                };
                if let Some(payload) = line
                    .strip_prefix("connection-attempt: ")
                    .or_else(|| line.strip_prefix("result: "))
                {
                    if let Ok(value) = serde_json::from_str(payload) {
                        let _ = tx.send(value);
                    }
                }
            }
        });
        Self {
            child: Some(child),
            input: Some(input),
            snapshots,
            reader: Some(reader),
        }
    }

    fn send(&mut self, line: &str) {
        let input = self.input.as_mut().expect("live stdin");
        writeln!(input, "{line}").expect("script directive");
        input.flush().expect("flush");
    }

    fn snapshot(&self) -> Result<serde_json::Value, RecvTimeoutError> {
        // Deadlock escape for a missing caller reply, never a speed budget.
        self.snapshots.recv_timeout(Duration::from_secs(10))
    }

    fn finish(mut self) {
        drop(self.input.take());
        let output = self
            .child
            .take()
            .expect("owned CLI")
            .wait_with_output()
            .expect("CLI exited");
        self.reader
            .take()
            .expect("owned reader")
            .join()
            .expect("reader exited");
        assert!(
            output.status.success(),
            "CLI must exit cleanly: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

impl Drop for RetryCli {
    fn drop(&mut self) {
        drop(self.input.take());
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[test]
fn cli_6_4_folder_retry_nowait_returns_before_held_attempt_settles() {
    let dir = tempfile::tempdir().expect("isolated stores");
    let opener = dir.path().join("opener");
    std::fs::create_dir(&opener).expect("existing opener fixture");
    let drives = dir.path().join("drives.json");
    std::fs::write(&drives, b"[]").expect("isolated drive fixture");
    let mut cli = RetryCli::start(dir.path(), |command| {
        command
            .arg("--opener")
            .arg(&opener)
            .arg("--drives-fixture")
            .arg(&drives);
    });
    cli.send("exec-nowait connections.attempt.begin {\"attempt\":694,\"kind\":\"smb\",\"host\":\"retry-fixture.local\",\"share\":\"Public\"}");
    cli.send("query connection-attempt 694");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !opener.join("invoked").exists() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    let invoked = opener.join("invoked").exists();
    let observed_while_held = if invoked { cli.snapshot().ok() } else { None };
    // Release and reap the actual binary and reader before any assertion.
    std::fs::write(opener.join("release"), b"go").expect("release existing provider gate");
    cli.finish();
    assert!(
        invoked,
        "registered Begin must actually enter the held opener"
    );
    let snapshot = observed_while_held
        .expect("exec-nowait did not return admission while the provider was held");
    assert_eq!(snapshot["attempt"], 694);
    assert_eq!(snapshot["stage"], "awaiting_os");
    assert!(snapshot["pending"].is_object() && snapshot["terminal"].is_null());
    assert!(!dir.path().join("connections.toml").exists());
}

#[test]
fn cli_6_4_folder_retry_reports_denial_then_recovers_exact_remote_bytes_without_reconnect() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let server = FixtureServer::start(&[("denied", FixtureNode::File(b"not a folder"))]);
    let dir = tempfile::tempdir().expect("isolated stores");
    let known = dir.path().join("known_hosts");
    server.write_known_hosts(&known);
    let trust_bytes = std::fs::read(&known).expect("pinned trust");
    let mut cli = RetryCli::start(dir.path(), |command| {
        command.arg("--sftp-known-hosts").arg(&known);
    });
    let begin = serde_json::json!({"attempt": 695, "kind": "sftp", "host": server.addr().ip().to_string(), "port": server.addr().port(), "username": FIXTURE_USER, "password": FIXTURE_PASS, "remote_root": "/denied", "pane": "left", "store_secret": false});
    cli.send(&format!("exec connections.attempt.begin {begin}"));
    cli.send("query connection-attempt 695");
    let original = cli.snapshot().expect("settled initial folder denial");
    cli.send("query-api \"Locations\"");
    let original_locations = cli.snapshot().expect("actual locations");
    // The connection attempt can settle before the pane's own listing. Capture
    // the unavailable route before testing what the later probes leave alone.
    let deadline = Instant::now() + Duration::from_secs(10);
    let original_panes = loop {
        cli.send("wait");
        cli.send("query-api \"Workspace\"");
        let panes = cli.snapshot().expect("actual pane routes");
        if panes["Workspace"]["left"]["tabs"][0]["route"]["kind"] == "unavailable" {
            break panes;
        }
        assert!(
            Instant::now() < deadline,
            "initial denied listing must settle before retry: {panes}"
        );
    };
    cli.send("exec connections.attempt.retry_listing {\"attempt\":695}");
    cli.send("query connection-attempt 695");
    let denied_again = cli.snapshot().expect("settled retry denial");
    let folder = server.root_path().join("denied");
    std::fs::remove_file(&folder).expect("replace owned fixture file");
    std::fs::create_dir(&folder).expect("recovered fixture folder");
    let marker = b"CLI retry recovered remote\0exact bytes\n";
    std::fs::write(folder.join("cli-retry-marker"), marker).expect("owned marker");
    cli.send("exec connections.attempt.retry_listing {\"attempt\":695}");
    cli.send("query connection-attempt 695");
    let recovered = cli.snapshot().expect("settled recovered folder");
    cli.send("query-api \"Locations\"");
    let recovered_locations = cli.snapshot().expect("same current locations");
    cli.send("query-api \"Workspace\"");
    let recovered_panes = cli.snapshot().expect("same current pane routes");
    assert_eq!(original["terminal"]["connection"]["outcome"], "connected");
    assert!(original["terminal"]["folder"]["unavailable"].is_string());
    assert!(
        denied_again["terminal"]["folder"]["unavailable"].is_string(),
        "command admission cannot pretend folder success"
    );
    assert!(recovered["terminal"]["folder"]["unavailable"].is_null());
    assert!(
        recovered["pending"].is_null(),
        "ordinary exec must settle retry work"
    );
    assert_eq!(recovered["generation"], original["generation"]);
    for half in ["connection", "open", "save", "keychain"] {
        assert_eq!(
            recovered["terminal"][half], original["terminal"][half],
            "retry changes only folder access"
        );
    }
    assert_eq!(recovered_locations, original_locations, "no second mount");
    assert_eq!(
        recovered_panes, original_panes,
        "probing a folder cannot navigate either pane"
    );
    // Compare the actual probe-only observations before issuing Open.
    // The owned child/reader are reaped by Drop if any comparison fails.
    cli.send("exec connections.attempt.retry_open {\"attempt\":695}");
    cli.send("exec cursor.first");
    cli.send("exec file.copy {}");
    cli.finish();
    assert_eq!(
        std::fs::read(dir.path().join("root/cli-retry-marker")).expect("actual CLI copy"),
        marker
    );
    assert_eq!(
        std::fs::read(folder.join("cli-retry-marker")).expect("original remote bytes"),
        marker
    );
    assert_eq!(std::fs::read(&known).expect("unchanged trust"), trust_bytes);
    assert!(!dir.path().join("connections.toml").exists());
}
