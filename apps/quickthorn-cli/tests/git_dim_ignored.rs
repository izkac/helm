#![allow(clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output};

const FIELD: &str = "vcs.git_dim_ignored";

fn settings(store: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["settings", "--store"])
        .arg(store)
        .args(args)
        .output()
        .expect("run settings")
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("settings output")
}

fn setting_token(enabled: bool) -> String {
    format!("{FIELD}={enabled}")
}

#[test]
fn legacy_settings_default_to_no_dimming_and_round_trip_cli_writes() {
    let temp = tempfile::tempdir().expect("settings directory");
    let store = temp.path().join("settings.toml");
    std::fs::write(&store, "[vcs]\ngit = true\n").expect("legacy settings");
    let default = setting_token(false);
    assert!(success(settings(&store, &[]))
        .split_whitespace()
        .any(|token| token == default));

    for enabled in [true, false] {
        let value = enabled.to_string();
        let preference = setting_token(enabled);
        let output = success(settings(&store, &["set", FIELD, &value]));
        assert_eq!(output.trim(), format!("set: {preference}"));
        assert!(success(settings(&store, &[]))
            .split_whitespace()
            .any(|token| token == preference));
    }
}

#[test]
fn git_off_refuses_the_setting_and_preserves_the_file() {
    let temp = tempfile::tempdir().expect("settings directory");
    let store = temp.path().join("settings.toml");
    let legacy = "[vcs]\ngit = false\n";
    std::fs::write(&store, legacy).expect("legacy settings");
    let output = settings(&store, &["set", FIELD, "true"]);
    assert!(!output.status.success());
    let reason = String::from_utf8_lossy(&output.stderr);
    assert!(reason.contains("Needs Git integration"), "{reason}");
    assert_eq!(
        std::fs::read_to_string(&store).expect("saved settings"),
        legacy
    );
}

#[test]
fn vcs_badge_position_defaults_to_right_supports_dry_run_and_round_trips() {
    let temp = tempfile::tempdir().expect("settings directory");
    let store = temp.path().join("settings.toml");
    std::fs::write(&store, "[vcs]\ngit = true\n").expect("legacy settings");

    assert!(success(settings(&store, &[]))
        .split_whitespace()
        .any(|token| token == "vcs.badge_position=right"));

    let dry = success(settings(
        &store,
        &["set", "vcs.badge_position", "left", "--dry-run", "--json"],
    ));
    let dry_json: serde_json::Value = serde_json::from_str(&dry).expect("dry-run JSON");
    assert_eq!(dry_json["before"], "right");
    assert_eq!(dry_json["value"], "left");
    assert_eq!(dry_json["dry_run"], true);

    // Dry run did not modify disk.
    assert!(success(settings(&store, &[]))
        .split_whitespace()
        .any(|token| token == "vcs.badge_position=right"));

    for value in ["left", "right"] {
        let out = success(settings(
            &store,
            &["set", "vcs.badge_position", value, "--json"],
        ));
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("set JSON");
        assert_eq!(parsed["value"], value);
        assert_eq!(
            success(settings(&store, &["get", "vcs.badge_position"])).trim(),
            format!("vcs.badge_position={value}")
        );
    }

    let bad = settings(&store, &["set", "vcs.badge_position", "middle"]);
    assert!(!bad.status.success());
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(stderr.contains("expected right or left"), "{stderr}");
}
