#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Command, Output};

struct CliFixture {
    root: tempfile::TempDir,
}

impl CliFixture {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }

    fn cli(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command
            .current_dir(self.root.path())
            .env("LOCALAPPDATA", self.root.path())
            .env("XDG_DATA_HOME", self.root.path())
            .env("HOME", self.root.path())
            .env("QUICKTHORN_SHELL", test_shell());
        command
    }

    fn run(&self, options: &[&str], line: &str) -> Output {
        self.cli()
            .arg("run")
            .args(options)
            .args(["--", line])
            .output()
            .unwrap()
    }

    fn data_dir(&self) -> std::path::PathBuf {
        if cfg!(target_os = "macos") {
            self.root
                .path()
                .join("Library/Application Support/quickthorn")
        } else {
            self.root.path().join("quickthorn")
        }
    }
}

fn test_shell() -> &'static str {
    if cfg!(windows) {
        "powershell.exe"
    } else {
        "/bin/sh"
    }
}

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "status: {}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn run_propagates_exit_code_and_output() {
    let fixture = CliFixture::new();
    let line = if cfg!(windows) {
        "for ($i = 0; $i -lt 5000; $i++) { [Console]::Out.Write(\"line-$i-abcdefghijklmnopqrstuvwxyz\" + [char]10) }; [Console]::Out.Write('stdout tail'); [Console]::Error.Write('stderr tail'); exit 4"
    } else {
        "i=0; while [ \"$i\" -lt 5000 ]; do printf 'line-%s-abcdefghijklmnopqrstuvwxyz\n' \"$i\"; i=$((i + 1)); done; printf 'stdout tail'; printf 'stderr tail' >&2; exit 4"
    };
    let output = fixture.run(&[], line);
    assert_eq!(
        output.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut expected: String = (0..5000)
        .map(|i| format!("line-{i}-abcdefghijklmnopqrstuvwxyz\n"))
        .collect();
    expected.push_str("stdout tail");
    assert_eq!(output.stdout, expected.as_bytes());
    assert_eq!(output.stderr, b"stderr tail");

    let empty = fixture.run(&[], "exit 0");
    success(&empty);
    assert!(empty.stdout.is_empty());
    assert!(empty.stderr.is_empty());
}

#[test]
fn run_side_effect_visible_in_listing() {
    let fixture = CliFixture::new();
    let folder = fixture.root.path().join("run folder");
    std::fs::create_dir(&folder).unwrap();
    let line = if cfg!(windows) {
        "[IO.File]::WriteAllText((Join-Path $PWD 'run-marker.txt'), 'marker')"
    } else {
        "printf marker > run-marker.txt"
    };
    success(&fixture.run(&["--path", folder.to_str().unwrap()], line));
    assert_eq!(
        std::fs::read(folder.join("run-marker.txt")).unwrap(),
        b"marker"
    );
    assert!(!fixture.root.path().join("run-marker.txt").exists());
    let listing = fixture.cli().arg("ls").arg(folder).output().unwrap();
    success(&listing);
    assert!(String::from_utf8(listing.stdout)
        .unwrap()
        .contains("run-marker.txt"));
}

#[test]
fn cd_line_navigates_pane() {
    let fixture = CliFixture::new();
    let sub = fixture.root.path().join("sub folder");
    std::fs::create_dir(&sub).unwrap();
    let output = fixture.run(&[], "cd \"sub folder\"");
    success(&output);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim_end(),
        pane_path(&sub)
    );
    let missing = fixture.run(&[], "cd missing");
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    let error = String::from_utf8(missing.stderr).unwrap();
    assert!(
        error.contains("CmdlineNotFound") && error.contains("missing"),
        "{error}"
    );
    assert!(!fixture.data_dir().join("cmdline_history.json").exists());
}

#[test]
fn destructive_line_refused_without_yes() {
    let fixture = CliFixture::new();
    let build = fixture.root.path().join("build");
    std::fs::create_dir(&build).unwrap();
    let marker = build.join("keep.txt");
    std::fs::write(&marker, "keep").unwrap();
    let output = fixture.run(&[], "rm -rf build");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("CmdlineConfirmationRequired"), "{error}");
    assert!(
        error.contains("rm -rf") && error.contains("Undo"),
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "keep");
}

#[test]
fn history_recorded_folder_first() {
    let fixture = CliFixture::new();
    let away = fixture.root.path().join("away");
    std::fs::create_dir(&away).unwrap();
    let local_line = "echo   local  ";
    let away_line = "echo away";
    let private_line = " echo private  ";
    success(&fixture.run(&[], local_line));
    success(&fixture.run(&["--path", away.to_str().unwrap()], away_line));
    let private = fixture.run(&[], private_line);
    success(&private);
    assert_eq!(
        String::from_utf8(private.stdout).unwrap().trim_end(),
        "private"
    );

    let history_path = fixture.data_dir().join("cmdline_history.json");
    let store: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&history_path).unwrap()).unwrap();
    let entries = store["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|entry| entry["last_exit_code"] == 0));
    let folder = pane_path(fixture.root.path());
    let path = quickthorn_vfs::VPath::parse(&folder).unwrap();
    let mut ws = quickthorn_core::Workspace::new(
        quickthorn_vfs::MountTable::platform_local(),
        path.clone(),
        path,
    )
    .unwrap();
    ws.set_settings_store(quickthorn_core::SettingsStore::at(
        history_path.with_file_name("settings.toml"),
    ));
    let quickthorn_api::QueryResult::CmdlineHistory(history) = quickthorn_cli::query_workspace(
        &mut ws,
        quickthorn_api::Query::CmdlineHistory {
            pane: quickthorn_api::PaneSide::Left,
            prefix: None,
            limit: 10,
        },
    )
    .unwrap() else {
        panic!("expected command history");
    };
    assert_eq!(
        history
            .entries
            .iter()
            .map(|entry| entry.line.as_str())
            .collect::<Vec<_>>(),
        [local_line, away_line]
    );
}

#[test]
fn settings_shell_round_trips_and_controls_run() {
    let fixture = CliFixture::new();
    let setting = "quickthorn-test-shell-does-not-exist";
    let set = fixture
        .cli()
        .args(["settings", "set", "tools.shell", setting])
        .output()
        .unwrap();
    success(&set);
    let shown = fixture.cli().arg("settings").output().unwrap();
    success(&shown);
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(
        shown.contains(&format!("tools.shell={setting:?}")),
        "{shown}"
    );

    let unavailable = fixture.run(&[], "exit 0");
    assert!(!unavailable.status.success());
    assert!(unavailable.stdout.is_empty());
    let error = String::from_utf8(unavailable.stderr).unwrap();
    assert!(error.contains("CmdlineShellNotFound"), "{error}");
    assert!(
        error.contains("[tools] shell") && error.contains("QUICKTHORN_SHELL"),
        "{error}"
    );

    let reset = fixture
        .cli()
        .args(["settings", "set", "tools.shell", ""])
        .output()
        .unwrap();
    success(&reset);
    success(&fixture.run(&[], "exit 0"));
}

fn pane_path(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(&path.canonicalize().unwrap())
        .unwrap()
        .display()
}
