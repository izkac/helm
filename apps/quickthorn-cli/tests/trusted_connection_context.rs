//! Real configured workspace bootstrap feeds the ordinary addressed Begin.
#![allow(clippy::expect_used)]

use std::io::Write;
use std::process::{Command, Stdio};

use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};

#[test]
fn cli_6_4_trust_context_configured_entrypoint_copies_exact_pinned_remote_bytes() {
    let marker_bytes = b"CLI configured trusted context\0exact bytes\n";
    let server = FixtureServer::start(&[("cli-trust-marker", FixtureNode::File(marker_bytes))]);
    let dir = tempfile::tempdir().expect("isolated stores");
    let root = dir.path().join("root");
    let queue = dir.path().join("queue");
    std::fs::create_dir(&root).expect("local root");
    std::fs::create_dir(&queue).expect("queue");
    let known = dir.path().join("known_hosts");
    server.write_known_hosts(&known);
    let original = std::fs::read(&known).expect("pinned trust bytes");
    let request = serde_json::json!({
        "attempt": 691, "kind": "sftp", "host": server.addr().ip().to_string(),
        "port": server.addr().port(), "username": FIXTURE_USER, "password": FIXTURE_PASS,
        "pane": "left", "known_hosts_path": dir.path().join("malicious-wire-path"),
    });
    let script = format!("exec connections.attempt.begin {request}\nquery connection-attempt 691\nexec cursor.first\nexec file.copy {{}}\n");
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .env_clear()
        .envs(
            ["SystemRoot", "PATH", "TEMP", "TMP", "TMPDIR"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        )
        .arg("workspace")
        .arg("--root")
        .arg(&root)
        .arg("--queue")
        .arg(&queue)
        .arg("--sftp-known-hosts")
        .arg(&known)
        .arg("--fake-credentials")
        .arg("--no-auto-reconnect")
        .arg("--connections-store")
        .arg(dir.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(dir.path().join("settings.toml"))
        .arg("--session-store")
        .arg(dir.path().join("session.toml"))
        .arg("--hotlist-store")
        .arg(dir.path().join("hotlist.toml"))
        .arg("--saved-searches-store")
        .arg(dir.path().join("saved-searches.json"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("actual CLI workspace");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("production script");
    let output = child.wait_with_output().expect("CLI child exited");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stdout.contains(FIXTURE_PASS) && !stderr.contains(FIXTURE_PASS),
        "CLI output must remain secret-free"
    );
    assert!(
        output.status.success(),
        "configured CLI workspace must succeed"
    );
    assert_eq!(
        std::fs::read(root.join("cli-trust-marker")).expect("actual copied remote marker"),
        marker_bytes
    );
    assert_eq!(
        std::fs::read(&known).expect("unchanged trust bytes"),
        original
    );
    assert!(!dir.path().join("connections.toml").exists());
    assert!(!dir.path().join("malicious-wire-path").exists());
}
