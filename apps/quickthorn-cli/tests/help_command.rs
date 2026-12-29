#![allow(clippy::expect_used)]

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn isolated_cli(environment: &Path) -> Command {
    let home = environment.join("home");
    let config = environment.join("config");
    let data = environment.join("data");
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

fn run_workspace(root: &Path, environment: &Path, script: &str) -> Output {
    let stores = environment.join("stores");
    fs::create_dir_all(&stores).expect("stores");
    let mut command = isolated_cli(environment);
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
        .arg("--no-auto-reconnect")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("workspace script");
    child.wait_with_output().expect("workspace completion")
}

#[test]
fn help_is_listed_and_executes_headlessly_without_changing_workspace() {
    let environment = tempfile::tempdir().expect("environment");
    let listing = isolated_cli(environment.path())
        .args(["commands", "list"])
        .output()
        .expect("commands list");
    assert!(
        listing.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&listing.stderr)
    );
    let listing_stdout = String::from_utf8_lossy(&listing.stdout);
    let help_lines: Vec<&str> = listing_stdout
        .lines()
        .filter(|line| line.starts_with("ui.help_open "))
        .collect();
    assert_eq!(
        help_lines,
        ["ui.help_open F1\targs={\"F1\":null}\ttargets={\"F1\":null}"]
    );

    let fixture = tempfile::tempdir().expect("fixture");
    fs::write(fixture.path().join("kept.txt"), b"unchanged").expect("fixture file");
    let output = run_workspace(
        fixture.path(),
        environment.path(),
        "query session\nexec ui.help_open\nquery session\n",
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines.len() % 2,
        0,
        "expected two session snapshots: {stdout}"
    );
    let (before, after) = lines.split_at(lines.len() / 2);
    assert_eq!(after, before, "Help must preserve the CLI workspace state");

    let architecture = include_str!("../../../docs/ARCHITECTURE.md");
    assert!(
        architecture.contains("| `F1` | Keyboard Help |"),
        "the canonical key table must document F1 Help"
    );
}
