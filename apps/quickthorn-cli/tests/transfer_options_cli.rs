#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{json, Value};

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .current_dir(root)
        .env("LOCALAPPDATA", root)
        .env("XDG_DATA_HOME", root)
        .env("HOME", root)
        .env("QUICKTHORN_SETTINGS_FILE", root.join("settings.toml"));
    command
}

fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn typed_options_and_verify_override_reach_the_job_summary() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("dest")).unwrap();
    let included = ["My Notes.txt", "extra.md"];
    let excluded = ["old.TXT", "ignored.txt"];
    for name in included.into_iter().chain(excluded) {
        fs::write(root.join("src").join(name), name.as_bytes()).unwrap();
    }
    let store = root.join("settings.toml");
    success(
        cli(root)
            .args(["settings", "--store"])
            .arg(&store)
            .args(["set", "transfer.verify", "true", "--json"])
            .output()
            .unwrap(),
    );
    let output = success(
        cli(root)
            .args([
                "copy",
                "src",
                "dest",
                "--settings-store",
                "settings.toml",
                "--include",
                "My Notes.txt;*.md;*.txt",
                "--exclude-files",
                "ignored.txt",
                "--match-case",
                "--no-verify",
                "--speed-limit",
                "1M",
                "--wait",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    assert_eq!(
        output["transfer"]["filter_counts"]["files_excluded"],
        excluded.len()
    );
    assert_eq!(output["transfer"]["verified_files"], 0);
    insta::assert_snapshot!(
        "typed_transfer_summary",
        serde_json::to_string_pretty(&output).unwrap()
    );
}

#[test]
fn settings_preview_and_invalid_limit_preserve_the_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let original = b"version = 1\n# Keep this exact file during a dry run.\n";
    fs::write(root.join("settings.toml"), original).unwrap();
    let settings = |value| {
        let mut command = cli(root);
        command.args([
            "settings",
            "--store",
            "settings.toml",
            "set",
            "transfer.speed_limit",
            value,
        ]);
        command
    };
    let preview = success(
        settings("20M")
            .args(["--dry-run", "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(
        preview,
        json!({
            "field": "transfer.speed_limit", "before": null, "value": 20 * 1024 * 1024, "dry_run": true
        })
    );
    insta::assert_snapshot!(
        "transfer_limit_preview",
        serde_json::to_string_pretty(&preview).unwrap()
    );
    let rejected = settings("1K").output().unwrap();
    assert!(!rejected.status.success());
    let error = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        error.contains("64 KiB/s") && error.contains("off"),
        "{error}"
    );
    assert_eq!(fs::read(root.join("settings.toml")).unwrap(), original);
}

#[test]
fn review5_jobs_speed_limit_requires_queue() {
    let temp = tempfile::tempdir().unwrap();
    let result = cli(temp.path())
        .args(["jobs", "speed-limit", "1", "off"])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(2), "{error}");
    assert!(error.contains("--queue <DIR>"), "{error}");
}

#[test]
fn jobs_speed_limit_reports_a_stable_unknown_job_kind() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("queue")).unwrap();
    let rejected = cli(temp.path())
        .args([
            "jobs",
            "speed-limit",
            "99",
            "off",
            "--queue",
            "queue",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    let error: Value = serde_json::from_slice(&rejected.stderr).unwrap();
    assert_eq!(error["kind"], "UnknownJob");
    insta::assert_snapshot!(
        "transfer_speed_limit_unknown_job",
        serde_json::to_string_pretty(&error).unwrap()
    );
}

#[test]
fn saved_default_verifies_a_copy_when_the_flag_is_omitted() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = b"saved verification default";
    fs::write(root.join("source"), source).unwrap();
    fs::create_dir(root.join("dest")).unwrap();
    fs::write(
        root.join("settings.toml"),
        b"version = 1\n[transfer]\nverify = true\n",
    )
    .unwrap();
    let summary = success(
        cli(root)
            .args([
                "copy",
                "source",
                "dest",
                "--settings-store",
                "settings.toml",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    assert_eq!(summary["transfer"]["verified_files"], 1);
    assert_eq!(fs::read(root.join("dest/source")).unwrap(), source);
}

#[test]
fn jobs_speed_limit_sets_a_recovered_copy_limit_before_resuming() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let payload = vec![0xec; 2 * 1024 * 1024];
    fs::write(root.join("source"), &payload).unwrap();
    for dir in ["dest", "queue"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    let job = success(
        cli(root)
            .args([
                "copy",
                "source",
                "dest",
                "--queue",
                "queue",
                "--speed-limit",
                "64K",
                "--json",
            ])
            .output()
            .unwrap(),
    )["job_id"]
        .to_string();
    assert!(!root.join("dest/source").exists());

    let limit = |rate| {
        cli(root)
            .args([
                "jobs",
                "speed-limit",
                &job,
                rate,
                "--queue",
                "queue",
                "--json",
            ])
            .output()
            .unwrap()
    };
    let invalid = limit("1K");
    assert!(!invalid.status.success());
    let error: Value = serde_json::from_slice(&invalid.stderr).unwrap();
    assert_eq!(error["kind"]["InvalidTransferSpeedLimit"]["limit"], 1024);
    let response = success(limit("off"));
    assert_eq!(response["job_speed_limit"], Value::Null);
    assert_eq!(response["effective_speed_limit"], Value::Null);
    insta::assert_snapshot!(
        "transfer_speed_limit_off",
        serde_json::to_string_pretty(&response).unwrap()
    );

    let resumed = cli(root)
        .args(["queue", "recover", "--resume", "--queue", "queue"])
        .output()
        .unwrap();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert_eq!(fs::read(root.join("dest/source")).unwrap(), payload);

    let terminal = limit("1M");
    assert!(!terminal.status.success());
    let error: Value = serde_json::from_slice(&terminal.stderr).unwrap();
    assert!(
        error["kind"].get("TerminalTransferSpeedLimit").is_some(),
        "{error}"
    );
}

#[cfg(feature = "dev-fixtures")]
#[test]
fn transfer_bench_reports_the_verified_copy_beside_the_unlimited_budget() {
    let temp = tempfile::tempdir().unwrap();
    let files = 8;
    let report = success(
        cli(temp.path())
            .args([
                "bench",
                "--small-files",
                "--entries",
                &files.to_string(),
                "--iterations",
                "1",
            ])
            .output()
            .unwrap(),
    );
    assert_eq!(report["entries"], files);
    assert!(report["budget_files_per_second"].is_number());
    assert_eq!(report["verify_on"]["verified_files"], files);
    assert!(report["verify_on"]["files_per_second"].is_number());
}
