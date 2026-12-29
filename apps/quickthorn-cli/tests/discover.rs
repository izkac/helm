//! Integration tests for `quickthorn-cli discover --discovery-fixture`
//! (Phase 5 composite LAN discovery). Uses FakeDiscovery JSON so CI never needs LAN.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use quickthorn_core::MAX_DISCOVERED_LOCATIONS;
use quickthorn_platform::discovery::{SERVICE_TYPE_SFTP_SSH, SERVICE_TYPE_SMB};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// Write a FakeDiscovery JSON fixture. Expected values for assertions come
/// from these same fixture fields (never from a brief).
fn write_discovery_fixture(
    path: &Path,
    smb_instance: &str,
    smb_host: &str,
    smb_port: u16,
    sftp_instance: &str,
    sftp_host: &str,
    sftp_port: u16,
) {
    let payload = serde_json::json!({
        "services": [
            {
                "instance_name": smb_instance,
                "service_type": SERVICE_TYPE_SMB,
                "host": smb_host,
                "port": smb_port,
            },
            {
                "instance_name": sftp_instance,
                "service_type": SERVICE_TYPE_SFTP_SSH,
                "host": sftp_host,
                "port": sftp_port,
            }
        ]
    });
    fs::write(path, serde_json::to_string_pretty(&payload).expect("json"))
        .expect("write discovery fixture");
}

fn write_drives_fixture(path: &Path, entries: &[(&str, &str, &str)]) {
    let mut items = Vec::new();
    for (root, label, kind) in entries {
        items.push(serde_json::json!({
            "root": root,
            "label": label,
            "kind": kind,
        }));
    }
    fs::write(
        path,
        serde_json::to_string_pretty(&serde_json::Value::Array(items)).expect("json"),
    )
    .expect("write drives fixture");
}

fn run_workspace_locations(root: &Path, drives_fixture: &Path) -> Output {
    // Path must not exist yet — an empty NamedTempFile would be treated as a
    // present store and open_from_session would fall back to VFS `/`.
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(&session_path)
        .arg("--drives-fixture")
        .arg(drives_fixture)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin must be piped")
        .write_all(b"exec locations.list {\"refresh\":false}\nquery locations\n")
        .expect("write script");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must complete")
}

#[test]
fn discover_fixture_prints_smb_and_sftp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = dir.path().join("discovery.json");

    let smb_instance = "office-nas";
    let smb_host = "nas.lan.local.";
    let smb_port = 445u16;
    let sftp_instance = "dev-box";
    let sftp_host = "dev.lan.local.";
    let sftp_port = 22u16;

    write_discovery_fixture(
        &fixture,
        smb_instance,
        smb_host,
        smb_port,
        sftp_instance,
        sftp_host,
        sftp_port,
    );

    let output = quickthorn_cli()
        .args([
            "discover",
            "--discovery-fixture",
            fixture.to_str().expect("utf8"),
            "--timeout-ms",
            "1",
        ])
        .output()
        .expect("spawn discover");
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    let smb_line = stdout
        .lines()
        .find(|l| l.contains("kind=smb"))
        .unwrap_or_else(|| panic!("missing smb line in:\n{stdout}"));
    assert!(
        smb_line.contains(&format!("instance={smb_instance}")),
        "smb instance missing in:\n{smb_line}"
    );
    assert!(
        smb_line.contains(&format!("host={smb_host}")),
        "smb host missing in:\n{smb_line}"
    );
    assert!(
        smb_line.contains(&format!("port={smb_port}")),
        "smb port missing in:\n{smb_line}"
    );

    let sftp_line = stdout
        .lines()
        .find(|l| l.contains("kind=sftp"))
        .unwrap_or_else(|| panic!("missing sftp line in:\n{stdout}"));
    assert!(
        sftp_line.contains(&format!("instance={sftp_instance}")),
        "sftp instance missing in:\n{sftp_line}"
    );
    assert!(
        sftp_line.contains(&format!("host={sftp_host}")),
        "sftp host missing in:\n{sftp_line}"
    );
    assert!(
        sftp_line.contains(&format!("port={sftp_port}")),
        "sftp port missing in:\n{sftp_line}"
    );
}

#[test]
fn discover_fixture_prints_one_shared_bounded_candidate_snapshot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = dir.path().join("discovery.json");
    let mut services = (0..(MAX_DISCOVERED_LOCATIONS + 2))
        .map(|index| {
            serde_json::json!({
                "instance_name": format!("box-{index:03}"),
                "service_type": SERVICE_TYPE_SFTP_SSH,
                "host": format!("box-{index:03}.local."),
                "port": 22,
            })
        })
        .collect::<Vec<_>>();
    services.push(serde_json::json!({
        "instance_name": "box-000",
        "service_type": SERVICE_TYPE_SFTP_SSH,
        "host": "BOX-000.LOCAL",
        "port": 22,
        "txt": { "model": "metadata must not create another candidate" },
    }));
    fs::write(
        &fixture,
        serde_json::to_string_pretty(&serde_json::json!({ "services": services })).expect("json"),
    )
    .expect("write discovery fixture");

    let output = quickthorn_cli()
        .args([
            "discover",
            "--discovery-fixture",
            fixture.to_str().expect("utf8"),
            "--timeout-ms",
            "1",
        ])
        .output()
        .expect("spawn discover");

    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines = stdout.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), MAX_DISCOVERED_LOCATIONS);
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.contains("instance=box-000 "))
            .count(),
        1
    );
    assert!(lines[0].contains("instance=box-000 "), "{stdout}");
    assert!(
        lines[MAX_DISCOVERED_LOCATIONS - 1].contains("instance=box-127 "),
        "{stdout}"
    );
}

#[test]
fn discover_alone_does_not_register_locations() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    let nas = dir.path().join("mnt").join("nas");
    fs::create_dir_all(&home).expect("home");
    fs::create_dir_all(&nas).expect("nas");

    let drives = dir.path().join("drives.json");
    write_drives_fixture(
        &drives,
        &[
            (home.to_str().expect("utf8"), "home", "system"),
            (nas.to_str().expect("utf8"), "nas", "network"),
        ],
    );

    let before = run_workspace_locations(&home, &drives);
    assert!(
        before.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&before.stderr)
    );
    let before_out = String::from_utf8_lossy(&before.stdout).into_owned();

    let discovery = dir.path().join("discovery.json");
    write_discovery_fixture(
        &discovery,
        "office-nas",
        "nas.lan.local.",
        445,
        "dev-box",
        "dev.lan.local.",
        22,
    );

    let discover = quickthorn_cli()
        .args([
            "discover",
            "--discovery-fixture",
            discovery.to_str().expect("utf8"),
            "--drives-fixture",
            drives.to_str().expect("utf8"),
            "--timeout-ms",
            "1",
        ])
        .output()
        .expect("spawn discover");
    assert!(
        discover.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&discover.stderr)
    );
    let discover_out = String::from_utf8_lossy(&discover.stdout);
    assert!(
        discover_out.contains("kind=smb") && discover_out.contains("kind=sftp"),
        "expected both kinds in:\n{discover_out}"
    );
    // Discover must not invent remote SFTP Location ids.
    assert!(
        !discover_out.contains("loc:sftp"),
        "discover must not auto-register sftp locations, got:\n{discover_out}"
    );

    let after = run_workspace_locations(&home, &drives);
    assert!(
        after.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&after.stderr)
    );
    let after_out = String::from_utf8_lossy(&after.stdout);
    assert_eq!(
        before_out, after_out,
        "locations.list must be unchanged by discover alone"
    );
    assert!(
        !after_out.contains("kind=remote"),
        "discover must not create remote locations:\n{after_out}"
    );
}
