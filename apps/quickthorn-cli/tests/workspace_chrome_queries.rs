//! Binary product-loop coverage for live pane chrome queries (OpenSpec task 2.2).
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use serde_json::Value;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn isolated_command(program: impl AsRef<std::ffi::OsStr>, environment: &Path) -> Command {
    let home = environment.join("home");
    let config = environment.join("config");
    let data = environment.join("data");
    fs::create_dir_all(&home).expect("HOME");
    fs::create_dir_all(&config).expect("XDG_CONFIG_HOME");
    fs::create_dir_all(&data).expect("XDG_DATA_HOME");

    let mut command = Command::new(program);
    command
        .env_clear()
        // Windows needs these to find a temp dir and load system DLLs.
        .envs(
            ["SystemRoot", "TEMP", "TMP"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        )
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| OsString::from("")),
        )
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", config)
        .env("XDG_DATA_HOME", &data)
        .env("LOCALAPPDATA", data);
    command
}

/// The workspace API reports VFS paths (`/C/...` on Windows), not OS paths.
/// A temp dir under the long-form temp root. The workspace canonicalizes its
/// root while fixture drive roots are reported as given, so an 8.3 short
/// `TEMP` (`RUNNER~1` on CI) would make the two disagree.
fn tempdir() -> std::io::Result<tempfile::TempDir> {
    let temp = std::fs::canonicalize(std::env::temp_dir())?;
    let long = temp
        .to_str()
        .and_then(|path| path.strip_prefix(r"\\?\"))
        .map_or_else(|| temp.clone(), std::path::PathBuf::from);
    tempfile::tempdir_in(long)
}

fn vfs(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(path)
        .expect("fixture path must map to a VFS path")
        .display()
        .to_string()
}

fn run_workspace(
    root: &Path,
    stores: &Path,
    environment: &Path,
    script: &str,
    configure: impl FnOnce(&mut Command, &Path),
) -> Output {
    fs::create_dir_all(stores).expect("stores");
    let mut command = isolated_command(env!("CARGO_BIN_EXE_quickthorn-cli"), environment);
    command
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(stores.join("session.toml"))
        .arg("--connections-store")
        .arg(stores.join("connections.toml"))
        .arg("--settings-store")
        .arg(stores.join("settings.toml"))
        .arg("--hotlist-store")
        .arg(stores.join("hotlist.toml"))
        .arg("--no-auto-reconnect")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure(&mut command, stores);
    let mut child = command
        .spawn()
        .expect("actual quickthorn-cli binary must spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("script");
    child.wait_with_output().expect("workspace completion")
}

fn fresh_workspace(
    root: &Path,
    script: &str,
    configure: impl FnOnce(&mut Command, &Path),
) -> Output {
    let stores = tempdir().expect("stores");
    let environment = tempdir().expect("environment");
    run_workspace(root, stores.path(), environment.path(), script, configure)
}

fn disable_recent_folders(stores: &Path) {
    // Recording visits hydrates the drive cache before the first directive.
    fs::write(
        stores.join("settings.toml"),
        "version = 1\n[navigation]\nrecord_recent_folders = false\n",
    )
    .expect("settings without recent folders");
}

fn json_records(output: &str, prefix: &str) -> Vec<Value> {
    output
        .lines()
        .filter_map(|line| line.strip_prefix(prefix))
        .map(|payload| {
            serde_json::from_str(payload).unwrap_or_else(|error| {
                panic!("invalid JSON after {prefix:?}: {error}; {payload:?}")
            })
        })
        .collect()
}

fn fixture_field<'a>(line: &'a str, name: &str) -> &'a str {
    line.split_whitespace()
        .find_map(|part| part.strip_prefix(name))
        .unwrap_or_else(|| panic!("missing {name:?} in {line:?}"))
}

fn assert_exact_keys(value: &Value, expected: &[&str]) {
    let actual = value
        .as_object()
        .expect("JSON record object")
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let expected = expected.iter().copied().collect::<BTreeSet<_>>();
    assert_eq!(actual, expected, "unexpected DTO fields in {value}");
}

/// Location DTO keys; `capabilities` (attribute-mutation flags, never a secret) is
/// present only when the provider reports them.
fn assert_location_keys(value: &Value) {
    let mut keys = vec!["id", "label", "kind", "root", "availability"];
    if value.get("capabilities").is_some() {
        keys.push("capabilities");
    }
    assert_exact_keys(value, &keys);
}

fn window_row_groups(output: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut groups = Vec::new();
    for line in output.lines() {
        if line.starts_with("window: ") {
            groups.push(std::mem::take(&mut rows));
        } else if line.contains('\t') {
            rows.push(line.to_owned());
        }
    }
    groups
}

struct FixtureChild {
    child: Child,
    _environment: tempfile::TempDir,
}

impl Drop for FixtureChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_sftp_fixture() -> (FixtureChild, String, u16, String, String) {
    let log = tempfile::NamedTempFile::new().expect("fixture log");
    let log_writer = log.reopen().expect("log writer");
    let environment = tempdir().expect("fixture environment");
    let mut command = isolated_command(env!("CARGO_BIN_EXE_quickthorn-cli"), environment.path());
    let child = command
        .arg("sftp-fixture")
        .stdout(Stdio::from(log_writer.try_clone().expect("clone log")))
        .stderr(Stdio::from(log_writer))
        .spawn()
        .expect("embedded SFTP fixture must spawn");
    let fixture = FixtureChild {
        child,
        _environment: environment,
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let body = fs::read_to_string(log.path()).unwrap_or_default();
        if let Some(line) = body.lines().find(|line| line.starts_with("SFTP_FIXTURE ")) {
            return (
                fixture,
                fixture_field(line, "host=").to_owned(),
                fixture_field(line, "port=").parse().expect("fixture port"),
                fixture_field(line, "user=").to_owned(),
                fixture_field(line, "password=").to_owned(),
            );
        }
        assert!(
            Instant::now() < deadline,
            "fixture readiness timeout; log={body}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn workspace_long_help_documents_the_usable_stdin_grammar() {
    let environment = tempdir().expect("environment");
    let output = isolated_command(env!("CARGO_BIN_EXE_quickthorn-cli"), environment.path())
        .args(["workspace", "--help"])
        .output()
        .expect("workspace help");
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).expect("UTF-8 help");
    for syntax in [
        "exec <command-id>",
        "navigate <JSON-encoded VPathRepr string>",
        "query pane-chrome <left|right>",
        "query window <left|right>",
        "query locations",
        "query connections",
    ] {
        assert!(help.contains(syntax), "missing {syntax:?} in help:\n{help}");
    }
}

#[test]
fn structured_records_escape_free_form_text_and_parse_as_json() {
    let parent = tempdir().expect("parent");
    let root = parent.path().join("root with spaces");
    fs::create_dir(&root).expect("root");
    fs::write(root.join("ordinary row.txt"), b"x").expect("row");
    let output = fresh_workspace(
        &root,
        "exec nav.quick_filter {\"pattern\":\"line\\tfilter\"}\nquery pane-chrome left\nquery window left\nexec locations.list {\"refresh\":false}\nquery locations\nquery connections\n",
        |command, stores| {
            let drives = stores.join("drives.json");
            fs::write(
                &drives,
                serde_json::to_vec(&serde_json::json!([{
                    "root": root,
                    "label": "label with spaces\tand control",
                    "kind": "local"
                }]))
                .expect("drives JSON"),
            )
            .expect("drives fixture");
            command.args(["--drives-fixture", drives.to_str().expect("UTF-8")]);
        },
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out = String::from_utf8(output.stdout).expect("UTF-8 output");
    assert!(
        !out.lines().any(|line| line.starts_with("breadcrumb: ")),
        "{out}"
    );
    let chrome = &json_records(&out, "pane-chrome: ")[0];
    assert_eq!(chrome["path"], vfs(&root));
    assert_eq!(chrome["filter"], "line\tfilter");
    assert!(chrome["breadcrumbs"].is_array());
    assert_eq!(json_records(&out, "window: ")[0]["total"], 0);
    assert_eq!(
        json_records(&out, "location: ")
            .iter()
            .find(|location| location["label"] == "label with spaces\tand control")
            .expect("control-character label")["root"],
        vfs(&root)
    );
    assert!(json_records(&out, "connection: ").is_empty());
    assert!(
        !out.contains("label with spaces\tand control"),
        "tab must be JSON-escaped: {out:?}"
    );
}

#[test]
fn sort_ui_entry_and_functional_filter_are_freshly_observable() {
    let root = tempdir().expect("root");
    fs::write(root.path().join("small.txt"), b"x").expect("small fixture");
    fs::write(root.path().join("large.bin"), b"123456789").expect("large fixture");
    fs::write(root.path().join("middle.log"), b"1234").expect("middle fixture");

    let output = fresh_workspace(
        root.path(),
        "exec view.sort {\"key\":\"Size\",\"direction\":\"Desc\"}\n\
         query pane-chrome left\nquery window left\n\
         exec ui.quick_filter_open\n\
         query pane-chrome left\nquery window left\n\
         exec nav.quick_filter {\"pattern\":\"large\"}\n\
         query pane-chrome left\nquery window left\n",
        |_, stores| disable_recent_folders(stores),
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out = String::from_utf8(output.stdout).expect("UTF-8 output");
    let chrome = json_records(&out, "pane-chrome: ");
    assert_eq!(chrome.len(), 3);
    for record in &chrome {
        assert_exact_keys(
            record,
            &[
                "pane",
                "path",
                "provider_kind",
                "provider_label",
                "sort_key",
                "sort_direction",
                "filter",
                "breadcrumbs",
                "saved_folder",
            ],
        );
        assert!(record["saved_folder"].is_null());
        assert_eq!(record["pane"], "left");
        assert_eq!(record["path"], vfs(root.path()));
        assert_eq!(record["provider_kind"], "Local");
        assert_eq!(record["provider_label"], "Local");
        assert!(record["breadcrumbs"]
            .as_array()
            .is_some_and(|items| !items.is_empty()));
        assert_eq!(record["sort_key"], "Size");
        assert_eq!(record["sort_direction"], "Desc");
    }
    assert_eq!(chrome[1]["breadcrumbs"], chrome[0]["breadcrumbs"]);
    assert_eq!(chrome[2]["breadcrumbs"], chrome[0]["breadcrumbs"]);
    assert_eq!(chrome[0]["filter"], Value::Null);
    assert_eq!(
        chrome[1]["filter"],
        Value::Null,
        "UI entry must not commit a filter"
    );
    assert_eq!(chrome[2]["filter"], "large");

    let windows = json_records(&out, "window: ");
    assert_eq!(windows.len(), 3);
    let expected_full = serde_json::json!({
        "total": 3,
        "offset": 0,
        "row_count": 4,
        "complete": true
    });
    assert_eq!(windows[0], expected_full);
    assert_eq!(
        windows[1], expected_full,
        "UI entry must not change the window"
    );
    assert_eq!(
        windows[2],
        serde_json::json!({"total": 1, "offset": 0, "row_count": 2, "complete": true})
    );
    assert_eq!(
        window_row_groups(&out),
        vec![
            vec![
                "..\t0\tparent",
                "large.bin\t9",
                "middle.log\t4",
                "small.txt\t1"
            ],
            vec![
                "..\t0\tparent",
                "large.bin\t9",
                "middle.log\t4",
                "small.txt\t1"
            ],
            vec!["..\t0\tparent", "large.bin\t9"],
        ]
    );
}

#[test]
fn fake_workspace_reports_fixture_provider_and_logical_path() {
    let ignored_root = tempdir().expect("root");
    let output = fresh_workspace(
        ignored_root.path(),
        "query pane-chrome right\n",
        |command, _| {
            command.args(["--hang-list", "blocked"]);
        },
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out = String::from_utf8_lossy(&output.stdout);
    let chrome = &json_records(&out, "pane-chrome: ")[0];
    assert_eq!(chrome["pane"], "right");
    assert_eq!(chrome["provider_kind"], "Virtual");
    assert_eq!(chrome["provider_label"], "Virtual");
    assert_eq!(chrome["path"], "/");
    assert!(chrome.get("capacity").is_none());
}

#[test]
fn pane_chrome_reports_longest_mounted_capacity_in_binary_product_loop() {
    let root = tempdir().expect("root");
    let nested = root.path().join("nested mount");
    let pane_path = nested.join("pane directory");
    fs::create_dir_all(&pane_path).expect("pane path");
    let fixture = serde_json::json!([
        {
            "root": root.path(),
            "label": "losing root",
            "kind": "local",
            "total_bytes": 91_000_u64,
            "available_bytes": 37_000_u64
        },
        {
            "root": nested,
            "label": "winning nested root",
            "kind": "network",
            "total_bytes": 43_000_u64,
            "available_bytes": 11_000_u64
        }
    ]);
    let expected_capacity = serde_json::json!({
        "total_bytes": fixture[1]["total_bytes"],
        "available_bytes": fixture[1]["available_bytes"]
    });
    let expected_rooted_breadcrumbs = serde_json::json!([
        {
            "label": fixture[1]["label"],
            "target": vfs(&nested)
        },
        {
            "label": pane_path.file_name().expect("pane directory name").to_string_lossy(),
            "target": vfs(&pane_path)
        }
    ]);

    let output = fresh_workspace(
        &pane_path,
        "query pane-chrome left\nexec locations.list {\"refresh\":false}\nquery locations\nquery pane-chrome left\n",
        |command, stores| {
            disable_recent_folders(stores);
            let drives = stores.join("drives.json");
            fs::write(&drives, serde_json::to_vec(&fixture).expect("drives JSON"))
                .expect("drives fixture");
            command.args(["--drives-fixture", drives.to_str().expect("UTF-8")]);
        },
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out = String::from_utf8(output.stdout).expect("UTF-8 output");
    let chrome = json_records(&out, "pane-chrome: ");
    assert_eq!(chrome.len(), 2);
    assert_exact_keys(
        &chrome[0],
        &[
            "pane",
            "path",
            "provider_kind",
            "provider_label",
            "sort_key",
            "sort_direction",
            "filter",
            "breadcrumbs",
            "saved_folder",
        ],
    );
    assert!(chrome[0]["saved_folder"].is_null());
    assert!(chrome[1]["saved_folder"].is_null());
    assert_eq!(chrome[0]["provider_kind"], "Local");
    assert_eq!(chrome[0]["provider_label"], "Local");
    assert!(chrome[0].get("capacity").is_none());
    assert_eq!(chrome[0]["breadcrumbs"][0]["label"], "/");
    assert_eq!(chrome[0]["breadcrumbs"][0]["target"], "/");
    assert_exact_keys(
        &chrome[1],
        &[
            "pane",
            "path",
            "provider_kind",
            "provider_label",
            "sort_key",
            "sort_direction",
            "filter",
            "breadcrumbs",
            "saved_folder",
            "capacity",
        ],
    );
    for record in &chrome {
        assert_eq!(record["path"], vfs(&pane_path));
    }
    assert_eq!(chrome[1]["provider_kind"], "Network");
    assert_eq!(chrome[1]["provider_label"], fixture[1]["label"]);
    assert_eq!(chrome[1]["capacity"], expected_capacity);
    assert_eq!(chrome[1]["breadcrumbs"], expected_rooted_breadcrumbs);
}

#[test]
fn persistent_binary_session_navigates_with_exact_typed_breadcrumb_target() {
    let parent = tempdir().expect("parent");
    let root = parent.path().join("root with spaces");
    let nested = root.join("nested folder");
    fs::create_dir_all(&nested).expect("nested");
    fs::write(root.join("domain row.txt"), b"domain").expect("root row");
    fs::write(nested.join("nested.txt"), b"nested").expect("nested row");
    let stores = tempdir().expect("persistent stores");
    let environment = tempdir().expect("persistent environment");

    let first = run_workspace(
        &root,
        stores.path(),
        environment.path(),
        "exec cursor.to {\"index\":1}\nexec nav.enter\nquery pane-chrome left\n",
        |_, _| {},
    );
    assert!(
        first.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_out = String::from_utf8(first.stdout).expect("UTF-8 output");
    let chrome = &json_records(&first_out, "pane-chrome: ")[0];
    assert_eq!(chrome["path"], vfs(&nested));
    let target = chrome["breadcrumbs"]
        .as_array()
        .expect("breadcrumb array")
        .iter()
        .find(|crumb| crumb["target"] == vfs(&root))
        .expect("typed root breadcrumb")["target"]
        .as_str()
        .expect("VPathRepr string")
        .to_owned();

    let script = format!(
        "navigate {}\nquery pane-chrome left\nquery window left\n",
        serde_json::to_string(&target).expect("encoded VPathRepr")
    );
    let second = run_workspace(&root, stores.path(), environment.path(), &script, |_, _| {});
    assert!(
        second.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let out = String::from_utf8(second.stdout).expect("UTF-8 output");
    assert_eq!(json_records(&out, "pane-chrome: ")[0]["path"], target);
    let window = &json_records(&out, "window: ")[0];
    assert_eq!(window["total"], 2);
    assert_eq!(window["row_count"], 3);
    assert_eq!(window["offset"], 0);
    assert_eq!(window["complete"], true);
    assert!(out.lines().any(|line| line == "domain row.txt\t6"), "{out}");
    assert!(
        out.lines().any(|line| line.starts_with("nested folder\t")),
        "{out}"
    );
}

#[test]
fn locations_and_disconnected_connections_report_exact_safe_dtos() {
    let root = tempdir().expect("root");
    let local = root.path().join("local");
    let network = root.path().join("network");
    fs::create_dir(&local).expect("local fixture root");
    fs::create_dir(&network).expect("network fixture root");
    let secret = "review-secret-must-not-leak";
    let output = fresh_workspace(
        root.path(),
        "exec locations.list {\"refresh\":false}\nquery locations\nquery connections\n",
        |command, stores| {
            let drives = stores.join("drives.json");
            fs::write(
                &drives,
                serde_json::to_vec(&serde_json::json!([
                    {"root": root.path(), "label": "system fixture", "kind": "system"},
                    {"root": local, "label": "local fixture", "kind": "local"},
                    {"root": network, "label": "network fixture", "kind": "network"}
                ]))
                .expect("drives json"),
            )
            .expect("drives fixture");
            command.args(["--drives-fixture", drives.to_str().expect("UTF-8")]);
            fs::write(
                stores.join("connections.toml"),
                format!("[[connection]]\nnickname = \"lab connection\"\nkind = \"sftp\"\nhost = \"127.0.0.1\"\nport = 22\nusername = \"alice user\"\nremote_root = \"/remote root\"\nauto_reconnect = false\n# {secret}\n"),
            ).expect("store");
        },
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out = String::from_utf8(output.stdout).expect("UTF-8 output");
    assert!(!out.contains(secret), "secret leaked: {out}");
    let locations = json_records(&out, "location: ");
    assert_eq!(locations.len(), 3);
    let expected_locations = [
        (root.path(), "system fixture", "System", "Available"),
        (&local, "local fixture", "Local", "Available"),
        (&network, "network fixture", "Network", "Unknown"),
    ];
    for (path, label, kind, availability) in expected_locations {
        let location = locations
            .iter()
            .find(|value| value["label"] == label)
            .unwrap_or_else(|| panic!("missing {label:?}: {out}"));
        assert_location_keys(location);
        assert_eq!(location["id"], format!("loc:{}", vfs(path)));
        assert_eq!(location["label"], label);
        assert_eq!(location["kind"], kind);
        assert_eq!(location["root"], vfs(path));
        assert_eq!(location["availability"], availability);
    }

    let connection = &json_records(&out, "connection: ")[0];
    assert_exact_keys(
        connection,
        &[
            "id",
            "nickname",
            "kind",
            "host",
            "port",
            "username",
            "remote_root",
            "auto_reconnect",
            "location_id",
            "connected",
            "availability",
            "credential_present",
        ],
    );
    // Opaque saved-record id (distinct from the endpoint-derived location_id).
    assert!(connection["id"].as_str().is_some_and(|id| !id.is_empty()));
    assert_eq!(connection["nickname"], "lab connection");
    assert_eq!(connection["kind"], "sftp");
    assert_eq!(connection["host"], "127.0.0.1");
    assert_eq!(connection["port"], 22);
    assert_eq!(connection["username"], "alice user");
    assert_eq!(connection["remote_root"], "/remote root");
    assert_eq!(connection["auto_reconnect"], false);
    assert_eq!(
        connection["location_id"],
        "loc:sftp:alice user@127.0.0.1:22/remote root"
    );
    assert_eq!(connection["connected"], false);
    assert_eq!(connection["credential_present"], false);
    assert_eq!(connection["availability"], "Unknown");
    assert!(connection.get("password").is_none());
    assert!(connection.get("secret").is_none());
}

#[test]
fn connected_connection_and_mounted_location_share_identity_without_secret() {
    let (_fixture, host, port, user, password) = start_sftp_fixture();
    let root = tempdir().expect("root");
    let output = fresh_workspace(
        root.path(),
        "exec connections.connect {\"nickname\":\"lab\"}\nquery connections\nquery locations\n",
        |command, stores| {
            fs::write(
                stores.join("connections.toml"),
                format!("[[connection]]\nnickname = \"lab\"\nkind = \"sftp\"\nhost = \"{host}\"\nport = {port}\nusername = \"{user}\"\nremote_root = \"/\"\nauto_reconnect = false\n"),
            ).expect("connection store");
            command
                .args(["--sftp-host", &host])
                .args(["--sftp-port", &port.to_string()])
                .args(["--sftp-user", &user])
                .args(["--sftp-password", &password])
                .arg("--sftp-insecure-accept-any-host-key")
                .arg("--fake-credentials");
        },
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out = String::from_utf8(output.stdout).expect("UTF-8 output");
    assert!(!out.contains(&password), "credential leaked: {out}");
    let connection = &json_records(&out, "connection: ")[0];
    assert_exact_keys(
        connection,
        &[
            "id",
            "nickname",
            "kind",
            "host",
            "port",
            "username",
            "remote_root",
            "auto_reconnect",
            "location_id",
            "connected",
            "availability",
            "credential_present",
        ],
    );
    let expected_id = format!("loc:sftp:{user}@{host}:{port}/");
    assert!(connection["id"].as_str().is_some_and(|id| !id.is_empty()));
    assert_eq!(connection["nickname"], "lab");
    assert_eq!(connection["kind"], "sftp");
    assert_eq!(connection["host"], host);
    assert_eq!(connection["port"], port);
    assert_eq!(connection["username"], user);
    assert_eq!(connection["remote_root"], "/");
    assert_eq!(connection["auto_reconnect"], false);
    assert_eq!(connection["location_id"], expected_id);
    assert_eq!(connection["connected"], true);
    assert_eq!(connection["credential_present"], true);
    assert_eq!(connection["availability"], "Available");
    assert!(connection.get("password").is_none());
    assert!(connection.get("secret").is_none());

    let location = json_records(&out, "location: ")
        .into_iter()
        .find(|value| value["id"] == expected_id)
        .expect("mounted location sharing id");
    assert_location_keys(&location);
    assert_eq!(location["id"], expected_id);
    assert_eq!(location["label"], "lab");
    assert_eq!(location["kind"], "Remote");
    assert_eq!(
        location["root"],
        format!("/remote/sftp/{host}/{port}/{user}")
    );
    assert_eq!(location["availability"], "Available");
}
