#![allow(clippy::expect_used, clippy::panic)]
// The argv-capture tests are Linux/macOS-only; their imports idle elsewhere.
#![cfg_attr(
    not(any(target_os = "linux", target_os = "macos")),
    allow(unused_imports)
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_platform::opener::{FakeOpener, SystemOpener};
use quickthorn_platform::smb_mount::plan_smb_mount;

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn write_drives_fixture(path: &Path, entries: &[(&Path, &str, &str)]) {
    let items: Vec<serde_json::Value> = entries
        .iter()
        .map(|(root, label, kind)| {
            serde_json::json!({
                "root": root,
                "label": label,
                "kind": kind,
            })
        })
        .collect();
    fs::write(
        path,
        serde_json::to_vec(&serde_json::Value::Array(items)).expect("json"),
    )
    .expect("write drives fixture");
}

fn non_matching_network_root(dir: &Path) -> PathBuf {
    let root = dir.join("mnt").join("fileserver.lan").join("docs");
    fs::create_dir_all(&root).expect("non-matching network root");
    root
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn write_platform_recorder(dir: &Path, argv_log: &Path) {
    use std::os::unix::fs::PermissionsExt;

    #[cfg(target_os = "linux")]
    let recorder = dir.join("gio");
    #[cfg(target_os = "macos")]
    let recorder = dir.join("open");

    fs::write(
        &recorder,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >>'{}'\n",
            argv_log.display()
        ),
    )
    .expect("write platform URL recorder");
    let mut permissions = fs::metadata(&recorder)
        .expect("platform URL recorder metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(recorder, permissions).expect("chmod platform URL recorder");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn wait_for_argv(log: &Path, timeout: Duration) -> String {
    let started = Instant::now();
    loop {
        if let Ok(contents) = fs::read_to_string(log) {
            if !contents.trim().is_empty() {
                return contents;
            }
        }
        if started.elapsed() > timeout {
            panic!("timed out waiting for URL opener argv at {}", log.display());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn preview_uses_the_shared_plan_and_never_opens_a_handler() {
    let opener = Arc::new(FakeOpener::new());
    let expected = plan_smb_mount("nas.local", "Team Files").expect("shared plan");

    let rendered = quickthorn_cli::run_smb_assist(
        "nas.local",
        "Team Files",
        false,
        Arc::clone(&opener) as Arc<dyn SystemOpener>,
        None,
    )
    .expect("preview succeeds");

    assert_eq!(
        rendered,
        format!(
            "os: {}\nurl: {}\ncommand: {}\n",
            expected.os, expected.url, expected.command
        )
    );
    assert!(opener.opened_urls().is_empty(), "preview must be inert");
}

#[test]
fn explicit_open_fails_without_a_matching_location_and_does_not_print_handler_success() {
    let opener = Arc::new(FakeOpener::new());
    let expected = plan_smb_mount("nas.local", "Public").expect("shared plan");
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture_path = dir.path().join("drives.json");
    let other = non_matching_network_root(dir.path());
    write_drives_fixture(&fixture_path, &[(&other, "fileserver.lan", "network")]);

    let err = quickthorn_cli::run_smb_assist(
        "nas.local",
        "Public",
        true,
        Arc::clone(&opener) as Arc<dyn SystemOpener>,
        Some(&fixture_path),
    )
    .expect_err("open without a matching Location must fail");

    assert_eq!(opener.mounted_invokes(), vec![expected.invoke.clone()]);
    assert!(opener.opened_urls().is_empty());
    let text = err.to_string();
    let lower = text.to_ascii_lowercase();
    assert!(
        lower.contains("did not appear"),
        "typed missing-Location reason, got: {text}"
    );
    assert!(
        !lower.contains("file manager opened") && !lower.contains("handler: opened"),
        "must not print file-manager success on a miss, got: {text}"
    );
    assert!(!lower.contains("password"));
}

#[test]
fn binary_preview_prints_the_stable_plan_without_opening_anything() {
    let expected = plan_smb_mount("nas.local", "Team Files").expect("shared plan");
    let output = quickthorn_cli()
        .args(["smb-assist", "nas.local", "Team Files"])
        .output()
        .expect("quickthorn-cli runs");

    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("utf8 stdout"),
        format!(
            "os: {}\nurl: {}\ncommand: {}\n",
            expected.os, expected.url, expected.command
        )
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn binary_open_records_planner_mount_argv_not_url_handler() {
    let dir = tempfile::tempdir().expect("tempdir");
    let argv_log = dir.path().join("url-opener-argv.txt");
    write_platform_recorder(dir.path(), &argv_log);
    let expected = plan_smb_mount("nas.local", "Team Files").expect("shared plan");
    let fixture_path = dir.path().join("drives.json");
    let other = non_matching_network_root(dir.path());
    write_drives_fixture(&fixture_path, &[(&other, "fileserver.lan", "network")]);

    let output = quickthorn_cli()
        .args([
            "smb-assist",
            "nas.local",
            "Team Files",
            "--open",
            "--drives-fixture",
        ])
        .arg(&fixture_path)
        .env("PATH", dir.path())
        .output()
        .expect("quickthorn-cli runs");

    assert!(
        !output.status.success(),
        "miss must fail the process; stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let argv = wait_for_argv(&argv_log, Duration::from_secs(3));
    assert_eq!(
        argv.lines().collect::<Vec<_>>(),
        expected.invoke[1..]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        "binary --open must spawn the planner mount argv (PATH-hijacked program omitted)"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    assert!(
        !combined.contains("file manager opened") && !combined.contains("handler: opened"),
        "must not print file-manager success on a miss, stdout={stdout:?} stderr={stderr:?}"
    );
    assert!(
        combined.contains("did not appear"),
        "typed missing-Location reason, stderr={stderr:?}"
    );
    assert!(!combined.contains("password"));
}

#[test]
fn binary_validation_error_escapes_control_characters_on_one_stderr_line() {
    for (host, share) in [
        ("nas.local\nforged\u{1b}[31m", "Public"),
        ("nas.local", "Public\nforged\u{1b}[31m"),
    ] {
        let output = quickthorn_cli()
            .args(["smb-assist", host, share])
            .output()
            .expect("quickthorn-cli runs");

        assert!(!output.status.success());
        assert!(
            !output.stderr.contains(&0x1b),
            "stderr must not contain raw ESC"
        );
        let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
        assert_eq!(
            stderr.lines().count(),
            1,
            "stderr must be one record: {stderr:?}"
        );
        assert!(
            stderr.contains("\\n"),
            "newline must be escaped: {stderr:?}"
        );
        assert!(
            stderr.contains("\\u{1b}"),
            "escape byte must be rendered visibly: {stderr:?}"
        );
    }
}
