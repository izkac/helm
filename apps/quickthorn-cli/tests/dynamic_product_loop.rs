//! Task 5.4: isolated actual-CLI product loop; favorite writes use input-add.
#![cfg(feature = "dev-fixtures")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_api::{FavoriteRecord, FavoriteTarget};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    stores: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let stores = temp.path().join("stores");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&stores).unwrap();
        fs::create_dir(temp.path().join("targets")).unwrap();
        fs::create_dir(temp.path().join("temp")).unwrap();
        fs::write(temp.path().join("drives.json"), b"[]").unwrap();
        fs::write(root.join("anchor.txt"), b"pane selection witness").unwrap();
        fs::create_dir(root.join("history")).unwrap();
        Self {
            _temp: temp,
            root,
            stores,
        }
    }
    fn hotlist(&self) -> PathBuf {
        self.stores.join("hotlist.toml")
    }
    fn bytes(&self) -> Vec<u8> {
        fs::read(self.hotlist()).unwrap()
    }
    fn target_root(&self) -> PathBuf {
        self._temp.path().join("targets")
    }
    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        c.env_clear().envs(
            ["SystemRoot", "PATH"]
                .into_iter()
                .filter_map(|k| std::env::var_os(k).map(|v| (k, v))),
        );
        for k in [
            "HOME",
            "USERPROFILE",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
            "APPDATA",
        ] {
            c.env(k, &self.stores);
        }
        for k in ["TEMP", "TMP", "TMPDIR"] {
            c.env(k, self._temp.path().join("temp"));
        }
        c.current_dir(&self.root);
        c
    }
    fn workspace(&self) -> Command {
        let mut c = self.command();
        c.args(["workspace", "--root"]).arg(&self.root);
        for (flag, file) in [
            ("--session-store", "session.toml"),
            ("--settings-store", "settings.toml"),
            ("--connections-store", "connections.toml"),
            ("--hotlist-store", "hotlist.toml"),
            ("--suggestions-store", "suggestions.toml"),
            ("--saved-searches-store", "searches.json"),
        ] {
            c.arg(flag).arg(self.stores.join(file));
        }
        c.args(["--no-auto-reconnect", "--fake-credentials"]);
        c.arg("--drives-fixture")
            .arg(self._temp.path().join("drives.json"));
        c.args(["--fixed-local-date", DATE]);
        c.env("CLI_DYNAMIC_ROOT", self.target_root());
        c.env("RUST_TEST_THREADS", "2");
        c
    }
}
fn local(path: &Path) -> FavoriteTarget {
    quickthorn_core::favorite_local_target(&quickthorn_vfs::VPath::from_os_path(path).unwrap())
}
fn template(text: &str) -> FavoriteTarget {
    FavoriteTarget::Template {
        template: text.into(),
    }
}
fn native(name: &str) -> String {
    if cfg!(windows) {
        format!("%{name}%")
    } else {
        format!("${{{name}}}")
    }
}
struct Live {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
    errors: Option<std::thread::JoinHandle<String>>,
    transcript: Vec<String>,
}
impl Live {
    fn start(mut c: Command) -> Self {
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let errors = std::thread::spawn(move || {
            let mut s = String::new();
            stderr.take(4 * 1024 * 1024).read_to_string(&mut s).unwrap();
            s
        });
        let (tx, lines) = mpsc::sync_channel(128);
        std::thread::spawn(move || {
            for l in std::io::BufReader::new(stdout.take(16 * 1024 * 1024)).lines() {
                if tx.send(l.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            lines,
            errors: Some(errors),
            transcript: Vec::new(),
        }
    }
    fn send(&mut self, s: &str) {
        self.transcript.push(format!("> {s}"));
        writeln!(self.input.as_mut().unwrap(), "{s}").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
    }
    fn text_row(&mut self, prefix: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| {
                    if matches!(e, mpsc::RecvTimeoutError::Disconnected)
                        || self.child.try_wait().unwrap().is_some()
                    {
                        self.child.wait().unwrap();
                        let errors = self.errors.take().unwrap().join().unwrap();
                        panic!("waiting for {prefix}: {e:?}; child stderr: {errors}");
                    }
                    panic!("waiting for {prefix}: {e:?}");
                });
            self.transcript.push(line.clone());
            if let Some(s) = line.strip_prefix(&format!("{prefix}: ")) {
                return s.to_owned();
            }
        }
    }
    fn row(&mut self, prefix: &str) -> Value {
        serde_json::from_str(&self.text_row(prefix)).unwrap()
    }
    fn query(&mut self, q: Value) -> Value {
        self.send(&format!("query-api {q}"));
        self.row("result")
    }
    fn record(&mut self, line: &str, prefix: &str) -> Value {
        self.send(line);
        self.row(prefix)
    }
    fn context(&mut self) -> Value {
        self.query(json!({"FolderContext":{"pane":"left"}}))["FolderContext"].clone()
    }
    fn stop(mut self, f: &Fixture, label: &str) {
        self.send("quit");
        self.input.take();
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                break s;
            }
            assert!(Instant::now() < deadline, "CLI did not exit");
            std::thread::sleep(Duration::from_millis(10));
        };
        let err = self.errors.take().unwrap().join().unwrap();
        self.transcript.extend(self.lines.try_iter());
        self.transcript.push(format!("stderr: {err}"));
        self.transcript
            .push(format!("exit: {}", status.code().unwrap_or(-1)));
        if let Some(dir) = std::env::var_os("QUICKTHORN_TASK54_TRANSCRIPTS") {
            let dir = PathBuf::from(dir);
            fs::create_dir_all(&dir).unwrap();
            let mut text = self.transcript.join("\n");
            let FavoriteTarget::Local { segments } = local(f._temp.path()) else {
                unreachable!()
            };
            let json_segments = serde_json::to_string(&segments).unwrap();
            let debug_segments = segments
                .iter()
                .map(|s| format!("{s:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            for (prefix, replacement) in [
                (f._temp.path().display().to_string(), "<fixture>"),
                (vpath(f._temp.path()), "<fixture>"),
                (
                    json_segments[1..json_segments.len() - 1].to_owned(),
                    r#"{"kind":"text","value":"<fixture>"}"#,
                ),
                (debug_segments, "<fixture>"),
            ] {
                text = text.replace(&prefix, replacement);
                let escaped = serde_json::to_string(&prefix).unwrap();
                let escaped_replacement = serde_json::to_string(replacement).unwrap();
                text = text.replace(
                    &escaped[1..escaped.len() - 1],
                    &escaped_replacement[1..escaped_replacement.len() - 1],
                );
            }
            fs::write(dir.join(format!("{label}.txt")), text).unwrap();
        }
        assert!(status.success(), "{err}");
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            self.child.kill().unwrap();
            self.child.wait().unwrap();
        }
    }
}
const DATE: &str = "2040-02-29";

fn vpath(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(path).unwrap().display()
}
fn add(cli: &mut Live, name: &str, target: FavoriteTarget) -> String {
    cli.send(&format!(
        "input-add {}",
        json!({"record": FavoriteRecord::folder("", name, target)})
    ));
    let preview = cli.row("favorite-input");
    assert_eq!(preview["record"]["name"], name);
    let saved = cli.row("favorite-mutation");
    saved["record_id"].as_str().unwrap().to_owned()
}
fn resolve(cli: &mut Live, id: &str, context: &Value, intent: &str, filesystem: bool) -> Value {
    let q = json!({"ResolveFavoriteTarget":{"query":{"source":{"kind":"favorite","id":id},"context":context,"intent":intent,"generation":1,"allow_filesystem":filesystem}}});
    let mut r = cli.query(q)["FavoriteTargetResolution"].clone();
    let deadline = Instant::now() + Duration::from_secs(20);
    while r["status"] == "pending" {
        assert!(Instant::now() < deadline, "resolution still pending: {r}");
        r = cli.query(json!({"FavoriteTargetResolution":{"intent":intent,"generation":1}}))
            ["FavoriteTargetResolution"]
            .clone();
    }
    // Decode the real public shape as well as asserting its domain fields.
    serde_json::from_value::<quickthorn_api::DynamicTargetResolution>(r.clone()).unwrap();
    assert_eq!(r["intent"], intent);
    assert_eq!(r["generation"], 1);
    r
}
fn go(cli: &mut Live, args: Value) -> Value {
    cli.record(&format!("exec hotlist.go {args}"), "folder-open")
}
fn recents(cli: &mut Live) -> Value {
    cli.query(json!({"FolderSearch":{"query":{"source":"recent","len":50}}}))
}
fn hotlist(cli: &mut Live) -> Value {
    cli.query(json!({"Hotlist":{"len":200}}))["Hotlist"].clone()
}
fn attempts(cli: &mut Live) -> Value {
    cli.query(json!({"ConnectionAttempts":{"query":{}}}))["ConnectionAttempts"].clone()
}
fn state(cli: &mut Live) -> Value {
    let mut favorites = hotlist(cli);
    // An earlier opening records its success or failure a moment later.
    for entry in favorites["entries"].as_array_mut().unwrap() {
        entry.as_object_mut().unwrap().remove("health");
    }
    let workspace = cli.query(json!("Workspace"));
    let mut windows = Vec::new();
    for side in ["left", "right"] {
        for tab in workspace["Workspace"][side]["tabs"].as_array().unwrap() {
            windows.push(cli.query(json!({"ListWindow":{"tab":tab["tab"],"offset":0,"len":50}})));
        }
    }
    json!({"workspace":workspace,"session":cli.query(json!("Session")),
        "history":cli.query(json!("TabHistory")),"windows":windows,"recents":recents(cli),
        "favorites":favorites,"jobs":cli.query(json!("Jobs")),"undo":cli.query(json!("Undo")),
        "attempts":attempts(cli),"connections":cli.query(json!("Connections")),"locations":cli.query(json!("Locations"))})
}
fn populate_panes(cli: &mut Live, f: &Fixture) {
    for path in [f.root.join("history"), f.root.clone()] {
        cli.send(&format!("navigate {}", json!(vpath(&path))));
    }
    cli.send("exec tab.new");
    cli.send("exec select.pattern {\"pattern\":\"*.txt\"}");
    let context = cli.context();
    let window =
        cli.query(json!({"ListWindow":{"tab":context["source"]["tab"],"offset":0,"len":50}}));
    let index = window["Window"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .position(|r| r["name"] == "anchor.txt")
        .unwrap();
    cli.send(&format!("exec cursor.to {}", json!({"index":index})));
    let s = cli.query(json!("Session"));
    assert_eq!(s["Session"]["left"]["tabs"].as_array().unwrap().len(), 2);
    let active = s["Session"]["left"]["active_tab"].as_u64().unwrap() as usize;
    assert_eq!(
        s["Session"]["left"]["tabs"][active]["selected_names"],
        json!(["anchor.txt"])
    );
    assert_eq!(
        s["Session"]["left"]["tabs"][active]["cursor_name"],
        "anchor.txt"
    );
    assert!(s["Session"]["left"]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| !t["history_back"].as_array().unwrap().is_empty()));
}
fn assert_listing(cli: &mut Live, context: &Value, target: &Path, names: &[&str]) {
    cli.send("query path left");
    assert_eq!(cli.text_row("path"), vpath(target));
    let window =
        cli.query(json!({"ListWindow":{"tab":context["source"]["tab"],"offset":0,"len":50}}));
    let mut actual: Vec<_> = window["Window"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    let mut expected = names.to_vec();
    if target.parent().is_some() {
        expected.push("..");
    }
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected, "listing must be the actual destination");
}
fn assert_recent(cli: &mut Live, target: &FavoriteTarget) {
    let r = recents(cli);
    assert!(
        r["FolderSearch"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["target"] == json!(target)),
        "concrete recent missing: {r}"
    );
    assert!(!r.to_string().contains("remote_template"));
    assert!(!r.to_string().contains("\"kind\":\"template\""));
}
fn set_mtime(path: &Path, seconds: u64) {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(0x100).custom_flags(0x02000000); // WRITE_ATTRIBUTES / BACKUP_SEMANTICS for directories
    }
    let time = std::time::UNIX_EPOCH + Duration::from_secs(seconds);
    options
        .open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(time))
        .unwrap();
    assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), time);
}

#[test]
fn add_both_template_kinds_restart_query_api_resolve_and_navigate_concrete_local_recent() {
    let f = Fixture::new();
    let date: Vec<_> = DATE.split('-').collect();
    let target = f.target_root().join(format!(
        "reports/{}/{}/{}/{}-{}/{DATE}",
        date[0], date[1], date[2], date[0], date[1]
    ));
    fs::create_dir_all(&target).unwrap();
    fs::write(
        target.join("actual-report.txt"),
        b"saved-target listing witness",
    )
    .unwrap();
    let connection = quickthorn_core::ConnectionStore::at(f.stores.join("connections.toml"))
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Disconnected fixture".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "invalid.example".into(),
            port: 22,
            username: "fixture".into(),
            share: None,
            remote_root: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .unwrap();
    let entered = format!(
        "{}/reports/{{yyyy}}/{{mm}}/{{dd}}/{{yyyy-mm}}/{{yyyy-mm-dd}}",
        native("CLI_DYNAMIC_ROOT")
    );
    let canonical =
        template("{env:CLI_DYNAMIC_ROOT}/reports/{yyyy}/{mm}/{dd}/{yyyy-mm}/{yyyy-mm-dd}");
    let remote = FavoriteTarget::RemoteTemplate {
        connection_id: connection.id.clone(),
        template: "logs/{yyyy-mm-dd}".into(),
    };
    let mut writer = Live::start(f.workspace());
    let local_id = add(&mut writer, "Local reports", template(&entered));
    let remote_id = add(
        &mut writer,
        "Remote logs",
        FavoriteTarget::RemoteTemplate {
            connection_id: connection.id.clone(),
            template: "/logs/{yyyy-mm-dd}".into(),
        },
    );
    let rows = hotlist(&mut writer);
    assert_eq!(
        rows["entries"].as_array().unwrap().len(),
        [local_id.clone(), remote_id.clone()].len()
    );
    assert_eq!(rows["entries"][0]["target"], json!(canonical));
    assert_eq!(rows["entries"][1]["target"], json!(remote));
    writer.stop(&f, "add-restart-writer");
    let bytes = f.bytes();
    let doc: toml::Value = toml::from_str(std::str::from_utf8(&bytes).unwrap()).unwrap();
    assert_eq!(doc["version"].as_integer(), Some(4));
    let mut reader = Live::start(f.workspace());
    populate_panes(&mut reader, &f);
    let context = reader.context();
    let before = state(&mut reader);
    let r = resolve(&mut reader, &local_id, &context, "local-preview", false);
    assert_eq!(r["canonical_target"], json!(canonical));
    assert_eq!(r["class"], "no_io");
    assert_eq!(r["facts"]["local_date"], DATE);
    assert_eq!(r["facts"]["variables"], json!(["CLI_DYNAMIC_ROOT"]));
    assert_eq!(r["outcome"]["destination"]["target"], json!(local(&target)));
    let remote_r = resolve(&mut reader, &remote_id, &context, "remote-preview", false);
    let concrete_remote = json!({"kind":"saved_connection","connection_id":connection.id,"relative_path":format!("logs/{DATE}")});
    assert_eq!(
        remote_r["outcome"]["destination"]["target"],
        concrete_remote
    );
    assert_eq!(
        state(&mut reader),
        before,
        "query-api previews are pick-only"
    );
    let pick = reader.record(
        &format!("exec folders.resolve {}", json!({"favorite_id":remote_id})),
        "folder-destination",
    );
    assert_eq!(pick["target"], concrete_remote);
    let a = attempts(&mut reader);
    assert_eq!(
        a["pending_total"].as_u64().unwrap() + a["terminal_total"].as_u64().unwrap(),
        0,
        "remote pick admits zero connection attempts: {a}"
    );
    assert_eq!(
        state(&mut reader),
        before,
        "remote pick must preserve complete domain state"
    );

    assert_eq!(f.bytes(), bytes);
    let opened = go(
        &mut reader,
        json!({"id":local_id,"context":context,"intent":"local-open","expected":local(&target)}),
    );
    assert_eq!(opened["status"], "opened", "{opened}");
    assert_eq!(opened["resolution"]["canonical_target"], json!(canonical));
    assert_eq!(
        opened["resolution"]["outcome"]["destination"]["target"],
        json!(local(&target))
    );
    assert_listing(&mut reader, &context, &target, &["actual-report.txt"]);
    assert_recent(&mut reader, &local(&target));
    assert_eq!(
        hotlist(&mut reader)["entries"][0]["target"],
        json!(canonical)
    );
    assert_eq!(
        f.bytes(),
        bytes,
        "activation preserves the canonical dynamic store"
    );
    reader.stop(&f, "add-restart-reader");
}

#[test]
fn newest_preview_mismatch_refuses_then_fresh_acceptance_opens_new_child() {
    let f = Fixture::new();
    let builds = f.target_root().join("builds");
    fs::create_dir(&builds).unwrap();
    let older = ("release-1", 1_600_000_000);
    let shown = ("release-2", 1_700_000_000);
    let nonmatching = ("debug-9", 1_800_000_000);
    let candidates = [older, shown, nonmatching];
    for (name, timestamp) in candidates {
        let p = builds.join(name);
        fs::create_dir(&p).unwrap();
        set_mtime(&p, timestamp);
    }
    fs::write(builds.join("release-9.zip"), b"newer file cannot win").unwrap();
    set_mtime(&builds.join("release-9.zip"), 1_900_000_000);
    let mut writer = Live::start(f.workspace());
    let id = add(
        &mut writer,
        "Newest build",
        template("{env:CLI_DYNAMIC_ROOT}/builds/{newest:release-*}"),
    );
    writer.stop(&f, "newest-writer");
    let bytes = f.bytes();
    let mut cli = Live::start(f.workspace());
    populate_panes(&mut cli, &f);
    let context = cli.context();
    let r = resolve(&mut cli, &id, &context, "shown", true);
    assert_eq!(r["class"], "file_system");
    assert_eq!(
        r["facts"]["newest"]["name"],
        json!({"kind":"text","value":shown.0})
    );
    assert_eq!(
        r["outcome"]["destination"]["target"],
        json!(local(&builds.join(shown.0)))
    );
    let newest = builds.join("release-3");
    fs::create_dir(&newest).unwrap();
    fs::write(newest.join("newest-proof.txt"), b"fresh winner").unwrap();
    set_mtime(&newest, 2_000_000_000);
    let before = state(&mut cli);
    let changed = go(
        &mut cli,
        json!({"id":id,"context":context,"intent":"changed-newest","expected":r["outcome"]["destination"]["target"],"mode":"new_tab"}),
    );
    assert_eq!(changed["status"], "resolution_changed", "{changed}");
    assert_eq!(
        changed["resolution"]["outcome"]["destination"]["target"],
        json!(local(&newest))
    );
    assert_eq!(
        state(&mut cli),
        before,
        "mismatch must not allocate a tab, move cursor or teach recents"
    );
    assert_eq!(f.bytes(), bytes);
    let opened = go(
        &mut cli,
        json!({"id":id,"context":context,"intent":"fresh-newest","expected":local(&newest)}),
    );
    assert_eq!(opened["status"], "opened", "{opened}");
    assert_listing(&mut cli, &context, &newest, &["newest-proof.txt"]);
    assert_recent(&mut cli, &local(&newest));
    assert_eq!(f.bytes(), bytes);
    cli.stop(&f, "newest-reader");
}

#[test]
fn typed_undefined_no_match_and_no_repository_refuse_with_full_state_unchanged() {
    let f = Fixture::new();
    assert!(
        f.root.ancestors().all(|a| !a.join(".git").exists()),
        "no-repository fixture must have no ancestor marker"
    );
    let builds = f.target_root().join("builds");
    fs::create_dir(&builds).unwrap();
    fs::create_dir(builds.join("debug-only")).unwrap();
    fs::write(
        builds.join("release-file"),
        b"matching files are not folders",
    )
    .unwrap();
    let cases = [
        (
            "Undefined",
            "{env:CLI_TASK54_UNDEFINED}/{yyyy}",
            "undefined_variable",
        ),
        (
            "No match",
            "{env:CLI_DYNAMIC_ROOT}/builds/{newest:release-*}",
            "no_match",
        ),
        ("No repository", "{repo}/out", "no_repository"),
    ];
    let mut writer = Live::start(f.workspace());
    let ids: Vec<_> = cases
        .iter()
        .map(|(name, text, _)| add(&mut writer, name, template(text)))
        .collect();
    writer.stop(&f, "refusals-writer");
    let bytes = f.bytes();
    let mut cli = Live::start(f.workspace());
    populate_panes(&mut cli, &f);
    let context = cli.context();
    let before = state(&mut cli);
    for (i, ((_, text, kind), id)) in cases.iter().zip(ids).enumerate() {
        let r = resolve(&mut cli, &id, &context, &format!("error-preview-{i}"), true);
        assert_eq!(r["outcome"]["kind"], "error");
        assert_eq!(
            r["outcome"]["error"]["kind"]["DynamicTarget"]["error"]["kind"], *kind,
            "{r}"
        );
        assert_eq!(r["canonical_template"], *text);
        let expected = match *kind {
            "undefined_variable" => json!({"kind":kind,"name":"CLI_TASK54_UNDEFINED"}),
            "no_match" => json!({"kind":kind,"parent":local(&builds),"pattern":"release-*"}),
            "no_repository" => json!({"kind":kind,"start":local(&f.root)}),
            _ => unreachable!(),
        };
        assert_eq!(
            r["outcome"]["error"]["kind"]["DynamicTarget"]["error"],
            expected
        );
        let args = json!({"id":id,"context":context,"intent":format!("refuse-{i}"),"mode":"other_new_tab"});
        let mut refused = cli.record(
            &format!(
                "command-nowait {}",
                json!({"Execute":{"id":"hotlist.go","args":args}})
            ),
            "result",
        )["FolderOpen"]
            .clone();
        let deadline = Instant::now() + Duration::from_secs(20);
        while refused["status"] == "pending" {
            assert!(
                Instant::now() < deadline,
                "refusal still pending: {refused}"
            );
            refused = cli.query(json!({"FolderOpen":{"intent":format!("refuse-{i}")}}))
                ["FolderOpen"]
                .clone();
        }
        assert_eq!(refused["status"], "failed");
        assert_eq!(refused["error"]["kind"]["DynamicTarget"]["error"], expected);
        assert_eq!(
            state(&mut cli),
            before,
            "{kind} must preserve every pane/tab/history/selection/recent/job/connection"
        );
        assert_eq!(f.bytes(), bytes);
    }
    assert!(!f
        .target_root()
        .join(DATE.split('-').next().unwrap())
        .exists());
    cli.stop(&f, "typed-refusals-reader");
}

#[test]
fn confirmed_missing_creation_runs_ordered_ordinary_jobs_and_normal_provider_undo() {
    let f = Fixture::new();
    let mut writer = Live::start(f.workspace());
    let id = add(
        &mut writer,
        "Create date folders",
        template("{env:CLI_DYNAMIC_ROOT}/{yyyy}/{mm}"),
    );
    writer.stop(&f, "creation-writer");
    let bytes = f.bytes();
    let mut cli = Live::start(f.workspace());
    populate_panes(&mut cli, &f);
    let context = cli.context();
    let date: Vec<_> = DATE.split('-').collect();
    let segments = [date[0], date[1]];
    let target = f.target_root().join(segments[0]).join(segments[1]);
    let before = state(&mut cli);
    let missing = go(
        &mut cli,
        json!({"id":id,"context":context,"intent":"create-plan","expected":local(&target)}),
    );
    assert_eq!(missing["status"], "missing_folder", "{missing}");
    let plan = &missing["error"]["kind"]["DynamicTarget"]["error"]["plan"];
    assert_eq!(plan["creatable"], true, "{missing}");
    assert_eq!(plan["existing_ancestor"], json!(local(&f.target_root())));
    assert_eq!(plan["resolved"]["target"], json!(local(&target)));
    let missing_segments: Vec<_> = segments
        .iter()
        .map(|s| json!({"kind":"text","value":s}))
        .collect();
    assert_eq!(plan["missing"], json!(missing_segments));
    assert!(!f.target_root().join(segments[0]).exists());
    assert_eq!(state(&mut cli), before, "missing activation does no work");
    let create_command = "hotlist.create_missing_folder";
    let args = json!({"id":id,"capture":context,"intent":"create-plan","expected":local(&target)});
    let refusal = cli.record(
        &format!(
            "command-refused {}",
            json!({"Execute":{"id":create_command,"args":args}})
        ),
        "command-refused",
    );
    assert_eq!(refusal["kind"], "ConfirmationRequired");
    assert_eq!(refusal["target"], vpath(&target));
    // Task5.4 regression: the creation refusal must direct callers to creation.
    let action = refusal["action"].as_str().unwrap();
    assert!(
        action.contains(create_command),
        "missing-folder action must name the refused creation command: {action}"
    );
    assert_eq!(
        state(&mut cli),
        before,
        "unconfirmed creation queues no operation"
    );
    assert!(!f.target_root().join(segments[0]).exists());
    let mut confirmed = args;
    confirmed["confirmed"] = json!(true);
    let creation = cli.record(
        &format!("exec {create_command} {confirmed}"),
        "missing-folder-creation",
    );
    assert_eq!(creation["status"], "opened", "{creation}");
    assert!(
        target.is_dir(),
        "reported success must include the complete on-disk destination"
    );
    let created = creation["created"].as_array().unwrap();
    assert_eq!(created.len(), segments.len());
    let mut path = f.target_root();
    let mut prior_job = None;
    for (row, segment) in created.iter().zip(segments) {
        path.push(segment);
        assert!(
            path.is_dir(),
            "ordinary Mkdir must actually create {}",
            path.display()
        );
        assert_eq!(row["segment"], json!({"kind":"text","value":segment}));
        assert_eq!(row["target"], json!(local(&path)));
        let job_id = row["job"].as_u64().unwrap();
        if let Some(previous) = prior_job {
            assert!(job_id > previous, "ordered ordinary operations");
        }
        prior_job = Some(job_id);
        let job = cli.query(json!({"Job":{"job":job_id}}));
        assert_eq!(job["Job"]["state"], "Completed", "{job}");
        assert_eq!(job["Job"]["verb"], "mkdir");
        assert_eq!(job["Job"]["failure_count"], 0);
    }
    assert_eq!(
        cli.query(json!("Jobs"))["Jobs"].as_array().unwrap().len(),
        segments.len()
    );
    assert_listing(&mut cli, &context, &target, &[]);
    assert_recent(&mut cli, &local(&target));
    assert_eq!(f.bytes(), bytes);
    let undo = cli.query(json!("Undo"))["Undo"].clone();
    assert_eq!(undo["source_job_id"], created.last().unwrap()["job"]);
    assert_eq!(undo["operation_label"], "mkdir");
    #[cfg(any(target_os = "linux", windows))]
    {
        assert_eq!(undo["state"], "Ready", "{undo}");
        cli.send("exec file.undo");
        cli.send("wait");
        cli.query(json!("Jobs"));
        assert!(
            !target.exists(),
            "ordinary Undo removes the latest created leaf"
        );
        assert!(
            target.parent().unwrap().is_dir(),
            "earlier Mkdir is retained"
        );
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        // F100: a LocalProvider without stable identity supplies no strong proof.
        assert_eq!(
            undo["state"], "Unavailable",
            "normal provider policy: {undo}"
        );
        assert!(undo["disabled_reason"]
            .as_str()
            .is_some_and(|s| !s.is_empty()));
        let jobs = cli.query(json!("Jobs"));
        let refusal = cli.record(
            "command-refused {\"Execute\":{\"id\":\"file.undo\",\"args\":null}}",
            "command-refused",
        );
        assert_eq!(refusal["kind"], "UndoUnsupported", "{refusal}");
        assert_eq!(cli.query(json!("Jobs")), jobs);
        assert!(target.is_dir());
        assert!(target.parent().unwrap().is_dir());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    }
    cli.stop(&f, "creation-reader");
}
