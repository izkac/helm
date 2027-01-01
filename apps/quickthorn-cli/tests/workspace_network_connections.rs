//! workspace-network-connections task 4.3: the CLI product loop for saved
//! records and observable connection attempts.
//!
//! Every assertion drives the real `quickthorn-cli` binary — either one scripted
//! `quickthorn-cli workspace` session over its stdin grammar or a real
//! `quickthorn-cli connections` subcommand — and reads back *domain* state: exact
//! persisted TOML, the mounted marker a listing contains, the pane routes, and
//! the credential fixture's contents. No test here treats a printed success
//! line as the outcome.
//!
//! Fixture seams the loops rely on (all CLI flags, so the binary itself is
//! under test):
//!   * `--drives-fixture` / `--smb-fixture` — the fake OS drive list and share
//!     browse (the `workspace_network_browser` pattern).
//!   * `--opener-fixture DIR` — a scripted `SystemOpener` that records the
//!     exact mount argv in `DIR/invoked` and parks until `DIR/release` exists,
//!     so an OS mount can be left genuinely in flight while the script cancels
//!     the intent that asked for it.
//!   * `--credential-fixture DIR` — a file-backed `CredentialStore` whose
//!     `credentials.json` names every stored account and never a secret.
#![cfg(feature = "dev-fixtures")]
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use quickthorn_core::{MAX_ATTEMPT_SUBSCRIBERS, MAX_ATTEMPT_WINDOW, MAX_RETAINED_ATTEMPTS};

const HOST: &str = "atheneum.local";
const SHARE: &str = "Storage";
const MARKER: &str = "storage-marker";
const LOCAL_MARKER: &str = "local-marker";
const LEGACY_NICKNAME: &str = "legacy-nas";
const RENAMED_NICKNAME: &str = "renamed-nas";

/// The VFS spelling of a local path — what the CLI speaks and prints
/// (`/C/Users/...` on Windows; the path itself on Unix).
fn vfs(path: &Path) -> String {
    // Canonical like the workspace root: the runner's TEMP is an 8.3
    // short name (`RUNNER~1`) that the workspace expands.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    quickthorn_vfs::VPath::from_os_path(&path)
        .expect("absolute fixture path")
        .display()
        .to_string()
}

/// A temp tree, the fixture JSON files, and the environment isolation every
/// spawned binary needs (so no loop can touch the developer's real stores).
struct Fixture {
    dir: tempfile::TempDir,
    home: PathBuf,
    opener: PathBuf,
    credentials: PathBuf,
    /// When set, `--connections-store` names a path whose *parent is a regular
    /// file*, so every store read and write is refused by the filesystem.
    blocked_connections: bool,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::write(home.join(format!("{LOCAL_MARKER}.txt")), LOCAL_MARKER)
            .expect("local marker");
        std::fs::create_dir_all(dir.path().join("home-xdg")).expect("xdg home");
        std::fs::create_dir_all(dir.path().join("config")).expect("xdg config");
        std::fs::create_dir_all(dir.path().join("data")).expect("xdg data");
        let opener = dir.path().join("opener");
        std::fs::create_dir_all(&opener).expect("opener dir");
        let credentials = dir.path().join("credentials");
        std::fs::create_dir_all(&credentials).expect("credentials dir");
        Self {
            dir,
            home,
            opener,
            credentials,
            blocked_connections: false,
        }
    }

    /// Make every connection-store write fail at the filesystem.
    fn block_connection_storage(&mut self) {
        std::fs::create_dir_all(self.stores()).expect("stores");
        std::fs::write(self.stores().join("blocked"), b"not a directory").expect("blocking parent");
        self.blocked_connections = true;
    }

    fn root(&self) -> PathBuf {
        self.home.clone()
    }

    /// `<home>/nested/<marker>` — the newer local route a late mount must not
    /// replace.
    fn nested(&self) -> PathBuf {
        self.home.join("nested")
    }

    fn stores(&self) -> PathBuf {
        self.dir.path().join("stores")
    }

    /// Where the workspace is told to keep its records — normally
    /// `stores/connections.toml`; a blocked fixture points past a regular file.
    fn connections_store(&self) -> PathBuf {
        if self.blocked_connections {
            self.stores().join("blocked").join("connections.toml")
        } else {
            self.stores().join("connections.toml")
        }
    }

    fn queue(&self) -> PathBuf {
        self.stores().join("queue")
    }

    fn opener_dir(&self) -> PathBuf {
        self.opener.clone()
    }

    fn credential_dir(&self) -> PathBuf {
        self.credentials.clone()
    }

    fn credential_file(&self) -> PathBuf {
        self.credentials.join("credentials.json")
    }

    fn release_path(&self) -> PathBuf {
        self.opener.join("release")
    }

    fn invoked_path(&self) -> PathBuf {
        self.opener.join("invoked")
    }

    /// A mount root holding the share's own marker.
    fn mount_root(&self) -> PathBuf {
        self.dir.path().join("mnt").join(SHARE)
    }

    fn drives_fixture(&self) -> PathBuf {
        self.dir.path().join("drives.json")
    }

    fn smb_fixture(&self) -> PathBuf {
        self.dir.path().join("smb.json")
    }

    /// Write the fake OS drive list: one system volume (the safe local root)
    /// plus the fixture SMB mount.
    fn write_drives_fixture(&self) {
        let root = self.mount_root();
        std::fs::create_dir_all(&root).expect("mount root");
        std::fs::write(root.join(format!("{MARKER}.txt")), MARKER).expect("share marker");
        let drives = serde_json::json!([
            {
                "root": self.root(),
                "label": "Home",
                "kind": "system",
                "access": "reachable",
            },
            {
                "root": root,
                "label": format!("{SHARE} on Atheneum"),
                "kind": "network",
                "access": "reachable",
                "smb_identity": { "host": HOST, "share": SHARE },
            }
        ]);
        std::fs::write(
            self.drives_fixture(),
            serde_json::to_vec_pretty(&drives).expect("drives json"),
        )
        .expect("write drives fixture");
    }

    fn write_smb_fixture(&self) {
        std::fs::write(
            self.smb_fixture(),
            serde_json::to_vec_pretty(&serde_json::json!({ HOST: [SHARE] })).expect("smb json"),
        )
        .expect("write smb fixture");
    }

    /// A fresh [`Command`] for the real binary with this fixture's isolated
    /// environment.
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command
            .env_clear()
            // Windows needs these to find a temp dir and load system DLLs.
            .envs(
                ["SystemRoot", "TEMP", "TMP"]
                    .into_iter()
                    .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
            )
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env(
                "HOME",
                self.home.parent().expect("home parent").join("home-xdg"),
            )
            .env("XDG_DATA_HOME", self.dir.path().join("data"))
            .env("LOCALAPPDATA", self.dir.path().join("data"))
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"));
        command
    }

    /// The shared `workspace` flags: isolated stores, fixture seams, and no
    /// auto-reconnect (so a loop's own attempt is the only network work).
    fn workspace_command(&self) -> Command {
        let mut command = self.command();
        std::fs::create_dir_all(self.stores()).expect("stores");
        std::fs::create_dir_all(self.queue()).expect("queue directory");
        command
            .arg("workspace")
            .arg("--root")
            .arg(self.root())
            .arg("--queue")
            .arg(self.queue())
            .arg("--drives-fixture")
            .arg(self.drives_fixture())
            .arg("--smb-fixture")
            .arg(self.smb_fixture())
            .arg("--opener")
            .arg(self.opener_dir())
            .arg("--connections-store")
            .arg(self.connections_store())
            .arg("--settings-store")
            .arg(self.stores().join("settings.toml"))
            .arg("--session-store")
            .arg(self.stores().join("session.toml"))
            .arg("--hotlist-store")
            .arg(self.stores().join("hotlist.toml"))
            .arg("--no-auto-reconnect");
        command
    }
}

/// Every attempt in this file talks to the fixture endpoint unless its `args`
/// override does; each caller-named attempt gets its **own** host so a batch of
/// them builds distinct pending groups instead of coalescing onto one shared
/// transport (the cap under test is a cap on pending attempts).
fn merge_attempt(attempt: u64, args: serde_json::Value) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    object.insert("attempt".to_owned(), serde_json::json!(attempt));
    object.insert("kind".to_owned(), serde_json::json!("smb"));
    object.insert(
        "host".to_owned(),
        serde_json::json!(format!("{attempt}.{HOST}")),
    );
    object.insert(
        "share".to_owned(),
        serde_json::json!(format!("{SHARE}{attempt}")),
    );
    if let serde_json::Value::Object(overrides) = args {
        for (key, value) in overrides {
            object.insert(key, value);
        }
    }
    serde_json::Value::Object(object)
}

/// One exact SFTP attempt against the embedded fixture server, serialized on a
/// single directive line.
fn sftp_attempt(
    attempt: u64,
    sftp: &SftpEndpoint,
    store_secret: bool,
    save_nickname: Option<&str>,
) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    object.insert("attempt".to_owned(), serde_json::json!(attempt));
    object.insert("kind".to_owned(), serde_json::json!("sftp"));
    object.insert("host".to_owned(), serde_json::json!(sftp.host));
    object.insert("port".to_owned(), serde_json::json!(sftp.port));
    object.insert("username".to_owned(), serde_json::json!(sftp.user));
    object.insert("password".to_owned(), serde_json::json!(sftp.password));
    object.insert("remote_root".to_owned(), serde_json::json!("/"));
    object.insert("store_secret".to_owned(), serde_json::json!(store_secret));
    // The embedded fixture server presents an unknown host key; this is the
    // fixture trust seam, not part of what these loops assert.
    object.insert(
        "insecure_accept_any_host_key".to_owned(),
        serde_json::json!(true),
    );
    if let Some(nickname) = save_nickname {
        object.insert(
            "save".to_owned(),
            serde_json::json!({
                "nickname": nickname,
                "kind": "sftp",
                "host": sftp.host,
                "port": sftp.port,
                "username": sftp.user,
                "remote_root": "/",
            }),
        );
    }
    serde_json::Value::Object(object)
}

/// One live `quickthorn-cli workspace` process, driven one directive at a time so a
/// test synchronizes on output instead of sleeping.
struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
}

impl Session {
    fn start(fx: &Fixture) -> Self {
        Self::start_with(fx, |_| {})
    }

    fn start_with(fx: &Fixture, configure: impl FnOnce(&mut Command)) -> Self {
        let mut command = fx.workspace_command();
        configure(&mut command);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn quickthorn-cli workspace");
        let stdin = child.stdin.take().expect("stdin");
        let out = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin: Some(stdin),
            out,
        }
    }

    fn send(&mut self, directive: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{directive}").expect("write directive");
        stdin.flush().expect("flush directive");
    }

    fn exec(&mut self, id: &str, args: &serde_json::Value) {
        self.send(&format!(
            "exec {id} {}",
            serde_json::to_string(args).expect("args json")
        ));
    }

    /// `exec` with the loop's own single-line argument object — always use
    /// this for attempt commands, whose JSON must never span directive lines.
    fn exec_attempt(&mut self, attempt: u64, args: serde_json::Value) {
        self.exec("connections.attempt.begin", &merge_attempt(attempt, args));
    }

    /// Admit one attempt **without** settling it.
    ///
    /// A plain `exec` waits for the OS work it started (the CLI scripts result
    /// order), which a deliberately held attempt never satisfies inside its
    /// budget. `exec-nowait` is the CLI's own progress-observation path: the
    /// attempt is admitted and this returns, so a cap loop can hold many
    /// attempts at once instead of paying each one's bound in sequence.
    fn begin_held(&mut self, attempt: u64, args: serde_json::Value) {
        self.send(&format!(
            "exec-nowait connections.attempt.begin {}",
            serde_json::to_string(&merge_attempt(attempt, args)).expect("attempt json")
        ));
    }

    /// Read forward until a line starts with `prefix`; panics with the fixture
    /// state and stderr if the process ends first.
    fn collect_until(&mut self, prefix: &str) -> (Vec<String>, String) {
        let mut seen = Vec::new();
        loop {
            let mut line = String::new();
            let read = self.out.read_line(&mut line).expect("read stdout");
            if read == 0 {
                let stderr = self.stderr_so_far();
                panic!(
                    "quickthorn-cli ended before printing `{prefix}`; saw {seen:#?}; stderr: {stderr}"
                );
            }
            let line = line.trim_end().to_owned();
            if line.starts_with(prefix) {
                return (seen, line);
            }
            seen.push(line);
        }
    }

    fn line_with(&mut self, prefix: &str) -> String {
        self.collect_until(prefix).1
    }

    /// The JSON payload after `prefix` on the next matching line.
    fn json_after(&mut self, prefix: &str) -> serde_json::Value {
        let line = self.line_with(prefix);
        let payload = line.strip_prefix(prefix).expect("prefix").trim_start();
        serde_json::from_str(payload)
            .unwrap_or_else(|error| panic!("invalid JSON after {prefix:?}: {error}; {line:?}"))
    }

    /// `query connection-attempt <id>` — the terminal/pending snapshot.
    fn attempt(&mut self, attempt: u64) -> serde_json::Value {
        self.send(&format!("query connection-attempt {attempt}"));
        self.json_after("connection-attempt: ")
    }

    /// `query connection-attempt <id>` until it reaches a terminal outcome.
    fn settle(&mut self, attempt: u64) -> serde_json::Value {
        let mut snapshot = self.attempt(attempt);
        let deadline = Instant::now() + Duration::from_secs(90);
        while snapshot["terminal"].is_null() && Instant::now() < deadline {
            snapshot = self.attempt(attempt);
        }
        assert!(
            !snapshot["terminal"].is_null(),
            "attempt {attempt} never settled: {snapshot:#?}"
        );
        snapshot
    }

    /// `query connection-attempts [--len N]` — the bounded terminal page.
    fn attempts(&mut self, len: Option<u32>) -> serde_json::Value {
        match len {
            Some(len) => self.send(&format!("query connection-attempts --len {len}")),
            None => self.send("query connection-attempts"),
        }
        self.json_after("connection-attempts: ")
    }

    /// `query path left` — the pane's current route, which every "unchanged
    /// sibling/newer local route" assertion reads.
    fn left_path(&mut self) -> String {
        self.send("query path left");
        self.line_with("path: ")
            .strip_prefix("path: ")
            .expect("path prefix")
            .to_owned()
    }

    /// `query window left` — the names the left pane currently lists.
    fn left_names(&mut self) -> Vec<String> {
        self.send("query window left");
        let (rows, summary) = self.collect_until("window: ");
        let count: usize = serde_json::from_str::<serde_json::Value>(
            summary.strip_prefix("window: ").expect("summary prefix"),
        )
        .expect("summary JSON")["row_count"]
            .as_u64()
            .expect("row_count") as usize;
        rows.iter()
            .rev()
            .take(count)
            .rev()
            .map(|line| line.split('\t').next().unwrap_or("").to_owned())
            .collect()
    }

    /// `query network-shares` — the fixture share's mount register. The query
    /// prints the whole JSON object on one line (no `label: ` prefix), so parse
    /// the line rather than stripping a prefix.
    fn share_mounts(&mut self) -> Vec<serde_json::Value> {
        self.send("query network-shares");
        let line = self.line_with("{\"NetworkShares\"");
        let shares: serde_json::Value = serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("network-shares JSON: {error}; {line:?}"));
        shares["NetworkShares"]["servers"]
            .as_array()
            .expect("servers")
            .iter()
            .find(|server| server["host"] == HOST)
            .and_then(|server| server["shares"].as_array())
            .and_then(|shares| {
                shares
                    .iter()
                    .find(|share| share["share"] == SHARE)
                    .map(|share| share["mounts"].as_array().expect("mounts").clone())
            })
            .unwrap_or_default()
    }

    fn stderr_so_far(&mut self) -> String {
        let mut stderr = String::new();
        if let Some(handle) = self.child.stderr.as_mut() {
            let _ = handle.read_to_string(&mut stderr);
        }
        stderr
    }

    /// Close stdin and collect the exit status plus stderr.
    fn finish(mut self) -> (bool, String) {
        drop(self.stdin.take());
        let status = self.child.wait().expect("wait quickthorn-cli");
        let stderr = self.stderr_so_far();
        (status.success(), stderr)
    }

    /// Close stdin, requiring a clean exit; returns stderr for diagnostics.
    fn finish_ok(self) -> String {
        let (ok, stderr) = self.finish();
        assert!(ok, "workspace session must exit cleanly; stderr: {stderr}");
        stderr
    }

    /// Wait, bounded, until `path` exists — the opener fixture's own signal
    /// that the mount was really attempted.
    fn wait_for(&mut self, path: &Path, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !path.exists() {
            assert!(
                Instant::now() < deadline,
                "{what} never happened; stderr: {}",
                self.stderr_so_far()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The embedded `quickthorn-cli sftp-fixture` server, killed when the guard drops.
struct SftpFixture {
    child: Child,
}

impl Drop for SftpFixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct SftpEndpoint {
    _fixture: SftpFixture,
    host: String,
    port: u16,
    user: String,
    password: String,
}

/// Start `quickthorn-cli sftp-fixture` and read its readiness line back.
fn start_sftp_fixture(fx: &Fixture) -> SftpEndpoint {
    let log = tempfile::NamedTempFile::new().expect("fixture log");
    let mut command = fx.command();
    let child = command
        .arg("sftp-fixture")
        .stdout(Stdio::from(log.reopen().expect("log writer")))
        .stderr(Stdio::from(log.reopen().expect("log writer")))
        .spawn()
        .expect("spawn sftp-fixture");
    let fixture = SftpFixture { child };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let body = std::fs::read_to_string(log.path()).unwrap_or_default();
        if let Some(line) = body.lines().find(|line| line.starts_with("SFTP_FIXTURE ")) {
            return SftpEndpoint {
                _fixture: fixture,
                host: sftp_field(line, "host="),
                port: sftp_field(line, "port=").parse().expect("fixture port"),
                user: sftp_field(line, "user="),
                password: sftp_field(line, "password="),
            };
        }
        assert!(
            Instant::now() < deadline,
            "sftp-fixture readiness timeout; log:\n{body}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn sftp_field(line: &str, name: &str) -> String {
    line.split_whitespace()
        .find_map(|part| part.strip_prefix(name))
        .unwrap_or_else(|| panic!("missing {name:?} in {line:?}"))
        .to_owned()
}

/// Seed a *legacy* `connections.toml`: no `version`, no per-record `id`.
fn seed_legacy_store(path: &Path, host: &str, port: u16, user: &str, root: &str) -> String {
    let lines = [
        String::new(),
        "[[connection]]".to_owned(),
        format!("nickname = \"{LEGACY_NICKNAME}\""),
        "kind = \"sftp\"".to_owned(),
        format!("host = \"{host}\""),
        format!("port = {port}"),
        format!("username = \"{user}\""),
        format!("remote_root = \"{root}\""),
        "auto_reconnect = false".to_owned(),
    ];
    let body = format!("{}\n", lines.join("\n"));
    std::fs::write(path, &body).expect("seed legacy store");
    body
}

// ---------------------------------------------------------------------------
// 1. Migrated record identity across two CLI processes
// ---------------------------------------------------------------------------

/// A legacy store migrates to a stable id in one process, is renamed through
/// the CLI, and a *second* process proves the id and endpoint survived while
/// only the new nickname resolves — and that it reaches the fixture marker.
#[test]
fn migrated_record_identity_survives_rename_and_a_second_process() {
    let fx = Fixture::new();
    fx.write_drives_fixture();
    fx.write_smb_fixture();
    let sftp = start_sftp_fixture(&fx);
    let remote_root = "/";
    std::fs::create_dir_all(fx.stores()).expect("stores");
    let legacy = seed_legacy_store(
        &fx.connections_store(),
        &sftp.host,
        sftp.port,
        &sftp.user,
        remote_root,
    );

    let mut session = Session::start_with(&fx, |command| {
        command
            .arg("--sftp-insecure-accept-any-host-key")
            .arg("--fake-credentials");
    });
    // Listing migrates the legacy document and assigns the stable id.
    session.send("query connections");
    let migrated = session.json_after("connection: ");
    let id = migrated["id"]
        .as_str()
        .expect("migrated record id")
        .to_owned();
    assert_eq!(migrated["nickname"], LEGACY_NICKNAME);
    assert_eq!(migrated["host"], sftp.host.as_str());
    assert_eq!(migrated["port"], serde_json::json!(sftp.port));

    // Rename through the CLI, then flush whatever the session debounce holds.
    session.exec(
        "connections.rename",
        &serde_json::json!({ "id": id, "name": RENAMED_NICKNAME }),
    );
    session.send("flush-session");
    let stderr = session.finish_ok();
    assert!(
        !stderr.contains(&sftp.password),
        "no secret on stderr: {stderr}"
    );

    // The store on disk is the authoritative record: versioned, id-stable,
    // renamed, and with the legacy bytes preserved beside it.
    let on_disk = std::fs::read_to_string(fx.connections_store()).expect("store readable");
    assert_eq!(connection_entries(&on_disk).len(), 1, "{on_disk}");
    assert!(
        on_disk.contains(&format!("id = \"{id}\"")),
        "the persisted id must be the one the first process reported:\n{on_disk}"
    );
    assert!(
        on_disk.contains(&format!("nickname = \"{RENAMED_NICKNAME}\"")),
        "{on_disk}"
    );
    assert!(!on_disk.contains(LEGACY_NICKNAME), "{on_disk}");
    assert!(
        on_disk.contains(&format!("host = \"{}\"", sftp.host)),
        "{on_disk}"
    );
    assert!(
        on_disk.contains(&format!("port = {}", sftp.port)),
        "{on_disk}"
    );
    assert!(
        !on_disk.contains(&sftp.password),
        "the store must never carry a secret:\n{on_disk}"
    );
    let backup = fx.stores().join("connections.toml.v1.bak");
    assert_eq!(
        std::fs::read_to_string(&backup).expect("backup readable"),
        legacy,
        "migration must preserve the exact legacy bytes"
    );

    // Second process: the record is unchanged, and `connections connect` by
    // the new nickname reaches the fixture marker.
    let output = fx
        .command()
        .arg("connections")
        .arg("list")
        .arg("--store")
        .arg(fx.connections_store())
        .output()
        .expect("connections list");
    assert!(
        output.status.success(),
        "list must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let listed = String::from_utf8(output.stdout).expect("UTF-8 list output");
    assert!(
        listed.contains(&format!("nickname={RENAMED_NICKNAME}")),
        "{listed}"
    );
    assert!(listed.contains(&format!("host={}", sftp.host)), "{listed}");
    assert!(listed.contains(&format!("port={}", sftp.port)), "{listed}");
    assert!(!listed.contains(LEGACY_NICKNAME), "{listed}");
    assert!(
        !listed.contains(&sftp.password),
        "no secret in list: {listed}"
    );

    // The old name is gone: a second process asked to connect by it fails
    // typed, and never reaches the server.
    let stale = fx
        .command()
        .arg("connections")
        .arg("connect")
        .arg(LEGACY_NICKNAME)
        .arg("--store")
        .arg(fx.connections_store())
        .arg("--password")
        .arg(&sftp.password)
        .arg("--insecure-accept-any-host-key")
        .output()
        .expect("stale connect");
    assert!(
        !stale.status.success(),
        "the renamed-away nickname must not resolve"
    );
    let stale_err = String::from_utf8_lossy(&stale.stderr);
    assert!(
        stale_err.contains("no saved connection named") && stale_err.contains(LEGACY_NICKNAME),
        "a typed nickname miss naming the old label expected, got: {stale_err}"
    );
    assert!(
        !stale_err.contains(&sftp.password),
        "no secret in the refusal: {stale_err}"
    );

    // The new name connects in a fresh process against the same store and the
    // same endpoint, so the endpoint (not just the label) survived.
    let connected = fx
        .command()
        .arg("connections")
        .arg("connect")
        .arg(RENAMED_NICKNAME)
        .arg("--store")
        .arg(fx.connections_store())
        .arg("--password")
        .arg(&sftp.password)
        .arg("--insecure-accept-any-host-key")
        .arg("--root")
        .arg(fx.root())
        .output()
        .expect("connect by the new name");
    let stdout = String::from_utf8(connected.stdout).expect("UTF-8 connect output");
    let stderr = String::from_utf8(connected.stderr).expect("UTF-8 connect stderr");
    assert!(
        connected.status.success(),
        "connect by the renamed record must succeed; stdout: {stdout}; stderr: {stderr}"
    );
    assert!(
        stdout.contains(&format!("nickname={RENAMED_NICKNAME}")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "id=loc:sftp:{}@{}:{}",
            sftp.user, sftp.host, sftp.port
        )),
        "the endpoint must survive the rename, got: {stdout}"
    );
    assert!(
        !stdout.contains(&sftp.password) && !stderr.contains(&sftp.password),
        "no secret anywhere in connect output; stdout: {stdout}; stderr: {stderr}"
    );
}

/// How many `[[connection]]` tables a store document declares.
fn connection_entries(toml: &str) -> Vec<&str> {
    toml.split("[[connection]]").skip(1).collect()
}

// ---------------------------------------------------------------------------
// 2. Late mount after cancel
// ---------------------------------------------------------------------------

/// The opener fixture parks the OS mount; the script cancels the intent and
/// moves the pane to a newer local route; only then does the mount complete.
/// The mount becomes queryable, but the pane keeps the new route and its
/// marker, and no tab was repurposed.
#[test]
fn a_mount_landing_after_cancel_neither_reopens_nor_navigates() {
    let fx = Fixture::new();
    fx.write_drives_fixture();
    fx.write_smb_fixture();
    let mut session = Session::start(&fx);

    let local = fx.nested();
    std::fs::create_dir_all(&local).expect("nested route");
    std::fs::write(local.join("nested-marker.txt"), b"nested").expect("nested marker");

    // Ask for the endpoint while the OS mount is parked. `begin_held` uses the
    // CLI's own progress-observation path (`exec-nowait`), so the script can
    // cancel the intent while the OS work is still in flight instead of paying
    // the interactive bound on a mount the fixture deliberately withholds.
    session.begin_held(
        1,
        serde_json::json!({ "pane": "left", "store_secret": false }),
    );
    session.wait_for(
        &fx.invoked_path(),
        "the fixture opener was never asked to mount the share",
    );
    assert!(
        !fx.release_path().exists(),
        "the fixture must start unreleased, or the mount would land before the cancel"
    );

    session.exec(
        "connections.attempt.cancel",
        &serde_json::json!({ "attempt": 1 }),
    );
    session.send(&format!(
        "navigate {}",
        serde_json::to_string(&vfs(&local)).expect("path json")
    ));
    let newer_route = session.left_path();
    assert!(
        newer_route.ends_with("nested"),
        "the newer local route must be active, got {newer_route}"
    );
    assert!(
        session
            .left_names()
            .iter()
            .any(|name| name == "nested-marker.txt"),
        "the newer local route's marker must be listed"
    );

    // The OS window finishes after the caller stopped waiting for it.
    std::fs::write(fx.release_path(), b"go").expect("release the mount");

    let mut terminal = session.attempt(1);
    let deadline = Instant::now() + Duration::from_secs(30);
    while terminal["terminal"].is_null() && Instant::now() < deadline {
        terminal = session.attempt(1);
    }
    assert!(
        !terminal["terminal"].is_null(),
        "the attempt must settle: {terminal:#?}"
    );
    assert_eq!(
        terminal["terminal"]["connection"]["outcome"], "failed",
        "a cancelled attempt reports a cancellation, not the late mount: {terminal:#?}"
    );
    assert_eq!(
        terminal["terminal"]["connection"]["failure"], "cancelled",
        "the typed failure must be the cancellation: {terminal:#?}"
    );
    assert_eq!(
        terminal["terminal"]["open"], "intent_stale",
        "the cancelled intent is dropped, never navigated: {terminal:#?}"
    );

    // The late mount is still reconciled into the catalogue facts…
    let mounted = session.share_mounts();
    assert!(
        !mounted.is_empty(),
        "the late mount must remain queryable through the share register"
    );
    // …while the newer local route, its marker, and the whole pane are intact.
    assert_eq!(
        session.left_path(),
        newer_route,
        "the late mount must not replace the newer local route"
    );
    assert!(
        session
            .left_names()
            .iter()
            .any(|name| name == "nested-marker.txt"),
        "the newer local route's marker must survive"
    );
    session.send("query path right");
    let right = session
        .line_with("path: ")
        .strip_prefix("path: ")
        .expect("path prefix")
        .to_owned();
    assert_eq!(right, vfs(&fx.root()), "the sibling pane must be untouched");

    let stderr = session.finish_ok();
    assert!(!stderr.contains("panicked"), "{stderr}");
}

// ---------------------------------------------------------------------------
// 3. Connected but unsaved
// ---------------------------------------------------------------------------

/// The fixture connects while the record store refuses every write. The
/// attempt must report the connect and the save as *separate* outcomes, and
/// the live location must still list the remote marker without a reconnect.
#[test]
fn a_refused_save_reports_separately_and_keeps_the_connection_usable() {
    let mut fx = Fixture::new();
    fx.write_drives_fixture();
    fx.write_smb_fixture();
    // The connections store's *parent* is a regular file: every store write
    // fails at the filesystem, exactly the "storage is refused" shape.
    fx.block_connection_storage();
    let sftp = start_sftp_fixture(&fx);

    let mut session = Session::start_with(&fx, |command| {
        command
            .arg("--sftp-insecure-accept-any-host-key")
            .arg("--credential")
            .arg(fx.credential_dir());
    });
    session.exec(
        "connections.attempt.begin",
        &sftp_attempt(7, &sftp, true, Some("unsaved-nas")),
    );

    // Wait for the terminal record: the connect half is what takes time.
    let mut snapshot = session.attempt(7);
    let deadline = Instant::now() + Duration::from_secs(60);
    while snapshot["terminal"].is_null() && Instant::now() < deadline {
        snapshot = session.attempt(7);
    }
    let terminal = snapshot["terminal"].clone();
    assert!(
        !terminal.is_null(),
        "the attempt must settle: {snapshot:#?}"
    );

    // Distinct outcomes: the connect succeeded…
    let location = terminal["connection"]["location"]
        .as_str()
        .unwrap_or_else(|| panic!("connected location expected: {snapshot:#?}"))
        .to_owned();
    assert_eq!(
        terminal["connection"]["outcome"], "connected",
        "{snapshot:#?}"
    );
    // …and the save failed, on its own.
    assert_eq!(terminal["save"]["outcome"], "failed", "{snapshot:#?}");
    let reason = terminal["save"]["reason"].as_str().expect("save reason");
    assert!(
        !reason.contains(&sftp.password),
        "the save refusal must not echo the secret: {reason}"
    );

    // The remote marker is listable through the *live* provider — no second
    // connect: the fixture server would accept one, but the point is that the
    // failed save did not discard the connection.
    session.send(&format!(
        "exec locations.open {}",
        serde_json::json!({ "id": location, "pane": "left" })
    ));
    let names = session.left_names();
    assert!(
        names.iter().any(|name| name == "remote-marker.txt"),
        "the connected location must list the remote marker, got {names:?}"
    );
    assert_eq!(terminal["open"], "not_requested", "{snapshot:#?}");

    // Nothing was persisted into the connections store, and the failing store
    // never leaked a secret into the session output.
    assert!(
        !fx.connections_store().exists(),
        "a refused save must leave no store behind"
    );
    assert_eq!(
        std::fs::read(fx.stores().join("blocked")).expect("blocking parent"),
        b"not a directory",
        "the refusal must not have replaced the blocking file"
    );
    let stderr = session.finish_ok();
    assert!(
        !stderr.contains(&sftp.password),
        "no secret on stderr: {stderr}"
    );
}

// ---------------------------------------------------------------------------
// 4. Keychain consent
// ---------------------------------------------------------------------------

/// An explicit SFTP attempt with the correct password and `store_secret` off
/// connects and leaves the credential fixture empty; with consent on and a
/// successful auth, the account is present — and the password is never stored.
/// A refused write (the fixture path is a directory) is a separate keychain
/// failure while the connection stays usable.
#[test]
fn keychain_storage_happens_only_with_consent_and_survives_a_refused_write() {
    let fx = Fixture::new();
    fx.write_drives_fixture();
    fx.write_smb_fixture();
    let sftp = start_sftp_fixture(&fx);
    let account = format!("{}@{}:{}", sftp.user, sftp.host, sftp.port);

    // --- consent off: connects, remembers nothing -------------------------
    let mut session = Session::start_with(&fx, |command| {
        command
            .arg("--sftp-insecure-accept-any-host-key")
            .arg("--credential")
            .arg(fx.credential_dir());
    });
    session.exec(
        "connections.attempt.begin",
        &sftp_attempt(11, &sftp, false, None),
    );
    let with_consent_off = session.settle(11);
    let stderr = session.finish_ok();
    assert_eq!(
        with_consent_off["terminal"]["connection"]["outcome"], "connected",
        "{with_consent_off:#?}"
    );
    assert!(
        with_consent_off["terminal"]["keychain"].is_null(),
        "no consent means no keychain half at all: {with_consent_off:#?}"
    );
    assert!(
        !fx.credential_file().exists(),
        "a non-consenting attempt must leave the credential store untouched"
    );
    assert!(
        !stderr.contains(&sftp.password),
        "no secret on stderr: {stderr}"
    );

    // --- consent on: stores the account (never the secret) ----------------
    let mut session = Session::start_with(&fx, |command| {
        command
            .arg("--sftp-insecure-accept-any-host-key")
            .arg("--credential")
            .arg(fx.credential_dir());
    });
    session.exec(
        "connections.attempt.begin",
        &sftp_attempt(12, &sftp, true, None),
    );
    let with_consent_on = session.settle(12);
    let stderr = session.finish_ok();
    assert_eq!(
        with_consent_on["terminal"]["keychain"]["outcome"], "stored",
        "a consenting successful sign-in must be remembered: {with_consent_on:#?}"
    );
    let stored = std::fs::read_to_string(fx.credential_file()).expect("credential fixture");
    assert!(
        stored.contains(&account),
        "the keychain account must be observable, got {stored}"
    );
    assert!(
        !stored.contains(&sftp.password),
        "the keychain file must never carry the value, got {stored}"
    );
    assert!(
        !stderr.contains(&sftp.password),
        "no secret on stderr: {stderr}"
    );

    // --- consent on, store refused: separate, non-secret failure ----------
    // A *directory* sitting where the fixture's `credentials.json` belongs is
    // the injected keychain-write failure: `--credential`'s own `create_dir_all`
    // is satisfied by the credential dir, while every write to the file path is
    // refused on every platform. A read-only directory would not do — Windows
    // ignores `FILE_ATTRIBUTE_READONLY` for directory contents, so the write
    // would succeed there and this assertion would flip per platform. This is
    // the same portable shape the CLI's own
    // `credential_fixture_refuses_writes_when_its_path_is_a_directory` uses.
    let refused = fx.dir.path().join("refused-credentials");
    std::fs::create_dir_all(&refused).expect("refused fixture directory");
    std::fs::create_dir(refused.join("credentials.json"))
        .expect("directory in credentials.json's place");
    let mut session = Session::start_with(&fx, |command| {
        command
            .arg("--sftp-insecure-accept-any-host-key")
            .arg("--credential")
            .arg(&refused);
    });
    session.exec(
        "connections.attempt.begin",
        &sftp_attempt(13, &sftp, true, None),
    );
    let refused_outcome = session.settle(13);
    let stderr = session.finish_ok();
    assert_eq!(
        refused_outcome["terminal"]["connection"]["outcome"], "connected",
        "a refused keychain write must not break the connection: {refused_outcome:#?}"
    );
    assert_eq!(
        refused_outcome["terminal"]["keychain"]["outcome"], "failed",
        "the keychain half must report its own refusal: {refused_outcome:#?}"
    );
    let reason = refused_outcome["terminal"]["keychain"]["reason"]
        .as_str()
        .expect("keychain reason");
    assert!(
        !reason.contains(&sftp.password),
        "the keychain refusal must not echo the secret: {reason}"
    );
    assert!(
        !stderr.contains(&sftp.password),
        "no secret on stderr: {stderr}"
    );
}

// ---------------------------------------------------------------------------
// 5. Resource caps
// ---------------------------------------------------------------------------

/// The CLI reports truthful pending state for a genuinely parked attempt.
///
/// The 33rd-admission **Busy refusal itself is core-covered, not driven here**:
/// every CLI directive (including `exec-nowait`) runs
/// `execute_workspace_command`, which calls `settle_pending_opens(OPEN_SETTLE =
/// 30s)` → `settle_pending_attempts(30s)`; that bounded wait blocks until each
/// parked attempt settles or its budget expires, so 32 sequentially started
/// parked attempts cost roughly 16 minutes of real waiting through the binary —
/// impractical for a test, not impossible. `crates/quickthorn-core`'s
/// `connection_attempt_bounded_admission_refuses_the_33rd_without_spawning`
/// proves the boundary and that the refused admission spawns no work; this test
/// proves the product surface reports a parked attempt as pending with the
/// counts the window promises.
#[test]
fn the_cli_exposes_the_pending_attempt_bound_and_pending_state() {
    let fx = Fixture::new();
    fx.write_drives_fixture();
    fx.write_smb_fixture();
    // The fixture opener parks until `release` exists, so this attempt is
    // genuinely pending while the queries below read it.
    let mut session = Session::start(&fx);

    session.begin_held(1, serde_json::json!({}));
    let pending = session.attempt(1);
    assert_eq!(
        pending["attempt"].as_u64().expect("attempt"),
        1,
        "the pending snapshot names the attempt: {pending:#?}"
    );
    assert!(
        pending["terminal"].is_null(),
        "a parked attempt must read as pending, not settled: {pending:#?}"
    );

    let page = session.attempts(None);
    assert_eq!(
        page["pending_total"].as_u64().expect("pending_total"),
        1,
        "the pending attempt must be reported: {page:#?}"
    );
    assert_eq!(
        page["pending"].as_array().expect("pending").len(),
        1,
        "{page:#?}"
    );

    // Release the parked OS work so the session can exit cleanly.
    std::fs::write(fx.release_path(), b"go").expect("release the mount");
    let _ = session.settle(1);
    session.finish_ok();
}

/// One attempt serves `MAX_ATTEMPT_SUBSCRIBERS`; the next subscriber gets the
/// typed refusal and the attempt keeps serving the ones it has.
#[test]
fn a_thirty_third_subscriber_is_refused_typed() {
    let fx = Fixture::new();
    fx.write_drives_fixture();
    fx.write_smb_fixture();
    let mut session = Session::start(&fx);

    session.begin_held(1, serde_json::json!({}));
    // `begin_held` already attaches one subscriber, so 30 more joins fill the
    // 32nd slot and the next read is the one that must succeed at the cap.
    for _ in 1..MAX_ATTEMPT_SUBSCRIBERS - 1 {
        session.send("query connection-attempt-subscribe 1");
        let subscriber = session.json_after("connection-attempt-subscribers: ");
        assert_eq!(
            subscriber["attempt"].as_u64().expect("attempt"),
            1,
            "the shared attempt keeps its own id: {subscriber}"
        );
    }
    session.send("query connection-attempt-subscribe 1");
    let full = session.json_after("connection-attempt-subscribers: ");
    assert_eq!(
        full["subscribers"].as_u64().expect("subscribers"),
        MAX_ATTEMPT_SUBSCRIBERS as u64,
        "every subscriber up to the cap joins the shared attempt: {full}"
    );

    // The parked attempt keeps serving its subscribers: the next join is the
    // one over the cap and must be refused typed, not satisfied by a completion
    // (the fixture mount stays parked; nothing writes `release`).
    session.send("query connection-attempt-subscribe 1");
    let (ok, stderr) = session.finish();
    assert!(!ok, "the subscriber overflow must stop the session");
    assert!(
        stderr.contains("ConnectionAttemptSubscriberLimit"),
        "the typed subscriber refusal must be reported: {stderr}"
    );
}

/// Terminal outcomes are retained up to `MAX_RETAINED_ATTEMPTS` oldest-first,
/// and the next one evicts exactly the oldest — never a newer one.
#[test]
fn terminal_retention_is_bounded_and_evicts_the_oldest() {
    let fx = Fixture::new();
    fx.write_drives_fixture();
    fx.write_smb_fixture();
    // A save-only attempt persists a shortcut, so give it a store that fails
    // the write (the store path is a directory) but still lets the outcome be
    // retained — retention is about outcomes, not successful persistence.
    let refused = fx.stores().join("refused-connections.json");
    std::fs::create_dir_all(&refused).expect("directory in the store's place");
    let mut session = Session::start(&fx);

    for attempt in 1..=MAX_RETAINED_ATTEMPTS as u64 {
        session.exec_attempt(
            attempt,
            serde_json::json!({
                "action": "save_only",
                "save": {
                    "nickname": format!("retained-{attempt}"),
                    "kind": "smb",
                    "host": HOST,
                    "share": SHARE,
                },
            }),
        );
    }
    let full = session.attempts(Some(MAX_ATTEMPT_WINDOW as u32));
    assert_eq!(
        full["terminal_total"].as_u64().expect("terminal_total"),
        MAX_RETAINED_ATTEMPTS as u64,
        "every terminal outcome up to the cap is retained: {full:#?}"
    );
    assert_eq!(
        full["truncated"], false,
        "filling the retention cap drops nothing yet, so `truncated` must be false: {full:#?}"
    );
    let retained = full["terminal"].as_array().expect("terminal");
    assert_eq!(retained.len(), MAX_RETAINED_ATTEMPTS, "{full:#?}");
    assert_eq!(
        retained[0]["attempt"].as_u64().expect("oldest"),
        1,
        "retention is oldest-first: {full:#?}"
    );
    assert!(
        retained
            .iter()
            .all(|attempt| attempt["action"] == serde_json::json!("save_only")),
        "a settled save-only attempt must report the action it was asked for: {full:#?}"
    );

    let overflow = MAX_RETAINED_ATTEMPTS as u64 + 1;
    session.exec_attempt(
        overflow,
        serde_json::json!({
            "action": "save_only",
            "save": {
                "nickname": format!("retained-{overflow}"),
                "kind": "smb",
                "host": HOST,
                "share": SHARE,
            },
        }),
    );
    let after = session.attempts(Some(MAX_ATTEMPT_WINDOW as u32));
    assert_eq!(
        after["terminal_total"].as_u64().expect("terminal_total"),
        MAX_RETAINED_ATTEMPTS as u64,
        "retention must stay bounded: {after:#?}"
    );
    assert_eq!(
        after["truncated"], true,
        "an evicted oldest outcome must be reported as truncation: {after:#?}"
    );
    let retained = after["terminal"].as_array().expect("terminal");
    assert_eq!(
        retained[0]["attempt"].as_u64().expect("oldest"),
        2,
        "the oldest outcome must be the one evicted: {after:#?}"
    );
    assert_eq!(
        retained.last().expect("newest")["attempt"]
            .as_u64()
            .expect("newest"),
        overflow,
        "the newest outcome must be retained: {after:#?}"
    );
    assert!(
        !retained
            .iter()
            .any(|attempt| attempt["attempt"].as_u64() == Some(1)),
        "the evicted outcome must be gone: {after:#?}"
    );
    session.finish_ok();
}

/// The terminal window defaults to 64, accepts at most 128, and refuses 129
/// with the typed bound error instead of materialising anything.
#[test]
fn attempt_query_windows_are_bounded_and_refuse_an_oversize_request() {
    let fx = Fixture::new();
    fx.write_drives_fixture();
    fx.write_smb_fixture();
    let refused = fx.stores().join("refused-connections.json");
    std::fs::create_dir_all(&refused).expect("directory in the store's place");
    let mut session = Session::start(&fx);

    for attempt in 1..=MAX_ATTEMPT_WINDOW as u64 {
        session.exec_attempt(
            attempt,
            serde_json::json!({
                "action": "save_only",
                "save": {
                    "nickname": format!("windowed-{attempt}"),
                    "kind": "smb",
                    "host": HOST,
                    "share": SHARE,
                },
            }),
        );
    }
    let default = session.attempts(None);
    assert_eq!(
        default["len"].as_u64().expect("len"),
        quickthorn_core::DEFAULT_ATTEMPT_WINDOW as u64,
        "an absent --len is the documented default: {default:#?}"
    );
    assert_eq!(
        default["terminal"].as_array().expect("terminal").len(),
        quickthorn_core::DEFAULT_ATTEMPT_WINDOW,
        "{default:#?}"
    );
    assert_eq!(
        default["terminal_total"].as_u64().expect("terminal_total"),
        MAX_ATTEMPT_WINDOW as u64,
        "the default window still reports the whole retained set: {default:#?}"
    );

    let at_cap = session.attempts(Some(MAX_ATTEMPT_WINDOW as u32));
    assert_eq!(
        at_cap["terminal"].as_array().expect("terminal").len(),
        MAX_ATTEMPT_WINDOW,
        "the maximum window itself must be accepted: {at_cap:#?}"
    );

    session.send(&format!(
        "query connection-attempts --len {}",
        MAX_ATTEMPT_WINDOW + 1
    ));
    let (ok, stderr) = session.finish();
    assert!(!ok, "an oversize window must stop the session");
    assert!(
        stderr.contains("WindowLenExceeded"),
        "typed bound error expected, got: {stderr}"
    );
    assert!(
        stderr.contains(&(MAX_ATTEMPT_WINDOW + 1).to_string()),
        "the refusal must quote what was asked for: {stderr}"
    );
}

#[test]
fn additional_remote_protocols_mount_list_and_store_only_with_consent() {
    use quickthorn_testkit::remote_fixture::{Protocol, Server};
    for (kind, protocol, service) in [
        ("ftp", Protocol::Plain, "quickthorn.ftp"),
        ("webdav", Protocol::Http, "quickthorn.webdav"),
    ] {
        let fx = Fixture::new();
        fx.write_drives_fixture();
        fx.write_smb_fixture();
        let server = Server::start(protocol);
        server.seed("/from-server.txt", b"remote bytes");
        let mut session = Session::start_with(&fx, |cmd| {
            cmd.arg("--credential").arg(fx.credential_dir());
        });
        session.exec("connections.attempt.begin",&serde_json::json!({
            "attempt": 51, "kind":kind,"host":"127.0.0.1","port":server.port,"username":"alice","password":"fixture",
            "store_secret":true,"unencrypted":true,
            "save":{"nickname":"Work","kind":kind,"host":"127.0.0.1","port":server.port,"username":"alice","remote_root":"/"}
        }));
        let record = session.settle(51);
        let done = &record["terminal"];
        assert_eq!(done["connection"]["outcome"], "connected", "{record}");
        assert_eq!(done["keychain"]["outcome"], "stored", "{record}");
        session.exec(
            "locations.open",
            &serde_json::json!({"id":done["connection"]["location"],"pane":"left"}),
        );
        assert!(session
            .left_names()
            .iter()
            .any(|name| name == "from-server.txt"));
        let saved = std::fs::read_to_string(fx.connections_store()).unwrap();
        assert!(saved.contains(kind) && !saved.contains("fixture"));
        assert!(!record.to_string().contains("fixture"));
        assert!(std::fs::read_to_string(fx.credential_file())
            .unwrap()
            .contains(service));
        session.finish_ok();
    }
}

#[test]
fn additional_remote_protocols_cli_flags_and_one_shot_connect() {
    use quickthorn_testkit::remote_fixture::{Protocol, Server};
    let fx = Fixture::new();
    fx.write_drives_fixture();
    fx.write_smb_fixture();
    let server = Server::start(Protocol::Http);
    server.seed("/one-shot.txt", b"one shot");
    let store = fx.connections_store();
    let save = fx
        .command()
        .args([
            "connections",
            "save",
            "--nickname",
            "Cloud",
            "--kind",
            "webdav",
            "--host",
            "127.0.0.1",
            "--user",
            "alice",
            "--port",
            &server.port.to_string(),
            "--base-path",
            "/",
            "--unencrypted",
            "--bearer",
            "--store",
        ])
        .arg(&store)
        .output()
        .unwrap();
    assert!(
        save.status.success(),
        "{}",
        String::from_utf8_lossy(&save.stderr)
    );
    let connect = fx
        .command()
        .args([
            "connections",
            "connect",
            "Cloud",
            "--password",
            "fixture",
            "--store",
        ])
        .arg(&store)
        .output()
        .unwrap();
    assert!(
        connect.status.success(),
        "{}",
        String::from_utf8_lossy(&connect.stderr)
    );
    assert!(server.logins() > 0);
    assert!(!std::fs::read_to_string(&store).unwrap().contains("fixture"));
    let mut session = Session::start_with(&fx, |cmd| {
        cmd.arg("--credential").arg(fx.credential_dir());
    });
    session.exec(
        "locations.connect",
        &serde_json::json!({
            "kind":"webdav", "host":"127.0.0.1","port":server.port, "unencrypted":true,
            "username":"alice","password":"fixture","pane":"left", "store_password":false
        }),
    );
    assert!(session
        .left_names()
        .iter()
        .any(|name| name == "one-shot.txt"));
    session.finish_ok();
    assert!(!fx.credential_file().exists());
}
