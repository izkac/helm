//! F9/4.1 and 4.3: real workspace stdin commands and bounded shared queries.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_api::{FavoriteGroup, FavoriteMutation, FavoriteRecord};
use quickthorn_core::{FavoriteSnapshot, FavoriteStore};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    io::{BufRead, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver},
    thread::JoinHandle,
    time::{Duration, Instant},
};

struct Live {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
    errors: Option<JoinHandle<String>>,
}
impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Live {
    fn send(&mut self, line: &str) {
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
    }
    fn read(&self, prefix: &str) -> Value {
        let mut observed = Vec::new();
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|error| panic!("CLI output watchdog: {error}; {observed:?}"));
            if let Some(value) = line.strip_prefix(&format!("{prefix}: ")) {
                return serde_json::from_str(value).unwrap();
            }
            observed.push(line);
        }
    }
    fn query(&mut self, query: Value) -> Value {
        self.send(&format!("query-api {query}"));
        self.read("result")
    }
    fn exec(&mut self, id: &str, args: Value, prefix: &str) -> Value {
        self.send(&format!("exec {id} {args}"));
        self.read(prefix)
    }
    fn refused(&mut self, id: &str, args: Value, kind: &str) {
        self.send(&format!("exec-refused {id} {args}"));
        let refused = self.read("refused");
        assert_eq!(refused["id"], id);
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains("FavoritesInterchange"), "{error}");
        assert!(error.contains(kind), "{error}");
    }
    fn preview(&mut self, source: &str, path: &Path, options: Value) -> Value {
        let started = self.exec(
            "hotlist.import.preview",
            json!({"source":source,"path":path,"options":options}),
            "favorites-import-started",
        );
        assert_eq!(started["state"], "pending");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let result =
                self.query(json!({"FavoritesImportPreview":{"preview":started["preview"]}}));
            let window = result["FavoritesImportPreview"].clone();
            if window["state"] != "pending" {
                return window;
            }
            assert!(Instant::now() < deadline, "preview watchdog");
            std::thread::yield_now();
        }
    }
    fn hotlist(&mut self) -> Value {
        self.query(json!({"Hotlist":{"offset":0,"len":200}}))["Hotlist"].clone()
    }
    fn wait_for_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "CLI exit watchdog");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn finish(mut self) -> (ExitStatus, String) {
        drop(self.input.take());
        let status = self.wait_for_exit();
        (status, self.errors.take().unwrap().join().unwrap())
    }
    fn failed_directive(mut self, line: &str) -> (ExitStatus, String, String) {
        self.send(line);
        drop(self.input.take());
        let status = self.wait_for_exit();
        let stdout = self.lines.iter().collect::<Vec<_>>().join("\n");
        let stderr = self.errors.take().unwrap().join().unwrap();
        (status, stdout, stderr)
    }
    fn success(self) {
        let (status, error) = self.finish();
        assert!(status.success(), "{error}");
    }
    fn query_refused(mut self, query: Value, kind: &str) {
        // query-api intentionally exits on a typed API refusal.
        self.send(&format!("query-api {query}"));
        let (status, error) = self.finish();
        assert!(!status.success(), "query unexpectedly accepted");
        assert!(error.contains("FavoritesInterchange"), "{error}");
        assert!(error.contains(kind), "{error}");
    }
}

struct Fixture {
    root: tempfile::TempDir,
    stores: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            root: tempfile::tempdir().unwrap(),
            stores: tempfile::tempdir().unwrap(),
        };
        fs::create_dir(fixture.stores.path().join("queue")).unwrap();
        fixture
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }
    fn write(&self, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, text).unwrap();
        path
    }
    fn store(&self) -> FavoriteStore {
        FavoriteStore::at(self.stores.path().join("hotlist.toml"))
    }
    fn cli(&self) -> Live {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        cmd.env_clear().envs(
            ["SystemRoot", "TEMP", "TMP", "PATH"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        );
        for key in [
            "HOME",
            "USERPROFILE",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
            "APPDATA",
        ] {
            cmd.env(key, self.path("isolated-profile"));
        }
        cmd.current_dir(self.root.path());
        cmd.arg("workspace")
            .arg("--root")
            .arg(self.root.path())
            .arg("--queue")
            .arg(self.stores.path().join("queue"));
        for (flag, file) in [
            ("--session-store", "session.toml"),
            ("--settings-store", "settings.toml"),
            ("--connections-store", "connections.toml"),
            ("--hotlist-store", "hotlist.toml"),
        ] {
            cmd.arg(flag).arg(self.stores.path().join(file));
        }
        let mut child = cmd
            .args(["--no-auto-reconnect", "--fake-credentials"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            stderr.read_to_string(&mut text).unwrap();
            text
        });
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Live {
            child,
            input,
            lines,
            errors: Some(errors),
        }
    }
    fn baseline(&self) -> FavoriteSnapshot {
        let store = self.store();
        store
            .mutate(
                None,
                FavoriteMutation::SaveGroup {
                    group: FavoriteGroup {
                        id: String::new(),
                        name: "Existing group".into(),
                    },
                },
            )
            .unwrap();
        let group = store.load().unwrap().groups()[0].id.clone();
        let mut record = FavoriteRecord::folder(
            String::new(),
            "Existing",
            quickthorn_core::favorite_local_target(
                &quickthorn_vfs::VPath::parse("/C/existing").unwrap(),
            ),
        );
        record.group_id = Some(group);
        record.alias = Some("existing".into());
        record.quick_key = Some(9);
        store
            .mutate(None, FavoriteMutation::Add { record })
            .unwrap()
            .0
    }
}

fn assert_collection(window: &Value, snapshot: &FavoriteSnapshot) {
    assert_eq!(window["total"], snapshot.entries().len());
    assert_eq!(window["groups"], json!(snapshot.groups()));
    let rows = window["entries"].as_array().unwrap();
    assert_eq!(rows.len(), snapshot.entries().len());
    for (row, stored) in rows.iter().zip(snapshot.entries()) {
        assert_eq!(row["id"], stored.id);
        assert_eq!(row["name"], stored.name);
        assert_eq!(row["target"], json!(stored.folder_target().unwrap()));
        assert_eq!(row["group_id"], json!(stored.group_id));
        assert_eq!(row["alias"], json!(stored.alias));
        assert_eq!(row["quick_key"], json!(stored.quick_key));
    }
}

fn assert_restored(
    cli: &mut Live,
    store: &FavoriteStore,
    baseline: &FavoriteSnapshot,
    applied: &Value,
) {
    assert!(applied["undo_token"].is_string());
    let undone = cli.exec("hotlist.undo", json!({"expected_revision":applied["revision"],"mutation":{"kind":"undo","token":applied["undo_token"]}}), "favorite-mutation");
    assert_eq!(undone["changed"], true);
    let restored = store.load().unwrap();
    assert_eq!(restored.entries(), baseline.entries());
    assert_eq!(restored.groups(), baseline.groups());
    assert_collection(&cli.hotlist(), baseline);
}

#[test]
fn favorites_interchange_workspace_product_loop_has_real_saved_and_exported_records() {
    let f = Fixture::new();
    let baseline = f.baseline();
    let source = f.write("source.ini", format!("[DirMenu]\nmenu1=-Work\nmenu2=First\ncmd2=cd {0}/unvisited/first\nmenu3=Second\ncmd3=cd {0}/unvisited/second\nmenu4=Third\ncmd4=cd {0}/unvisited/third\nmenu5=--\nmenu6=-Discarded group\nmenu7=Discarded\ncmd7=cd {0}/unvisited/discarded\nmenu8=--\nmenu9=Command\ncmd9=touch {0}/must-not-execute\n", f.root.path().display()));
    let mut cli = f.cli();
    assert_collection(&cli.hotlist(), &baseline);
    let before = fs::read(f.store().path()).unwrap();
    let ready = cli.preview("total_commander", &source, json!({}));
    assert_eq!(ready["state"], "ready");
    assert_eq!(ready["counts"]["new"], 4);
    assert_eq!(ready["counts"]["skipped_command"], 1);
    assert_eq!(fs::read(f.store().path()).unwrap(), before);
    let rows = ready["candidates"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["label"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["First", "Second", "Third", "Discarded", "Command"]
    );
    assert_eq!(rows[4]["selectable"], false);
    assert_eq!(rows[4]["selected"], false);
    let matches = cli.query(json!({"FavoritesImportConnectionMatches":{"preview":ready["preview"],"candidate":rows[0]["id"]}}));
    assert_eq!(
        matches["FavoritesImportConnectionMatches"]["ids"],
        json!([])
    );
    // Reverse the explicit selection; source order wins, and exclusions win over selection.
    let applied = cli.exec("hotlist.import.apply", json!({"preview":ready["preview"],"expected_revision":ready["store_revision"],"select":[rows[3]["id"],rows[2]["id"],rows[1]["id"],rows[0]["id"]],"exclude":[rows[1]["id"],rows[3]["id"]]}), "favorites-import-applied");
    let store = f.store();
    let saved = store.load().unwrap();
    assert_eq!(
        saved
            .entries()
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["Existing", "First", "Third"]
    );
    assert_eq!(
        saved
            .groups()
            .iter()
            .map(|g| g.name.as_str())
            .collect::<Vec<_>>(),
        ["Existing group", "Work"]
    );
    assert_eq!(
        &saved.entries()[..baseline.entries().len()],
        baseline.entries()
    );
    assert_eq!(
        saved.entries()[1].group_id,
        Some(saved.groups()[1].id.clone())
    );
    assert_eq!(saved.entries()[2].group_id, saved.entries()[1].group_id);
    assert_eq!(
        applied["favorite_ids"],
        json!(saved.entries()[1..]
            .iter()
            .map(|r| &r.id)
            .collect::<Vec<_>>())
    );
    assert_eq!(applied["group_ids"], json!([saved.groups()[1].id]));
    assert_eq!(applied["revision"], saved.revision());
    assert_collection(&cli.hotlist(), &saved);
    let destination = f.path("export.toml");
    let exported = cli.exec(
        "hotlist.export",
        json!({"format":"quickthorn","path":destination}),
        "favorites-exported",
    );
    assert_eq!(exported["written"], saved.entries().len());
    let bytes = fs::read_to_string(&destination).unwrap();
    for name in ["Existing", "First", "Third", "Work"] {
        assert!(bytes.contains(name));
    }
    for name in ["Second", "Discarded"] {
        assert!(!bytes.contains(name));
    }
    assert_restored(&mut cli, &store, &baseline, &applied);
    let roundtrip = cli.preview("quickthorn", &destination, json!({}));
    assert_eq!(roundtrip["state"], "ready");
    assert_eq!(
        roundtrip["counts"]["already_saved"],
        baseline.entries().len()
    );
    assert_eq!(
        roundtrip["counts"]["new"],
        saved.entries().len() - baseline.entries().len()
    );
    let imported = cli.exec(
        "hotlist.import.apply",
        json!({"preview":roundtrip["preview"],"expected_revision":roundtrip["store_revision"]}),
        "favorites-import-applied",
    );
    let restored = store.load().unwrap();
    assert_eq!(
        restored
            .entries()
            .iter()
            .map(|r| (&r.name, &r.place))
            .collect::<Vec<_>>(),
        saved
            .entries()
            .iter()
            .map(|r| (&r.name, &r.place))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        restored
            .groups()
            .iter()
            .map(|g| &g.name)
            .collect::<Vec<_>>(),
        saved.groups().iter().map(|g| &g.name).collect::<Vec<_>>()
    );
    assert_ne!(restored.entries(), baseline.entries());
    assert_collection(&cli.hotlist(), &restored);
    assert_restored(&mut cli, &store, &baseline, &imported);
    let cancelled = cli.exec(
        "hotlist.import.cancel",
        json!({"preview":roundtrip["preview"]}),
        "favorites-import-cancelled",
    );
    assert_eq!(cancelled["preview"], roundtrip["preview"]);
    assert_collection(&cli.hotlist(), &baseline);
    cli.success();
    assert!(!f.path("unvisited").exists());
    assert!(!f.path("must-not-execute").exists());
}

#[test]
fn f9_workspace_generated_two_thousand_candidates_are_complete_bounded_cached_pages() {
    let f = Fixture::new();
    // Generated bounded paging fixture, not an external TC profile.
    let labels: Vec<_> = (0..2_000).map(|n| format!("Generated {n:04}")).collect();
    let mut source = String::from("[DirMenu]\n");
    for (n, label) in labels.iter().enumerate() {
        let slot = n + 1;
        source.push_str(&format!(
            "menu{slot}={label}\ncmd{slot}=cd %ROOT%/unvisited/{n}\n"
        ));
    }
    let source = f.write("generated-paging.ini", source);
    let options = json!({"encoding":"utf-8","variables":{"ROOT":f.root.path().to_str().unwrap()}});
    let mut cli = f.cli();
    let ready = cli.preview("total_commander", &source, options.clone());
    assert_eq!(ready["state"], "ready");
    assert_eq!(ready["total"], labels.len());
    assert_eq!(
        ready["candidates"].as_array().unwrap().len(),
        quickthorn_api::FAVORITES_IMPORT_DEFAULT_LEN as usize
    );
    assert_eq!(ready["counts"], json!({"new":labels.len()}));
    assert_eq!(ready["options"], options);
    assert_eq!(ready["limits_exceeded"], false);
    assert_eq!(ready["digest"].as_str().unwrap().len(), 64);
    assert!(ready["store_revision"].is_string());
    assert!(ready["connections_revision"].is_string());
    // Observations must use the cached source after preview, not reread this file.
    fs::remove_file(source).unwrap();
    let mut actual = Vec::new();
    let mut ids = HashSet::new();
    let width = quickthorn_api::FAVORITES_IMPORT_MAX_LEN as usize;
    for offset in (0..labels.len()).step_by(width) {
        let page = cli.query(json!({"FavoritesImportPreview":{"preview":ready["preview"],"offset":offset,"len":width,"status":"new"}}))["FavoritesImportPreview"].clone();
        assert_eq!(page["offset"], offset);
        assert_eq!(page["total"], labels.len());
        for field in [
            "counts",
            "digest",
            "store_revision",
            "connections_revision",
            "options",
        ] {
            assert_eq!(page[field], ready[field]);
        }
        let rows = page["candidates"].as_array().unwrap();
        assert_eq!(rows.len(), width.min(labels.len() - offset));
        for row in rows {
            assert_eq!(row["status"], "new");
            assert_eq!(row["selectable"], true);
            assert_eq!(row["selected"], true);
            assert!(row.get("matching_connection_ids").is_none());
            assert_eq!(row["matching_connection_count"], 0);
            assert!(ids.insert(row["id"].as_str().unwrap().to_owned()));
            actual.push(row["label"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(actual, labels);
    let tail = cli.query(
        json!({"FavoritesImportPreview":{"preview":ready["preview"],"offset":1900,"len":width}}),
    );
    assert_eq!(
        tail["FavoritesImportPreview"]["candidates"]
            .as_array()
            .unwrap()
            .len(),
        labels.len() - 1900
    );
    let empty = cli.query(
        json!({"FavoritesImportPreview":{"preview":ready["preview"],"status":"unsupported"}}),
    );
    assert_eq!(empty["FavoritesImportPreview"]["total"], 0);
    assert_eq!(empty["FavoritesImportPreview"]["counts"], ready["counts"]);
    assert!(!f.store().path().exists());
    cli.query_refused(
        json!({"FavoritesImportPreview":{"preview":ready["preview"],"len":500}}),
        "LimitExceeded { bound: PreviewWindow",
    );
    assert!(!f.path("unvisited").exists());
}

#[test]
fn f9_workspace_ambiguous_connection_ids_are_complete_cached_pages_and_cancel_is_stale() {
    let f = Fixture::new();
    // Owned generated endpoints with distinct IDs/nicknames and one shared endpoint.
    let ids: Vec<_> = (1..=quickthorn_api::FAVORITES_IMPORT_MAX_LEN as usize + 5)
        .rev()
        .map(|n| format!("c{n:016x}"))
        .collect();
    let mut connections = String::from("version = 1\n");
    for (n, id) in ids.iter().enumerate() {
        connections.push_str(&format!("[[connection]]\nid = \"{id}\"\nnickname = \"Generated endpoint {n}\"\nkind = \"sftp\"\nhost = \"example.invalid\"\nusername = \"fixture\"\nport = 22\nremote_root = \"/\"\n"));
    }
    let connections_path = f.stores.path().join("connections.toml");
    fs::write(&connections_path, &connections).unwrap();
    let source = f.write("ambiguous.ini", "[DirMenu]\nmenu1=Remote A\ncmd1=cd sftp://fixture@example.invalid/a\nmenu2=Remote B\ncmd2=cd sftp://fixture@example.invalid/b\n");
    let mut cli = f.cli();
    let ready = cli.preview("total_commander", &source, json!({}));
    assert_eq!(ready["state"], "ready");
    assert_eq!(ready["counts"], json!({"ambiguous_connection":2}));
    assert_eq!(fs::read_to_string(&connections_path).unwrap(), connections);
    let rows = ready["candidates"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    fs::remove_file(connections_path).unwrap();
    for row in rows {
        assert_eq!(row["matching_connection_count"], ids.len());
        assert!(row.get("matching_connection_ids").is_none());
        assert_eq!(row["status"], "ambiguous_connection");
        assert_eq!(row["selected"], false);
        assert_eq!(row["selectable"], false);
        let default = cli.query(json!({"FavoritesImportConnectionMatches":{"preview":ready["preview"],"candidate":row["id"]}}));
        assert_eq!(
            default["FavoritesImportConnectionMatches"]["ids"],
            json!(&ids[..quickthorn_api::FAVORITES_IMPORT_DEFAULT_LEN as usize])
        );
        let mut actual = Vec::new();
        let width = quickthorn_api::FAVORITES_IMPORT_MAX_LEN as usize;
        for offset in (0..ids.len()).step_by(width) {
            let page = cli.query(json!({"FavoritesImportConnectionMatches":{"preview":ready["preview"],"candidate":row["id"],"offset":offset,"len":width}}))["FavoritesImportConnectionMatches"].clone();
            assert_eq!(page["preview"], ready["preview"]);
            assert_eq!(page["candidate"], row["id"]);
            assert_eq!(page["total"], ids.len());
            assert_eq!(page["offset"], offset);
            let values = page["ids"].as_array().unwrap();
            assert_eq!(values.len(), width.min(ids.len() - offset));
            actual.extend(values.iter().map(|id| id.as_str().unwrap().to_owned()));
        }
        assert_eq!(actual, ids);
        let past_end = cli.query(json!({"FavoritesImportConnectionMatches":{"preview":ready["preview"],"candidate":row["id"],"offset":ids.len(),"len":width}}));
        assert_eq!(
            past_end["FavoritesImportConnectionMatches"]["ids"],
            json!([])
        );
        assert_eq!(
            past_end["FavoritesImportConnectionMatches"]["total"],
            ids.len()
        );
    }
    let attempts = cli.query(json!({"ConnectionAttempts":{"query":{}}}));
    let attempts = &attempts["ConnectionAttempts"];
    assert_eq!(attempts["pending"], json!([]));
    assert_eq!(attempts["terminal"], json!([]));
    assert_eq!(attempts["pending_total"], 0);
    assert_eq!(attempts["terminal_total"], 0);
    assert!(!f.store().path().exists());
    cli.exec(
        "hotlist.import.cancel",
        json!({"preview":ready["preview"]}),
        "favorites-import-cancelled",
    );
    cli.refused(
        "hotlist.import.apply",
        json!({"preview":ready["preview"],"expected_revision":ready["store_revision"]}),
        "StalePreview",
    );
    cli.query_refused(json!({"FavoritesImportConnectionMatches":{"preview":ready["preview"],"candidate":rows[0]["id"]}}), "StalePreview");
    assert!(!f.store().path().exists());
}

#[test]
fn f9_workspace_replacement_and_cancel_reject_retired_preview_queries_and_apply() {
    for (cancel, matches) in [(false, false), (false, true), (true, false)] {
        let f = Fixture::new();
        let baseline = f.baseline();
        let before = fs::read(f.store().path()).unwrap();
        let source = f.write(
            "retired.ini",
            format!(
                "[DirMenu]\nmenu1=Retired\ncmd1=cd {}/unvisited/retired\n",
                f.root.path().display()
            ),
        );
        let mut cli = f.cli();
        let old = cli.preview("total_commander", &source, json!({}));
        assert_eq!(old["state"], "ready");
        if cancel {
            cli.exec(
                "hotlist.import.cancel",
                json!({"preview":old["preview"]}),
                "favorites-import-cancelled",
            );
        } else {
            let replacement = f.write(
                "replacement.ini",
                format!(
                    "[DirMenu]\nmenu1=Replacement\ncmd1=cd {}/unvisited/replacement\n",
                    f.root.path().display()
                ),
            );
            let current = cli.preview("total_commander", &replacement, json!({}));
            assert_eq!(current["state"], "ready");
            assert_ne!(current["preview"], old["preview"]);
            assert_eq!(current["candidates"][0]["label"], "Replacement");
            assert_ne!(current["digest"], old["digest"]);
        }
        cli.refused(
            "hotlist.import.apply",
            json!({"preview":old["preview"],"expected_revision":old["store_revision"]}),
            "StalePreview",
        );
        assert_collection(&cli.hotlist(), &baseline);
        assert_eq!(fs::read(f.store().path()).unwrap(), before);
        let query = if matches {
            json!({"FavoritesImportConnectionMatches":{"preview":old["preview"],"candidate":old["candidates"][0]["id"]}})
        } else {
            json!({"FavoritesImportPreview":{"preview":old["preview"]}})
        };
        cli.query_refused(query, "StalePreview");
        assert_eq!(fs::read(f.store().path()).unwrap(), before);
        assert!(!f.path("unvisited").exists());
    }
}

#[test]
fn f9_workspace_connection_match_query_refuses_oversized_windows() {
    let f = Fixture::new();
    let source = f.write(
        "bounded.ini",
        format!(
            "[DirMenu]\nmenu1=Bounded\ncmd1=cd {}/unvisited\n",
            f.root.path().display()
        ),
    );
    let mut cli = f.cli();
    let ready = cli.preview("total_commander", &source, json!({}));
    assert_eq!(ready["state"], "ready");
    cli.query_refused(json!({"FavoritesImportConnectionMatches":{"preview":ready["preview"],"candidate":ready["candidates"][0]["id"],"len":500}}), "LimitExceeded { bound: PreviewWindow");
    assert!(!f.store().path().exists());
}

#[test]
fn f9_workspace_rejects_doctype_and_redacts_credential_rows_without_running_commands() {
    const SECRET: &str = "synthetic_workspace_private_marker_4_3";
    let f = Fixture::new();
    let baseline = f.baseline();
    let before = fs::read(f.store().path()).unwrap();
    let source = f.write("doctype.xml", "<!DOCTYPE DirectoryHotList [<!ENTITY target SYSTEM \"file:///must-not-read\">]><DirectoryHotList><HotDir Name=\"Rejected\" Path=\"&target;\"/></DirectoryHotList>");
    let mut cli = f.cli();
    let failed = cli.preview("double_commander", &source, json!({}));
    assert_eq!(failed["state"], "failed");
    assert_eq!(
        failed["error"],
        json!({"kind":"syntax","source":"double_commander","problem":"doctype_forbidden"})
    );
    assert_eq!(failed["candidates"], json!([]));
    let source = f.write("guards.ini", format!("[DirMenu]\nmenu1=-{SECRET}\nmenu2={SECRET}\ncmd2=cd sftp://fixture:{SECRET}@example.invalid/private\nmenu3=--\nmenu4=Command\ncmd4=touch {}/must-not-execute\n", f.root.path().display()));
    let ready = cli.preview("total_commander", &source, json!({}));
    assert_eq!(ready["state"], "ready");
    assert!(!ready.to_string().contains(SECRET));
    let rows = ready["candidates"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["status"], "unsupported");
    assert_eq!(rows[0]["reason"], "credentials");
    assert_eq!(rows[1]["status"], "skipped_command");
    assert!(rows
        .iter()
        .all(|row| row["selectable"] == false && row["selected"] == false));
    cli.refused(
        "hotlist.import.apply",
        json!({"preview":ready["preview"],"expected_revision":ready["store_revision"]}),
        "NothingSelected",
    );
    assert_collection(&cli.hotlist(), &baseline);
    assert_eq!(fs::read(f.store().path()).unwrap(), before);
    cli.success();
    assert!(!f.path("must-not-execute").exists());
}

fn assert_private_stdin_failure(f: &Fixture, line: &str, marker: &str) {
    let before = fs::read(f.store().path()).unwrap();
    let connections = f.stores.path().join("connections.toml");
    fs::write(&connections, "version=1\n").unwrap();
    let before_connections = fs::read(&connections).unwrap();
    let (status, stdout, stderr) = f.cli().failed_directive(line);
    assert!(
        !status.success(),
        "malformed interchange request was accepted"
    );
    assert!(!stdout.contains(marker), "stdout exposed rejected input");
    assert!(!stderr.contains(marker), "stderr exposed rejected input");
    assert!(!stderr.is_empty(), "failure needs a safe diagnostic");
    assert_eq!(fs::read(f.store().path()).unwrap(), before);
    assert_eq!(fs::read(connections).unwrap(), before_connections);
}

#[test]
fn f9_workspace_query_decode_failures_do_not_expose_credentials() {
    const MARKER: &str = "synthetic_stdin_query_private_4_1";
    let f = Fixture::new();
    f.baseline();
    let uri = format!("sftp://reader:{MARKER}@host/path");
    for variant in ["FavoritesImportPreview", "FavoritesImportConnectionMatches"] {
        for field in ["len", "offset"] {
            let query = json!({variant:{"preview":"import:c0000000000000000","candidate":"line1",field:uri}});
            assert_private_stdin_failure(&f, &format!("query-api {query}"), MARKER);
        }
        let query = json!({variant:uri});
        assert_private_stdin_failure(&f, &format!("query-api {query}"), MARKER);
    }
    let query =
        json!({"FavoritesImportPreview":{"preview":"import:c0000000000000000","status":uri}});
    assert_private_stdin_failure(&f, &format!("query-api {query}"), MARKER);
}

#[test]
fn f9_workspace_malformed_interchange_json_does_not_expose_credentials() {
    const MARKER: &str = "synthetic_stdin_command_private_4_1";
    let f = Fixture::new();
    f.baseline();
    let malformed = format!("{{\"field\":\"sftp://reader:{MARKER}@host/path\"");
    for directive in ["exec", "exec-nowait", "exec-refused"] {
        for id in [
            "hotlist.import.preview",
            "hotlist.import.apply",
            "hotlist.import.cancel",
            "hotlist.export",
        ] {
            assert_private_stdin_failure(&f, &format!("{directive} {id} {malformed}"), MARKER);
        }
    }
}

#[test]
fn f9_workspace_unrelated_malformed_json_keeps_its_diagnostic_context() {
    let f = Fixture::new();
    f.baseline();
    let (status, _, stderr) = f
        .cli()
        .failed_directive("exec nav.refresh {\"context\":\"unrelated_context_marker\"");
    assert!(!status.success());
    assert!(
        stderr.contains("unrelated_context_marker") && stderr.contains("got"),
        "{stderr}"
    );
}
