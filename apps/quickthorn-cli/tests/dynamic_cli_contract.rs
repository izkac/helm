//! Forge 5.3: actual workspace grammar, typed outcomes and domain effects.
#![cfg(feature = "dev-fixtures")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_api::{FavoriteMutation, FavoriteRecord, FavoriteTarget};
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
        Self {
            _temp: temp,
            root,
            stores,
        }
    }
    fn store(&self) -> quickthorn_core::FavoriteStore {
        quickthorn_core::FavoriteStore::at(self.stores.join("hotlist.toml"))
    }
    fn add(&self, record: FavoriteRecord) -> String {
        self.store()
            .mutate(None, FavoriteMutation::Add { record })
            .unwrap()
            .1
            .record_id
            .unwrap()
    }
    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        c.env_clear().envs(
            ["SystemRoot", "TEMP", "TMP", "PATH"]
                .into_iter()
                .filter_map(|k| std::env::var_os(k).map(|v| (k, v))),
        );
        for k in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
            c.env(k, &self.stores);
        }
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
        c.env("CLI_DYNAMIC_ROOT", &self.root);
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
/// A native reference to keep as text. Read literally, a Unix `${NAME}` would
/// itself hold a `{NAME}` token.
fn native_text(name: &str) -> String {
    if cfg!(windows) {
        native(name)
    } else {
        format!("${name}")
    }
}
struct Live {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
    errors: Option<std::thread::JoinHandle<String>>,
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
        let mut stderr = child.stderr.take().unwrap();
        let errors = std::thread::spawn(move || {
            let mut s = String::new();
            stderr.read_to_string(&mut s).unwrap();
            s
        });
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for l in std::io::BufReader::new(stdout).lines() {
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
        }
    }
    fn send(&mut self, s: &str) {
        writeln!(self.input.as_mut().unwrap(), "{s}").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
    }
    fn row(&mut self, prefix: &str) -> Value {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(20))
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
            if let Some(s) = line.strip_prefix(&format!("{prefix}: ")) {
                return serde_json::from_str(s).unwrap();
            }
        }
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
    fn stop(mut self) {
        self.send("quit");
        self.input.take();
        let status = self.child.wait().unwrap();
        let err = self.errors.take().unwrap().join().unwrap();
        assert!(status.success(), "{err}");
    }
    fn rejected(mut self) -> String {
        self.input.take();
        let status = self.child.wait().unwrap();
        let errors = self.errors.take().unwrap().join().unwrap();
        assert!(!status.success(), "request unexpectedly accepted");
        errors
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
fn resolve(
    cli: &mut Live,
    source: Value,
    context: &Value,
    intent: &str,
    filesystem: bool,
) -> Value {
    let mut r = cli.record(&format!("query dynamic-resolve {}", json!({"source":source,"context":context,"intent":intent,"generation":1,"allow_filesystem":filesystem})), "favorite-target-resolution");
    let deadline = Instant::now() + Duration::from_secs(15);
    while r["status"] == "pending" {
        assert!(Instant::now() < deadline, "resolution pending: {r}");
        r = cli.record(
            &format!(
                "query dynamic-status {}",
                json!({"intent":intent,"generation":1})
            ),
            "favorite-target-resolution",
        );
    }
    r
}

#[test]
fn prepared_dispatch_validates_binding_metadata_before_favorite_publication() {
    let f = Fixture::new();
    let mut cli = Live::start(f.workspace());
    let before = cli.query(json!("Workspace"));
    let bytes = fs::read(f.store().path()).ok();
    let command = json!({"Execute":{
        "id":"hotlist.add",
        "args":{"record":FavoriteRecord::folder("bad-chord","Bad chord",
            template("{env:CLI_DYNAMIC_ROOT}/{yyyy}"))},
        "binding_chord":"Ctrl+NotAKey"
    }});
    let error = cli.record(&format!("command-refused {command}"), "command-refused");
    assert_eq!(
        error["kind"],
        json!(quickthorn_api::ApiErrorKind::InvalidChord)
    );
    assert_eq!(fs::read(f.store().path()).ok(), bytes);
    assert_eq!(cli.query(json!("Workspace")), before);
    cli.stop();
}

#[test]
fn prepared_favorite_refusal_preserves_normalized_shortcut_diagnostics() {
    let f = Fixture::new();
    let mut cli = Live::start(f.workspace());
    let raw = "shift+ctrl+7";
    let normalized = quickthorn_core::normalize_binding_chord(Some(raw))
        .unwrap()
        .unwrap();
    let command = json!({"Execute":{"id":"hotlist.go",
        "args":{"id":"missing-favorite"},"binding_chord":raw}});
    let error = cli.record(&format!("command-refused {command}"), "command-refused");
    assert_eq!(
        error["kind"],
        json!(quickthorn_api::ApiErrorKind::FavoriteNotFound)
    );
    let reason = error["reason"].as_str().unwrap();
    assert!(reason.starts_with("Shortcut "), "{reason}");
    assert!(reason.contains(&normalized), "{reason}");
    assert!(error["action"].as_str().unwrap().contains("Open Favorites"));
    cli.stop();
}

#[test]
fn nowait_group_validates_binding_metadata_before_preparation() {
    let f = Fixture::new();
    let mut cli = Live::start(f.workspace());
    let command = json!({"Execute":{"id":"hotlist.open_group",
        "args":{"group_id":"missing-group"},"binding_chord":"Ctrl+NotAKey"}});
    cli.send(&format!("command-nowait {command}"));
    let error = cli.rejected();
    assert!(error.contains("InvalidChord"), "{error}");
    assert!(!f.store().path().exists());
}

#[test]
fn entered_input_shows_canonical_and_undefined_names_before_failed_save_then_saves_literal_choice()
{
    let f = Fixture::new();
    let mut cli = Live::start(f.workspace());
    let record = FavoriteRecord::folder(
        "",
        "Undefined",
        template(&format!("{}/{{yyyy}}", native("CLI_UNDEFINED_NAME"))),
    );
    // A stale revision fails AFTER the preview: this proves output is visible before Save.
    cli.send(&format!(
        "input-add {}",
        json!({"record":record,"expected_revision":"stale"})
    ));
    let preview = cli.row("favorite-input");
    assert_eq!(
        preview["targets"][0]["canonical_target"],
        json!(template("{env:CLI_UNDEFINED_NAME}/{yyyy}"))
    );
    assert_eq!(
        preview["targets"][0]["warnings"],
        json!([{"kind":"undefined_variable","name":"CLI_UNDEFINED_NAME"}])
    );
    assert!(!f.store().path().exists(), "stale Save must not publish");
    assert!(!cli.rejected().is_empty(), "actual stale Save must fail");
    let mut cli = Live::start(f.workspace());
    let saved = cli.record(
        &format!("input-add {}", json!({"record":record})),
        "favorite-mutation",
    );
    assert!(saved["record_id"].is_string());
    let literal_text = format!(
        "{}/{}-{{yyyy}}",
        f.root.display(),
        native_text("CLI_UNDEFINED_NAME")
    );
    let literal = FavoriteRecord::folder("", "Literal policy", template(&literal_text));
    cli.record(
        &format!(
            "input-add {}",
            json!({"record":literal,"native_variables":"literal"})
        ),
        "favorite-mutation",
    );
    cli.stop();
    let loaded = f.store().load().unwrap();
    assert_eq!(
        loaded.entries()[0].folder_target(),
        Some(&template("{env:CLI_UNDEFINED_NAME}/{yyyy}"))
    );
    assert_eq!(
        loaded.entries()[1].folder_target(),
        Some(&template(&literal_text))
    );
}

#[test]
fn fixed_local_date_drives_all_tokens_remote_and_restored_workspaces_separately_from_today() {
    let f = Fixture::new();
    for mode in ["normal", "restored", "hang-fixture"] {
        let mut c = f.workspace();
        c.args(["--fixed-local-date", "2040-02-29", "--today", "2001-01-01"]);
        if mode == "hang-fixture" {
            c.args(["--hang-list", "blocked"]);
        }
        let mut cli = Live::start(c);
        let context = cli.context();
        let before = cli.query(json!("Workspace"));
        let text = "{env:CLI_DYNAMIC_ROOT}/{yyyy}/{mm}/{dd}/{yyyy-mm}/{yyyy-mm-dd}";
        let r = resolve(
            &mut cli,
            json!({"kind":"draft","target":template(text)}),
            &context,
            "dates",
            false,
        );
        assert_eq!(r["facts"]["local_date"], "2040-02-29", "mode={mode}: {r}");
        let expected = local(&f.root.join("2040/02/29/2040-02/2040-02-29"));
        assert_eq!(r["outcome"]["destination"]["target"], json!(expected));
        let remote = resolve(
            &mut cli,
            json!({"kind":"draft","target":{"kind":"remote_template","connection_id":"saved-only","template":"logs/{yyyy-mm-dd}"}}),
            &context,
            "remote-date",
            false,
        );
        assert_eq!(
            remote["outcome"]["destination"]["target"],
            json!({"kind":"saved_connection","connection_id":"saved-only","relative_path":"logs/2040-02-29"})
        );
        assert_eq!(
            cli.query(json!("Workspace")),
            before,
            "preview cannot navigate"
        );
        cli.stop();
    }
}

#[test]
fn invalid_fixed_date_is_rejected_before_workspace_mutation_and_help_is_actual_binary() {
    let f = Fixture::new();
    for date in ["2027-02-29", "2040-2-29", "2040-13-01", "abcd-01-01"] {
        let output = f
            .workspace()
            .args(["--fixed-local-date", date])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{date}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("invalid local date"));
        assert_eq!(fs::read_dir(&f.stores).unwrap().count(), 0);
    }
    let out = f
        .command()
        .args(["workspace", "--help"])
        .env("COLUMNS", "100")
        .output()
        .unwrap();
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout)
        .unwrap()
        .replace("quickthorn-cli.exe", "quickthorn-cli");
    // Platform executable suffix and Clap's indented blank lines are not grammar.
    let help = help
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!("workspace_help", help);
}

#[test]
fn explicit_remote_input_strips_one_slash_but_generic_api_save_refuses_it() {
    let f = Fixture::new();
    let connection = quickthorn_core::ConnectionStore::at(f.stores.join("connections.toml"))
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Saved only".into(),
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
    let mut cli = Live::start(f.workspace());
    let remote = FavoriteRecord::folder(
        "",
        "Remote",
        FavoriteTarget::RemoteTemplate {
            connection_id: connection.id.clone(),
            template: "/logs/{yyyy}".into(),
        },
    );
    for keyword in ["exec-refused hotlist.add", "command-refused"] {
        let args = json!({"record":remote});
        let line = if keyword == "command-refused" {
            format!(
                "{keyword} {}",
                json!({"Execute":{"id":"hotlist.add","args":args}})
            )
        } else {
            format!("{keyword} {args}")
        };
        cli.record(
            &line,
            if keyword == "command-refused" {
                "command-refused"
            } else {
                "refused"
            },
        );
        assert!(!f.store().path().exists());
    }
    cli.send(&format!("input-add {}", json!({"record":remote})));
    let preview = cli.row("favorite-input");
    assert_eq!(
        preview["targets"][0]["canonical_target"]["template"],
        "logs/{yyyy}"
    );
    let saved = cli.row("favorite-mutation");
    assert!(saved["record_id"].is_string());
    let mut edit = f.store().load().unwrap().entries()[0].clone();
    let quickthorn_api::FavoritePlace::Folder(place) = &mut edit.place else {
        panic!()
    };
    place.target = FavoriteTarget::RemoteTemplate {
        connection_id: connection.id.clone(),
        template: "/archive/{yyyy}".into(),
    };
    let args =
        json!({"expected_revision":saved["revision"],"mutation":{"kind":"edit","record":edit}});
    let bytes = fs::read(f.store().path()).unwrap();
    cli.record(
        &format!(
            "command-refused {}",
            json!({"Execute":{"id":"hotlist.edit","args":args}})
        ),
        "command-refused",
    );
    assert_eq!(fs::read(f.store().path()).unwrap(), bytes);
    cli.send(&format!("input-edit {args}"));
    assert_eq!(
        cli.row("favorite-input")["targets"][0]["canonical_target"]["template"],
        "archive/{yyyy}"
    );
    cli.row("favorite-mutation");
    cli.stop();
    assert_eq!(
        f.store().load().unwrap().entries()[0].folder_target(),
        Some(&FavoriteTarget::RemoteTemplate {
            connection_id: connection.id,
            template: "archive/{yyyy}".into()
        })
    );
}

#[test]
fn dynamic_activation_expected_guard_creation_and_status_report_real_jobs_and_listing() {
    let f = Fixture::new();
    let id = f.add(FavoriteRecord::folder(
        "",
        "Create date",
        template("{env:CLI_DYNAMIC_ROOT}/{yyyy}/{mm}"),
    ));
    let mut c = f.workspace();
    c.args(["--fixed-local-date", "2040-02-29"]);
    let mut cli = Live::start(c);
    let context = cli.context();
    let before = cli.query(json!("Workspace"));
    let r = resolve(
        &mut cli,
        json!({"kind":"favorite","id":id}),
        &context,
        "preview",
        false,
    );
    let expected = r["outcome"]["destination"]["target"].clone();
    let changed = cli.record(
        &format!(
            "exec hotlist.go {}",
            json!({"id":id,"context":context,"intent":"changed","expected":local(&f.root)})
        ),
        "folder-open",
    );
    assert_eq!(changed["status"], "resolution_changed");
    assert_eq!(cli.query(json!("Workspace")), before);
    let missing = cli.record(
        &format!(
            "exec hotlist.go {}",
            json!({"id":id,"context":context,"intent":"create","generation":7,"expected":expected})
        ),
        "folder-open",
    );
    assert_eq!(missing["status"], "missing_folder", "{missing}");
    assert!(!f.root.join("2040").exists());
    let args = json!({"id":id,"capture":context,"intent":"create","expected":expected});
    let jobs_before = cli.query(json!("Jobs"));
    let refused = cli.record(
        &format!(
            "command-refused {}",
            json!({"Execute":{"id":"hotlist.create_missing_folder","args":args}})
        ),
        "command-refused",
    );
    assert!(
        refused.to_string().contains("ConfirmationRequired"),
        "{refused}"
    );
    assert!(!f.root.join("2040").exists());
    assert_eq!(
        cli.query(json!("Jobs")),
        jobs_before,
        "unconfirmed creation queues no job"
    );
    let mut confirmed = args;
    confirmed["confirmed"] = json!(true);
    let pending = cli.record(
        &format!("exec-nowait hotlist.create_missing_folder {confirmed}"),
        "missing-folder-creation",
    );
    assert_eq!(
        pending["status"], "pending",
        "queued work is not opened: {pending}"
    );
    assert!(pending["current_job"].is_number(), "{pending}");
    let creation = cli.record(
        &format!("exec hotlist.create_missing_folder {confirmed}"),
        "missing-folder-creation",
    );
    assert_eq!(
        creation["status"], "opened",
        "settled creation must be actual terminal result: {creation}"
    );
    let segments = ["2040", "02"];
    assert_eq!(
        creation["created"].as_array().unwrap().len(),
        segments.len()
    );
    for (item, name) in creation["created"].as_array().unwrap().iter().zip(segments) {
        assert_eq!(item["segment"], json!({"kind":"text","value":name}));
        let job = cli.query(json!({"Job":{"job":item["job"]}}));
        assert!(
            job.to_string().contains("Completed"),
            "real ordinary job: {job}"
        );
    }
    assert!(f.root.join("2040/02").is_dir());
    let status = cli.record(
        "query creation-status {\"intent\":\"create\"}",
        "missing-folder-creation",
    );
    assert_eq!(status["created"], creation["created"]);
    let path = cli.record("query pane-chrome left", "pane-chrome");
    assert_eq!(
        path["path"],
        json!(quickthorn_vfs::VPath::from_os_path(&f.root.join("2040/02"))
            .unwrap()
            .display())
    );
    cli.stop();
}

#[test]
fn group_nowait_has_caller_owned_exact_status_and_cancel_while_provider_is_blocked() {
    let f = Fixture::new();
    let (_, g) = f
        .store()
        .mutate(
            None,
            FavoriteMutation::SaveGroup {
                group: quickthorn_api::FavoriteGroup {
                    id: "".into(),
                    name: "Dynamic".into(),
                },
            },
        )
        .unwrap();
    let _ = g;
    let group_id = f.store().load().unwrap().groups()[0].id.clone();
    let mut record = FavoriteRecord::folder(
        "",
        "Blocked",
        quickthorn_core::favorite_local_target(
            &quickthorn_vfs::VPath::parse("/blocked/held").unwrap(),
        ),
    );
    record.group_id = Some(group_id.clone());
    f.add(record);
    let mut dynamic =
        FavoriteRecord::folder("", "Dynamic", template("{env:CLI_DYNAMIC_ROOT}/{yyyy}"));
    dynamic.group_id = Some(group_id.clone());
    f.add(dynamic);
    let mut c = f.workspace();
    c.args(["--hang-list", "blocked", "--fixed-local-date", "2040-02-29"]);
    let mut cli = Live::start(c);
    let context = cli.context();
    let start = cli.record(
        &format!(
            "exec-nowait hotlist.open_group {}",
            json!({"group_id":group_id,"context":context,"intent":"known-group","generation":19})
        ),
        "group-open-status",
    );
    assert_eq!(start["intent"], "known-group");
    assert_eq!(start["generation"], 19);
    assert_eq!(start["status"], "pending");
    // Slow means the worker is inside the read that never answers. Cancelling
    // sooner would let it stop before that, and `quit` would have nothing to
    // leave behind.
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let status = cli.record(
            "query group-status {\"intent\":\"known-group\",\"generation\":19}",
            "group-open-status",
        );
        assert_eq!(status["status"], "pending", "{status}");
        if status["progress"] != "normal" {
            break;
        }
        assert!(Instant::now() < until, "the read never blocked: {status}");
        std::thread::sleep(Duration::from_millis(20));
    }
    cli.send("exec folders.cancel {\"intent\":\"known-group\"}");
    let status = cli.record(
        "query group-status {\"intent\":\"known-group\",\"generation\":19}",
        "group-open-status",
    );
    assert_eq!(status["status"], "cancelled", "{status}");
    cli.stop();
}

#[test]
fn edits_preserve_hydrated_canonical_pair_side_and_metadata_while_converting_only_changed_text() {
    let f = Fixture::new();
    let kept = format!(
        "{}/{}-{{yyyy}}",
        f.root.display(),
        native_text("CLI_UNDEFINED_KEPT")
    );
    let mut record = FavoriteRecord {
        id: String::new(),
        name: "Pair".into(),
        place: quickthorn_api::FavoritePlace::Pair {
            left: template(&kept).into(),
            right: template("{env:CLI_DYNAMIC_ROOT}/{yyyy}").into(),
        },
        group_id: None,
        alias: Some("pair".into()),
        quick_key: None,
    };
    record.id = f.add(record.clone());
    let mut cli = Live::start(f.workspace());
    record.name = "Only metadata first".into();
    let revision = f.store().load().unwrap().revision();
    cli.send(&format!(
        "input-edit {}",
        json!({"expected_revision":revision,"mutation":{"kind":"edit","record":record}})
    ));
    assert_eq!(cli.row("favorite-input")["targets"], json!([]));
    let saved = cli.row("favorite-mutation");
    let quickthorn_api::FavoritePlace::Pair { right, .. } = &mut record.place else {
        panic!()
    };
    right.target = template(&format!("{}/{{mm}}", native("CLI_UNDEFINED_CHANGED")));
    right.view = Some(quickthorn_api::FavoriteViewPreset {
        filter: Some("*.txt".into()),
        ..Default::default()
    });
    cli.send(&format!(
        "input-edit {}",
        json!({"expected_revision":saved["revision"],"mutation":{"kind":"edit","record":record}})
    ));
    let preview = cli.row("favorite-input");
    assert_eq!(preview["targets"].as_array().unwrap().len(), 1);
    assert_eq!(preview["targets"][0]["side"], "right");
    assert_eq!(
        preview["targets"][0]["canonical_target"],
        json!(template("{env:CLI_UNDEFINED_CHANGED}/{mm}"))
    );
    cli.row("favorite-mutation");
    cli.stop();
    let loaded = f.store().load().unwrap();
    let quickthorn_api::FavoritePlace::Pair { left, right } = &loaded.entries()[0].place else {
        panic!()
    };
    assert_eq!(left.target, template(&kept));
    assert_eq!(right.target, template("{env:CLI_UNDEFINED_CHANGED}/{mm}"));
    assert_eq!(
        right.view.as_ref().unwrap().filter.as_deref(),
        Some("*.txt")
    );
    assert_eq!(loaded.entries()[0].alias.as_deref(), Some("pair"));
}

#[test]
fn literal_add_current_and_invalid_entered_remote_and_template_inputs_preserve_domain_state() {
    let f = Fixture::new();
    let text = f
        .root
        .join("{3F2504E0-4F89-11D3-9A0C-0305E82C3301}%data%$name@alias");
    fs::create_dir(&text).unwrap();
    let mut cli = Live::start(f.workspace());
    cli.record(
        &format!(
            "input-add {}",
            json!({"record":FavoriteRecord::folder("", "Literal", local(&text))})
        ),
        "favorite-mutation",
    );
    cli.record("input-add null", "favorite-mutation");
    cli.stop();
    let original = fs::read(f.store().path()).unwrap();
    let snapshot = f.store().load().unwrap();
    assert_eq!(snapshot.entries()[0].folder_target(), Some(&local(&text)));
    assert_eq!(snapshot.entries()[1].folder_target(), Some(&local(&f.root)));
    for target in [
        template("{env:CLI_DYNAMIC_ROOT}/{YYYY}"),
        template(&"x".repeat(4097)),
        FavoriteTarget::RemoteTemplate {
            connection_id: "unconnected".into(),
            template: "//logs/{yyyy}".into(),
        },
        FavoriteTarget::RemoteTemplate {
            connection_id: "unconnected".into(),
            template: "sftp://host/logs".into(),
        },
        FavoriteTarget::RemoteTemplate {
            connection_id: "unconnected".into(),
            template: "logs/../{yyyy}".into(),
        },
        FavoriteTarget::RemoteTemplate {
            connection_id: "unconnected".into(),
            template: "{home}/logs".into(),
        },
    ] {
        let mut cli = Live::start(f.workspace());
        cli.send(&format!(
            "input-add {}",
            json!({"record":FavoriteRecord::folder("", "Invalid", target)})
        ));
        let error = cli.rejected();
        assert!(
            error.contains("template") || error.contains("local") || error.contains("token"),
            "{error}"
        );
        assert_eq!(fs::read(f.store().path()).unwrap(), original);
    }
}

#[test]
fn generic_draft_query_preserves_core_input_preparation_and_explicit_filesystem_pick_reference() {
    let f = Fixture::new();
    fs::write(f.root.join(".git"), b"gitdir: fixture marker").unwrap();
    let docs = f.root.join("docs");
    fs::create_dir(&docs).unwrap();
    fs::write(docs.join("proof.txt"), b"actual alias destination").unwrap();
    let mut favorite = FavoriteRecord::folder("", "Repo", template("{repo}"));
    favorite.alias = Some("repo".into());
    let id = f.add(favorite);
    let original = fs::read(f.store().path()).unwrap();
    let mut c = f.workspace();
    c.args(["--fixed-local-date", "2040-02-29"]);
    let mut cli = Live::start(c);
    let context = cli.context();
    let before = cli.query(json!("Workspace"));
    let q = json!({"ResolveFavoriteTarget":{"query":{"source":{"kind":"draft","target":{"kind":"remote_template","connection_id":"draft","template":"/logs/{yyyy}"}},"intent":"raw-draft","generation":4,"context":context}}});
    let mut raw = cli.query(q)["FavoriteTargetResolution"].clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    while raw["status"] == "pending" {
        assert!(Instant::now() < deadline);
        raw = cli.query(json!({"FavoriteTargetResolution":{"intent":"raw-draft","generation":4}}))
            ["FavoriteTargetResolution"]
            .clone();
    }
    assert_eq!(raw["canonical_template"], "logs/{yyyy}");
    assert_eq!(
        raw["outcome"]["destination"]["target"]["relative_path"],
        "logs/2040"
    );
    let refused = resolve(
        &mut cli,
        json!({"kind":"favorite","id":id}),
        &context,
        "no-permission",
        false,
    );
    assert_eq!(refused["class"], "file_system");
    assert_eq!(refused["outcome"]["kind"], "error");
    assert!(refused.to_string().contains("needs_resolution"));
    let explicit = resolve(
        &mut cli,
        json!({"kind":"favorite","id":id}),
        &context,
        "explicit-repo",
        true,
    );
    assert_eq!(explicit["facts"]["repository_root"], json!(local(&f.root)));
    let reference = json!({"intent":"explicit-repo","generation":1});
    let pick = cli.record(
        &format!(
            "exec folders.resolve {}",
            json!({"path":"@repo/docs/","dynamic_resolution":reference})
        ),
        "folder-destination",
    );
    assert_eq!(pick["target"], json!(local(&docs)));
    assert_eq!(pick["alias"]["dynamic_resolution"], reference);
    assert_eq!(cli.query(json!("Workspace")), before);
    assert_eq!(fs::read(f.store().path()).unwrap(), original);
    cli.record(&format!("exec folders.open {}", json!({"intent":"pick-open","context":context,"destination":{"target":pick["target"]},"alias_expectation":{"text":pick["alias"]["text"],"target":pick["target"],"store_revision":pick["alias"]["store_revision"],"directory_intent":true,"bare":false,"dynamic_resolution":reference}})), "folder-open");
    let window =
        cli.query(json!({"ListWindow":{"tab":context["source"]["tab"],"offset":0,"len":20}}));
    assert!(window["Window"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["name"] == "proof.txt"));
    if docs.parent().is_some() {
        assert!(window["Window"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == ".."));
    }
    cli.stop();
}

#[test]
fn command_nowait_allocates_group_identity_before_preparation_and_wait_finishes_actual_tabs() {
    let f = Fixture::new();
    let destination = f.root.join("2040");
    fs::create_dir(&destination).unwrap();
    fs::write(destination.join("group-proof.txt"), b"actual group target").unwrap();
    f.store()
        .mutate(
            None,
            FavoriteMutation::SaveGroup {
                group: quickthorn_api::FavoriteGroup {
                    id: "".into(),
                    name: "Dates".into(),
                },
            },
        )
        .unwrap();
    let group = f.store().load().unwrap().groups()[0].id.clone();
    let mut r = FavoriteRecord::folder("", "Date", template("{env:CLI_DYNAMIC_ROOT}/{yyyy}"));
    r.group_id = Some(group.clone());
    f.add(r);
    let mut c = f.workspace();
    c.args(["--fixed-local-date", "2040-02-29"]);
    let mut cli = Live::start(c);
    let started = cli.record(
        &format!(
            "command-nowait {}",
            json!({"Execute":{"id":"hotlist.open_group","args":{"group_id":group}}})
        ),
        "result",
    )["GroupOpenStatus"]
        .clone();
    let intent = started["intent"].as_str().unwrap();
    assert!(!intent.is_empty());
    assert_eq!(started["generation"], 0);
    assert_eq!(started["status"], "pending");
    cli.send("wait");
    let done = cli.record(
        &format!(
            "query group-status {}",
            json!({"intent":intent,"generation":0})
        ),
        "group-open-status",
    );
    assert_eq!(done["status"], "complete", "{done}");
    assert_eq!(
        done["result"]["entries"][0]["outcome"]["kind"], "opened",
        "{done}"
    );
    let context = cli.context();
    let listing =
        cli.query(json!({"ListWindow":{"tab":context["source"]["tab"],"offset":0,"len":20}}));
    assert!(
        listing["Window"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == "group-proof.txt"),
        "{listing}"
    );
    cli.stop();
}

#[cfg(windows)]
#[test]
fn dynamic_query_keeps_nonunicode_native_destination_identity() {
    use std::os::windows::ffi::OsStringExt;
    let f = Fixture::new();
    let native_component = std::ffi::OsString::from_wide(&[b'n' as u16, 0xd800, b'x' as u16]);
    let exact = f.root.join(native_component);
    let mut c = f.workspace();
    c.env("CLI_NATIVE_DEST", &exact);
    let mut cli = Live::start(c);
    let context = cli.context();
    let resolved = resolve(
        &mut cli,
        json!({"kind":"draft","target":template("{env:CLI_NATIVE_DEST}")}),
        &context,
        "native",
        false,
    );
    assert_eq!(
        resolved["outcome"]["destination"]["target"],
        json!(local(&exact))
    );
    assert_eq!(resolved["facts"]["variables"], json!(["CLI_NATIVE_DEST"]));
    assert_eq!(resolved["canonical_template"], "{env:CLI_NATIVE_DEST}");
    cli.stop();
}
