//! `sftp-key-agent-sign-in`: the CLI product loop for key-file and SSH-agent
//! sign-in (UX review 2026-11-19, NW10).
//!
//! Every test drives the real `quickthorn-cli` binary against the embedded SFTP
//! fixture (`quickthorn-cli sftp-fixture`, which also prints an accepted key file
//! and a test agent endpoint) and asserts the domain result: the remote
//! marker is listed in the pane, and the saved record carries the method.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const MARKER: &str = "remote-marker.txt";

/// A `quickthorn-cli` command that cannot see the developer's stores or agent.
fn isolated_command(environment: &Path) -> Command {
    let data = environment.join("data");
    fs::create_dir_all(&data).expect("data dir");
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .env_clear()
        .envs(
            ["SystemRoot", "TEMP", "TMP"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        )
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| OsString::from("")),
        )
        .env("HOME", environment)
        .env("XDG_CONFIG_HOME", environment)
        .env("XDG_DATA_HOME", &data)
        .env("LOCALAPPDATA", &data);
    command
}

/// Kills and reaps the fixture process on every exit path.
struct FixtureChild(Child);

impl Drop for FixtureChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Fixture {
    _child: FixtureChild,
    host: String,
    port: String,
    user: String,
    password: String,
    key_file: String,
    agent: String,
}

fn start_fixture(environment: &Path) -> Fixture {
    let log = environment.join("fixture.log");
    let writer = fs::File::create(&log).expect("fixture log");
    let child = FixtureChild(
        isolated_command(environment)
            .arg("sftp-fixture")
            .stdout(Stdio::from(writer.try_clone().expect("clone log")))
            .stderr(Stdio::from(writer))
            .spawn()
            .expect("embedded SFTP fixture must spawn"),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let body = fs::read_to_string(&log).unwrap_or_default();
        if let Some(line) = body.lines().find(|line| line.starts_with("SFTP_FIXTURE ")) {
            let field = |name: &str| {
                line.split_whitespace()
                    .find_map(|part| part.strip_prefix(name))
                    .unwrap_or_else(|| panic!("missing {name:?} in {line:?}"))
                    .to_owned()
            };
            return Fixture {
                _child: child,
                host: field("host="),
                port: field("port="),
                user: field("user="),
                password: field("password="),
                key_file: field("key_file="),
                agent: field("agent="),
            };
        }
        assert!(
            Instant::now() < deadline,
            "fixture readiness timeout; log={body}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Run one scripted `quickthorn-cli workspace` session with an in-memory
/// credential store, so nothing can be answered from a real keychain.
fn workspace(environment: &Path, script: &str, configure: impl FnOnce(&mut Command)) -> Output {
    let root = environment.join("root");
    fs::create_dir_all(&root).expect("root");
    let mut command = isolated_command(environment);
    command
        .arg("workspace")
        .arg("--root")
        .arg(&root)
        .arg("--session-store")
        .arg(environment.join("session.toml"))
        .arg("--connections-store")
        .arg(environment.join("connections.toml"))
        .arg("--settings-store")
        .arg(environment.join("settings.toml"))
        .arg("--hotlist-store")
        .arg(environment.join("hotlist.toml"))
        .arg("--no-auto-reconnect")
        .arg("--sftp-insecure-accept-any-host-key")
        .arg("--fake-credentials")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure(&mut command);
    let mut child = command.spawn().expect("quickthorn-cli must spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("script");
    child.wait_with_output().expect("workspace completion")
}

fn stdout_of(output: &Output) -> String {
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).expect("UTF-8 output")
}

#[test]
fn key_file_connect_lists_the_remote_folder_with_no_password() {
    let environment = tempfile::tempdir().expect("environment");
    let fixture = start_fixture(environment.path());
    let output = workspace(
        environment.path(),
        "exec locations.connect {\"pane\":\"left\"}\nquery window left\n",
        |command| {
            command
                .args(["--sftp-host", &fixture.host])
                .args(["--sftp-port", &fixture.port])
                .args(["--sftp-user", &fixture.user])
                .args(["--sftp-auth", "key"])
                .args(["--sftp-key-file", &fixture.key_file]);
        },
    );
    let out = stdout_of(&output);
    assert!(out.contains(MARKER), "remote folder must be listed: {out}");
    assert!(
        !out.contains(&fixture.password),
        "no password in play: {out}"
    );
}

#[test]
fn agent_connect_lists_the_remote_folder_with_no_secret() {
    let environment = tempfile::tempdir().expect("environment");
    let fixture = start_fixture(environment.path());
    let output = workspace(
        environment.path(),
        "exec locations.connect {\"pane\":\"left\"}\nquery window left\n",
        |command| {
            command
                .args(["--sftp-host", &fixture.host])
                .args(["--sftp-port", &fixture.port])
                .args(["--sftp-user", &fixture.user])
                .args(["--sftp-auth", "agent"])
                .env("SSH_AUTH_SOCK", &fixture.agent);
        },
    );
    let out = stdout_of(&output);
    assert!(out.contains(MARKER), "remote folder must be listed: {out}");
}

#[test]
fn key_connect_without_a_key_file_is_refused() {
    let environment = tempfile::tempdir().expect("environment");
    let fixture = start_fixture(environment.path());
    let output = workspace(
        environment.path(),
        "exec locations.connect {\"pane\":\"left\"}\nquery window left\n",
        |command| {
            command
                .args(["--sftp-host", &fixture.host])
                .args(["--sftp-port", &fixture.port])
                .args(["--sftp-user", &fixture.user])
                .args(["--sftp-auth", "key"]);
        },
    );
    let out = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(!out.contains(MARKER), "nothing may connect: {out}");
    assert!(out.contains("key"), "the refusal names the key file: {out}");
}

#[test]
fn saved_key_connection_persists_its_method_and_reconnects() {
    let environment = tempfile::tempdir().expect("environment");
    let fixture = start_fixture(environment.path());
    let store = environment.path().join("connections.toml");

    let saved = isolated_command(environment.path())
        .args(["connections", "save", "--nickname", "lab"])
        .args(["--host", &fixture.host, "--port", &fixture.port])
        .args(["--user", &fixture.user])
        .args(["--auth", "key", "--key-file", &fixture.key_file])
        .arg("--store")
        .arg(&store)
        .output()
        .expect("connections save");
    stdout_of(&saved);

    let on_disk = fs::read_to_string(&store).expect("store");
    assert!(on_disk.contains("auth = \"key\""), "{on_disk}");
    assert!(on_disk.contains("key_file = "), "{on_disk}");
    assert!(!on_disk.to_lowercase().contains("pass"), "{on_disk}");

    let output = workspace(
        environment.path(),
        "exec connections.connect {\"nickname\":\"lab\",\"pane\":\"left\"}\nquery window left\nquery connections\n",
        |_| {},
    );
    let out = stdout_of(&output);
    assert!(out.contains(MARKER), "remote folder must be listed: {out}");
    let connection: serde_json::Value = out
        .lines()
        .find_map(|line| line.strip_prefix("connection: "))
        .map(|payload| serde_json::from_str(payload).expect("connection JSON"))
        .expect("connection record");
    assert_eq!(connection["auth"], "key");
    assert_eq!(connection["connected"], true);
    assert_eq!(connection["credential_present"], false);
}
