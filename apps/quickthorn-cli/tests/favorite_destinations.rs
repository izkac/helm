//! Favorites-as-destinations through the real workspace stdin API transport.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

struct Fixture {
    _temp: tempfile::TempDir,
    source: PathBuf,
    destination: PathBuf,
    elsewhere: PathBuf,
    stores: PathBuf,
    queue: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let destination = temp.path().join("archive");
        let elsewhere = temp.path().join("elsewhere");
        let stores = temp.path().join("stores");
        let queue = temp.path().join("queue");
        for path in [&source, &destination, &elsewhere, &stores, &queue] {
            fs::create_dir(path).unwrap();
        }
        fs::write(source.join("chosen-a"), b"first recorded payload").unwrap();
        fs::write(
            source.join("chosen-b"),
            b"second, distinct recorded payload",
        )
        .unwrap();
        fs::write(source.join("decoy"), b"unselected original").unwrap();
        fs::write(elsewhere.join("chosen-a"), b"wrong listing payload").unwrap();
        Self {
            _temp: temp,
            source,
            destination,
            elsewhere,
            stores,
            queue,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command.env_clear().envs(
            ["SystemRoot", "TEMP", "TMP", "PATH"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        );
        for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
            command.env(key, &self.stores);
        }
        command
            .arg("workspace")
            .arg("--root")
            .arg(&self.source)
            .arg("--queue")
            .arg(&self.queue)
            .arg("--session-store")
            .arg(self.stores.join("session.toml"))
            .arg("--settings-store")
            .arg(self.stores.join("settings.toml"))
            .arg("--connections-store")
            .arg(self.stores.join("connections.toml"))
            .arg("--hotlist-store")
            .arg(self.stores.join("hotlist.toml"))
            .arg("--no-auto-reconnect")
            .arg("--fake-credentials")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn journal(&self) -> Vec<u8> {
        fs::read(self.queue.join("queue.jsonl")).unwrap()
    }
}

struct LiveCli {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
    errors: Option<std::thread::JoinHandle<String>>,
}

impl LiveCli {
    fn start(mut command: Command) -> Self {
        let mut child = command.spawn().unwrap();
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
        let mut cli = Self {
            child,
            input,
            lines,
            errors: Some(errors),
        };
        cli.send("wait");
        cli.query(json!("Workspace"));
        cli
    }

    fn send(&mut self, line: &str) {
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
    }

    fn result(&mut self) -> Value {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|error| {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    let errors = self.errors.take().unwrap().join().unwrap();
                    panic!("CLI response {error}: {errors}")
                });
            if let Some(value) = line.strip_prefix("result: ") {
                let value: Value = serde_json::from_str(value).unwrap();
                // Every success must deserialize as the actual shared result contract.
                let _: quickthorn_api::QueryResult = serde_json::from_value(value.clone()).unwrap();
                return value;
            }
        }
    }

    fn query(&mut self, query: Value) -> Value {
        let _: quickthorn_api::Query = serde_json::from_value(query.clone()).unwrap();
        self.send(&format!("query-api {query}"));
        self.result()
    }

    fn workspace(&mut self) -> Value {
        self.query(json!("Workspace"))["Workspace"].clone()
    }

    fn window(&mut self, tab: Value) -> Value {
        self.query(json!({"ListWindow":{"tab":tab,"offset":0,"len":50}}))["Window"].clone()
    }

    fn left_source(&mut self) -> Value {
        let snapshot = self.workspace();
        let tab = snapshot["left"]["active_tab"].clone();
        let window = self.window(tab.clone());
        json!({"source_id":window["source_id"],"pane":"left","tab":tab,
            "generation":window["generation"],"fallback_index":null})
    }

    fn add(&mut self, target: Value, name: &str) -> String {
        self.send(&format!(
            "exec hotlist.add {}",
            json!({"record":{"id":"","name":name,"target":target}})
        ));
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(30)).unwrap();
            if let Some(value) = line.strip_prefix("favorite-mutation: ") {
                let result: quickthorn_api::FavoriteMutationResult =
                    serde_json::from_str(value).unwrap();
                return result.record_id.unwrap();
            }
        }
    }

    fn resolve(&mut self, id: &str) -> Value {
        self.query(json!({"ResolveTransferDestination":{"query":{"input":{"kind":"favorite","id":id},"context":null,"generation":7}}}))["TransferDestination"].clone()
    }

    fn settled(&mut self, job: &Value) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let info = self.query(json!({"Job":{"job":job}}))["Job"].clone();
            if [
                "Completed",
                "CompletedWithErrors",
                "Failed",
                "Cancelled",
                "AwaitingDecision",
            ]
            .contains(&info["state"].as_str().unwrap())
            {
                return info;
            }
            assert!(Instant::now() < deadline, "job did not settle: {info}");
            std::thread::yield_now();
        }
    }

    fn finish(mut self, expected_error: Option<quickthorn_api::ApiErrorKind>) {
        self.input.take();
        let status = self.child.wait().unwrap();
        let errors = self.errors.take().unwrap().join().unwrap();
        match expected_error {
            Some(kind) => {
                assert!(!status.success(), "refused query must exit unsuccessfully");
                assert!(
                    errors.lines().any(|line| line
                        .strip_prefix(&format!("{kind:?}"))
                        .is_some_and(|tail| tail.starts_with(":") || tail.starts_with(" `"))),
                    "{errors}"
                );
            }
            None => assert!(status.success(), "{errors}"),
        }
    }
}

impl Drop for LiveCli {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn local_target(path: &Path) -> Value {
    serde_json::to_value(quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).unwrap()).unwrap(),
    ))
    .unwrap()
}

#[test]
fn recorded_inactive_left_marks_copy_and_move_exact_bytes_only_after_confirmation() {
    for operation in ["Copy", "Move"] {
        let fixture = Fixture::new();
        let mut cli = LiveCli::start(fixture.command());
        let favorite = cli.add(local_target(&fixture.destination), "Archive");
        cli.send("exec select.pattern {\"pattern\":\"chosen-*\"}");
        let source = cli.left_source();
        cli.send("exec panel.switch");
        let before = cli.workspace();
        assert_eq!(before["active_side"], "right");
        let left = cli.window(before["left"]["active_tab"].clone());
        let journal = fixture.journal();
        let store = fs::read(fixture.stores.join("hotlist.toml")).unwrap();
        let destination = cli.resolve(&favorite);
        assert_eq!(destination["generation"], 7);
        assert_eq!(
            destination["destination"]["availability"]["kind"],
            "available"
        );
        let text = destination["destination"]["editable_text"]
            .as_str()
            .unwrap();
        assert!(text.ends_with('/') || text.ends_with('\\'));
        let draft = cli.query(json!({"PrepareRecordedTransfer":{"operation":operation,
            "source":{"kind":"pane","source":source},"destination":text}}))["TransferDraft"]
            .clone();
        assert_eq!(draft["origin"], json!({"kind":"pane","pane":"left"}));
        assert_eq!(draft["count"], 2);
        let expected_bytes = fs::read(fixture.source.join("chosen-a")).unwrap().len()
            + fs::read(fixture.source.join("chosen-b")).unwrap().len();
        assert_eq!(draft["total_bytes"], expected_bytes);
        let validation = cli
            .query(json!({"ValidateTransfer":{"capture":draft["capture"],"destination":text}}))
            ["TransferValidation"]
            .clone();
        assert_eq!(validation["interpretation"], "Directory");
        assert!(validation["refusal"].is_null(), "{validation}");
        assert_eq!(cli.workspace(), before);
        assert_eq!(cli.window(before["left"]["active_tab"].clone()), left);
        assert_eq!(cli.query(json!("Jobs"))["Jobs"], json!([]));
        assert_eq!(fixture.journal(), journal);
        assert_eq!(
            fs::read(fixture.stores.join("hotlist.toml")).unwrap(),
            store
        );
        assert_eq!(fs::read_dir(&fixture.destination).unwrap().count(), 0);

        // Replace the invoking pane's chosen set and listing with discriminating decoys.
        cli.send("exec panel.switch");
        cli.send("exec select.clear");
        cli.send("exec select.pattern {\"pattern\":\"decoy\"}");
        cli.send(&format!(
            "navigate {}",
            json!(quickthorn_vfs::VPath::from_os_path(&fixture.elsewhere)
                .unwrap()
                .display())
        ));
        cli.send("wait");
        cli.send("exec select.pattern {\"pattern\":\"chosen-*\"}");
        cli.send(&format!("command-nowait {}", json!({"ConfirmTransfer":{"capture":draft["capture"],"destination":text,"interpretation":"Directory"}})));
        let confirmation = cli.result()["TransferConfirmation"].clone();
        assert!(
            confirmation["validation"]["refusal"].is_null(),
            "{confirmation}"
        );
        let info = cli.settled(&confirmation["job"]);
        assert_eq!(info["state"], "Completed", "{info}");
        assert_eq!(info["progress"]["bytes_done"], expected_bytes);
        assert_eq!(
            cli.query(json!("Jobs"))["Jobs"].as_array().unwrap().len(),
            1
        );
        for (name, bytes) in [
            ("chosen-a", b"first recorded payload".as_slice()),
            ("chosen-b", b"second, distinct recorded payload".as_slice()),
        ] {
            assert_eq!(fs::read(fixture.destination.join(name)).unwrap(), bytes);
            if operation == "Copy" {
                assert_eq!(fs::read(fixture.source.join(name)).unwrap(), bytes);
            } else {
                assert!(!fixture.source.join(name).exists());
            }
        }
        assert_eq!(fs::read_dir(&fixture.destination).unwrap().count(), 2);
        assert_eq!(
            fs::read(fixture.source.join("decoy")).unwrap(),
            b"unselected original"
        );
        assert_eq!(
            fs::read(fixture.elsewhere.join("chosen-a")).unwrap(),
            b"wrong listing payload"
        );
        cli.finish(None);
    }
}

fn observations(cli: &mut LiveCli) -> Value {
    json!({
        "workspace": cli.workspace(),
        "connections": cli.query(json!("Connections")),
        "attempts": cli.query(json!({"ConnectionAttempts":{"query":{}}})),
        "hotlist": cli.query(json!({"Hotlist":{}})),
        "recent": cli.query(json!({"FolderSearch":{"query":{"source":"recent","len":20}}})),
        "undo": cli.query(json!("Undo")),
        "jobs": cli.query(json!("Jobs"))
    })
}

fn seed_favorite(cli: &mut LiveCli, fixture: &Fixture) {
    cli.add(local_target(&fixture.destination), "Archive");
}

fn assert_refusal_unchanged(
    mut cli: LiveCli,
    fixture: &Fixture,
    query: Value,
    kind: quickthorn_api::ApiErrorKind,
) {
    let before = observations(&mut cli);
    assert_eq!(before["jobs"]["Jobs"], json!([]));
    let journal = fixture.journal();
    let hotlist = fs::read(fixture.stores.join("hotlist.toml")).unwrap();
    let revision = quickthorn_core::FavoriteStore::at(fixture.stores.join("hotlist.toml"))
        .load()
        .unwrap()
        .revision();
    let connections = fs::read(fixture.stores.join("connections.toml")).ok();
    let _: quickthorn_api::Query = serde_json::from_value(query.clone()).unwrap();
    cli.send(&format!("query-api {query}"));
    cli.finish(Some(kind));
    assert_eq!(fixture.journal(), journal);
    assert_eq!(
        fs::read(fixture.stores.join("hotlist.toml")).unwrap(),
        hotlist
    );
    assert_eq!(
        quickthorn_core::FavoriteStore::at(fixture.stores.join("hotlist.toml"))
            .load()
            .unwrap()
            .revision(),
        revision
    );
    assert_eq!(
        fs::read(fixture.stores.join("connections.toml")).ok(),
        connections
    );
    assert!(quickthorn_ops::replay(fixture.queue.join("queue.jsonl"))
        .unwrap()
        .jobs
        .is_empty());
    let mut reopened = LiveCli::start(fixture.command());
    assert_eq!(reopened.query(json!("Jobs")), before["jobs"]);
    assert_eq!(reopened.query(json!("Undo")), before["undo"]);
    assert_eq!(reopened.query(json!({"Hotlist":{}})), before["hotlist"]);
    assert_eq!(reopened.query(json!("Connections")), before["connections"]);
    reopened.finish(None);
    assert_eq!(fs::read_dir(&fixture.destination).unwrap().count(), 0);
    assert_eq!(
        fs::read(fixture.source.join("chosen-a")).unwrap(),
        b"first recorded payload"
    );
    assert_eq!(
        fs::read(fixture.source.join("chosen-b")).unwrap(),
        b"second, distinct recorded payload"
    );
    assert_eq!(
        fs::read(fixture.source.join("decoy")).unwrap(),
        b"unselected original"
    );
    // Fatal query-api refusals destroy the old ephemeral attempt registry.
    // Reopening proves durable state only, not the old process's attempt count.
}

#[test]
fn remote_destination_resolution_observes_mount_and_reports_disconnected_or_repair() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let server = FixtureServer::start(&[("archive", FixtureNode::Dir(&[]))]);
    let fixture = Fixture::new();
    let saved = quickthorn_core::ConnectionStore::at(fixture.stores.join("connections.toml"))
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Vault".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: server.addr().ip().to_string(),
            port: server.addr().port(),
            username: FIXTURE_USER.into(),
            remote_root: Some("/".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .unwrap();
    fs::write(fixture.stores.join("hotlist.toml"), format!(
        "version=2\nrevision=0\n[[favorite]]\nid='remote'\nname='Remote Archive'\n[favorite.target]\nkind='saved_connection'\nconnection_id='{}'\nrelative_path='archive'\n[[favorite]]\nid='broken'\nname='Forgotten connection'\n[favorite.target]\nkind='saved_connection'\nconnection_id='forgotten'\nrelative_path='archive'\n", saved.id)).unwrap();
    assert_eq!(
        quickthorn_core::FavoriteStore::at(fixture.stores.join("hotlist.toml"))
            .load()
            .unwrap()
            .entries()
            .len(),
        2
    );
    for connected in [false, true] {
        let mut command = fixture.command();
        if connected {
            command
                .arg("--sftp-host")
                .arg(server.addr().ip().to_string())
                .arg("--sftp-port")
                .arg(server.addr().port().to_string())
                .arg("--sftp-user")
                .arg(FIXTURE_USER)
                .arg("--sftp-password")
                .arg(FIXTURE_PASS)
                .arg("--sftp-insecure-accept-any-host-key");
        }
        let mut cli = LiveCli::start(command);
        if connected {
            cli.send("exec connections.connect {\"nickname\":\"Vault\",\"pane\":\"right\"}");
            cli.send("wait");
        }
        let before = observations(&mut cli);
        let journal = fixture.journal();
        let store = fs::read(fixture.stores.join("hotlist.toml")).unwrap();
        let connection_store = fs::read(fixture.stores.join("connections.toml")).unwrap();
        assert_eq!(
            before["connections"]["Connections"][0]["connected"],
            connected
        );
        let resolution = cli.resolve("remote");
        let destination = &resolution["destination"];
        assert_eq!(resolution["favorite_id"], "remote");
        assert_eq!(destination["target"]["connection_id"], saved.id);
        if connected {
            assert_eq!(destination["availability"]["kind"], "available");
            let locations = cli.query(json!("Locations"));
            let remote = locations["Locations"]
                .as_array()
                .unwrap()
                .iter()
                .find(|location| location["kind"] == "Remote")
                .unwrap();
            let root = remote["root"].as_str().unwrap().trim_end_matches('/');
            assert_eq!(
                destination["editable_text"],
                format!("{root}/archive{}", std::path::MAIN_SEPARATOR)
            );
        } else {
            assert_eq!(
                destination["availability"],
                json!({"kind":"not_connected","connection_id":saved.id,"label":"Vault"})
            );
            assert!(destination["editable_text"].is_null());
        }
        let repair = cli.resolve("broken");
        assert_eq!(
            repair["destination"]["availability"]["kind"],
            "needs_repair"
        );
        assert!(!repair["destination"]["availability"]["reason"]
            .as_str()
            .unwrap()
            .is_empty());
        assert!(repair["destination"]["editable_text"].is_null());
        let search = cli.query(json!({"FolderSearch":{"query":{"mode":"destination","source":"favorites","generation":9,"text":"Archive","len":20}}}));
        assert_eq!(search["FolderSearch"]["generation"], 9);
        assert_eq!(search["FolderSearch"]["rows"][0]["favorite_id"], "remote");
        assert_eq!(
            search["FolderSearch"]["rows"][0]["destination"],
            *destination
        );
        assert_eq!(observations(&mut cli), before);
        assert_eq!(fixture.journal(), journal);
        assert_eq!(
            fs::read(fixture.stores.join("hotlist.toml")).unwrap(),
            store
        );
        assert_eq!(
            fs::read(fixture.stores.join("connections.toml")).unwrap(),
            connection_store
        );
        assert_eq!(
            fs::read_dir(server.root_path().join("archive"))
                .unwrap()
                .count(),
            0
        );
        if connected {
            cli.send("exec select.pattern {\"pattern\":\"chosen-a\"}");
            let source = cli.left_source();
            let text = destination["editable_text"].as_str().unwrap();
            let draft = cli.query(json!({"PrepareRecordedTransfer":{"operation":"Copy","source":{"kind":"pane","source":source},"destination":text}}))["TransferDraft"].clone();
            assert_eq!(cli.query(json!("Jobs"))["Jobs"], json!([]));
            assert_eq!(fixture.journal(), journal);
            cli.send(&format!("command-nowait {}", json!({"ConfirmTransfer":{"capture":draft["capture"],"destination":text,"interpretation":"Directory"}})));
            let confirmed = cli.result()["TransferConfirmation"].clone();
            assert!(confirmed["validation"]["refusal"].is_null(), "{confirmed}");
            let info = cli.settled(&confirmed["job"]);
            assert_eq!(info["state"], "Completed", "{info}");
            let payload = fs::read(fixture.source.join("chosen-a")).unwrap();
            assert_eq!(
                fs::read(server.root_path().join("archive/chosen-a")).unwrap(),
                payload
            );
            assert_eq!(info["progress"]["bytes_done"], payload.len());
            assert_eq!(
                fs::read_dir(server.root_path().join("archive"))
                    .unwrap()
                    .count(),
                1
            );
        }
        cli.finish(None);
    }
}

#[test]
fn replaced_listing_refuses_recording_instead_of_substituting_new_sources() {
    let fixture = Fixture::new();
    let mut cli = LiveCli::start(fixture.command());
    seed_favorite(&mut cli, &fixture);
    cli.send("exec select.pattern {\"pattern\":\"chosen-*\"}");
    let source = cli.left_source();
    cli.send(&format!(
        "navigate {}",
        json!(quickthorn_vfs::VPath::from_os_path(&fixture.elsewhere)
            .unwrap()
            .display())
    ));
    cli.send("wait");
    assert_refusal_unchanged(
        cli,
        &fixture,
        json!({"PrepareRecordedTransfer":{"operation":"Copy","source":{"kind":"pane","source":source},"destination":""}}),
        quickthorn_api::ApiErrorKind::ContextScopeStale,
    );
}

#[test]
fn released_or_unknown_retained_capture_is_refused_without_domain_effects() {
    for released in [false, true] {
        let fixture = Fixture::new();
        let mut cli = LiveCli::start(fixture.command());
        seed_favorite(&mut cli, &fixture);
        let capture = if released {
            cli.send("exec select.pattern {\"pattern\":\"chosen-*\"}");
            let source = cli.left_source();
            let draft = cli.query(json!({"PrepareRecordedTransfer":{"operation":"Copy","source":{"kind":"pane","source":source},"destination":""}}))["TransferDraft"].clone();
            cli.query(json!({"ReleaseTransfer":{"capture":draft["capture"]}}));
            draft["capture"].clone()
        } else {
            json!(u64::MAX)
        };
        assert_refusal_unchanged(
            cli,
            &fixture,
            json!({"PrepareRecordedTransfer":{"operation":"Move","source":{"kind":"retained","capture":capture},"destination":fixture.destination}}),
            quickthorn_api::ApiErrorKind::ContextScopeStale,
        );
    }
}

fn assert_external_limit(field: &str) {
    let fixture = Fixture::new();
    let mut cli = LiveCli::start(fixture.command());
    seed_favorite(&mut cli, &fixture);
    let paths = if field == "entries" {
        vec![
            fixture
                .source
                .join("chosen-a")
                .to_string_lossy()
                .into_owned();
            quickthorn_api::MAX_FILE_HANDOFF_ENTRIES + 1
        ]
    } else {
        // Valid absolute lexical paths, below the entry limit; no huge on-disk tree.
        // Repeating a UTF-8 component makes the encoded bytes exceed 8 MiB.
        let path = fixture
            .source
            .join("\u{e9}".repeat(300))
            .to_string_lossy()
            .into_owned();
        let encoded = serde_json::to_string(&path).unwrap().len() + 1;
        let count = quickthorn_api::MAX_FILE_HANDOFF_BYTES / encoded + 1;
        assert!(count <= quickthorn_api::MAX_FILE_HANDOFF_ENTRIES);
        assert!(256 + count * encoded > quickthorn_api::MAX_FILE_HANDOFF_BYTES);
        vec![path; count]
    };
    assert_refusal_unchanged(
        cli,
        &fixture,
        json!({"PrepareRecordedTransfer":{"operation":"Copy","source":{"kind":"external","paths":paths},"destination":""}}),
        quickthorn_api::ApiErrorKind::TransferCaptureLimit {
            field: field.into(),
            max: if field == "entries" {
                quickthorn_api::MAX_FILE_HANDOFF_ENTRIES as u64
            } else {
                quickthorn_api::MAX_FILE_HANDOFF_BYTES as u64
            },
        },
    );
}

#[test]
fn external_handoff_entry_limit_refuses_before_any_job() {
    assert_external_limit("entries");
}

#[test]
fn external_handoff_utf8_byte_limit_refuses_before_any_job() {
    assert_external_limit("bytes");
}
#[test]
fn dropped_file_cannot_become_a_favorite_and_preserves_store_revision_and_undo() {
    let fixture = Fixture::new();
    let mut cli = LiveCli::start(fixture.command());
    seed_favorite(&mut cli, &fixture);
    assert_refusal_unchanged(
        cli,
        &fixture,
        json!({"PrepareDroppedFavorite":{"source":{"kind":"external","paths":[fixture.source.join("chosen-a")]},"intent":"dropped-file"}}),
        quickthorn_api::ApiErrorKind::FavoriteValidation {
            field: "source".into(),
        },
    );
}

#[test]
fn literal_rename_text_is_preserved_and_refused_without_favorite_substitution() {
    let fixture = Fixture::new();
    let mut cli = LiveCli::start(fixture.command());
    seed_favorite(&mut cli, &fixture);
    cli.send("exec select.pattern {\"pattern\":\"chosen-a\"}");
    let source = cli.left_source();
    let literal = "report-v2.docx";
    let draft = cli.query(json!({"PrepareRecordedTransfer":{"operation":"Copy","source":{"kind":"pane","source":source},"destination":literal}}))["TransferDraft"].clone();
    let before = observations(&mut cli);
    let journal = fixture.journal();
    let validation = cli
        .query(json!({"ValidateTransfer":{"capture":draft["capture"],"destination":literal}}))
        ["TransferValidation"]
        .clone();
    assert_eq!(validation["destination"], literal);
    assert_eq!(validation["refusal"], "InvalidPath");
    cli.send(&format!("command-nowait {}", json!({"ConfirmTransfer":{"capture":draft["capture"],"destination":literal,"interpretation":"ExactPath"}})));
    let confirmed = cli.result()["TransferConfirmation"].clone();
    assert!(confirmed["job"].is_null());
    assert_eq!(confirmed["validation"]["destination"], literal);
    assert_eq!(confirmed["validation"]["refusal"], "InvalidPath");
    assert_eq!(observations(&mut cli), before);
    assert_eq!(fixture.journal(), journal);
    assert_eq!(fs::read_dir(&fixture.destination).unwrap().count(), 0);
    assert_eq!(
        fs::read(fixture.source.join("chosen-a")).unwrap(),
        b"first recorded payload"
    );
    cli.finish(None);
}
