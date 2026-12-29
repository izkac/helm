//! favorite-places task 4.5: remote pair sides and group entries through the
//! real `quickthorn-cli workspace` binary against the loopback SFTP fixture.
//!
//! A pair or group activation accepts a remote side into the shared connection
//! path and answers `pending_connection`; the connection settles afterwards.
//! These loops assert the settled domain state, never the printed answer
//! alone: the tab strips (`Workspace`), the `query window` rows, the typed
//! `RecoverySnapshot` and `ConnectionAttempts` reads, and the fixture's own
//! files. Expected listings are computed from the files the fixture serves;
//! attempt counts come from core's attempt registry, because the fixture does
//! not count connections.
//!
//! The local variants of these loops live in `favorite_places.rs`.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteGroup, FavoriteMutation, FavoritePlace, FavoriteRecord, FavoriteTarget,
};
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use serde_json::{json, Value};

/// A file the fixture serves: name and exact bytes.
type Served = (&'static str, &'static [u8]);

/// Sizes, names and name order all differ so a wrong folder or a wrong row
/// cannot pass by accident.
const DEEP: [Served; 3] = [
    ("alpha.log", b"a"),
    ("beta.txt", b"bbbbbb"),
    ("gamma.dat", b"ccc"),
];
const DEEP_A: [Served; 2] = [("a-one.txt", b"12345"), ("a-two.txt", b"12")];
const DEEP_B: [Served; 3] = [
    ("b-one.txt", b"1"),
    ("b-two.txt", b"1234567"),
    ("b-3.log", b"123"),
];
const LOCAL: [Served; 2] = [("l1.txt", b"x"), ("l2.txt", b"xyz")];

static TREE: [(&str, FixtureNode); 1] = [(
    "base",
    FixtureNode::Dir(&[
        (
            "deep",
            FixtureNode::Dir(&[
                (DEEP[0].0, FixtureNode::File(DEEP[0].1)),
                (DEEP[1].0, FixtureNode::File(DEEP[1].1)),
                (DEEP[2].0, FixtureNode::File(DEEP[2].1)),
            ]),
        ),
        (
            "deep-a",
            FixtureNode::Dir(&[
                (DEEP_A[0].0, FixtureNode::File(DEEP_A[0].1)),
                (DEEP_A[1].0, FixtureNode::File(DEEP_A[1].1)),
            ]),
        ),
        (
            "deep-b",
            FixtureNode::Dir(&[
                (DEEP_B[0].0, FixtureNode::File(DEEP_B[0].1)),
                (DEEP_B[1].0, FixtureNode::File(DEEP_B[1].1)),
                (DEEP_B[2].0, FixtureNode::File(DEEP_B[2].1)),
            ]),
        ),
    ]),
)];

/// `name\tsize` rows in the default name order, from the served files.
fn rows(files: &[Served]) -> Vec<String> {
    let mut rows: Vec<_> = files
        .iter()
        .map(|(name, bytes)| (*name, bytes.len()))
        .collect();
    rows.sort_unstable();
    rows.iter()
        .map(|(name, size)| format!("{name}\t{size}"))
        .collect()
}

/// `query window` prints the parent entry as `..\t0\tparent` ahead of content.
fn with_query_parent(content: Vec<String>) -> Vec<String> {
    std::iter::once("..\t0\tparent".to_owned())
        .chain(content)
        .collect()
}

/// `tab_rows` prints `name\tsize` only, so the parent line is `..\t0`.
fn with_tab_parent(content: Vec<String>) -> Vec<String> {
    std::iter::once("..\t0".to_owned()).chain(content).collect()
}

/// The VFS path the CLI reports for a local `path`.
fn canonical(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(
        &fs::canonicalize(path).expect("fixture path canonicalizes"),
    )
    .expect("fixture path maps into VFS space")
    .display()
}

fn local(path: &Path) -> FavoriteTarget {
    quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).unwrap()).unwrap(),
    )
}

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    stores: PathBuf,
    known: PathBuf,
    server: FixtureServer,
    connection: String,
}

impl Env {
    fn new() -> Self {
        let server = FixtureServer::start(&TREE);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("local")).unwrap();
        for (name, bytes) in LOCAL {
            fs::write(root.join("local").join(name), bytes).unwrap();
        }
        let stores = dir.path().join("stores");
        fs::create_dir_all(&stores).unwrap();
        let known = dir.path().join("known_hosts");
        server.write_known_hosts(&known);
        let connection = quickthorn_core::ConnectionStore::at(stores.join("connections.toml"))
            .create(quickthorn_core::SavedConnection {
                id: String::new(),
                nickname: "Vault".into(),
                kind: quickthorn_core::ConnectionKind::Sftp,
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                username: FIXTURE_USER.into(),
                remote_root: Some("/base".into()),
                share: None,
                auto_reconnect: false,
                auth: Default::default(),
            })
            .unwrap()
            .id;
        Self {
            _dir: dir,
            root,
            stores,
            known,
            server,
            connection,
        }
    }

    fn local_dir(&self) -> PathBuf {
        self.root.join("local")
    }

    fn store(&self) -> quickthorn_core::FavoriteStore {
        quickthorn_core::FavoriteStore::at(self.stores.join("hotlist.toml"))
    }

    fn remote(&self, relative_path: &str) -> FavoriteTarget {
        FavoriteTarget::SavedConnection {
            connection_id: self.connection.clone(),
            relative_path: relative_path.into(),
        }
    }

    fn add(&self, record: FavoriteRecord) -> String {
        let store = self.store();
        let revision = store.load().unwrap().revision();
        store
            .mutate(Some(&revision), FavoriteMutation::Add { record })
            .unwrap()
            .1
            .record_id
            .unwrap()
    }

    /// A pair with the local folder on the left and `right` on the right.
    fn pair(&self, right: FavoriteTarget) -> String {
        self.add(FavoriteRecord {
            id: String::new(),
            name: "Mixed".into(),
            place: FavoritePlace::Pair {
                left: local(&self.local_dir()).into(),
                right: right.into(),
            },
            group_id: None,
            alias: None,
            quick_key: None,
        })
    }

    /// A group holding `entries`, in that saved order.
    fn group(&self, entries: &[(&str, FavoriteTarget)]) -> String {
        let store = self.store();
        let revision = store.load().unwrap().revision();
        store
            .mutate(
                Some(&revision),
                FavoriteMutation::SaveGroup {
                    group: FavoriteGroup {
                        id: String::new(),
                        name: "Mixed group".into(),
                    },
                },
            )
            .unwrap();
        let id = store.load().unwrap().groups()[0].id.clone();
        for (name, target) in entries {
            self.add(FavoriteRecord {
                group_id: Some(id.clone()),
                ..FavoriteRecord::folder("", *name, target.clone())
            });
        }
        id
    }

    /// The remote route a saved folder names, as the CLI prints it.
    fn remote_path(&self, relative_path: &str) -> String {
        format!(
            "/remote/sftp/{}/{}/{FIXTURE_USER}/base/{relative_path}",
            self.server.addr().ip(),
            self.server.addr().port()
        )
    }

    /// `connections.attempt.begin` as a sign-in into `pane` with the fixture
    /// password: the shared reconnect an Unavailable tab recovers through.
    fn sign_in(&self, attempt: u64, pane: &str) -> String {
        format!(
            "exec connections.attempt.begin {}",
            json!({
                "attempt": attempt,
                "kind": "sftp",
                "host": self.server.addr().ip().to_string(),
                "port": self.server.addr().port(),
                "username": FIXTURE_USER,
                "password": FIXTURE_PASS,
                "remote_root": "/base",
                "pane": pane,
                "store_secret": false,
            })
        )
    }

    /// Start `quickthorn-cli workspace`. `with_credential` puts the fixture password
    /// for the saved connection in the fake keychain; without it the saved
    /// connection has no credential.
    fn start(&self, with_credential: bool) -> Session {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command
            .arg("workspace")
            .arg("--root")
            .arg(&self.root)
            .arg("--session-store")
            .arg(self.stores.join("session.toml"))
            .arg("--connections-store")
            .arg(self.stores.join("connections.toml"))
            .arg("--settings-store")
            .arg(self.stores.join("settings.toml"))
            .arg("--hotlist-store")
            .arg(self.stores.join("hotlist.toml"))
            .arg("--no-auto-reconnect")
            .arg("--fake-credentials")
            .arg("--sftp-known-hosts")
            .arg(&self.known);
        if with_credential {
            command
                .arg("--sftp-host")
                .arg(self.server.addr().ip().to_string())
                .arg("--sftp-port")
                .arg(self.server.addr().port().to_string())
                .arg("--sftp-user")
                .arg(FIXTURE_USER)
                .arg("--sftp-password")
                .arg(FIXTURE_PASS);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Session {
            child,
            input,
            output,
        }
    }
}

struct Session {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Session {
    /// Send `line`, then return what it printed. A trailing `query-api` read
    /// marks the end of the line's own output.
    fn run(&mut self, line: &str) -> Vec<String> {
        writeln!(self.input, "{line}").unwrap();
        writeln!(
            self.input,
            "query-api {}",
            json!({"Commands": {"query": "zzzz"}})
        )
        .unwrap();
        self.input.flush().unwrap();
        let mut printed = Vec::new();
        loop {
            let mut text = String::new();
            assert_ne!(
                self.output.read_line(&mut text).unwrap(),
                0,
                "quickthorn-cli ended early after `{line}`"
            );
            if text.starts_with("result: ") {
                return printed;
            }
            printed.push(text.trim_end().to_owned());
        }
    }

    /// The one `<prefix>: <json>` record `line` printed.
    fn record(&mut self, line: &str, prefix: &str) -> Value {
        let printed = self.run(line);
        let tag = format!("{prefix}: ");
        let records: Vec<_> = printed
            .iter()
            .filter_map(|text| text.strip_prefix(&tag))
            .collect();
        assert_eq!(records.len(), 1, "`{line}` printed {printed:?}");
        serde_json::from_str(records[0]).unwrap()
    }

    fn query_api(&mut self, query: &Value) -> Value {
        writeln!(self.input, "query-api {query}").unwrap();
        self.input.flush().unwrap();
        loop {
            let mut text = String::new();
            assert_ne!(self.output.read_line(&mut text).unwrap(), 0, "ended early");
            if let Some(json) = text.strip_prefix("result: ") {
                return serde_json::from_str(json).unwrap();
            }
        }
    }

    /// Every tab snapshot of `pane`, and its active tab id.
    fn strip(&mut self, pane: &str) -> (Vec<Value>, u64) {
        let snapshot = self.query_api(&json!({"Workspace": null}));
        let side = &snapshot["Workspace"][pane];
        (
            side["tabs"].as_array().unwrap().clone(),
            side["active_tab"].as_u64().unwrap(),
        )
    }

    fn tab(&mut self, pane: &str, tab: u64) -> Value {
        self.strip(pane)
            .0
            .into_iter()
            .find(|candidate| candidate["tab"].as_u64() == Some(tab))
            .unwrap_or_else(|| panic!("tab {tab} is not in {pane}"))
    }

    /// `name\tsize` rows of the active tab of `pane`.
    fn rows(&mut self, pane: &str) -> Vec<String> {
        let printed = self.run(&format!("query window {pane}"));
        let summary = printed
            .iter()
            .position(|line| line.starts_with("window: "))
            .unwrap_or_else(|| panic!("no window summary in {printed:?}"));
        printed[..summary].to_vec()
    }

    /// `name\tsize` rows of `tab`, whether or not it is the active one.
    fn tab_rows(&mut self, tab: u64) -> Vec<String> {
        let window = self.query_api(&json!({"ListWindow": {"tab": tab, "offset": 0, "len": 50}}));
        window["Window"]["rows"]
            .as_array()
            .unwrap_or_else(|| panic!("no rows in {window}"))
            .iter()
            .map(|row| {
                format!(
                    "{}\t{}",
                    row["name"].as_str().unwrap(),
                    row["size"].as_u64().unwrap()
                )
            })
            .collect()
    }

    fn attempts(&mut self) -> Value {
        self.query_api(&json!({"ConnectionAttempts": {"query": {}}}))["ConnectionAttempts"].clone()
    }

    /// Poll `FolderOpen` for `intent` until it leaves `pending`: the pair or
    /// group answer only accepts a remote side, this settles it. The deadline
    /// only escapes a hang.
    fn settled_folder(&mut self, intent: &Value) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let result =
                self.query_api(&json!({"FolderOpen": {"intent": intent}}))["FolderOpen"].clone();
            if result["status"] != "pending" {
                self.run("wait");
                return result;
            }
            assert!(Instant::now() < deadline, "intent never settled: {result}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn recovery(&mut self) -> Value {
        self.query_api(&json!({"RecoverySnapshot": {"window": {}}}))["RecoverySnapshot"].clone()
    }

    /// Poll the attempt registry until nothing is pending and `terminal`
    /// outcomes are retained. The deadline only escapes a hang.
    fn settled_attempts(&mut self, terminal: u64) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.run("wait");
            let attempts = self.attempts();
            assert!(
                attempts["terminal_total"].as_u64().unwrap() <= terminal,
                "more attempts than {terminal}: {attempts}"
            );
            if attempts["pending_total"] == 0 && attempts["terminal_total"] == terminal {
                return attempts;
            }
            assert!(
                Instant::now() < deadline,
                "attempts never settled at {terminal}: {attempts}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn finish(mut self) {
        drop(self.input);
        let mut rest = String::new();
        self.output.read_to_string(&mut rest).unwrap();
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(self.child.wait().unwrap().success(), "stderr: {stderr}");
    }
}

/// The tab ids a pair activation opened, from its `pair-open` answer.
fn pair_tabs(opened: &Value) -> (u64, u64) {
    (
        opened["left"]["outcome"]["tab"].as_u64().unwrap(),
        opened["right"]["outcome"]["tab"].as_u64().unwrap(),
    )
}

/// The right side's tab is an Unavailable route at the saved deep folder, and
/// the shared recovery snapshot names exactly that tab.
fn assert_recovering(session: &mut Session, env: &Env, tab: u64, relative_path: &str) {
    let snapshot = session.tab("right", tab);
    assert_eq!(snapshot["route"]["kind"], "unavailable", "{snapshot}");
    assert_eq!(snapshot["route"]["path"], env.remote_path(relative_path));
    assert_eq!(snapshot["route"]["remote"]["relative_path"], relative_path);
    assert_eq!(snapshot["route"]["remote"]["root"], "/base");
    let recovery = session.recovery();
    assert_eq!(recovery["total"], 1, "{recovery}");
    assert_eq!(recovery["tabs"][0]["pane"], "right");
    assert_eq!(recovery["tabs"][0]["tab"], tab);
    assert_eq!(recovery["tabs"][0]["path"], env.remote_path(relative_path));
}

/// The remote side is refused for want of a credential after the pair was
/// accepted: the local side is open and listed, the remote tab waits in
/// recovery at the saved deep folder, and signing in reaches that folder in
/// the same tab without touching the local side.
#[test]
fn remote_side_failing_after_acceptance_keeps_local_side_and_retry_reaches_deep_folder() {
    let env = Env::new();
    let id = env.pair(env.remote("deep"));
    let mut session = env.start(false);
    session.run("exec panel.switch");
    let right_before = session.strip("right").0;
    let opened = session.record(
        &format!("exec hotlist.go {}", json!({"id": id})),
        "pair-open",
    );
    assert_eq!(opened["left"]["outcome"]["kind"], "opened");
    assert_eq!(opened["right"]["outcome"]["kind"], "pending_connection");
    let (left_tab, right_tab) = pair_tabs(&opened);
    let attempt = opened["right"]["outcome"]["connection_attempt"].clone();

    // The accepted side settles as failed, on its own tab, with the typed cause.
    let settled = session.settled_folder(&opened["right"]["outcome"]["intent"]);
    assert_eq!(settled["status"], "failed", "{settled}");
    assert_eq!(settled["tab"], right_tab);
    assert_eq!(settled["connection_attempt"], attempt);
    let attempts = session.settled_attempts(1);
    let failed = &attempts["terminal"][0];
    assert_eq!(failed["attempt"], attempt);
    assert_eq!(failed["terminal"]["connection"]["outcome"], "failed");
    assert_eq!(
        failed["terminal"]["connection"]["failure"],
        "credentials_required"
    );

    // Left: its own new tab, open and listing the local folder.
    let (left_tabs, left_active) = session.strip("left");
    assert_eq!(left_tabs.len(), 2);
    assert_eq!(left_active, left_tab);
    assert_eq!(left_tabs[1]["path"], canonical(&env.local_dir()).as_str());
    assert_eq!(session.rows("left"), with_query_parent(rows(&LOCAL)));
    // Right: the new tab sits after the prior one, in recovery at the deep
    // folder, and lists nothing.
    let (right_tabs, right_active) = session.strip("right");
    assert_eq!(right_tabs.len(), 2);
    assert_eq!(right_tabs[0], right_before[0]);
    assert_eq!(right_active, right_tab);
    assert_recovering(&mut session, &env, right_tab, "deep");
    let left_state = session.strip("left");

    // Retry: sign in with the pane captured. The same tab reaches the folder.
    session.run(&env.sign_in(7, "right"));
    let attempts = session.settled_attempts(2);
    assert_eq!(attempts["terminal"][1]["attempt"], 7);
    assert_eq!(
        attempts["terminal"][1]["terminal"]["connection"]["outcome"],
        "connected"
    );
    let (right_tabs, right_active) = session.strip("right");
    assert_eq!(right_tabs.len(), 2, "the retry adds no tab");
    assert_eq!(right_active, right_tab);
    let reached = &right_tabs[1];
    assert_eq!(reached["tab"], right_tab);
    assert_eq!(reached["route"]["kind"], "file");
    assert_eq!(reached["path"], env.remote_path("deep").as_str());
    assert_eq!(reached["total"], DEEP.len());
    assert_eq!(session.rows("right"), with_query_parent(rows(&DEEP)));
    assert_eq!(session.recovery()["total"], 0);
    assert_eq!(session.strip("left"), left_state, "left untouched by retry");
    assert_eq!(session.rows("left"), with_query_parent(rows(&LOCAL)));
    session.finish();
}

/// The fixture stops answering after the pair is accepted: the same shape of
/// failure, but now the endpoint is gone, so signing in fails again and the
/// tab stays in recovery at the deep folder with the local side intact.
#[test]
fn remote_side_refused_by_a_stopped_fixture_stays_in_recovery_through_retry() {
    let env = Env::new();
    let id = env.pair(env.remote("deep"));
    let mut session = env.start(true);
    session.run("exec panel.switch");
    env.server.stop_accepting();
    let deadline = Instant::now() + Duration::from_secs(30);
    while TcpStream::connect(env.server.addr()).is_ok() {
        assert!(Instant::now() < deadline, "the fixture kept accepting");
        std::thread::sleep(Duration::from_millis(10));
    }

    let opened = session.record(
        &format!("exec hotlist.go {}", json!({"id": id})),
        "pair-open",
    );
    assert_eq!(opened["left"]["outcome"]["kind"], "opened");
    assert_eq!(opened["right"]["outcome"]["kind"], "pending_connection");
    let (_, right_tab) = pair_tabs(&opened);
    let settled = session.settled_folder(&opened["right"]["outcome"]["intent"]);
    assert_eq!(settled["status"], "failed", "{settled}");
    assert_eq!(settled["tab"], right_tab);
    let attempts = session.settled_attempts(1);
    let connection = &attempts["terminal"][0]["terminal"]["connection"];
    assert_eq!(connection["outcome"], "failed", "{attempts}");
    assert_ne!(connection["failure"], "credentials_required");
    assert_eq!(session.rows("left"), with_query_parent(rows(&LOCAL)));
    assert_recovering(&mut session, &env, right_tab, "deep");
    let before = (session.strip("left"), session.strip("right"));

    session.run(&env.sign_in(7, "right"));
    let attempts = session.settled_attempts(2);
    assert_eq!(
        attempts["terminal"][1]["terminal"]["connection"]["outcome"],
        "failed"
    );
    assert_recovering(&mut session, &env, right_tab, "deep");
    assert_eq!((session.strip("left"), session.strip("right")), before);
    session.finish();
}

/// A pair whose right side names a forgotten connection is refused naming that
/// side: nothing opens in either pane and no connection attempt starts.
#[test]
fn pair_with_a_forgotten_connection_changes_nothing_and_starts_no_attempt() {
    let env = Env::new();
    let id = env.pair(env.remote("deep"));
    quickthorn_core::ConnectionStore::at(env.stores.join("connections.toml"))
        .forget(&env.connection)
        .unwrap();
    let mut session = env.start(true);
    session.run("exec panel.switch");
    let before = (session.strip("left"), session.strip("right"));
    let attempts = session.attempts();
    assert_eq!(attempts["terminal_total"], 0);

    let printed = session.run(&format!("exec-refused hotlist.go {}", json!({"id": id})));
    assert!(
        printed.iter().any(|line| line.starts_with("refused: ")
            && line.contains("PairSideInvalid { sides: [Right] }")
            && line.contains(&env.connection)),
        "{printed:?}"
    );
    // Nothing changed: both panes, the attempt registry and Undo open.
    assert_eq!((session.strip("left"), session.strip("right")), before);
    let after = session.attempts();
    assert_eq!(after["terminal_total"], 0);
    assert_eq!(after["pending_total"], 0);
    assert_eq!(after["generation"], attempts["generation"]);
    assert_eq!(session.recovery()["total"], 0);
    let state = session.record("query place-availability", "place-availability");
    assert_eq!(state["undo_open"]["reasons"][0]["kind"], "no_receipt");
    session.finish();
}

/// Two group entries on one saved connection make one connection attempt; both
/// remote tabs reach their own deep folder and the local entry between them
/// opens at once.
#[test]
fn group_entries_on_one_connection_make_one_attempt() {
    let env = Env::new();
    let group = env.group(&[
        ("Remote A", env.remote("deep-a")),
        ("Local", local(&env.local_dir())),
        ("Remote B", env.remote("deep-b")),
    ]);
    let mut session = env.start(true);
    let before = session.strip("left");
    let opened = session.record(
        &format!("exec hotlist.open_group {}", json!({"group_id": group})),
        "group-open",
    );
    assert_eq!(opened["eligible"], 3);
    assert_eq!(opened["not_attempted"], 0);
    let entries = opened["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["outcome"]["kind"], "pending_connection");
    assert_eq!(entries[1]["outcome"]["kind"], "opened");
    assert_eq!(entries[2]["outcome"]["kind"], "pending_connection");
    let tab = |entry: &Value| entry["outcome"]["tab"].as_u64().unwrap();
    let (tab_a, tab_local, tab_b) = (tab(&entries[0]), tab(&entries[1]), tab(&entries[2]));

    // Both entries settle, on one attempt.
    for index in [0, 2] {
        let result = session.settled_folder(&entries[index]["outcome"]["intent"]);
        assert_eq!(result["status"], "opened", "{result}");
    }
    let attempts = session.settled_attempts(1);
    assert_eq!(
        attempts["terminal"][0]["terminal"]["connection"]["outcome"],
        "connected"
    );
    assert_eq!(
        attempts["terminal"][0]["attempt"],
        entries[0]["outcome"]["connection_attempt"]
    );

    // Tabs in saved order after the prior one, each at its own folder, with
    // the exact listing the fixture serves.
    let (tabs, _) = session.strip("left");
    assert_eq!(tabs.len(), before.0.len() + 3);
    assert_eq!(tabs[1]["tab"], tab_a);
    assert_eq!(tabs[2]["tab"], tab_local);
    assert_eq!(tabs[3]["tab"], tab_b);
    assert_eq!(tabs[1]["path"], env.remote_path("deep-a").as_str());
    assert_eq!(tabs[2]["path"], canonical(&env.local_dir()).as_str());
    assert_eq!(tabs[3]["path"], env.remote_path("deep-b").as_str());
    assert_eq!(session.tab_rows(tab_a), with_tab_parent(rows(&DEEP_A)));
    assert_eq!(session.tab_rows(tab_local), with_tab_parent(rows(&LOCAL)));
    assert_eq!(session.tab_rows(tab_b), with_tab_parent(rows(&DEEP_B)));
    assert_eq!(session.recovery()["total"], 0);
    session.finish();
}
