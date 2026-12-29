//! workspace-network-browser task 4.2: the product loop for catalogue routes.
//!
//! Every assertion here drives the real `quickthorn-cli` binary over its scripted
//! stdin grammar — no in-process shortcut — against fixture SMB shares whose
//! contents differ, so "the right share opened" is provable from the listing
//! itself rather than from a label.
#![allow(clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const HOST: &str = "atheneum.local";
/// share name -> the one file that exists only inside that share.
const SHARES: [(&str, &str); 2] = [("Storage", "storage-marker"), ("Public", "public-marker")];

/// The VFS spelling of a local path — what the CLI speaks and prints
/// (`/C/Users/...` on Windows; the path itself on Unix).
fn vfs(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(path)
        .expect("absolute fixture path")
        .display()
        .to_string()
}

/// A temp tree plus the three fixture files the binary is pointed at.
struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    /// `mounts` names every (share, root-suffix) pair the fake OS reports as a
    /// network drive — a repeated share name models two mount instances.
    fn new(mounts: &[(&str, &str)]) -> Self {
        let fx = Self {
            dir: tempfile::tempdir().expect("tempdir"),
        };
        std::fs::create_dir(fx.dir.path().join("home")).expect("home");
        std::fs::write(fx.dir.path().join("home/home-marker.txt"), b"home").expect("home marker");
        std::fs::create_dir(fx.dir.path().join("dest")).expect("empty copy destination");
        for (share, marker) in SHARES {
            for (mounted_share, suffix) in mounts {
                if mounted_share != &share {
                    continue;
                }
                let root = fx.mount_root(share, suffix);
                std::fs::create_dir_all(&root).expect("mount root");
                std::fs::write(root.join(format!("{marker}.txt")), marker).expect("marker");
            }
        }
        let drives: Vec<serde_json::Value> = std::iter::once(serde_json::json!({
            "root": fx.dir.path().join("home"),
            "label": "Home",
            "kind": "system",
            "access": "reachable",
        }))
        .chain(mounts.iter().map(|(share, suffix)| {
            serde_json::json!({
                "root": fx.mount_root(share, suffix),
                "label": format!("{share} on Atheneum"),
                "kind": "network",
                "access": "reachable",
                "smb_identity": { "host": HOST, "share": share },
            })
        }))
        .collect();
        std::fs::write(
            fx.drives_fixture(),
            serde_json::to_vec_pretty(&drives).expect("drives json"),
        )
        .expect("write drives fixture");
        std::fs::write(
            fx.smb_fixture(),
            serde_json::to_vec_pretty(&serde_json::json!({
                HOST: SHARES.iter().map(|(share, _)| *share).collect::<Vec<_>>(),
            }))
            .expect("smb json"),
        )
        .expect("write smb fixture");
        std::fs::write(
            fx.discovery_fixture(),
            serde_json::to_vec_pretty(&serde_json::json!({
                "services": [{
                    "instance_name": "Atheneum",
                    "service_type": "_smb._tcp.local.",
                    "host": HOST,
                    "port": 445u16,
                }],
            }))
            .expect("discovery json"),
        )
        .expect("write discovery fixture");
        fx
    }

    fn mount_root(&self, share: &str, suffix: &str) -> PathBuf {
        self.dir.path().join("mnt").join(format!("{share}{suffix}"))
    }
    fn root(&self) -> PathBuf {
        self.dir.path().join("home")
    }
    fn dest(&self) -> PathBuf {
        self.dir.path().join("dest")
    }
    fn drives_fixture(&self) -> PathBuf {
        self.dir.path().join("drives.json")
    }
    fn smb_fixture(&self) -> PathBuf {
        self.dir.path().join("smb.json")
    }
    fn discovery_fixture(&self) -> PathBuf {
        self.dir.path().join("discovery.json")
    }
}

/// One live `quickthorn-cli workspace` process, driven one directive at a time so a
/// test can synchronize on the answer instead of sleeping.
struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
}

impl Session {
    fn start(fx: &Fixture) -> Self {
        Self::with_queue(fx, None)
    }

    /// `queue` names a durable operation-queue directory that survives this
    /// process, so a later run can read back what was (or was not) submitted.
    fn with_queue(fx: &Fixture, queue: Option<&std::path::Path>) -> Self {
        let state = fx.dir.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command.args(["workspace", "--root"]).arg(fx.root());
        if let Some(queue) = queue {
            command.arg("--queue").arg(queue);
        }
        let mut child = command
            .arg("--drives-fixture")
            .arg(fx.drives_fixture())
            .arg("--smb-fixture")
            .arg(fx.smb_fixture())
            .arg("--discovery-fixture")
            .arg(fx.discovery_fixture())
            .arg("--session-store")
            .arg(state.join("session.toml"))
            .arg("--connections-store")
            .arg(state.join("connections.toml"))
            .arg("--settings-store")
            .arg(state.join("settings.toml"))
            .arg("--hotlist-store")
            .arg(state.join("hotlist.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn quickthorn-cli");
        let stdin = child.stdin.take().expect("stdin");
        let out = BufReader::new(child.stdout.take().expect("stdout"));
        let mut session = Self {
            child,
            stdin: Some(stdin),
            out,
        };
        // Hydrate the drive cache exactly the way a frontend's Locations poll
        // does. Catalogue reads perform no capacity I/O by design, so without
        // this first explicit refresh there are no mounted facts to project.
        session.send("exec locations.list {\"refresh\":true}");
        session
    }

    fn send(&mut self, directive: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{directive}").expect("write directive");
        stdin.flush().expect("flush directive");
    }

    /// Read forward until a line starts with `prefix`, returning everything
    /// skipped on the way plus the matching line.
    fn collect_until(&mut self, prefix: &str) -> (Vec<String>, String) {
        let mut seen = Vec::new();
        loop {
            let mut line = String::new();
            let read = self.out.read_line(&mut line).expect("read stdout");
            if read == 0 {
                let mut stderr = String::new();
                if let Some(handle) = self.child.stderr.as_mut() {
                    use std::io::Read as _;
                    let _ = handle.read_to_string(&mut stderr);
                }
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

    fn json_after(&mut self, prefix: &str) -> serde_json::Value {
        let line = self.line_with(prefix);
        let payload = line
            .strip_prefix(prefix)
            .expect("prefix matched")
            .trim_start();
        serde_json::from_str(payload).unwrap_or_else(|err| panic!("{prefix} JSON: {err} in {line}"))
    }

    /// A directive whose whole line is the JSON payload.
    fn json_line(&mut self, prefix: &str) -> serde_json::Value {
        let line = self.line_with(prefix);
        serde_json::from_str(&line).unwrap_or_else(|err| panic!("{prefix} JSON: {err} in {line}"))
    }

    fn workspace(&mut self) -> serde_json::Value {
        self.send("query-api \"Workspace\"");
        loop {
            let value = self.json_after("result: ");
            if let Some(snapshot) = value.get("Workspace") {
                return snapshot.clone();
            }
        }
    }

    fn catalogue(&mut self, args: &str) -> serde_json::Value {
        self.send(&format!("query network-catalogue {args}"));
        self.json_after("network-catalogue: ")
    }

    /// Poll the authoritative share-browse read until the host settles.
    fn settled_shares(&mut self, host: &str) -> serde_json::Value {
        for _ in 0..2_000 {
            self.send("query network-shares");
            let shares = self.json_line("{\"NetworkShares\"");
            let servers = shares["NetworkShares"]["servers"]
                .as_array()
                .expect("servers")
                .clone();
            let Some(server) = servers.into_iter().find(|s| s["host"] == host) else {
                continue;
            };
            if server["browse"]["pending"] == serde_json::Value::Bool(false) {
                return server;
            }
        }
        panic!("share browse for {host} never settled");
    }

    /// Close stdin and collect the process outcome.
    fn finish(mut self) -> (bool, String) {
        drop(self.stdin.take());
        let status = self.child.wait().expect("wait");
        let mut stderr = String::new();
        if let Some(mut handle) = self.child.stderr.take() {
            use std::io::Read as _;
            let _ = handle.read_to_string(&mut stderr);
        }
        (status.success(), stderr)
    }
}

fn tab_ids(pane: &serde_json::Value) -> Vec<u64> {
    pane["tabs"]
        .as_array()
        .expect("tabs")
        .iter()
        .map(|tab| tab["tab"].as_u64().expect("tab id"))
        .collect()
}

fn routes(pane: &serde_json::Value) -> Vec<serde_json::Value> {
    pane["tabs"]
        .as_array()
        .expect("tabs")
        .iter()
        .map(|tab| tab["route"].clone())
        .collect()
}

/// `query window <pane>` prints one `name\tsize` line per row, then a
/// `window: {…}` summary — so the rows are everything before that summary.
fn window_names(session: &mut Session, pane: &str) -> Vec<String> {
    session.send(&format!("query window {pane}"));
    let (rows, summary) = session.collect_until("window: ");
    let count: usize = serde_json::from_str::<serde_json::Value>(
        summary.strip_prefix("window: ").expect("summary prefix"),
    )
    .expect("summary JSON")["row_count"]
        .as_u64()
        .expect("row_count") as usize;
    let names: Vec<String> = rows
        .iter()
        .rev()
        .take(count)
        .rev()
        .map(|line| line.split('\t').next().unwrap_or("").to_owned())
        .collect();
    assert_eq!(names.len(), count, "every listed row is read back");
    names
}

// --------------------------------------------------------------- scenario 1

/// Browse network shows the Network view in the invoking pane's active tab
/// (UX-17, NW12) and touches nothing else: no tab is added, and the other
/// pane keeps its ids and routes exactly.
#[test]
fn browse_network_navigates_in_place_and_leaves_every_sibling_untouched() {
    let fx = Fixture::new(&[("Storage", ""), ("Public", "")]);
    let mut session = Session::start(&fx);
    let before = session.workspace();
    let left_before = tab_ids(&before["left"]);
    let right_before = tab_ids(&before["right"]);
    let right_routes_before = routes(&before["right"]);

    session.send("exec locations.browse_network {\"pane\":\"left\"}");
    let after = session.workspace();

    assert_eq!(
        tab_ids(&after["left"]),
        left_before,
        "no tab is added; the left tabs keep their identities"
    );
    assert_eq!(
        routes(&before["left"])[0]["kind"],
        "file",
        "the left tab started on a folder"
    );
    assert_eq!(
        routes(&after["left"])[0]["kind"],
        "network",
        "the same tab now shows the Network view"
    );
    assert_eq!(
        tab_ids(&after["right"]),
        right_before,
        "right pane untouched"
    );
    assert_eq!(routes(&after["right"]), right_routes_before);

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");
}

// --------------------------------------------------------------- scenario 2

/// Catalogue paging over the wire: a default window, a count-only read, a
/// filter that narrows within retained data, and a stable generation.
#[test]
fn catalogue_windows_are_bounded_counted_and_filtered() {
    let fx = Fixture::new(&[("Storage", ""), ("Public", "")]);
    let mut session = Session::start(&fx);

    let default_window = session.catalogue("saved");
    let rows = default_window["rows"].as_array().expect("rows").clone();
    let mut shares: Vec<String> = rows
        .iter()
        .filter_map(|row| row["share"].as_str().map(str::to_owned))
        .collect();
    shares.sort();
    let mut expected: Vec<String> = SHARES.iter().map(|(share, _)| (*share).into()).collect();
    expected.sort();
    assert_eq!(shares, expected, "{default_window:#?}");
    assert_eq!(default_window["status"], "window");
    assert_eq!(
        default_window["matched_total"].as_u64().expect("matched"),
        SHARES.len() as u64
    );
    assert_eq!(default_window["truncated"], false);
    let generation = default_window["generation"].as_u64().expect("generation");

    let counts = session.catalogue("saved --len 0");
    assert!(
        counts["rows"].as_array().expect("rows").is_empty(),
        "len 0 is a count-only read"
    );
    assert_eq!(counts["matched_total"], default_window["matched_total"]);
    assert_eq!(
        counts["generation"].as_u64().expect("generation"),
        generation
    );

    let (filter_share, _) = SHARES[0];
    let filtered = session.catalogue(&format!("saved --filter {filter_share}"));
    let filtered_shares: Vec<String> = filtered["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .filter_map(|row| row["share"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(filtered_shares, vec![filter_share.to_owned()]);
    assert_eq!(
        filtered["retained_total"].as_u64().expect("retained"),
        SHARES.len() as u64,
        "filtering narrows matches, not what is retained"
    );

    // A generation the workspace no longer shares re-anchors instead of mixing
    // pages; the caller's own generation still pages.
    let stale = session.catalogue(&format!(
        "saved --generation {}",
        generation.wrapping_add(1)
    ));
    assert_eq!(stale["status"], "re_anchor");
    assert_eq!(
        stale["generation"].as_u64().expect("generation"),
        generation
    );
    let fresh = session.catalogue(&format!("saved --generation {generation}"));
    assert_eq!(fresh["status"], "window");

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");
}

/// An oversize window is refused with the typed bound error and stops the
/// script — it is never silently clamped to a smaller page.
#[test]
fn an_oversize_catalogue_window_is_refused_over_the_wire() {
    let fx = Fixture::new(&[("Storage", "")]);
    let mut session = Session::start(&fx);
    // Control: the maximum itself is accepted.
    let at_cap = session.catalogue(&format!(
        "saved --len {}",
        quickthorn_api::CATALOGUE_MAX_LEN
    ));
    assert_eq!(at_cap["status"], "window");
    session.send(&format!(
        "query network-catalogue saved --len {}",
        quickthorn_api::CATALOGUE_MAX_LEN + 1
    ));
    let (ok, stderr) = session.finish();
    assert!(!ok, "an oversize window must stop the session");
    assert!(
        stderr.contains("WindowLenExceeded"),
        "typed bound error expected, got {stderr}"
    );
}

// --------------------------------------------------------------- scenario 3

/// A window length past `u32` must be refused outright. Truncating it into a
/// `u32` would turn an oversize request into an in-bounds one — the exact
/// refusal the bound exists for, defeated by arithmetic.
#[test]
fn a_catalogue_window_length_past_u32_is_refused_not_truncated() {
    let fx = Fixture::new(&[("Storage", "")]);
    let mut session = Session::start(&fx);
    // Wraps to CATALOGUE_DEFAULT_LEN when cast rather than parsed.
    let wrapping = u64::from(u32::MAX) + 1 + u64::from(quickthorn_api::CATALOGUE_DEFAULT_LEN);
    session.send(&format!("query network-catalogue saved --len {wrapping}"));
    let (ok, stderr) = session.finish();
    assert!(!ok, "a length past u32 must stop the session");
    assert!(
        stderr.contains(&wrapping.to_string()),
        "the refusal must quote the length the caller actually asked for, got {stderr}"
    );

    // The same for --offset, which shares the parser.
    let fx = Fixture::new(&[("Storage", "")]);
    let mut session = Session::start(&fx);
    session.send(&format!(
        "query network-catalogue saved --offset {wrapping}"
    ));
    let (ok, stderr) = session.finish();
    assert!(!ok, "an offset past u32 must stop the session");
    assert!(stderr.contains(&wrapping.to_string()), "got {stderr}");
}

/// Entering the fixture host's Server route and browsing it returns both
/// fixture shares, and the discovery status read reports the same host.
#[test]
fn entering_a_server_route_lists_the_fixture_shares() {
    let fx = Fixture::new(&[("Storage", ""), ("Public", "")]);
    let mut session = Session::start(&fx);
    session.send("exec locations.browse_network {\"pane\":\"left\"}");
    session.send(&format!(
        "command {{\"NavigateRoute\":{{\"pane\":\"left\",\"route\":{{\"kind\":\"server\",\"host\":\"{HOST}\"}}}}}}"
    ));
    let snapshot = session.workspace();
    let active = routes(&snapshot["left"]).last().expect("route").clone();
    assert_eq!(active["kind"], "server");
    assert_eq!(active["host"], HOST);

    session.send(&format!(
        "exec locations.browse_shares {{\"host\":\"{HOST}\",\"request_id\":1}}"
    ));
    let server = session.settled_shares(HOST);
    let mut listed: Vec<String> = server["shares"]
        .as_array()
        .expect("shares")
        .iter()
        .map(|share| share["share"].as_str().expect("share").to_owned())
        .collect();
    listed.sort();
    let mut expected: Vec<String> = SHARES.iter().map(|(share, _)| (*share).into()).collect();
    expected.sort();
    assert_eq!(listed, expected, "{server:#?}");
    assert!(
        server["browse"]["error"].is_null(),
        "the fixture browse succeeds: {server:#?}"
    );

    // Discovery: explicit refresh, then the authoritative snapshot.
    session.send("exec locations.refresh_discovery {\"subscriber\":7}");
    let mut hosts = Vec::new();
    for _ in 0..2_000 {
        session.send("query discovery-status --subscriber 7");
        let status = session.json_after("discovery-status: ");
        hosts = status["observations"]
            .as_array()
            .expect("observations")
            .iter()
            .map(|row| row["candidate"]["host"].as_str().unwrap_or("").to_owned())
            .collect();
        if !hosts.is_empty() {
            break;
        }
    }
    assert!(
        hosts.iter().any(|host| host.contains(HOST)),
        "the discovery fixture's host must reach the snapshot, got {hosts:?}"
    );

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");
}

// --------------------------------------------------------------- scenario 4

/// Open Storage, then Public, from the Network-origin tab: each opened window
/// contains that share's own marker, both mounts stay distinct, the siblings
/// are untouched, and Back leads to the Server route.
#[test]
fn opening_each_share_lists_its_own_marker_and_preserves_siblings() {
    let fx = Fixture::new(&[("Storage", ""), ("Public", "")]);
    let mut session = Session::start(&fx);
    session.send("exec locations.browse_network {\"pane\":\"left\"}");
    session.send(&format!(
        "command {{\"NavigateRoute\":{{\"pane\":\"left\",\"route\":{{\"kind\":\"server\",\"host\":\"{HOST}\"}}}}}}"
    ));
    let before = session.workspace();
    let network_tab = *tab_ids(&before["left"]).last().expect("network tab");
    let file_tab = tab_ids(&before["left"])[0];
    let right_before = tab_ids(&before["right"]);

    for (share, marker) in SHARES {
        session.send(&format!(
            "exec locations.open_smb_assist {{\"host\":\"{HOST}\",\"share\":\"{share}\",\"pane\":\"left\"}}"
        ));
        let names = window_names(&mut session, "left");
        assert!(
            names.iter().any(|name| name == &format!("{marker}.txt")),
            "{share} must list its own marker, got {names:?}"
        );
        for (_, other_marker) in SHARES {
            if other_marker == marker {
                continue;
            }
            assert!(
                !names
                    .iter()
                    .any(|name| name == &format!("{other_marker}.txt")),
                "{share} listed another share's marker: {names:?}"
            );
        }
        let snapshot = session.workspace();
        assert_eq!(
            *tab_ids(&snapshot["left"]).last().expect("target tab"),
            network_tab,
            "the Network-origin tab is the target, never a new or unrelated tab"
        );
        assert_eq!(
            tab_ids(&snapshot["left"])[0],
            file_tab,
            "sibling file tab kept"
        );
        assert_eq!(tab_ids(&snapshot["right"]), right_before, "right pane kept");
    }

    // Both mounts remain distinct after both opens.
    session.send("query network-shares");
    let shares = session.json_line("{\"NetworkShares\"");
    let server = shares["NetworkShares"]["servers"]
        .as_array()
        .expect("servers")
        .iter()
        .find(|server| server["host"] == HOST)
        .expect("fixture host")
        .clone();
    let mounted: Vec<String> = server["shares"]
        .as_array()
        .expect("shares")
        .iter()
        .filter(|share| !share["mounts"].as_array().expect("mounts").is_empty())
        .map(|share| share["share"].as_str().expect("share").to_owned())
        .collect();
    for (share, _) in SHARES {
        assert!(
            mounted.contains(&share.to_owned()),
            "{share} must still be its own mount, got {mounted:?}"
        );
    }

    session.send("query tab-history");
    let (back, _forward) = session.collect_until("forward: ");
    let back: Vec<String> = back
        .into_iter()
        .filter(|line| line.starts_with("back: "))
        .collect();
    assert!(
        back.iter()
            .any(|line| line.contains(&format!("Server: {HOST}"))),
        "Back leads through the Server route, got {back:?}"
    );

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");
}

// --------------------------------------------------------------- scenario 5

/// F5 while the Network tab is active: a typed refusal, and nothing reaches the
/// queue. The control run copies the identical marks with a file route active
/// and does queue a job, so the refusal cannot be an empty selection.
#[test]
fn copy_from_a_network_route_is_refused_and_queues_no_job() {
    let fx = Fixture::new(&[("Storage", "")]);
    // A durable queue outlives the refused session, so "no job was submitted"
    // is read back from the journal instead of inferred from the abort.
    let queue = fx.dir.path().join("queue");
    std::fs::create_dir(&queue).expect("queue directory");
    let mut session = Session::with_queue(&fx, Some(&queue));
    session.send("exec cursor.to {\"index\":1}");
    session.send("exec select.toggle");
    session.send("exec locations.browse_network {\"pane\":\"left\"}");
    session.send("query-api \"Jobs\"");
    let before = session.json_after("result: ");
    assert!(
        before["Jobs"].as_array().expect("jobs").is_empty(),
        "the fixture starts with an empty queue"
    );
    session.send("exec file.copy {}");
    let (ok, stderr) = session.finish();
    assert!(!ok, "a copy from a catalogue route must stop the session");
    assert!(
        stderr.contains("NotFileRoute"),
        "typed route refusal expected, got {stderr}"
    );

    // Reopen the same durable queue: a refusal that enqueued first would leave
    // its job here.
    let mut after_refusal = Session::with_queue(&fx, Some(&queue));
    after_refusal.send("query-api \"Jobs\"");
    let queued = after_refusal.json_after("result: ");
    assert!(
        queued["Jobs"].as_array().expect("jobs").is_empty(),
        "a refused copy must leave nothing in the durable queue, got {queued}"
    );
    let (reopened_ok, reopened_stderr) = after_refusal.finish();
    assert!(reopened_ok, "{reopened_stderr}");

    // Control: the same marks on a file route do reach the queue.
    let control_fx = Fixture::new(&[("Storage", "")]);
    let mut control = Session::start(&control_fx);
    // The destination pane needs its own empty directory: copying a file onto
    // itself parks the job on a collision a script cannot answer.
    control.send("exec panel.switch");
    control.send(&format!(
        "navigate {}",
        serde_json::to_string(&vfs(&control_fx.dest())).expect("path json")
    ));
    control.send("exec panel.switch");
    control.send("exec cursor.to {\"index\":1}");
    control.send("exec select.toggle");
    control.send("exec file.copy {}");
    control.send("query-api \"Jobs\"");
    let after = control.json_after("result: ");
    assert!(
        !after["Jobs"].as_array().expect("jobs").is_empty(),
        "the control run must queue the copy the refusal blocked"
    );
    let (control_ok, control_stderr) = control.finish();
    assert!(control_ok, "{control_stderr}");
}

// --------------------------------------------------------------- scenario 6

/// One share mounted twice is a question, not a guess: opening it by host and
/// share is refused with both candidates, while opening one explicit location
/// id lands on exactly that mount.
#[test]
fn two_mounts_of_one_share_require_an_explicit_location_id() {
    let fx = Fixture::new(&[("Storage", "-one"), ("Storage", "-two")]);
    let chosen = fx.mount_root("Storage", "-two");
    let mut session = Session::start(&fx);
    session.send("query-api \"Locations\"");
    let locations = session.json_after("result: ");
    let chosen_id = locations["Locations"]
        .as_array()
        .expect("locations")
        .iter()
        .find(|location| location["root"].as_str() == Some(&vfs(&chosen)))
        .and_then(|location| location["id"].as_str())
        .expect("the second mount's location id")
        .to_owned();

    session.send("exec locations.browse_network {\"pane\":\"left\"}");
    session.send(&format!(
        "exec locations.open {{\"id\":\"{chosen_id}\",\"pane\":\"left\"}}"
    ));
    session.send("query path left");
    let path = session.line_with("path: ");
    assert!(
        path.contains(&vfs(&chosen)),
        "an explicit location id opens exactly that mount, got {path}"
    );

    session.send(&format!(
        "exec locations.open_smb_assist {{\"host\":\"{HOST}\",\"share\":\"Storage\",\"pane\":\"left\"}}"
    ));
    let (ok, stderr) = session.finish();
    assert!(!ok, "an ambiguous endpoint must not pick a mount");
    assert!(
        stderr.contains("AmbiguousMount"),
        "typed ambiguity expected, got {stderr}"
    );
    for suffix in ["-one", "-two"] {
        let root = fx.mount_root("Storage", suffix);
        assert!(
            stderr.contains(&vfs(&root)),
            "both candidate mounts must be named, got {stderr}"
        );
    }
}
