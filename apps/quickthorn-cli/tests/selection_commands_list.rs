//! Command-inventory consumer for the pane-selection-contract commands.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::process::{Command, Output};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn run(args: &[&str]) -> Output {
    quickthorn_cli()
        .args(args)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion")
}

fn parse_lines(stdout: &str) -> Vec<(String, Vec<String>)> {
    stdout
        .lines()
        .map(|line| {
            let mut columns = line.split('\t');
            let legacy = columns.next().expect("legacy id/chord column");
            let args: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
                columns
                    .next()
                    .expect("args column")
                    .strip_prefix("args=")
                    .expect("args label"),
            )
            .expect("argument JSON");
            let targets: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
                columns
                    .next()
                    .expect("targets column")
                    .strip_prefix("targets=")
                    .expect("targets label"),
            )
            .expect("target JSON");
            assert!(columns.next().is_none(), "exactly three table columns");
            let mut parts = legacy.splitn(2, ' ');
            let id = parts.next().expect("line must have an id").to_owned();
            let rest = parts.next().unwrap_or("");
            let tokens: Vec<String> = rest.split(' ').map(str::to_owned).collect();
            let chords = args.keys().cloned().collect::<Vec<_>>();
            assert_eq!(targets.keys().cloned().collect::<Vec<_>>(), chords);
            assert_eq!(
                rest,
                if chords.is_empty() {
                    "(unbound)".to_owned()
                } else {
                    chords.join(" ")
                }
            );
            (id, tokens)
        })
        .collect()
}

#[test]
fn keyboard_range_and_context_prepare_are_in_the_live_registry() {
    let output = run(&["commands", "list"]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines = parse_lines(&stdout);

    let (_, down) = lines
        .iter()
        .find(|(id, _)| id == "select.range_down")
        .expect("select.range_down must be listed");
    let down_set: BTreeSet<&str> = down.iter().map(String::as_str).collect();
    assert!(
        down_set.contains("Shift+Down"),
        "select.range_down must report Shift+Down, got {down:?}"
    );
    assert!(
        down_set.contains("Ctrl+Shift+Down"),
        "select.range_down must report Ctrl+Shift+Down, got {down:?}"
    );

    let (_, prepare) = lines
        .iter()
        .find(|(id, _)| id == "select.context_prepare")
        .expect("select.context_prepare must be listed");
    assert_eq!(
        prepare.as_slice(),
        ["(unbound)"],
        "context prepare is pointer/menu-driven, not a default chord"
    );
}
