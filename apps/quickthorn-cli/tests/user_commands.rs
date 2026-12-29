#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{json, Value};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn settings(store: &Path, args: &[&str]) -> Output {
    quickthorn_cli()
        .args(["settings", "--store"])
        .arg(store)
        .args(args)
        .output()
        .unwrap()
}

fn success_json(output: Output) -> Value {
    assert!(
        output.status.success(),
        "expected success, stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn pinned_commands_setting_round_trips_with_dry_run_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("settings.toml");
    let original = b"version = 1\n[ui]\ntheme = \"dark\"\n";
    fs::write(&store, original).unwrap();

    let got = success_json(settings(&store, &["get", "ui.pinned_commands", "--json"]));
    assert_eq!(got["value"], json!([]));

    let preview = success_json(settings(
        &store,
        &[
            "set",
            "ui.pinned_commands",
            r#"["user:git-status","vcs.git.commit"]"#,
            "--dry-run",
            "--json",
        ],
    ));
    assert_eq!(
        preview,
        json!({
            "field": "ui.pinned_commands",
            "before": [],
            "value": ["user:git-status", "vcs.git.commit"],
            "dry_run": true
        })
    );
    assert_eq!(fs::read(&store).unwrap(), original);

    let saved = success_json(settings(
        &store,
        &[
            "set",
            "ui.pinned_commands",
            r#"["user:git-status","vcs.git.commit"]"#,
            "--json",
        ],
    ));
    assert_eq!(saved["value"], json!(["user:git-status", "vcs.git.commit"]));

    let bad = settings(
        &store,
        &["set", "ui.pinned_commands", r#"["bad id!"]"#, "--json"],
    );
    assert!(!bad.status.success(), "invalid pinned_commands must fail");
}

#[test]
fn user_commands_list_validate_and_run_dry_run_and_confirm() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_dir = dir.path().join("cfg");
    let work_dir = dir.path().join("work");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&work_dir).unwrap();
    let hostile_name = "a & b; $(echo hi).txt";
    fs::write(work_dir.join(hostile_name), "payload").unwrap();

    let store = cfg_dir.join("settings.toml");
    fs::write(
        &store,
        "version = 1\n[ui]\npinned_commands = [\"user:inspect\"]\n",
    )
    .unwrap();

    let commands_toml = cfg_dir.join("commands.toml");
    let cli_exe = env!("CARGO_BIN_EXE_quickthorn-cli").replace('\\', "\\\\");
    fs::write(
        &commands_toml,
        format!(
            "version = 1\n\n\
             [[commands]]\n\
             id = \"inspect\"\n\
             title = \"Inspect Item\"\n\
             program = \"{cli_exe}\"\n\
             args = [\"--version\"]\n\
             cwd = \"active_dir\"\n\
             run_mode = \"capture\"\n\
             confirm = false\n\n\
             [[commands]]\n\
             id = \"danger\"\n\
             title = \"Danger Action\"\n\
             program = \"tool\"\n\
             args = [\"--file\", \"{{cursor_path}}\"]\n\
             cwd = \"active_dir\"\n\
             run_mode = \"detached\"\n\
             confirm = true\n"
        ),
    )
    .unwrap();

    // 1. validate --json
    let valid = success_json(
        quickthorn_cli()
            .args(["user-commands", "validate", "--store"])
            .arg(&store)
            .arg("--json")
            .output()
            .unwrap(),
    );
    assert_eq!(valid["valid"], true);
    assert_eq!(valid["count"], 2);

    // 2. list --json shows pinned status
    let listed = success_json(
        quickthorn_cli()
            .args(["user-commands", "list", "--store"])
            .arg(&store)
            .arg("--json")
            .output()
            .unwrap(),
    );
    assert_eq!(listed["commands"].as_array().unwrap().len(), 2);
    assert_eq!(listed["commands"][0]["id"], "inspect");
    assert_eq!(listed["commands"][0]["pinned"], true);

    // 3. run --dry-run --json preserves hostile filename as one literal argv element
    let dry = success_json(
        quickthorn_cli()
            .args(["user-commands", "run", "danger", "--store"])
            .arg(&store)
            .args(["--dir"])
            .arg(&work_dir)
            .args(["--cursor", hostile_name, "--dry-run", "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(dry["kind"], "dry_run");
    let dry_args = dry["plan"]["args"].as_array().unwrap();
    assert_eq!(dry_args.len(), 2);
    assert_eq!(dry_args[0], "--file");
    assert!(dry_args[1].as_str().unwrap().ends_with(hostile_name));

    // 4. run without --confirm on confirm=true returns confirmation_required without spawning
    let confirm_out = success_json(
        quickthorn_cli()
            .args(["user-commands", "run", "danger", "--store"])
            .arg(&store)
            .args(["--dir"])
            .arg(&work_dir)
            .args(["--cursor", hostile_name, "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(confirm_out["kind"], "confirmation_required");

    // 5. real capture run executes shell-free and returns StartedCapture / output
    let cap = success_json(
        quickthorn_cli()
            .args(["user-commands", "run", "inspect", "--store"])
            .arg(&store)
            .args(["--dir"])
            .arg(&work_dir)
            .arg("--json")
            .output()
            .unwrap(),
    );
    assert_eq!(cap["kind"], "started_capture");
    assert!(cap["run_id"].as_u64().is_some());
}
