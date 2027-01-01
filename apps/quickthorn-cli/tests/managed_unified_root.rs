#![cfg(feature = "dev-fixtures")]
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn quickthorn_cli(config: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("managed")
        .arg("--config-dir")
        .arg(config)
        .args(args)
        // add-location --auto-configure-tools wires tools: keep it off the real machine.
        .env(
            "QUICKTHORN_WIRING_SANDBOX",
            config.with_file_name("wiring-sandbox"),
        )
        .output()
        .expect("run quickthorn-cli")
}

fn quickthorn_cli_json(config: &Path, args: &[&str]) -> Value {
    let mut full = vec!["--json"];
    full.extend_from_slice(args);
    let output = quickthorn_cli(config, &full);
    assert!(
        output.status.success(),
        "quickthorn-cli managed {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    serde_json::from_slice(&output.stdout).expect("valid json output")
}

#[test]
fn cli_unified_root_auto_tools_and_shell_hook_round_trip() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    let repo = tmp.path().join("sample-repo");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("Cargo.toml"), "[package]\nname = \"sample\"\n").unwrap();

    // 1. Add unified root with --all-kinds and --auto-configure-tools
    let added = quickthorn_cli_json(
        &cfg,
        &[
            "config",
            "add-location",
            "main",
            "--path",
            &unified.display().to_string(),
            "--mode",
            "allocate",
            "--all-kinds",
            "--auto-configure-tools",
        ],
    );
    assert_eq!(added["dryRun"], false);

    // 2. Immediately emit env for the Rust repo
    let env_out = quickthorn_cli_json(
        &cfg,
        &[
            "env",
            "--shell",
            "json",
            "--repo",
            &repo.display().to_string(),
        ],
    );
    let cargo_dir = env_out["env"]["CARGO_TARGET_DIR"]
        .as_str()
        .expect("CARGO_TARGET_DIR present");
    assert!(cargo_dir.contains("cache"), "got {cargo_dir}");

    // 3. Preview, install, and remove shell-hook on a temp PowerShell profile
    let profile = tmp.path().join("Microsoft.PowerShell_profile.ps1");
    let original = b"# user prompt\r\nfunction prompt { 'PS> ' }\r\n";
    fs::write(&profile, original).unwrap();

    let dry = quickthorn_cli_json(
        &cfg,
        &[
            "shell-hook",
            "install",
            "--shell",
            "pwsh",
            "--profile",
            &profile.display().to_string(),
            "--dry-run",
        ],
    );
    assert_eq!(dry["dryRun"], true);
    assert!(dry["snippet"]
        .as_str()
        .unwrap()
        .contains("# >>> quickthorn managed folders >>>"));
    assert_eq!(fs::read(&profile).unwrap(), original);

    let installed = quickthorn_cli_json(
        &cfg,
        &[
            "shell-hook",
            "install",
            "--shell",
            "pwsh",
            "--profile",
            &profile.display().to_string(),
        ],
    );
    assert_eq!(installed["installed"], true);
    assert_eq!(installed["changed"], true);

    let removed = quickthorn_cli_json(
        &cfg,
        &[
            "shell-hook",
            "remove",
            "--shell",
            "pwsh",
            "--profile",
            &profile.display().to_string(),
        ],
    );
    assert_eq!(removed["installed"], false);
    assert_eq!(removed["changed"], true);
    assert_eq!(fs::read(&profile).unwrap(), original);
}

#[test]
fn t3_4_cli_scan_confirm_intake_and_undo_loop() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    let workspace = tmp.path().join("workspace");
    let rust_repo = workspace.join("rust-app");
    let pw_repo = workspace.join("web-app");
    let plan_file = tmp.path().join("intake-plan.json");

    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(rust_repo.join("target")).unwrap();
    fs::write(rust_repo.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();
    fs::write(rust_repo.join("target").join("artifact.o"), b"obj").unwrap();
    fs::create_dir_all(pw_repo.join("playwright-report")).unwrap();
    fs::write(pw_repo.join("playwright.config.ts"), "export default {};\n").unwrap();
    fs::write(pw_repo.join("playwright-report").join("index.html"), b"ok").unwrap();

    quickthorn_cli_json(
        &cfg,
        &[
            "config",
            "add-location",
            "main",
            "--path",
            &unified.display().to_string(),
            "--mode",
            "allocate",
            "--all-kinds",
        ],
    );

    // 1. Scan workspace and write a digest-bound intake plan
    let scanned = quickthorn_cli_json(
        &cfg,
        &[
            "scan",
            &workspace.display().to_string(),
            "--out",
            &plan_file.display().to_string(),
        ],
    );
    assert_eq!(scanned["incomplete"], false);
    assert_eq!(scanned["candidates"].as_array().unwrap().len(), 2);
    assert!(plan_file.is_file());

    // 2. Dry run intake leaves disk untouched
    let dry = quickthorn_cli_json(
        &cfg,
        &["intake", &plan_file.display().to_string(), "--dry-run"],
    );
    assert_eq!(dry["dryRun"], true);
    assert!(pw_repo.join("playwright-report").is_dir());

    // 3. Confirmed intake moves playwright-report and moves+links target
    let applied = quickthorn_cli_json(&cfg, &["intake", &plan_file.display().to_string()]);
    assert_eq!(applied["dryRun"], false);
    if cfg!(target_os = "macos") {
        // A move that Undo could not take back is put back at once.
        assert!(pw_repo.join("playwright-report").is_dir(), "{applied}");
        assert!(rust_repo.join("target").is_dir(), "{applied}");
        return;
    }
    assert!(!pw_repo.join("playwright-report").exists(), "{applied}");
    assert!(quickthorn_platform::dir_link::is_dir_link(&rust_repo.join("target")).unwrap());
    assert_eq!(
        fs::read(rust_repo.join("target").join("artifact.o")).unwrap(),
        b"obj"
    );

    // 4. Global Undo via `quickthorn-cli undo --queue <cfg/managed-queue>` restores both folders!
    let undo_output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args([
            "undo",
            "--queue",
            &cfg.join("managed-queue").display().to_string(),
        ])
        .output()
        .expect("run quickthorn-cli undo");
    assert!(
        undo_output.status.success(),
        "quickthorn-cli undo failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&undo_output.stdout),
        String::from_utf8_lossy(&undo_output.stderr),
    );
    assert!(
        pw_repo
            .join("playwright-report")
            .join("index.html")
            .is_file(),
        "playwright-report restored by quickthorn-cli undo"
    );
    assert!(
        !pw_repo
            .join("playwright-report")
            .join(".quickthorn-lease.json")
            .exists(),
        "lease removed by quickthorn-cli undo"
    );
    assert!(
        !quickthorn_platform::dir_link::is_dir_link(&rust_repo.join("target")).unwrap(),
        "junction/symlink removed by quickthorn-cli undo"
    );
    assert_eq!(
        fs::read(rust_repo.join("target").join("artifact.o")).unwrap(),
        b"obj"
    );
    assert!(
        !rust_repo
            .join("target")
            .join(".quickthorn-lease.json")
            .exists(),
        "target lease removed by quickthorn-cli undo"
    );
}

#[test]
fn cli_run_scheduled_auto_quarantines_closed_tmp_and_skips_pinned_and_open_session() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg = tmp.path().join("cfg");
    let unified = tmp.path().join("managed");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&unified).unwrap();

    // Create unified all-kinds root without --auto-configure-tools
    quickthorn_cli_json(
        &cfg,
        &[
            "config",
            "add-location",
            "main",
            "--path",
            &unified.display().to_string(),
            "--mode",
            "allocate",
            "--all-kinds",
        ],
    );
    let shown = quickthorn_cli_json(&cfg, &["config", "show"]);
    assert_eq!(
        shown["effective"]["sessions"]["autoEnv"], true,
        "unified all-kinds root should default sessions.auto_env to true"
    );
    let root_canonical = std::path::PathBuf::from(
        shown["effective"]["roots"][0]["path"]
            .as_str()
            .expect("canonical root path"),
    );

    // Enable per-kind auto_quarantine for tmp
    quickthorn_cli_json(&cfg, &["config", "set", "kind.tmp.auto_quarantine", "true"]);

    let write_expired = |name: &str, ended: Option<&str>, pin: bool| -> std::path::PathBuf {
        let dir = root_canonical.join("tmp").join(name);
        fs::create_dir_all(&dir).unwrap();
        let mut lease = serde_json::json!({
            "schema": "quickthorn.lease/v1",
            "kind": "tmp",
            "producer": "cli-test",
            "created": "2020-01-01T00:00:00Z",
            "retainUntil": "2020-01-02T00:00:00Z",
            "path": dir.display().to_string(),
            "session": format!("sess-{name}"),
            "pin": pin,
        });
        if let Some(ended_at) = ended {
            lease["ended"] = serde_json::json!(ended_at);
        }
        fs::write(
            dir.join(".quickthorn-lease.json"),
            serde_json::to_vec_pretty(&lease).unwrap(),
        )
        .unwrap();
        fs::write(dir.join("data.txt"), b"hello").unwrap();
        quickthorn_testkit::age_folder(&dir).unwrap();
        dir
    };

    let closed = write_expired("closed-tmp", Some("2020-01-01T02:00:00Z"), false);
    let pinned = write_expired("pinned-tmp", Some("2020-01-01T02:00:00Z"), true);
    let open = write_expired("open-tmp", None, false);

    let result = quickthorn_cli_json(&cfg, &["run-scheduled"]);
    assert_eq!(
        result["quarantinedCount"], 1,
        "expected 1 quarantined folder: {result}"
    );
    assert!(!closed.exists(), "closed tmp moved to Quarantine");
    assert!(
        root_canonical.join(".quickthorn-quarantine").is_dir(),
        "quarantined copy preserved in Quarantine"
    );
    assert!(pinned.is_dir(), "pinned folder kept");
    assert!(open.is_dir(), "open session folder kept");
    assert_eq!(
        result["openSessionsSkipped"].as_array().unwrap().len(),
        1,
        "open session recorded in openSessionsSkipped"
    );

    let last_report = cfg.join("last-report.json");
    assert!(
        last_report.is_file(),
        "last-report.json written for startup notice"
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&last_report).unwrap()).unwrap();
    assert_eq!(saved["quarantinedCount"], 1);
}
