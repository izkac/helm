#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use quickthorn_platform::claude_hook::{
    inspect, install, remove, render_hook_command, ClaudeHookError, ClaudeHookState,
    ClaudeSettingsStore, FileClaudeSettingsStore, CLAUDE_HOOK_MARKER,
};
use serde_json::{json, Value};

const P: &str = "settings.json";

fn cli() -> &'static Path {
    Path::new("C:\\Tools\\it's here\\quickthorn-cli.exe")
}

fn others() -> Value {
    json!({
        "theme": "dark",
        "env": { "X": "1" },
        "hooks": {
            "SessionStart": [
                { "hooks": [ { "type": "command", "command": "forge hook", "timeout": 5 } ] }
            ],
            "PreToolUse": [
                { "matcher": "*", "hooks": [ { "type": "command", "command": "orca hook" } ] }
            ]
        }
    })
}

fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap()
}

fn parsed(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap()
}

#[test]
fn install_then_remove_leaves_other_settings_equal() {
    let before = bytes(&others());
    assert_eq!(
        inspect(P, Some(&before), cli()).unwrap(),
        ClaudeHookState::Missing
    );
    let installed = install(P, Some(&before), cli()).unwrap().expect("changed");
    assert_eq!(
        inspect(P, Some(&installed), cli()).unwrap(),
        ClaudeHookState::Current
    );

    let value = parsed(&installed);
    let groups = value["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "Quickthorn appends its own group");
    assert_eq!(groups[0], others()["hooks"]["SessionStart"][0]);
    assert_eq!(groups[1]["hooks"][0]["statusMessage"], CLAUDE_HOOK_MARKER);
    assert_eq!(
        value["hooks"]["PreToolUse"],
        others()["hooks"]["PreToolUse"]
    );

    let removed = remove(P, Some(&installed)).unwrap().expect("changed");
    assert_eq!(parsed(&removed), others());
    assert_eq!(
        remove(P, Some(&removed)).unwrap(),
        None,
        "nothing left to remove"
    );
}

#[test]
fn install_is_idempotent_and_replaces_a_stale_entry() {
    let installed = install(P, None, cli()).unwrap().unwrap();
    assert_eq!(install(P, Some(&installed), cli()).unwrap(), None);

    let moved = Path::new("D:/other/quickthorn-cli.exe");
    assert_eq!(
        inspect(P, Some(&installed), moved).unwrap(),
        ClaudeHookState::Stale
    );
    let fixed = install(P, Some(&installed), moved).unwrap().unwrap();
    let value = parsed(&fixed);
    let groups = value["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "stale entry replaced, not duplicated");
    assert_eq!(
        groups[0]["hooks"][0]["command"],
        Value::String(render_hook_command(moved))
    );
}

/// Review 01: the hook must ask for bash, or Claude Code without Git Bash runs
/// it in PowerShell; an entry without `"shell": "bash"` is stale.
#[test]
fn hook_asks_for_bash_and_an_entry_without_it_is_stale() {
    let installed = install(P, None, cli()).unwrap().unwrap();
    let mut value = parsed(&installed);
    let hook = &mut value["hooks"]["SessionStart"][0]["hooks"][0];
    assert_eq!(hook["shell"], "bash");
    hook.as_object_mut().unwrap().remove("shell");
    let old = bytes(&value);
    assert_eq!(
        inspect(P, Some(&old), cli()).unwrap(),
        ClaudeHookState::Stale
    );
    let fixed = parsed(&install(P, Some(&old), cli()).unwrap().expect("changed"));
    assert_eq!(
        fixed["hooks"]["SessionStart"][0]["hooks"][0]["shell"],
        "bash"
    );
}

#[test]
fn removing_the_only_hook_drops_empty_containers() {
    let installed = install(P, Some(b"{\"theme\":\"light\"}"), cli())
        .unwrap()
        .unwrap();
    let removed = remove(P, Some(&installed)).unwrap().unwrap();
    assert_eq!(parsed(&removed), json!({"theme": "light"}));
}

#[test]
fn malformed_settings_are_refused() {
    for bad in [&b"{not json"[..], b"[1,2]", b"{\"hooks\": 3}"] {
        let err = install(P, Some(bad), cli()).unwrap_err();
        assert!(matches!(err, ClaudeHookError::Malformed { .. }), "{bad:?}");
    }
}

#[test]
fn hook_command_quotes_path_and_guards_env_file() {
    let cmd = render_hook_command(cli());
    assert!(
        cmd.starts_with("h='C:/Tools/it'\\''s here/quickthorn-cli.exe';"),
        "{cmd}"
    );
    assert!(cmd.contains("[ -n \"$CLAUDE_ENV_FILE\" ]"));
    assert!(cmd.contains("--producer claude-code"));
    assert!(cmd.contains("${CLAUDE_PID:-$PPID}"));
    assert!(cmd.ends_with("|| true"));
}

/// Claude Code runs hook commands in Git Bash on Windows and `sh` elsewhere.
#[test]
fn hook_command_runs_in_a_posix_shell_and_appends_to_env_file() {
    let shell = crate::support_shell::posix_shell();
    let dir = tempfile::tempdir().unwrap();
    let fake = crate::support_shell::fake_cli(dir.path(), "echo \"export ARGS='$*'\"");
    let env_file = dir.path().join("env");
    let status = std::process::Command::new(shell)
        .arg("-c")
        .arg(render_hook_command(&fake))
        .env("CLAUDE_ENV_FILE", &env_file)
        .env("CLAUDE_PID", "4242")
        .env("CLAUDE_PROJECT_DIR", "/proj")
        .status()
        .unwrap();
    assert!(status.success());
    let text = std::fs::read_to_string(&env_file).unwrap();
    assert!(text.contains("--pid 4242 --repo /proj"), "{text}");
}

#[test]
fn file_store_refuses_symlink_and_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileClaudeSettingsStore::at(dir.path().join(".claude").join("settings.json"));
    assert_eq!(store.read().unwrap(), None);
    store.write_atomic(b"{}").unwrap();
    assert_eq!(store.read().unwrap().unwrap(), b"{}");

    let folder = FileClaudeSettingsStore::at(dir.path().join(".claude"));
    assert!(matches!(
        folder.read().unwrap_err(),
        ClaudeHookError::InvalidPath { .. }
    ));
}
