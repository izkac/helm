//! Integration coverage for drive capacity fixtures and `quickthorn-cli drives`
//! rendering. Fixtures keep the product path deterministic in CI.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const TIB: u64 = 1024 * GIB;

fn isolated_command() -> (tempfile::TempDir, Command) {
    let stores = tempfile::tempdir().expect("stores tempdir");
    let home = stores.path().join("home");
    let config = stores.path().join("config");
    let data = stores.path().join("data");
    fs::create_dir_all(&home).expect("HOME");
    fs::create_dir_all(&config).expect("XDG_CONFIG_HOME");
    fs::create_dir_all(&data).expect("XDG_DATA_HOME");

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
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", config)
        .env("XDG_DATA_HOME", &data)
        .env("LOCALAPPDATA", data);
    (stores, command)
}

fn run_workspace_locations(root: &Path, fixture: &Path) -> Output {
    let (stores, mut command) = isolated_command();
    let mut child = command
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(stores.path().join("session.toml"))
        .arg("--connections-store")
        .arg(stores.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(stores.path().join("settings.toml"))
        .arg("--no-auto-reconnect")
        .arg("--drives-fixture")
        .arg(fixture)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"exec locations.list {\"refresh\":false}\nquery locations\n")
        .expect("write query");
    child.wait_with_output().expect("workspace output")
}

fn run_drives(fixture: &Path, extra_args: &[&str]) -> Output {
    let (_stores, mut command) = isolated_command();
    command
        .arg("drives")
        .args(extra_args)
        .arg("--drives-fixture")
        .arg(fixture)
        .output()
        .expect("quickthorn-cli drives must run")
}

fn location_records(output: &Output) -> Vec<serde_json::Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("location: "))
        .map(|payload| serde_json::from_str(payload).expect("location JSON"))
        .collect()
}

#[test]
fn fixture_loader_preserves_known_and_unknown_capacity() {
    let dir = tempfile::tempdir().expect("fixture tempdir");
    let root = dir.path().join("root");
    let network = dir.path().join("network");
    fs::create_dir_all(&root).expect("root");
    fs::create_dir_all(&network).expect("network");
    let fixture = dir.path().join("drives.json");
    let total_bytes = 256 * GIB;
    let available_bytes = 12 * GIB;
    let entries = serde_json::json!([
        {
            "root": root,
            "label": "system",
            "kind": "system",
            "total_bytes": total_bytes,
            "available_bytes": available_bytes
        },
        {
            "root": network,
            "label": "network",
            "kind": "network"
        }
    ]);
    fs::write(
        &fixture,
        serde_json::to_string_pretty(&entries).expect("fixture JSON"),
    )
    .expect("write fixture");

    let output = run_workspace_locations(&root, &fixture);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = location_records(&output);
    let system = records
        .iter()
        .find(|record| record["label"] == "system")
        .expect("system location");
    assert_eq!(system["total_bytes"].as_u64(), Some(total_bytes));
    assert_eq!(system["available_bytes"].as_u64(), Some(available_bytes));
    let network = records
        .iter()
        .find(|record| record["label"] == "network")
        .expect("network location");
    assert!(network.get("total_bytes").is_none());
    assert!(network.get("available_bytes").is_none());
}

#[test]
fn fixture_loader_rejects_invalid_capacity_values() {
    let dir = tempfile::tempdir().expect("fixture tempdir");
    let fixture = dir.path().join("drives.json");
    let cases = [
        ("total_bytes", "-1"),
        ("available_bytes", "1.5"),
        ("total_bytes", "18446744073709551616"),
    ];

    for (field, invalid_value) in cases {
        fs::write(
            &fixture,
            format!(
                "[{{\"root\":\"/fixture\",\"label\":\"fixture\",\"kind\":\"system\",\"{field}\":{invalid_value}}}]"
            ),
        )
        .expect("write invalid fixture");
        let output = run_drives(&fixture, &[]);
        assert!(
            !output.status.success(),
            "{field}={invalid_value} must be rejected"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!(
                "entry 0 `{field}` must be an unsigned 64-bit integer"
            )),
            "stderr for {field}={invalid_value}:\n{stderr}"
        );
    }
}

#[test]
fn fixture_loader_rejects_incomplete_capacity_pairs() {
    let dir = tempfile::tempdir().expect("fixture tempdir");
    let fixture = dir.path().join("drives.json");
    let cases = [("total_bytes", 2048_u64), ("available_bytes", 1024_u64)];

    for (field, value) in cases {
        let entry = serde_json::json!({
            "root": "/fixture",
            "label": "fixture",
            "kind": "system",
            (field): value
        });
        fs::write(
            &fixture,
            serde_json::to_string(&vec![entry]).expect("fixture JSON"),
        )
        .expect("write incomplete fixture");

        let output = run_drives(&fixture, &[]);
        assert!(
            !output.status.success(),
            "fixture with only `{field}` must be rejected"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("entry 0 `total_bytes` and `available_bytes` must both be present or both be omitted"),
            "stderr for lone `{field}`:\n{stderr}"
        );
    }
}

#[test]
fn drives_output_uses_binary_units_and_stable_precision() {
    let dir = tempfile::tempdir().expect("fixture tempdir");
    let system = dir.path().join("system");
    let local = dir.path().join("local");
    let archive = dir.path().join("archive");
    let small = dir.path().join("small");
    for root in [&system, &local, &archive, &small] {
        fs::create_dir_all(root).expect("drive root");
    }
    let fixture = dir.path().join("drives.json");
    let system_total_gib = 256_u64;
    let system_available_gib = 12_u64;
    let local_total_mib = 20_u64;
    let local_available_mib = 5_u64;
    let archive_total_tib = 2_u64;
    let archive_available_tib = 1_u64;
    let small_total_bytes = 1536_u64;
    let small_available_bytes = 512_u64;
    let system_available_display = system_available_gib as f64;
    let local_available_display = local_available_mib as f64;
    let archive_available_display = archive_available_tib as f64;
    let small_total_kib = small_total_bytes as f64 / 1024.0;
    let entries = serde_json::json!([
        {
            "root": system,
            "label": "system",
            "kind": "system",
            "total_bytes": system_total_gib * GIB,
            "available_bytes": system_available_gib * GIB
        },
        {
            "root": local,
            "label": "local",
            "kind": "local",
            "total_bytes": local_total_mib * MIB,
            "available_bytes": local_available_mib * MIB
        },
        {
            "root": archive,
            "label": "archive",
            "kind": "local",
            "total_bytes": archive_total_tib * TIB,
            "available_bytes": archive_available_tib * TIB
        },
        {
            "root": small,
            "label": "small",
            "kind": "local",
            "total_bytes": small_total_bytes,
            "available_bytes": small_available_bytes
        }
    ]);
    fs::write(
        &fixture,
        serde_json::to_string_pretty(&entries).expect("fixture JSON"),
    )
    .expect("write fixture");

    let output = run_drives(&fixture, &[]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines,
        vec![
            format!(
                "{}\t{system_available_display:.1} GiB free of {system_total_gib} GiB\tunknown",
                system.display()
            ),
            format!(
                "{}\t{local_available_display:.1} MiB free of {local_total_mib} MiB\tunknown",
                local.display()
            ),
            format!(
                "{}\t{archive_available_display:.1} TiB free of {archive_total_tib} TiB\tunknown",
                archive.display()
            ),
            format!(
                "{}\t{small_available_bytes} B free of {small_total_kib:.1} KiB\tunknown",
                small.display()
            ),
        ]
    );
}

#[test]
fn drives_output_marks_unknown_and_preserves_kind_filter() {
    let dir = tempfile::tempdir().expect("fixture tempdir");
    let system = dir.path().join("system");
    let network = dir.path().join("network");
    fs::create_dir_all(&system).expect("system");
    fs::create_dir_all(&network).expect("network");
    let fixture = dir.path().join("drives.json");
    let entries = serde_json::json!([
        {
            "root": system,
            "label": "system",
            "kind": "system",
            "total_bytes": 1024,
            "available_bytes": 512
        },
        {
            "root": network,
            "label": "network",
            "kind": "network"
        }
    ]);
    fs::write(
        &fixture,
        serde_json::to_string_pretty(&entries).expect("fixture JSON"),
    )
    .expect("write fixture");

    let output = run_drives(&fixture, &["--kind", "network"]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout,
        format!("{}\tspace unknown\tunknown\n", network.display())
    );
    assert!(!stdout.contains(system.to_string_lossy().as_ref()));
}
