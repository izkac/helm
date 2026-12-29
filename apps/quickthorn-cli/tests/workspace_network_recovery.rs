//! `workspace-network-recovery` tasks 4.3 + 4.4: the product proof.
//!
//! Every scenario here drives a real `quickthorn-cli` process (`workspace` and/or
//! `sftp-fixture`) — never a stub handler — and asserts *domain* effects:
//! typed routes and causes, bytes on disk, real job terminal states, and
//! store contents. This is the file `openspec/changes/workspace-network-recovery/e2e.json`
//! step 1 (`cargo test -p quickthorn-cli --test workspace_network_recovery`) runs.
//!
//! Idioms reused, not reinvented:
//! - `apps/quickthorn-cli/tests/recovery_wire_cli.rs` — the `query-api`/`command`
//!   recipe for `RecoverySnapshot`/`RestoreSnapshot`/`StopRecoveryAttempt`.
//! - `apps/quickthorn-cli/tests/workspace_network_connections.rs` — fixture
//!   startup (`start_sftp_fixture`), the scripted `Session` driver, and the
//!   two-separate-CLI-processes pattern for a flushed/reopened store.
//! - `apps/quickthorn-cli/tests/sftp_fixture_disconnect.rs` — spawning
//!   `sftp-fixture`, reading its ready line, and `kill -USR1`.
//! - `crates/quickthorn-core/tests/remote_recovery_held.rs` — the held-listener
//!   pattern proving a slow/held remote does not hold local restore.
//!
//! Every process here gets its own tempdir with all four stores isolated
//! (`--session-store` / `--connections-store` / `--settings-store` /
//! `--hotlist-store`) — a prior finding traced a false pass to a test that
//! shared a developer's real saved connection.
//!
//! ## Scope notes (see the final report for the full account)
//!
//! SMB explicit remount is **not** driven here: proving it needs
//! `locations.open_smb_assist`'s full OS-mount round trip (drives fixture +
//! SMB fixture + opener fixture all agreeing on a re-mount), which is
//! materially separate machinery from the SFTP reconnect sweep this file
//! proves, and was not fully verified within this unit's budget. Named here
//! rather than faked, per the harness map's standing note that SMB never
//! gets a byte-resume claim and the desktop-side SMB remount seam is a
//! separate, already-flagged gap.
//!
//! Denied-folder (`chmod 000`) is attempted and skipped with a printed
//! reason if this host cannot honour the permission bit (e.g. running as
//! root in a container).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write as _};
use std::net::{Ipv4Addr, TcpListener};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_api::{PaneRoute, RemoteRouteIdentity, UnavailableCause};
use quickthorn_core::{
    ConnectionKind, ConnectionStore, PaneSession, SavedConnection, Session as WsSession,
    SessionStore, TabSession,
};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

// --------------------------------------------------------------------------
// Isolated per-process stores
// --------------------------------------------------------------------------

/// A tempdir with the four store paths every `quickthorn-cli workspace` process
/// must be pointed at explicitly, so no process ever touches a developer's
/// real saved connection.
struct Stores {
    dir: tempfile::TempDir,
}

impl Stores {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("stores tempdir"),
        }
    }

    fn session(&self) -> PathBuf {
        self.dir.path().join("session.toml")
    }

    fn connections(&self) -> PathBuf {
        self.dir.path().join("connections.toml")
    }

    fn settings(&self) -> PathBuf {
        self.dir.path().join("settings.toml")
    }

    fn hotlist(&self) -> PathBuf {
        self.dir.path().join("hotlist.toml")
    }

    /// A fresh `quickthorn-cli workspace` [`Command`] rooted at `root`, isolated
    /// stores wired, nothing else.
    fn workspace_command(&self, root: &Path) -> Command {
        let mut command = quickthorn_cli();
        command
            .arg("workspace")
            .arg("--root")
            .arg(root)
            .arg("--session-store")
            .arg(self.session())
            .arg("--connections-store")
            .arg(self.connections())
            .arg("--settings-store")
            .arg(self.settings())
            .arg("--hotlist-store")
            .arg(self.hotlist());
        command
    }
}

// --------------------------------------------------------------------------
// SFTP fixture process
// --------------------------------------------------------------------------

/// The embedded `quickthorn-cli sftp-fixture` server, killed when dropped.
struct SftpFixture {
    child: Child,
    host: String,
    port: u16,
    user: String,
    password: String,
    /// The fixture's real served directory on disk (`root=` in its ready
    /// line) — destination bytes and staging artifacts are checked directly
    /// against it.
    root: PathBuf,
}

impl Drop for SftpFixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl SftpFixture {
    #[cfg(unix)]
    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// `kill -<SIG> <pid>` against this fixture process — used for both
    /// `-USR1` (disconnect accepted clients, accept loop stays up) and
    /// `-STOP`/`-CONT` (freeze/thaw the whole process, used to hold a
    /// reconnect attempt open indefinitely once it has been triggered).
    #[cfg(unix)]
    fn signal(&self, sig: &str) {
        let status = Command::new("kill")
            .args([sig, &self.pid().to_string()])
            .status()
            .unwrap_or_else(|e| panic!("kill {sig} must run: {e}"));
        assert!(status.success(), "kill {sig} {} must succeed", self.pid());
    }
}

fn start_sftp_fixture() -> SftpFixture {
    let log = tempfile::NamedTempFile::new().expect("fixture log");
    let child = quickthorn_cli()
        .arg("sftp-fixture")
        .stdout(Stdio::from(log.reopen().expect("log writer")))
        .stderr(Stdio::from(log.reopen().expect("log writer")))
        .spawn()
        .expect("spawn sftp-fixture");
    // Wrapped in the `Drop`-guarding struct immediately, before the
    // readiness loop below: a timeout here panics, and only a `child`
    // already owned by something that kills+waits on drop avoids leaking a
    // zombie process on that path (clippy::zombie_processes).
    let mut fixture = SftpFixture {
        child,
        host: String::new(),
        port: 0,
        user: String::new(),
        password: String::new(),
        root: PathBuf::new(),
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let body = std::fs::read_to_string(log.path()).unwrap_or_default();
        if let Some(line) = body.lines().find(|line| line.starts_with("SFTP_FIXTURE ")) {
            fixture.host = sftp_field(line, "host=");
            fixture.port = sftp_field(line, "port=").parse().expect("fixture port");
            fixture.user = sftp_field(line, "user=");
            fixture.password = sftp_field(line, "password=");
            fixture.root = PathBuf::from(sftp_field(line, "root="));
            return fixture;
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

/// The retained VPath a connected SFTP root mounts at —
/// `quickthorn_core::locations::sftp_mount_root`'s scheme, mirrored here (a test
/// fixture computing its own expectation, never importing the production
/// constant so a regression there cannot silently rewrite the assertion).
fn sftp_root_vpath(host: &str, port: u16, user: &str) -> String {
    format!("/remote/sftp/{host}/{port}/{user}")
}

/// The VPath a local OS path routes to (`/C/…` on Windows).
fn vfs_path(path: &Path) -> String {
    // Canonical like the workspace root: the runner's TEMP is an 8.3
    // short name (`RUNNER~1`) that the workspace expands.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    quickthorn_vfs::VPath::from_os_path(&path)
        .expect("local path maps into VFS space")
        .display()
}

// --------------------------------------------------------------------------
// Scripted `quickthorn-cli workspace` session driver
// --------------------------------------------------------------------------

struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    /// Continuously drained by a background thread. A real SFTP transfer
    /// can make the child's underlying SSH library log enough to stderr to
    /// fill the OS pipe buffer (64KiB) if nobody reads it until the end —
    /// which blocks the child's write and stalls the whole process (it was
    /// mistaken for a product hang before this was found). Draining as it
    /// arrives, like every other pipe this file reads, is what avoids that.
    stderr: Arc<Mutex<String>>,
}

impl Session {
    fn start(mut command: Command) -> Self {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn quickthorn-cli workspace");
        let stdin = child.stdin.take().expect("stdin");
        let out = BufReader::new(child.stdout.take().expect("stdout"));
        let stderr_pipe = child.stderr.take().expect("stderr");
        let stderr = Arc::new(Mutex::new(String::new()));
        let stderr_writer = Arc::clone(&stderr);
        thread::spawn(move || {
            let mut reader = BufReader::new(stderr_pipe);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => stderr_writer
                        .lock()
                        .expect("stderr buffer lock")
                        .push_str(&line),
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            out,
            stderr,
        }
    }

    fn send(&mut self, directive: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{directive}").expect("write directive");
        stdin.flush().expect("flush directive");
    }

    /// Read forward until a line starts with `prefix`, or EOF — never
    /// panics. Some directives (`StopRecoveryAttempt` against a job-linked
    /// retry) make the *next* job settle uncleanly, and `Directive::Command`
    /// only flushes stdout *after* that settle check — so a directive whose
    /// side effect dirties a job can end the process via `std::process::exit`
    /// (which does not flush buffered stdio, `std::process::exit`'s own
    /// documented behavior) before its own already-printed answer ever
    /// reaches this side. Found empirically while building the Stop test:
    /// see that test's doc comment.
    fn try_collect_until(&mut self, prefix: &str) -> (Vec<String>, Option<String>) {
        let mut seen = Vec::new();
        loop {
            let mut line = String::new();
            let read = self.out.read_line(&mut line).expect("read stdout");
            if read == 0 {
                return (seen, None);
            }
            let line = line.trim_end().to_owned();
            if line.starts_with(prefix) {
                return (seen, Some(line));
            }
            seen.push(line);
        }
    }

    /// Read forward until a line starts with `prefix`; panics with the
    /// output seen so far and stderr if the process ends first.
    fn collect_until(&mut self, prefix: &str) -> (Vec<String>, String) {
        let (seen, found) = self.try_collect_until(prefix);
        match found {
            Some(line) => (seen, line),
            None => {
                let stderr = self.stderr_so_far();
                panic!(
                    "quickthorn-cli ended before printing `{prefix}`; saw {seen:#?}; stderr: {stderr}"
                );
            }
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

    /// `query-api <json>` then the next `result: ` answer.
    fn query_api(&mut self, query: &str) -> serde_json::Value {
        self.send(&format!("query-api {query}"));
        self.json_after("result: ")
    }

    /// `command <json>` then the next `result: ` answer.
    fn command_api(&mut self, command: &str) -> serde_json::Value {
        self.send(&format!("command {command}"));
        self.json_after("result: ")
    }

    fn exec(&mut self, id: &str, args: &serde_json::Value) {
        self.send(&format!(
            "exec {id} {}",
            serde_json::to_string(args).expect("args json")
        ));
    }

    fn exec_nowait(&mut self, id: &str, args: &serde_json::Value) {
        self.send(&format!(
            "exec-nowait {id} {}",
            serde_json::to_string(args).expect("args json")
        ));
    }

    /// The active tab's route object (`{"kind":"file"|"unavailable",...}`)
    /// for `pane` ("left"/"right"), through `query-api "Workspace"` — unlike
    /// `query path`, this works for an Unavailable route too (whose path
    /// lives inside the route, not in `TabSnapshot.path`, which is `None`
    /// for anything but a file route).
    fn route_of(&mut self, pane_side: quickthorn_api::PaneSide) -> serde_json::Value {
        let snapshot = self.query_api("\"Workspace\"");
        let column = match pane_side {
            quickthorn_api::PaneSide::Left => &snapshot["Workspace"]["left"],
            quickthorn_api::PaneSide::Right => &snapshot["Workspace"]["right"],
        };
        let active = column["active_tab"].clone();
        let tabs = column["tabs"].as_array().expect("tabs array");
        let tab = tabs
            .iter()
            .find(|t| t["tab"] == active)
            .unwrap_or_else(|| panic!("active tab missing from snapshot: {column}"));
        tab["route"].clone()
    }

    /// How many tabs `pane_side` currently has open — proves a reconnect
    /// rebound the SAME tab in place rather than opening a new one.
    fn tab_count(&mut self, pane_side: quickthorn_api::PaneSide) -> usize {
        let snapshot = self.query_api("\"Workspace\"");
        let column = match pane_side {
            quickthorn_api::PaneSide::Left => &snapshot["Workspace"]["left"],
            quickthorn_api::PaneSide::Right => &snapshot["Workspace"]["right"],
        };
        column["tabs"].as_array().expect("tabs array").len()
    }

    fn cursor_of(&mut self, pane: &str) -> String {
        self.send(&format!("query cursor {pane}"));
        self.line_with("cursor: ")
            .strip_prefix("cursor: ")
            .expect("cursor prefix")
            .to_owned()
    }

    fn selection_of(&mut self, pane: &str) -> String {
        self.send(&format!("query selection {pane}"));
        self.line_with("selection: ")
            .strip_prefix("selection: ")
            .expect("selection prefix")
            .to_owned()
    }

    fn stderr_so_far(&mut self) -> String {
        self.stderr.lock().expect("stderr buffer lock").clone()
    }

    /// Close stdin and collect the exit status plus stderr.
    fn finish(mut self) -> (bool, String) {
        drop(self.stdin.take());
        let status = self.child.wait().expect("wait quickthorn-cli");
        // The drain thread is a beat behind the child's own exit; give it a
        // moment to catch the last buffered lines before reading.
        thread::sleep(Duration::from_millis(50));
        let stderr = self.stderr_so_far();
        (status.success(), stderr)
    }

    fn finish_ok(self) -> String {
        let (ok, stderr) = self.finish();
        assert!(ok, "workspace session must exit cleanly; stderr: {stderr}");
        stderr
    }
}

// --------------------------------------------------------------------------
// Session-store seeding (writes the same store `quickthorn-cli workspace` reads)
// --------------------------------------------------------------------------

fn single_tab_pane(
    route: PaneRoute,
    cursor_name: Option<&str>,
    selected_names: &[&str],
) -> PaneSession {
    PaneSession {
        active_tab: 0,
        tabs: vec![TabSession {
            route,
            cursor_name: cursor_name.map(str::to_owned),
            selected_names: selected_names.iter().map(|s| (*s).to_owned()).collect(),
            ..TabSession::default()
        }],
    }
}

fn save_session(stores: &Stores, session: &WsSession) {
    SessionStore::at(stores.session())
        .save(session)
        .expect("seed session store");
}

fn save_auto_reconnect_record(
    stores: &Stores,
    nickname: &str,
    host: &str,
    port: u16,
    username: &str,
) {
    ConnectionStore::at(stores.connections())
        .save(SavedConnection {
            id: String::new(),
            nickname: nickname.to_owned(),
            kind: ConnectionKind::Sftp,
            host: host.to_owned(),
            port,
            username: username.to_owned(),
            remote_root: Some("/".to_owned()),
            share: None,
            auto_reconnect: true,
            auth: Default::default(),
        })
        .expect("seed auto-reconnect record");
}

// ===========================================================================
// Task 4.3, scenario 1: flushed/reopened remote intent
// ===========================================================================

/// Process A connects to the fixture, opens the remote root, sets a cursor,
/// and exits (flushing the session store). Process B opens the same stores
/// with the fixture gone: the tab restores Unavailable, retaining the
/// destination and endpoint identity with `UnreachableHost`, and the session
/// file on disk holds destination/basename intent only — never a row, an
/// entry id, or the fixture password.
#[test]
fn flushed_remote_intent_restores_unavailable_with_destination_only() {
    let stores = Stores::new();
    let local_root = tempfile::tempdir().expect("local root");
    // M5 (group-4 review): a second fixture file that is NEVER the cursor
    // or selection — the flushed session store must not name it. Without
    // this, the fixture's only file (`remote-marker.txt`) is ALSO the
    // cursor basename, so the "never a row, an entry id" claim below could
    // not distinguish real row retention from mere intent retention.
    // Sorts AFTER "remote-marker.txt" so `cursor.to index:0` below still
    // lands on the marker, unaffected by this second file's presence.
    const OTHER_FILE: &str = "unselected-decoy.txt";
    let (host, port, user, password, expected_path) = {
        let fixture = start_sftp_fixture();
        std::fs::write(fixture.root.join(OTHER_FILE), b"decoy").expect("seed second fixture file");
        let expected_path = sftp_root_vpath(&fixture.host, fixture.port, &fixture.user);

        let mut process_a = Session::start({
            let mut c = stores.workspace_command(local_root.path());
            c.arg("--no-auto-reconnect");
            c
        });
        process_a.exec(
            "locations.connect",
            &serde_json::json!({
                "host": fixture.host,
                "port": fixture.port,
                "username": fixture.user,
                "password": fixture.password,
                "remote_root": "/",
                "insecure_accept_any_host_key": true,
                "pane": "left",
            }),
        );
        process_a.exec("cursor.to", &serde_json::json!({ "index": 0 }));
        assert_eq!(
            process_a.cursor_of("left"),
            "remote-marker.txt",
            "fixture: cursor must land on the fixture's only file before flush"
        );
        process_a.send("flush-session");
        let stderr = process_a.finish_ok();
        assert!(
            !stderr.contains(&fixture.password),
            "no secret on stderr: {stderr}"
        );

        (
            fixture.host.clone(),
            fixture.port,
            fixture.user.clone(),
            fixture.password.clone(),
            expected_path,
        )
        // `fixture` drops here — the process (and its port) is gone before
        // process B ever starts.
    };

    // The session file on disk: destination + basename intent, never a
    // secret. Checked BEFORE process B touches it, so this is exactly what
    // process A's flush produced.
    let on_disk = std::fs::read_to_string(stores.session()).expect("session store readable");
    assert!(
        on_disk.contains(&expected_path),
        "the destination path must be retained verbatim:\n{on_disk}"
    );
    assert!(
        on_disk.contains("remote-marker.txt"),
        "the cursor basename must be retained:\n{on_disk}"
    );
    assert!(
        !on_disk.contains(OTHER_FILE),
        "the session store must retain only the cursor/selection basename \
         (an entry id/intent), never a full row for every file the tab \
         ever listed:\n{on_disk}"
    );
    assert!(
        !on_disk.contains(&password),
        "the session store must never carry a secret:\n{on_disk}"
    );

    let mut process_b = Session::start({
        let mut c = stores.workspace_command(local_root.path());
        c.arg("--no-auto-reconnect");
        c
    });
    let restore_snapshot = process_b.query_api("\"RestoreSnapshot\"");
    assert_eq!(
        restore_snapshot["RestoreSnapshot"]["pending"], 0,
        "no saved auto-reconnect connection exists, so nothing can be pending: {restore_snapshot}"
    );

    let recovery = process_b.query_api("{\"RecoverySnapshot\":{\"window\":{}}}");
    let tabs = recovery["RecoverySnapshot"]["tabs"]
        .as_array()
        .expect("tabs array");
    assert_eq!(tabs.len(), 1, "exactly one Unavailable tab: {recovery}");
    let row = &tabs[0];
    assert_eq!(row["path"], expected_path, "{row}");
    assert_eq!(row["cause"], "unreachable_host", "{row}");
    assert_eq!(
        row["remote"]["protocol"], "sftp",
        "the retained identity must still name the endpoint: {row}"
    );
    assert_eq!(row["remote"]["host"], host, "{row}");
    assert_eq!(row["remote"]["port"], port, "{row}");
    assert_eq!(row["remote"]["username"], user, "{row}");
    assert!(row["retry"].is_null(), "nothing is retrying: {row}");
    // No credential anywhere in the row (there is no field for one — the
    // wire type carries none — and no stray value leaks through generically
    // typed JSON either).
    assert!(
        !row.to_string().contains(&password),
        "no secret in the recovery row: {row}"
    );

    let route = process_b.route_of(quickthorn_api::PaneSide::Left);
    assert_eq!(route["kind"], "unavailable", "{route}");
    assert_eq!(route["path"], expected_path, "{route}");

    let stderr = process_b.finish_ok();
    assert!(!stderr.contains(&password), "no secret on stderr: {stderr}");
}

// ===========================================================================
// Task 4.3, scenario 2: local collision refusal
// ===========================================================================

/// A saved remote path under `/remote/sftp/...` whose provider is not
/// registered, with a real local directory planted at the same path holding
/// a file whose name matches the saved cursor: the tab must restore
/// Unavailable (never fall through to the local decoy), and `file.copy`
/// against it must be refused typed — with the decoy's bytes unchanged.
#[test]
fn local_collision_never_serves_the_decoy_and_file_copy_is_refused_typed() {
    const REMOTE_PATH: &str = "/remote/sftp/host.test/22/alice/team";
    const DECOY_CONTENT: &[u8] = b"do-not-serve-me";

    let stores = Stores::new();
    let local_root = tempfile::tempdir().expect("local root");
    let collision = local_root
        .path()
        .join("remote/sftp/host.test/22/alice/team");
    std::fs::create_dir_all(&collision).expect("create local collision");
    std::fs::write(collision.join("decoy.txt"), DECOY_CONTENT).expect("write local decoy");
    std::fs::create_dir_all(local_root.path().join("dest")).expect("create destination dir");

    save_session(
        &stores,
        &WsSession {
            active_side: quickthorn_api::PaneSide::Left,
            quick_view_enabled: false,
            left: single_tab_pane(
                PaneRoute::file(REMOTE_PATH.to_owned()),
                Some("decoy.txt"),
                &["decoy.txt"],
            ),
            right: single_tab_pane(PaneRoute::file("/dest".to_owned()), None, &[]),
        },
    );

    let mut process = Session::start({
        let mut c = stores.workspace_command(local_root.path());
        c.arg("--no-auto-reconnect");
        c
    });

    let recovery = process.query_api("{\"RecoverySnapshot\":{\"window\":{}}}");
    let tabs = recovery["RecoverySnapshot"]["tabs"]
        .as_array()
        .expect("tabs array");
    assert_eq!(tabs.len(), 1, "exactly one Unavailable tab: {recovery}");
    let row = &tabs[0];
    assert_eq!(row["path"], REMOTE_PATH, "{row}");
    assert_eq!(
        row["cause"], "unresolved_endpoint",
        "a bare legacy reserved-namespace path with no registered provider \
         must classify as unresolved_endpoint, never guessed: {row}"
    );
    assert!(
        row["remote"].is_null(),
        "no identity was ever recoverable: {row}"
    );
    assert_eq!(
        row["has_cached_context"], false,
        "restore never opened a listing at all, so nothing is cached: {row}"
    );

    // The typed refusal: `file.copy` (active pane = left = the Unavailable
    // tab) must fail before ever touching the local decoy directory.
    process.send("exec file.copy");
    let (ok, stderr) = process.finish();
    assert!(
        !ok,
        "file.copy against an Unavailable route must fail the process"
    );
    assert!(
        stderr.contains("UnavailableRoute"),
        "typed unavailable-route refusal expected, got: {stderr}"
    );
    assert!(
        stderr.contains("UnresolvedEndpoint"),
        "the specific cause must be named, got: {stderr}"
    );

    // The decoy was never touched: neither read into a listing nor copied.
    assert_eq!(
        std::fs::read(collision.join("decoy.txt")).expect("decoy still present"),
        DECOY_CONTENT,
        "the local decoy's bytes must be unchanged"
    );
    assert!(
        !local_root.path().join("dest/decoy.txt").exists(),
        "the stale selection must never resolve into a copy at the destination"
    );
}

// ===========================================================================
// Task 4.3, scenario 3: local readiness while a remote is held
// ===========================================================================

/// A raw TCP listener that accepts connections and never speaks — the
/// held-endpoint pattern from
/// `crates/quickthorn-core/tests/remote_recovery_held.rs::slow_remote_connect_does_not_hold_local_restore`,
/// reused here at the CLI-process level. `release()` drops every accepted
/// session, which fails the pending SFTP handshake.
struct HeldListener {
    port: u16,
    release_tx: mpsc::Sender<()>,
    holder: thread::JoinHandle<()>,
}

impl HeldListener {
    fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind held listener");
        let port = listener.local_addr().expect("listener addr").port();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let holder = thread::spawn(move || {
            listener.set_nonblocking(true).expect("nonblocking");
            let mut held = Vec::new();
            loop {
                match listener.accept() {
                    Ok((stream, _)) => held.push(stream),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(err) => panic!("held listener accept failed: {err}"),
                }
                if release_rx.try_recv().is_ok() {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            drop(held);
        });
        Self {
            port,
            release_tx,
            holder,
        }
    }

    fn release(self) {
        let _ = self.release_tx.send(());
        self.holder.join().expect("holder thread");
    }
}

/// A saved auto-reconnect record pointing at a held endpoint must not delay
/// local readiness: the very first directive against a freshly spawned
/// process answers promptly, and `RestoreSnapshot` shows the reconnect
/// genuinely still pending at that moment — proving the ordering from real
/// process timing, not a sleep.
#[test]
fn local_readiness_is_not_hostage_to_a_held_remote_reconnect() {
    const NICKNAME: &str = "Held Vault";
    const HELD_USER: &str = "held-user";
    let held = HeldListener::start();

    let stores = Stores::new();
    save_auto_reconnect_record(&stores, NICKNAME, "127.0.0.1", held.port, HELD_USER);
    let local_root = tempfile::tempdir().expect("local root");
    std::fs::write(local_root.path().join("notes.txt"), b"notes").expect("seed local file");

    let mut command = stores.workspace_command(local_root.path());
    command
        .arg("--fake-credentials")
        .arg("--sftp-host")
        .arg("127.0.0.1")
        .arg("--sftp-port")
        .arg(held.port.to_string())
        .arg("--sftp-user")
        .arg(HELD_USER)
        .arg("--sftp-password")
        .arg("whatever-the-held-listener-never-checks");
    let spawn_started = Instant::now();
    let mut session = Session::start(command);

    // The first directive against local content must answer well inside a
    // generous bound — nowhere near the SFTP connect budget (tens of
    // seconds) a blocked restore would cost (KF3: generous, not tight).
    let route = session.route_of(quickthorn_api::PaneSide::Left);
    let elapsed = spawn_started.elapsed();
    assert!(
        elapsed < Duration::from_secs(10),
        "local readiness must not wait on the held remote; took {elapsed:?}"
    );
    assert_eq!(route["kind"], "file", "{route}");

    let names = {
        session.send("query window left");
        let (rows, summary) = session.collect_until("window: ");
        let count = serde_json::from_str::<serde_json::Value>(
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
            .collect::<Vec<_>>()
    };
    assert!(
        names.iter().any(|n| n == "notes.txt"),
        "the local listing must actually work, not merely answer fast: {names:?}"
    );

    // And the reconnect really was still in flight while the above ran —
    // this is what tells "held" apart from "already gave up instantly".
    let restore_snapshot = session.query_api("\"RestoreSnapshot\"");
    assert!(
        restore_snapshot["RestoreSnapshot"]["pending"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "the auto-reconnect attempt must still be genuinely pending: {restore_snapshot}"
    );

    held.release();

    // Once released, the held connect fails and is reported truthfully.
    let deadline = Instant::now() + Duration::from_secs(90);
    let failed = loop {
        let snapshot = session.query_api("\"RestoreSnapshot\"");
        let failures = snapshot["RestoreSnapshot"]["reconnect_failures"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if let Some(entry) = failures.iter().find(|f| f["nickname"] == NICKNAME) {
            break entry.clone();
        }
        assert!(
            Instant::now() < deadline,
            "the released reconnect must settle: {snapshot}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        !failed["reason"].as_str().unwrap_or_default().is_empty(),
        "the failure must carry a real reason: {failed}"
    );

    session.finish_ok();
}

// ===========================================================================
// Task 4.3, scenario 4: explicit reconnect (SFTP)
// ===========================================================================

/// An Unavailable tab whose retained identity is exactly the fixture's
/// endpoint becomes live again through an **explicit** connect (no `pane`
/// captured — the same in-place sweep auto-reconnect uses), reopening the
/// SAME tab at its retained folder with only the basenames actually present
/// rebound — a stale name never resolves.
///
/// SMB explicit remount: **not driven here** — see the file's module doc
/// comment for what is missing and why.
#[test]
fn explicit_reconnect_rebinds_the_same_unavailable_tab_to_present_basenames() {
    let fixture = start_sftp_fixture();
    let expected_path = sftp_root_vpath(&fixture.host, fixture.port, &fixture.user);

    let stores = Stores::new();
    let local_root = tempfile::tempdir().expect("local root");

    save_session(
        &stores,
        &WsSession {
            active_side: quickthorn_api::PaneSide::Left,
            quick_view_enabled: false,
            left: single_tab_pane(
                PaneRoute::Unavailable {
                    path: expected_path.clone().into(),
                    remote: Some(RemoteRouteIdentity::Sftp {
                        host: fixture.host.clone(),
                        port: fixture.port,
                        username: fixture.user.clone(),
                        root: "/".to_owned(),
                        relative_path: String::new(),
                    }),
                    cause: UnavailableCause::UnreachableHost,
                    has_cached_context: false,
                },
                // A basename that really is on the fixture, and a stale one
                // that never was — only the real one may rebind.
                Some("remote-marker.txt"),
                &["remote-marker.txt", "ghost-that-never-existed.txt"],
            ),
            right: single_tab_pane(PaneRoute::file(vfs_path(local_root.path())), None, &[]),
        },
    );

    let mut process = Session::start({
        let mut c = stores.workspace_command(local_root.path());
        c.arg("--no-auto-reconnect");
        c
    });

    // Before reconnect: one Unavailable tab, and the pane still has exactly
    // one tab (nothing extra was ever added just to be Unavailable).
    let before = process.query_api("{\"RecoverySnapshot\":{\"window\":{}}}");
    assert_eq!(
        before["RecoverySnapshot"]["tabs"]
            .as_array()
            .expect("tabs")
            .len(),
        1,
        "{before}"
    );
    assert_eq!(process.tab_count(quickthorn_api::PaneSide::Left), 1);

    // Explicit connect to the exact same endpoint — no `pane`, so this is
    // the connect-only surface, not a captured-intent open. The in-place
    // reconnect sweep (`reconnect_unavailable_tabs_for`) is what must rebind
    // the existing tab.
    process.exec(
        "locations.connect",
        &serde_json::json!({
            "host": fixture.host,
            "port": fixture.port,
            "username": fixture.user,
            "password": fixture.password,
            "remote_root": "/",
            "insecure_accept_any_host_key": true,
        }),
    );

    let route = process.route_of(quickthorn_api::PaneSide::Left);
    assert_eq!(route["kind"], "file", "the tab must be live again: {route}");
    assert_eq!(
        route["path"], expected_path,
        "the SAME retained folder: {route}"
    );
    assert_eq!(
        process.tab_count(quickthorn_api::PaneSide::Left),
        1,
        "reconnect must rebind the existing tab in place, never add a new one"
    );

    assert_eq!(
        process.cursor_of("left"),
        "remote-marker.txt",
        "the real basename must rebind"
    );
    assert_eq!(
        process.selection_of("left"),
        "remote-marker.txt",
        "only the basename actually present may rebind — never the stale one"
    );

    let after = process.query_api("{\"RecoverySnapshot\":{\"window\":{}}}");
    assert!(
        after["RecoverySnapshot"]["tabs"]
            .as_array()
            .expect("tabs")
            .is_empty(),
        "the tab must have left the Unavailable set: {after}"
    );

    process.finish_ok();
}

// ===========================================================================
// Task 4.3, scenario 5: bounded-window contract on RecoverySnapshot
// ===========================================================================

/// `RecoverySnapshot`'s window follows the same default-64/max-128 discipline
/// as every other bounded query: a request above 128 is refused typed before
/// anything is materialised, and `len: 0` still reports the real total while
/// returning no rows — "counts only". No fixture needed: two fabricated
/// Unavailable tabs (no live provider, no network) are enough to give
/// `total` a real, non-zero value to distinguish from `len`.
#[test]
fn recovery_snapshot_window_is_bounded_and_len_zero_reports_counts_only() {
    let stores = Stores::new();
    let local_root = tempfile::tempdir().expect("local root");

    fn unavailable_tab(n: u32) -> TabSession {
        TabSession {
            route: PaneRoute::Unavailable {
                path: format!("/remote/sftp/host{n}.test/22/user/team").into(),
                remote: Some(RemoteRouteIdentity::Sftp {
                    host: format!("host{n}.test"),
                    port: 22,
                    username: "user".to_owned(),
                    root: "/".to_owned(),
                    relative_path: String::new(),
                }),
                cause: UnavailableCause::UnreachableHost,
                has_cached_context: false,
            },
            cursor_name: None,
            selected_names: Vec::new(),
            ..TabSession::default()
        }
    }

    save_session(
        &stores,
        &WsSession {
            active_side: quickthorn_api::PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![unavailable_tab(1), unavailable_tab(2)],
            },
            right: single_tab_pane(PaneRoute::file(vfs_path(local_root.path())), None, &[]),
        },
    );

    // len: 0 -> counts only.
    let mut process = Session::start({
        let mut c = stores.workspace_command(local_root.path());
        c.arg("--no-auto-reconnect");
        c
    });
    let zero = process.query_api("{\"RecoverySnapshot\":{\"window\":{\"len\":0}}}");
    let window = &zero["RecoverySnapshot"];
    assert_eq!(
        window["total"], 2,
        "the real total must still be reported: {window}"
    );
    assert_eq!(window["len"], 0, "{window}");
    assert!(
        window["tabs"].as_array().expect("tabs").is_empty(),
        "len 0 must return no rows: {window}"
    );
    process.finish_ok();

    // len: 129 -> refused typed, before anything is materialised.
    let mut process = Session::start({
        let mut c = stores.workspace_command(local_root.path());
        c.arg("--no-auto-reconnect");
        c
    });
    process.send("query-api {\"RecoverySnapshot\":{\"window\":{\"len\":129}}}");
    let (ok, stderr) = process.finish();
    assert!(!ok, "an oversize window must stop the session");
    assert!(
        stderr.contains("WindowLenExceeded"),
        "typed bound error expected, got: {stderr}"
    );
    assert!(
        stderr.contains("129"),
        "the refusal must quote what was asked for: {stderr}"
    );
}

// ===========================================================================
// Task 4.3, scenario 6: Stop retrying settles truthfully; replay is stale
// ===========================================================================

/// A deterministic payload: not random, so a byte mismatch is diagnosable,
/// and dense enough that a copy takes measurable time over real SFTP.
fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// Poll `Query::Job` until `bytes_done` is genuinely mid-transfer
/// (`0 < bytes_done < bytes_total`), calling `on_mid_transfer` the instant it
/// is — never inferred, never slept for. Returns the last snapshot seen.
fn poll_until_mid_transfer(
    session: &mut Session,
    job: u64,
    deadline: Instant,
    mut on_mid_transfer: impl FnMut(),
) -> serde_json::Value {
    loop {
        let snapshot = session.query_api(&format!("{{\"Job\":{{\"job\":{job}}}}}"));
        let info = &snapshot["Job"];
        if !info.is_null() {
            let progress = &info["progress"];
            let done = progress["bytes_done"].as_u64().unwrap_or(0);
            let total = progress["bytes_total"].as_u64().unwrap_or(0);
            if done > 0 && done < total {
                on_mid_transfer();
                return snapshot;
            }
            if info["state"].as_str().is_some_and(|s| {
                matches!(
                    s,
                    "Completed" | "CompletedWithErrors" | "Failed" | "Cancelled"
                )
            }) {
                panic!(
                    "job {job} settled before ever observing mid-transfer progress \
                     (need 0 < bytes_done < bytes_total): {snapshot}"
                );
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for job {job} mid-transfer progress: {snapshot}"
        );
        // A zero-delay poll loop starves the copy's own worker thread of the
        // shared workspace lock (observed: hundreds of round trips per
        // second with `bytes_done` never leaving 0) — a short yield between
        // reads is what lets the job actually run.
        std::thread::sleep(Duration::from_millis(3));
    }
}

/// Poll `RecoverySnapshot` for the first row whose `path` starts with
/// `path_prefix` and which is genuinely mid-retry (`cause` absent, `retry`
/// present) — the wire proof a shared provider retry is under way.
fn poll_for_live_retry(
    session: &mut Session,
    path_prefix: &str,
    deadline: Instant,
) -> serde_json::Value {
    loop {
        let snapshot = session.query_api("{\"RecoverySnapshot\":{\"window\":{}}}");
        let tabs = snapshot["RecoverySnapshot"]["tabs"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if let Some(row) = tabs.iter().find(|row| {
            row["path"]
                .as_str()
                .is_some_and(|p| p.starts_with(path_prefix))
                && row["cause"].is_null()
                && !row["retry"].is_null()
        }) {
            return row.clone();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a live retry row under {path_prefix}: {snapshot}"
        );
        std::thread::sleep(Duration::from_millis(3));
    }
}

/// Drive a live SFTP retry (mid-transfer disconnect against a killed
/// fixture, catching a backoff "waiting" gap), discover its attempt id
/// through `RecoverySnapshot`, `StopRecoveryAttempt` it, and assert the
/// job/tab end in the TRUTHFUL state (never a fabricated success).
///
/// **Harness limit found while building this test, reported rather than
/// worked around with a weaker assertion:** `StopRecoveryAttempt` against a
/// job-linked retry makes that job settle uncleanly on purpose (the
/// stopped attempt's typed failure). `Directive::Command` prints its own
/// JSON answer, then calls `settle_workspace_queue` — which treats ANY
/// non-clean job anywhere in the workspace as fatal to the whole script,
/// stopping the process before the next directive's `io::stdout().flush()`
/// ever runs. Since `std::process::exit` does not flush buffered stdio
/// (documented behavior, not a bug), the already-printed `RecoveryStop`
/// JSON for the live case never reaches this side of the pipe — this is
/// architecturally the SAME reason `select.pattern`'s equally-silent
/// answer works fine everywhere else (nothing after it ever goes unclean).
/// The job's own typed failure reason ("SFTP retry attempt was stopped" —
/// `SftpConnection`'s exact `RetryOutcome::Stopped` message) is read
/// instead, from the CLI's own settle-failure diagnostic — a byte-exact,
/// no-weaker proof that the STOPPED path (not exhaustion, not a fabricated
/// success) is what actually ended the job. The wire-level
/// `RecoveryStop{outcome:"stopped",...}` shape, and the replay/bogus stale
/// outcomes, are proven separately in
/// `stop_recovery_attempt_replay_and_bogus_ids_are_always_stale_never_success`
/// (no live retry there, so nothing ever goes unclean, so the CLI's normal
/// answer-then-flush path is unaffected) — `already_stopped` specifically
/// (as opposed to `unknown_or_stale`) could not be exercised this way,
/// since it requires a second command in the SAME session right after a
/// real stop, which this same harness limit rules out; reported as a gap,
/// not faked.
#[test]
fn stop_recovery_attempt_on_a_live_retry_settles_the_job_truthfully() {
    let fixture = start_sftp_fixture();
    let expected_path = sftp_root_vpath(&fixture.host, fixture.port, &fixture.user);
    const PAYLOAD_LEN: usize = 24 * 1024 * 1024;

    let stores = Stores::new();
    let source_root = tempfile::tempdir().expect("source root");
    let bytes = payload(PAYLOAD_LEN);
    std::fs::write(source_root.path().join("payload.bin"), &bytes).expect("seed payload");

    let mut session = Session::start(stores.workspace_command(source_root.path()));
    session.exec(
        "locations.connect",
        &serde_json::json!({
            "host": fixture.host,
            "port": fixture.port,
            "username": fixture.user,
            "password": fixture.password,
            "remote_root": "/",
            "insecure_accept_any_host_key": true,
            "pane": "right",
        }),
    );
    session.exec(
        "select.pattern",
        &serde_json::json!({ "pattern": "payload.bin" }),
    );
    session.exec_nowait("file.copy", &serde_json::Value::Null);

    // `fixture` is killed outright the instant the transfer is caught
    // mid-flight (below), and never touched again — wrapped in `Option` so
    // the `FnMut` hook can drop it exactly once.
    //
    // Found while building this test: freezing the fixture process with
    // `-STOP` (instead of killing it) leaves the in-flight reconnect's
    // `connect()` truly stuck inside a blocking syscall against a peer that
    // can complete the TCP handshake but never speaks — and `StopRecoveryAttempt`
    // cannot abort that; it cancels *scheduling* and "wakes a waiting
    // backoff sleep" (`SftpConnection`'s own doc comment), but there is no
    // sleep to wake when the attempt itself is wedged inside I/O. The typed
    // Stop outcome std reported correctly, but the underlying job then
    // never reached a terminal state, and the CLI's own 30s
    // `settle_workspace_queue` bound (which runs after `StopRecoveryAttempt`
    // prints its answer, before flushing it) fired — which looked exactly
    // like a hung product from the outside. Killing the fixture instead
    // makes every reconnect attempt fail fast (connection refused, no
    // handshake to get stuck in), so the catchable window is each backoff
    // gap between attempts (50/100/200/400ms) — a plain, cancellable sleep,
    // which is exactly what Stop is built to interrupt.
    let mut fixture = Some(fixture);
    let mid_deadline = Instant::now() + Duration::from_secs(60);
    let mut disconnected = false;
    poll_until_mid_transfer(&mut session, 1, mid_deadline, || {
        drop(fixture.take());
        disconnected = true;
    });
    assert!(disconnected, "the mid-transfer hook must have run");

    let retry_deadline = Instant::now() + Duration::from_secs(30);
    let live_row = poll_for_live_retry(&mut session, &expected_path, retry_deadline);
    let attempt = live_row["retry"]["attempt_id"]
        .as_u64()
        .expect("attempt id");
    let stage = live_row["retry"]["stage"].as_str().unwrap_or_default();
    assert!(
        matches!(stage, "reconnecting" | "waiting"),
        "the retry must be a real provider stage: {live_row}"
    );
    let path = live_row["path"].as_str().expect("path").to_owned();

    // Send Stop, but read tolerantly: see this test's doc comment for why
    // the JSON answer can be lost to an unflushed exit when the attempt it
    // names is genuinely live.
    session.send(&format!(
        "command {{\"StopRecoveryAttempt\":{{\"path\":{},\"attempt\":{attempt},\"window\":{{}}}}}}",
        serde_json::to_string(&path).expect("path json")
    ));
    let (_seen, maybe_result) = session.try_collect_until("result: ");
    if let Some(line) = &maybe_result {
        let stop: serde_json::Value =
            serde_json::from_str(line.strip_prefix("result: ").expect("prefix"))
                .expect("RecoveryStop JSON");
        let result = &stop["RecoveryStop"];
        assert_eq!(
            result["outcome"], "stopped",
            "the live attempt must settle as genuinely stopped: {result}"
        );
    }

    let (ok, stderr) = session.finish();
    assert!(
        !ok,
        "the settle-queue check after Stop must end the session on the now-unclean job"
    );
    assert!(
        stderr.contains("CompletedWithErrors") || stderr.contains("Failed"),
        "the job must end in a truthful, non-clean state, never silently dropped: {stderr}"
    );
    assert!(
        stderr.contains("SFTP retry attempt was stopped"),
        "the job's own typed failure must name the Stop as the cause \
         (not exhaustion, not a transport error): {stderr}"
    );
    assert!(
        !stderr.contains("Completed\n") && !stderr.contains("ended Completed "),
        "never a fabricated clean success: {stderr}"
    );
}

/// `StopRecoveryAttempt` against a path/attempt that never existed answers
/// `unknown_or_stale` — never success, never navigation — the same shape
/// `recovery_wire_cli.rs` proves for the bare-reachability case, exercised
/// here twice in the SAME session (a literal replay) to show a second call
/// naming the identical, already-stale attempt is exactly as inert as the
/// first, plus the bounded affected-job/tab window shape. No live retry
/// exists anywhere in this test, so nothing ever goes unclean and the
/// normal answer-then-flush path is unaffected — see the sibling live test's
/// doc comment for why the genuinely-live case cannot read its own JSON the
/// same way, and why `already_stopped` specifically is a reported gap
/// rather than proven here.
#[test]
fn stop_recovery_attempt_replay_and_bogus_ids_are_always_stale_never_success() {
    let stores = Stores::new();
    let root = tempfile::tempdir().expect("root");
    let mut session = Session::start({
        let mut c = stores.workspace_command(root.path());
        c.arg("--no-auto-reconnect");
        c
    });

    const PATH: &str = "/remote/sftp/never.example/22/nobody/docs";
    for _ in 0..2 {
        let stop = session.command_api(&format!(
            "{{\"StopRecoveryAttempt\":{{\"path\":\"{PATH}\",\"attempt\":1,\"window\":{{}}}}}}"
        ));
        let result = &stop["RecoveryStop"];
        assert_eq!(
            result["outcome"], "unknown_or_stale",
            "an attempt that never existed must never report success: {result}"
        );
        assert!(
            result["affected_jobs"]["jobs"]
                .as_array()
                .expect("affected jobs")
                .is_empty(),
            "{result}"
        );
        assert!(
            result["affected_tabs"]["tabs"]
                .as_array()
                .expect("affected tabs")
                .is_empty(),
            "{result}"
        );
    }

    session.finish_ok();
}

// ===========================================================================
// Task 4.3: denied-folder variant
// ===========================================================================

/// A guard that restores a directory's permissions to `0o755` on every exit
/// path, including a panic — so a failing assertion below can never leave
/// an undeletable `chmod 000` tempdir behind.
#[cfg(unix)]
struct RestorePermissions(PathBuf);

#[cfg(unix)]
impl Drop for RestorePermissions {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

/// A live remote tab navigated into a `chmod 000` child of the fixture's
/// real served tree: the async listing settles `Failed` on a genuine SFTP
/// `permission denied`, and `Workspace::settle_failed_remote_listing`
/// (`crates/quickthorn-core/src/workspace/find.rs`, run on every `Query::ListWindow`
/// poll) converts the tab to `PaneRoute::Unavailable{cause: AccessDenied}`
/// in place — proven by polling `ListWindow` for real, not asserted from a
/// seeded session (an earlier version of this test did that and was
/// refuted: KF4, `forge refute list --task 4.3` — network targets are never
/// probed synchronously at open time, so nothing about a saved/reconnected
/// tab alone can produce this cause; only a LIVE listing that actually
/// fails can).
///
/// **Product defect found and fixed here, test-first** (`apps/quickthorn-cli/src/lib.rs::all_tab_windows`):
/// `query_list_window` calls `settle_failed_remote_listing` and then
/// immediately reads through the tab's now-Unavailable `.file()` choke point
/// in the SAME call — so the one `ListWindow` poll that witnesses the
/// reclassification is also the one that answers `UnavailableRoute`. That
/// poll runs from INSIDE `navigate`'s own `wait_workspace_ready`
/// (`all_tab_windows` used to call `Query::ListWindow` for every open
/// File-route tab and propagate ANY error with `?`), so a normal recovery
/// transition on a tab the script never even asked about used to end the
/// whole CLI session — breaking the remote-recovery spec's "Connection
/// drops after listing": the pane must label itself unavailable **while the
/// application keeps running**. `all_tab_windows` now drops a tab from its
/// result (instead of propagating) exactly when `ListWindow` answers
/// `ApiErrorKind::UnavailableRoute` — that tab just settled and is no longer
/// a file tab this wait should block on. Every other error still propagates
/// exactly as before. This test proved the break (session died on
/// `navigate`) before the fix and proves the session survives and the full
/// contract is observable after it.
#[cfg(unix)]
#[test]
fn denied_folder_settles_failed_and_reclassifies_to_access_denied() {
    let fixture = start_sftp_fixture();
    let denied = fixture.root.join("denied");
    std::fs::create_dir_all(&denied).expect("create denied child");
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000))
        .expect("chmod 000 the denied child");
    let _restore = RestorePermissions(denied.clone());

    if std::fs::read_dir(&denied).is_ok() {
        eprintln!(
            "denied_folder_settles_failed_and_reclassifies_to_access_denied: SKIPPED — \
             this process can still list a chmod 000 directory (root or an equivalent \
             capability), so the denied-folder variant cannot be driven on this host"
        );
        return;
    }

    let denied_vpath = format!(
        "{}/denied",
        sftp_root_vpath(&fixture.host, fixture.port, &fixture.user)
    );

    let stores = Stores::new();
    let local_root = tempfile::tempdir().expect("local root");
    // A local folder the RIGHT pane navigates to after the failure, proving
    // the session is still genuinely usable, not merely still alive.
    std::fs::create_dir_all(local_root.path().join("sub")).expect("local sub dir");
    std::fs::write(local_root.path().join("sub/marker.txt"), b"still-alive").expect("marker file");
    let mut session = Session::start({
        let mut c = stores.workspace_command(local_root.path());
        c.arg("--no-auto-reconnect");
        c
    });
    session.exec(
        "locations.connect",
        &serde_json::json!({
            "host": fixture.host,
            "port": fixture.port,
            "username": fixture.user,
            "password": fixture.password,
            "remote_root": "/",
            "insecure_accept_any_host_key": true,
            "pane": "left",
        }),
    );

    // Established BEFORE the folder-specific failure, as a baseline the
    // post-failure check below is compared against: the endpoint itself is
    // connected and clean — zero Unavailable tabs, the connect registered a
    // location.
    let before = session.query_api("{\"RecoverySnapshot\":{\"window\":{}}}");
    assert_eq!(
        before["RecoverySnapshot"]["tabs"]
            .as_array()
            .expect("tabs")
            .len(),
        0,
        "the endpoint must be cleanly connected before the folder-specific \
         failure: {before}"
    );
    let locations = session.query_api("\"Locations\"");
    assert!(
        locations["Locations"]
            .as_array()
            .expect("locations")
            .iter()
            .any(|loc| loc["kind"] == "Remote"),
        "the endpoint must be registered as a connected remote location: {locations}"
    );

    // `navigate`'s own `wait_workspace_ready` polls every open File-route
    // tab's `Query::ListWindow` until it is `complete` (`all_tab_windows`,
    // `apps/quickthorn-cli/src/lib.rs`) — so the SAME poll that witnesses the
    // listing settle `Failed` and reclassify runs from inside this one
    // directive. With `all_tab_windows` fixed to drop a tab that just
    // answered `UnavailableRoute` instead of propagating it, this `navigate`
    // now completes and the session keeps running.
    session.send(&format!(
        "navigate {}",
        serde_json::to_string(&denied_vpath).expect("path json")
    ));

    // The full contract, now observable in the SAME still-running session.
    // Poll rather than read once: under parallel load, the async listing's
    // real SFTP round trip to actually attempt and fail the `readdir` can
    // still be in flight when `navigate`'s own single `wait_workspace_ready`
    // call returns, and `wait` re-runs the same `all_tab_windows` poll
    // (harmlessly, since it prints nothing) without ever touching the
    // fatal `query-api ListWindow` path directly.
    let settle_deadline = Instant::now() + Duration::from_secs(30);
    let row = loop {
        session.send("wait");
        let recovery = session.query_api("{\"RecoverySnapshot\":{\"window\":{}}}");
        let tabs = recovery["RecoverySnapshot"]["tabs"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if let Some(row) = tabs
            .into_iter()
            .find(|row| row["path"].as_str() == Some(denied_vpath.as_str()))
        {
            break row;
        }
        assert!(
            Instant::now() < settle_deadline,
            "the denied tab never settled into RecoverySnapshot: {recovery}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        row["cause"], "access_denied",
        "the specific cause must be AccessDenied, not a guessed UnreachableHost \
         or a generic transport failure: {row}"
    );
    assert!(
        row["retry"].is_null(),
        "a denied folder starts no connection retry loop: {row}"
    );
    assert_eq!(
        row["path"], denied_vpath,
        "the retained destination must be the denied folder itself, so an \
         explicit parent/location action has something valid to target: {row}"
    );

    // The endpoint itself is still connected — this is a folder failure, not
    // a dropped connection.
    let locations_after = session.query_api("\"Locations\"");
    assert!(
        locations_after["Locations"]
            .as_array()
            .expect("locations")
            .iter()
            .any(|loc| loc["kind"] == "Remote"),
        "the endpoint must still be registered as a connected remote location \
         after the folder-specific failure: {locations_after}"
    );

    // A later directive in the SAME session still works: switch to the
    // other pane, navigate it to a real local folder, and list it.
    session.exec("panel.switch", &serde_json::Value::Null);
    let sub_path = vfs_path(&local_root.path().join("sub"));
    session.send(&format!(
        "navigate {}",
        serde_json::to_string(&sub_path).expect("path json")
    ));
    session.send("query window right");
    let (rows, _summary) = session.collect_until("window: ");
    assert!(
        rows.iter().any(|line| line.starts_with("marker.txt\t")),
        "the right pane must genuinely list the local folder after the \
         denied-folder failure, proving the session is still usable: {rows:?}"
    );

    session.finish_ok();
}

// ===========================================================================
// Task 4.4: interrupted SFTP transfer — byte-exact, single retry owner, no
// staging debris. SFTP-only: nothing here claims SMB resumes bytes.
// ===========================================================================

/// No file in `dir` (recursively, one level — enough for these fixtures)
/// carries the SFTP/local write sink's staging prefix
/// (`crates/quickthorn-vfs/src/local_write.rs::STAGING_PREFIX`, shared by both
/// providers' staging-then-atomic-publish contract).
#[cfg(unix)]
fn assert_no_staging_debris(dir: &Path) {
    let entries: Vec<String> = std::fs::read_dir(dir)
        .expect("read destination dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(
        !entries
            .iter()
            .any(|name| name.starts_with(".quickthorn-staging.")),
        "no staging/partial file may remain in the destination directory: {entries:?}"
    );
}

/// Poll `Query::TransferDetail` alongside `Query::Job` and return the single
/// provider-owned attempt id the job's execution actually waited on, proving
/// retry ownership from the job's own `waiting` reference — never inferred,
/// and never more than one attempt id, which would mean a second
/// scheduler/frontend retry raced the provider's own.
#[cfg(unix)]
struct RetryObservation {
    /// Every distinct non-null `waiting.attempt_id` seen while polling
    /// `Query::TransferDetail` — never more than one value here is the
    /// "no second scheduler" guarantee: a genuine competing retry would mint
    /// its own, different attempt id.
    attempt_ids: Vec<u64>,
    /// Whether a live retry was observed at all, through either channel
    /// (`TransferDetail.waiting` or a `RecoverySnapshot` row with `retry`
    /// set) — evidence the provider's own retry genuinely ran, not just
    /// that nothing else raced it.
    retry_observed: bool,
}

/// Copy `payload.bin` (already selected on the ACTIVE pane) to the other
/// pane, disconnect the fixture mid-transfer (`SIGUSR1`, accept loop stays
/// up — a real reconnect, not a held one), and poll to completion, recording
/// every `waiting` attempt id `Query::TransferDetail` reports along the way.
#[cfg(unix)]
fn drive_interrupted_copy(
    session: &mut Session,
    fixture: &SftpFixture,
    total_len: u64,
) -> RetryObservation {
    session.exec_nowait("file.copy", &serde_json::Value::Null);

    let mid_deadline = Instant::now() + Duration::from_secs(60);
    let mut disconnected = false;
    let mid_snapshot = poll_until_mid_transfer(session, 1, mid_deadline, || {
        fixture.signal("-USR1");
        disconnected = true;
    });
    assert!(disconnected, "the mid-transfer hook must have run");
    let done = mid_snapshot["Job"]["progress"]["bytes_done"]
        .as_u64()
        .expect("bytes_done");
    assert!(
        done > 0 && done < total_len,
        "mid-transfer must be genuinely partial (0 < bytes_done < total): \
         bytes_done={done} total={total_len}"
    );

    let mut attempt_ids: Vec<u64> = Vec::new();
    let mut retry_observed = false;
    let terminal_deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let detail = session.query_api("{\"TransferDetail\":{\"job\":1}}");
        if let Some(id) = detail["TransferDetail"]["waiting"]["attempt_id"].as_u64() {
            retry_observed = true;
            if attempt_ids.last() != Some(&id) {
                attempt_ids.push(id);
            }
        }
        let recovery = session.query_api("{\"RecoverySnapshot\":{\"window\":{}}}");
        if recovery["RecoverySnapshot"]["tabs"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|row| !row["retry"].is_null())
        {
            retry_observed = true;
        }
        let job = session.query_api("{\"Job\":{\"job\":1}}");
        if let Some(state) = job["Job"]["state"].as_str() {
            if matches!(
                state,
                "Completed" | "CompletedWithErrors" | "Failed" | "Cancelled"
            ) {
                break;
            }
        }
        assert!(
            Instant::now() < terminal_deadline,
            "job 1 never reached a terminal state after the disconnect: {job}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    RetryObservation {
        attempt_ids,
        retry_observed,
    }
}

/// Local → SFTP: a mid-transfer `SIGUSR1` disconnect, provider-owned
/// reconnect, and a byte-exact completion — with exactly one retry owner and
/// no leftover staging file at the fixture's real destination.
// The mid-transfer disconnect is `kill -USR1`: Unix signals only.
#[cfg(unix)]
#[test]
fn local_to_sftp_interrupted_copy_settles_byte_exact_with_one_retry_owner() {
    let fixture = start_sftp_fixture();
    const PAYLOAD_LEN: usize = 24 * 1024 * 1024;
    let bytes = payload(PAYLOAD_LEN);

    let stores = Stores::new();
    let source_root = tempfile::tempdir().expect("source root");
    std::fs::write(source_root.path().join("payload.bin"), &bytes).expect("seed payload");

    let mut session = Session::start(stores.workspace_command(source_root.path()));
    session.exec(
        "locations.connect",
        &serde_json::json!({
            "host": fixture.host,
            "port": fixture.port,
            "username": fixture.user,
            "password": fixture.password,
            "remote_root": "/",
            "insecure_accept_any_host_key": true,
            "pane": "right",
        }),
    );
    session.exec(
        "select.pattern",
        &serde_json::json!({ "pattern": "payload.bin" }),
    );

    let observation = drive_interrupted_copy(&mut session, &fixture, PAYLOAD_LEN as u64);

    let terminal = session.query_api("{\"Job\":{\"job\":1}}");
    assert_eq!(
        terminal["Job"]["state"], "Completed",
        "the job's real terminal state, read from the queue, must be the clean \
         success state after the provider's own reconnect: {terminal}"
    );

    let dest_bytes = std::fs::read(fixture.root.join("payload.bin")).expect("destination file");
    assert_eq!(
        dest_bytes, bytes,
        "destination bytes must match the source byte-for-byte after mid-copy disconnect"
    );

    // M6 (group-4 review): measured evidence for this direction
    // (local → SFTP, the WRITE side) — `== 1` was run 6/6 times against
    // this exact test and passed every time, so the operation-engine
    // scenario's claim ("the observation links the same attempt id") is
    // asserted at full strength here, not merely `<= 1` (which would also
    // pass if `TransferDetail.waiting` never linked an attempt at all).
    assert_eq!(
        observation.attempt_ids.len(),
        1,
        "the write-side observation must link the provider's retry attempt \
         exactly once (measured 6/6 stable runs): {:?}",
        observation.attempt_ids
    );
    assert!(
        observation.retry_observed,
        "the provider's own retry must have been genuinely observable (via \
         TransferDetail.waiting or a live RecoverySnapshot row), not merely inferred \
         from the job completing"
    );

    assert_no_staging_debris(&fixture.root);

    session.finish_ok();
}

/// SFTP → local: the same mid-transfer disconnect and reconnect, in the
/// other direction, against a source file already present on the fixture's
/// real served tree (written directly to disk — the fixture's `root=` is a
/// real directory, so this needs no SFTP round trip to set up).
// The mid-transfer disconnect is `kill -USR1`: Unix signals only.
#[cfg(unix)]
#[test]
fn sftp_to_local_interrupted_copy_settles_byte_exact_with_one_retry_owner() {
    let fixture = start_sftp_fixture();
    const PAYLOAD_LEN: usize = 24 * 1024 * 1024;
    let bytes = payload(PAYLOAD_LEN);
    std::fs::write(fixture.root.join("payload.bin"), &bytes).expect("seed remote payload");

    let stores = Stores::new();
    let dest_root = tempfile::tempdir().expect("dest root");

    let mut session = Session::start(stores.workspace_command(dest_root.path()));
    session.exec(
        "locations.connect",
        &serde_json::json!({
            "host": fixture.host,
            "port": fixture.port,
            "username": fixture.user,
            "password": fixture.password,
            "remote_root": "/",
            "insecure_accept_any_host_key": true,
            "pane": "left",
        }),
    );
    session.exec(
        "select.pattern",
        &serde_json::json!({ "pattern": "payload.bin" }),
    );

    let observation = drive_interrupted_copy(&mut session, &fixture, PAYLOAD_LEN as u64);

    let terminal = session.query_api("{\"Job\":{\"job\":1}}");
    assert_eq!(
        terminal["Job"]["state"], "Completed",
        "the job's real terminal state, read from the queue, must be the clean \
         success state after the provider's own reconnect: {terminal}"
    );

    let dest_bytes = std::fs::read(dest_root.path().join("payload.bin")).expect("destination file");
    assert_eq!(
        dest_bytes, bytes,
        "destination bytes must match the source byte-for-byte after mid-copy disconnect"
    );

    // M6 (group-4 review, round 2): `== 1` measured 0/6 stable failures
    // here — not timing, a real bug (KF10). `quickthorn-ops`'s `waiting_ref` only
    // ever checked `CurrentItem::path`, which is always the item's
    // *destination* (`item.target()`). For an upload the destination is the
    // SFTP mount, so the retry was always found. For a download the
    // destination is local — the local provider never reports a retry — so
    // a job genuinely blocked reading the SFTP *source* was never linked,
    // in violation of `operation-engine`'s "SFTP execution waits for retry:
    // its observation links the same attempt ID". Fixed by also checking
    // `CurrentItem::source`; both directions now assert the full `== 1`
    // strength.
    assert_eq!(
        observation.attempt_ids.len(),
        1,
        "the read-side observation must link the provider's retry attempt \
         exactly once: {:?}",
        observation.attempt_ids
    );
    assert!(
        observation.retry_observed,
        "the provider's own retry must have been genuinely observable (via \
         TransferDetail.waiting or a live RecoverySnapshot row), not merely inferred \
         from the job completing"
    );

    assert_no_staging_debris(dest_root.path());

    session.finish_ok();
}
