#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
//! `quickthorn-cli managed wiring`, add-location wiring and inherited-session reuse,
//! always against the QUICKTHORN_WIRING_SANDBOX file stores.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

struct Cli {
    _tmp: tempfile::TempDir,
    /// Stands in for LOCALAPPDATA, XDG_DATA_HOME or the macOS data folder, so a `quickthorn-cli` started
    /// without `--config-dir` (the Claude hook) finds `cfg` and nothing real.
    local: PathBuf,
    cfg: PathBuf,
    unified: PathBuf,
    sandbox: PathBuf,
    repo: PathBuf,
}

impl Cli {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let local = tmp.path().join(if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            "local"
        });
        let cfg = local.join("quickthorn");
        let unified = tmp.path().join("unified");
        let sandbox = tmp.path().join("sandbox");
        let repo = tmp.path().join("repo");
        for dir in [&cfg, &unified, &sandbox, &repo] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(repo.join("Cargo.toml"), "[package]\nname = \"sample\"\n").unwrap();
        Self {
            _tmp: tmp,
            local,
            cfg,
            unified,
            sandbox,
            repo,
        }
    }

    /// macOS finds the data folder through HOME only.
    fn home(&self) -> Option<(&str, &Path)> {
        cfg!(target_os = "macos").then(|| ("HOME", self._tmp.path()))
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command
            .arg("managed")
            .arg("--config-dir")
            .arg(&self.cfg)
            .args(args)
            .env("QUICKTHORN_WIRING_SANDBOX", &self.sandbox)
            .env("LOCALAPPDATA", &self.local)
            .env("XDG_DATA_HOME", &self.local)
            .envs(self.home())
            .env_remove("QUICKTHORN_SESSION_ID")
            .env_remove("QUICKTHORN_SESSION_DIR");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        json_of(self.run(&full), args)
    }

    fn add_location(&self, extra: &[&str]) -> Value {
        let path = self.unified.display().to_string();
        let mut args = vec![
            "config",
            "add-location",
            "main",
            "--path",
            &path,
            "--mode",
            "allocate",
            "--all-kinds",
        ];
        args.extend_from_slice(extra);
        self.json(&args)
    }

    fn user_env(&self) -> Value {
        match fs::read(self.sandbox.join("user-env.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
            Err(_) => Value::Null,
        }
    }

    fn claude_settings(&self) -> Option<String> {
        fs::read_to_string(self.sandbox.join("home/.claude/settings.json")).ok()
    }
}

fn json_of(output: Output, args: &[&str]) -> Value {
    assert!(
        output.status.success(),
        "quickthorn-cli managed {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn item<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap_or_else(|| panic!("no item {id} in {report}"))
}

fn has_var(env: &Value, name: &str) -> bool {
    env.to_string().contains(&format!("\"{name}\""))
}

#[test]
fn protection_never_rewrites_routing_and_hook_removal_is_separate() {
    let cli = Cli::new();
    cli.add_location(&["--auto-configure-tools"]);
    let env = cli.user_env();
    let hooks = cli.claude_settings().unwrap();
    let original = fs::read(cli.cfg.join("managed.toml")).unwrap();
    let keep = cli.unified.join("keep.txt");
    fs::write(&keep, "preserve").unwrap();
    cli.json(&[
        "protect",
        "configure",
        "--manual",
        "--watch",
        cli.repo.to_str().unwrap(),
        "--keep-free",
        "1G",
        "--yes",
    ]);
    cli.json(&["protect", "check"]);
    cli.json(&["protect", "disable", "--yes"]);
    assert_eq!(cli.user_env(), env);
    assert_eq!(fs::read(cli.cfg.join("managed.toml")).unwrap(), original);
    assert_eq!(cli.claude_settings().as_deref(), Some(hooks.as_str()));
    cli.json(&["wiring", "remove", "--only", "claude-hook", "--dry-run"]);
    assert_eq!(cli.claude_settings().as_deref(), Some(hooks.as_str()));
    cli.json(&["wiring", "remove", "--only", "claude-hook"]);
    assert!(!cli
        .claude_settings()
        .unwrap_or_default()
        .contains("Quickthorn managed folders"));
    assert_eq!(cli.user_env(), env);
    assert_eq!(fs::read_to_string(&keep).unwrap(), "preserve");
}

#[test]
fn cli_wiring_status_repair_and_remove_round_trip() {
    let cli = Cli::new();
    cli.add_location(&["--auto-configure-tools", "--no-wiring"]);
    assert_eq!(cli.user_env(), Value::Null, "--no-wiring writes nothing");

    let status = cli.json(&["wiring", "status"]);
    assert_eq!(status["action"], "status");
    assert_eq!(item(&status, "user-env")["state"], "missing");
    assert_eq!(item(&status, "claude-hook")["state"], "missing");
    assert_eq!(cli.user_env(), Value::Null, "status writes nothing");

    let repaired = cli.json(&["wiring", "repair"]);
    for id in ["user-env", "claude-hook", "shell-hook:bash"] {
        assert_eq!(item(&repaired, id)["state"], "ok", "{id}: {repaired}");
    }
    assert!(has_var(&cli.user_env(), "SCCACHE_DIR"));
    assert!(cli
        .claude_settings()
        .unwrap()
        .contains("Quickthorn managed folders"));

    let again = cli.json(&["wiring", "repair"]);
    assert!(
        again["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["changed"] == false),
        "{again}"
    );

    // Plain-text status names every item and its state, and for each variable
    // what the user environment holds and what this program sees.
    let text = cli
        .command(&["wiring", "status"])
        .env_remove("SCCACHE_DIR")
        .output()
        .unwrap();
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout);
    let line = text
        .lines()
        .skip_while(|l| !l.trim_start().starts_with("SCCACHE_DIR = "))
        .nth(1)
        .unwrap_or_default();
    assert!(line.contains("user environment:"), "{text}");
    assert!(line.contains("this program: not set"), "{text}");
    assert!(text.contains("Tool cache folders"), "{text}");
    assert!(text.contains("Claude Code session hook"), "{text}");

    // A dry run shows the state each item would have and the state it has now.
    let dry = cli.run(&["wiring", "remove", "--dry-run"]);
    let dry = String::from_utf8_lossy(&dry.stdout);
    assert!(
        dry.lines().any(|l| l.starts_with("off")
            && l.contains("Tool cache folders")
            && l.contains("would change, was ok")),
        "{dry}"
    );
    assert!(
        has_var(&cli.user_env(), "SCCACHE_DIR"),
        "dry run writes nothing"
    );

    let removed = cli.json(&["wiring", "remove"]);
    assert_eq!(removed["action"], "remove");
    assert!(!has_var(&cli.user_env(), "SCCACHE_DIR"));
    assert!(!cli
        .claude_settings()
        .unwrap_or_default()
        .contains("Quickthorn managed folders"));
}

#[test]
fn cli_add_location_with_auto_configure_tools_applies_wiring() {
    let cli = Cli::new();
    let added = cli.add_location(&["--auto-configure-tools"]);
    assert_eq!(added["dryRun"], false);
    assert_eq!(item(&added["wiring"], "user-env")["state"], "ok", "{added}");
    assert!(has_var(&cli.user_env(), "SCCACHE_DIR"));

    // A dry run wires nothing.
    let other = Cli::new();
    let preview = other.add_location(&["--auto-configure-tools", "--dry-run"]);
    assert!(preview.get("wiring").is_none(), "{preview}");
    assert_eq!(other.user_env(), Value::Null);
}

#[test]
fn cli_repair_options_only_dry_run_and_system_temp() {
    let cli = Cli::new();
    cli.add_location(&["--auto-configure-tools", "--no-wiring"]);

    let dry = cli.json(&["wiring", "repair", "--dry-run", "--system-temp", "on"]);
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["systemTemp"], true);
    assert_eq!(cli.user_env(), Value::Null, "dry run writes nothing");

    let only = cli.json(&["wiring", "repair", "--only", "claude-hook"]);
    assert_eq!(item(&only, "claude-hook")["state"], "ok");
    assert_eq!(item(&only, "user-env")["state"], "missing");

    cli.json(&["wiring", "repair", "--system-temp", "on"]);
    assert!(has_var(&cli.user_env(), "TEMP"));
    cli.json(&["wiring", "repair", "--system-temp", "off"]);
    assert!(!has_var(&cli.user_env(), "TEMP"));
}

fn session_folders(unified: &Path) -> usize {
    fs::read_dir(unified.join("tmp"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().contains("-session-"))
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn cli_env_reuses_the_inherited_open_session() {
    let cli = Cli::new();
    cli.add_location(&["--auto-configure-tools", "--no-wiring"]);
    let repo = cli.repo.display().to_string();
    let first = cli.json(&["env", "--shell", "json", "--repo", &repo]);
    let id = first["session"].as_str().unwrap().to_owned();
    let path = first["path"].as_str().unwrap().to_owned();
    assert_eq!(session_folders(&cli.unified), 1);

    let output = cli
        .command(&["--json", "env", "--shell", "json", "--repo", &repo])
        .env("QUICKTHORN_SESSION_ID", &id)
        .env("QUICKTHORN_SESSION_DIR", &path)
        .output()
        .unwrap();
    let second = json_of(output, &["env (inherited)"]);
    assert_eq!(second["session"], id.as_str());
    assert_eq!(second["path"], path.as_str());
    assert!(second["env"]["CARGO_TARGET_DIR"].is_string());
    assert_eq!(session_folders(&cli.unified), 1, "no new folder");

    // A stale inherited id starts a new session.
    let output = cli
        .command(&["--json", "env", "--shell", "json", "--repo", &repo])
        .env("QUICKTHORN_SESSION_ID", "0000dead")
        .env("QUICKTHORN_SESSION_DIR", &path)
        .output()
        .unwrap();
    let third = json_of(output, &["env (stale)"]);
    assert_ne!(third["session"], id.as_str());
    assert_eq!(session_folders(&cli.unified), 2);
}

#[test]
fn cli_shell_hook_prints_the_windows_powershell_block() {
    let cli = Cli::new();
    let output = cli.run(&["shell-hook", "print", "--shell", "powershell"]);
    if !cfg!(windows) {
        // Only Windows has it. Elsewhere the refusal names the shell to use.
        assert!(!output.status.success());
        let refusal = String::from_utf8_lossy(&output.stderr);
        assert!(refusal.contains("--shell pwsh"), "{refusal}");
        return;
    }
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("managed env --shell pwsh"), "{text}");
}

/// Git Bash on Windows (what Claude Code runs `shell: bash` hooks with), bash elsewhere.
fn bash() -> PathBuf {
    if cfg!(windows) {
        [
            std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join(r"Git\bin\bash.exe")),
            Some(PathBuf::from(r"C:\Program Files\Git\bin\bash.exe")),
        ]
        .into_iter()
        .flatten()
        .find(|p| p.is_file())
        .expect("Git Bash is required for this test: install Git for Windows")
    } else {
        PathBuf::from("bash")
    }
}

/// The value of `export NAME='value'` in a Claude environment file.
fn exported(file: &str, name: &str) -> String {
    let prefix = format!("export {name}='");
    let line = file
        .lines()
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| panic!("no {name} in {file}"));
    line[prefix.len()..].trim_end_matches('\'').to_owned()
}

/// Task 4.2 product loop: a new location wires agents, the Claude hook hands
/// Claude Code a session, nested shells reuse it, and remove gives back what
/// was there before.
#[test]
fn product_loop_wires_agents_and_removes_cleanly() {
    let cli = Cli::new();
    // What the person had before Quickthorn.
    fs::write(
        cli.sandbox.join("user-env.json"),
        r#"{"SCCACHE_DIR":{"value":"/old/sccache"}}"#,
    )
    .unwrap();
    let claude = cli.sandbox.join("home/.claude/settings.json");
    fs::create_dir_all(claude.parent().unwrap()).unwrap();
    let original = serde_json::json!({
        "model": "opus",
        "hooks": {
            "SessionStart": [{"hooks": [{"type": "command", "command": "echo other"}]}],
            "Stop": [{"hooks": [{"type": "command", "command": "echo done"}]}]
        }
    });
    fs::write(&claude, serde_json::to_vec_pretty(&original).unwrap()).unwrap();

    cli.add_location(&["--auto-configure-tools"]);
    let status = cli.json(&["wiring", "status"]);
    for entry in status["items"].as_array().unwrap() {
        let expected = if entry["id"] == "system-temp" {
            "off"
        } else {
            "ok"
        };
        assert_eq!(entry["state"], expected, "{entry}");
    }
    let sccache = cli.user_env()["SCCACHE_DIR"]["value"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        Path::new(&sccache).starts_with(&cli.unified),
        "{sccache} is under the managed location"
    );

    // Run Quickthorn's SessionStart hook the way Claude Code does.
    let settings: Value = serde_json::from_slice(&fs::read(&claude).unwrap()).unwrap();
    let command = settings["hooks"]["SessionStart"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["hooks"].as_array().unwrap())
        .find(|hook| hook["statusMessage"] == "Quickthorn managed folders")
        .and_then(|hook| hook["command"].as_str())
        .expect("Quickthorn's hook")
        .to_owned();
    let env_file = cli.local.join("claude.env");
    let output = Command::new(bash())
        .arg("-c")
        .arg(&command)
        .current_dir(&cli.repo)
        .env("CLAUDE_ENV_FILE", &env_file)
        .env("CLAUDE_PROJECT_DIR", &cli.repo)
        .env("CLAUDE_PID", std::process::id().to_string())
        .env("QUICKTHORN_WIRING_SANDBOX", &cli.sandbox)
        .env("LOCALAPPDATA", &cli.local)
        .env("XDG_DATA_HOME", &cli.local)
        .envs(cli.home())
        .env_remove("QUICKTHORN_SESSION_ID")
        .env_remove("QUICKTHORN_SESSION_DIR")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let assignments = fs::read_to_string(&env_file).unwrap();
    assert!(
        assignments.lines().all(|line| line.starts_with("export ")),
        "plain assignments only:\n{assignments}"
    );
    let id = exported(&assignments, "QUICKTHORN_SESSION_ID");
    let dir = exported(&assignments, "QUICKTHORN_SESSION_DIR");
    assert!(
        assignments.contains("export CARGO_TARGET_DIR='"),
        "{assignments}"
    );
    assert_eq!(session_folders(&cli.unified), 1);

    // Nested shells inside that Claude session reuse it.
    let repo = cli.repo.display().to_string();
    for _ in 0..2 {
        let output = cli
            .command(&["--json", "env", "--shell", "json", "--repo", &repo])
            .env("QUICKTHORN_SESSION_ID", &id)
            .env("QUICKTHORN_SESSION_DIR", &dir)
            .output()
            .unwrap();
        let nested = json_of(output, &["env (inside Claude)"]);
        assert_eq!(nested["session"], id.as_str());
    }
    assert_eq!(session_folders(&cli.unified), 1, "no new folder");

    // Remove gives back what was there and leaves other hooks equal.
    cli.json(&["wiring", "remove"]);
    assert_eq!(cli.user_env()["SCCACHE_DIR"]["value"], "/old/sccache");
    let after: Value = serde_json::from_slice(&fs::read(&claude).unwrap()).unwrap();
    assert_eq!(after, original);
}
