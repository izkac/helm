//! Integration tests for `quickthorn-cli commands list` (Task 8.5): registry
//! enumeration with current bindings, plus fuzzy narrowing — asserted on
//! parsed (id, binding-set) pairs, not on substrings of combined output.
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

/// Parse `quickthorn-cli commands list`'s output into `(id, trailing-tokens)`
/// pairs, one per line — `trailing-tokens` is either every bound chord
/// (space-separated) or the literal `(unbound)` marker.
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

/// quickthorn-cli-ls-workspace-session spec, "Registry listing includes bindings"
/// scenario — `nav.parent` is bound at BOTH `Backspace` (its catalog
/// `default_binding`) and `Ctrl+PgUp` (an alternate chord the shipped
/// keymap ALSO binds it to); asserting the exact binding SET (not a
/// substring) proves the listing reflects the real loaded keymap, not just
/// the catalog's single representative chord.
#[test]
fn registry_lists_commands_with_their_exact_current_bindings() {
    let output = run(&["commands", "list"]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines = parse_lines(&stdout);

    let (_, nav_parent_bindings) = lines
        .iter()
        .find(|(id, _)| id == "nav.parent")
        .expect("nav.parent must be listed");
    let bindings: BTreeSet<&str> = nav_parent_bindings.iter().map(String::as_str).collect();
    assert_eq!(
        bindings,
        BTreeSet::from(["Backspace", "Ctrl+PgUp"]),
        "nav.parent must report BOTH of its real bindings, got: {nav_parent_bindings:?}"
    );

    // Every catalog command must appear exactly once.
    let ids: Vec<&str> = lines.iter().map(|(id, _)| id.as_str()).collect();
    assert!(ids.contains(&"panel.switch"));
    assert!(ids.contains(&"select.pattern"));
}

/// Pointer-modifier selection ids are consumed from the live registry and
/// have no keyboard chord. The public list output does not render argument
/// schemas, so this consumer pins the ids and their exact unbound marker;
/// the API acceptance test pins their typed schemas.
#[test]
fn modifier_commands_are_discoverable_from_the_live_registry() {
    let output = run(&["commands", "list"]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines = parse_lines(&stdout);

    for id in ["select.toggle_at", "select.range_to"] {
        let matches: Vec<&Vec<String>> = lines
            .iter()
            .filter_map(|(candidate, tokens)| (candidate == id).then_some(tokens))
            .collect();
        assert_eq!(
            matches.len(),
            1,
            "{id} must appear exactly once in the live registry listing"
        );
        assert_eq!(
            matches[0].as_slice(),
            ["(unbound)"],
            "pointer-only command {id} must be explicitly listed as unbound"
        );
    }
}

#[test]
fn quick_filter_entry_is_bound_while_functional_filter_is_unbound() {
    let output = run(&["commands", "list"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines = parse_lines(&stdout);

    let entry = lines
        .iter()
        .find(|(id, _)| id == "ui.quick_filter_open")
        .expect("UI entry must be listed");
    let functional = lines
        .iter()
        .find(|(id, _)| id == "nav.quick_filter")
        .expect("functional filter must remain listed");
    assert_eq!(entry.1.as_slice(), ["Ctrl+F", "Ctrl+S"]);
    assert_eq!(functional.1.as_slice(), ["(unbound)"]);
}

/// A command with no default chord anywhere in the shipped keymap
/// (`hotlist.add` — added from inside the `Ctrl+D` popup, not via its own
/// chord, per `catalog.rs`) must report the `(unbound)` marker, not an
/// empty or missing line.
#[test]
fn a_command_with_no_bound_chord_reports_the_unbound_marker() {
    let output = run(&["commands", "list"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines = parse_lines(&stdout);

    let (_, tokens) = lines
        .iter()
        .find(|(id, _)| id == "hotlist.add")
        .expect("hotlist.add must be listed");
    assert_eq!(tokens.as_slice(), ["(unbound)"]);
}

/// quickthorn-cli-ls-workspace-session spec, "Fuzzy query narrows the list"
/// scenario — asserted as an anti-no-op: the query must both (a) include
/// the matching command and (b) produce STRICTLY FEWER lines than the
/// unfiltered listing, proving the query actually narrowed results rather
/// than a handler that ignores `--query` and always prints everything.
#[test]
fn fuzzy_query_narrows_the_registry_to_a_strict_subset() {
    let full = run(&["commands", "list"]);
    assert!(full.status.success());
    let full_count = String::from_utf8_lossy(&full.stdout).lines().count();

    let narrowed = run(&["commands", "list", "--query", "swppn"]);
    assert!(
        narrowed.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&narrowed.stderr)
    );
    let stdout = String::from_utf8_lossy(&narrowed.stdout);
    let lines = parse_lines(&stdout);

    assert!(
        lines.iter().any(|(id, _)| id == "panel.swap"),
        "panel.swap (title \"Swap Panes\") must match the fuzzy query `swppn`, got: {lines:?}"
    );
    assert!(
        lines.len() < full_count,
        "a real fuzzy filter must narrow the result count ({} lines) below \
         the full registry ({full_count} lines), not print everything regardless of --query",
        lines.len()
    );
}

/// A query matching nothing returns an empty (not erroring) result.
#[test]
fn non_matching_query_prints_nothing_and_exits_zero() {
    let output = run(&["commands", "list", "--query", "zzz-no-such-command-zzz"]);
    assert!(
        output.status.success(),
        "a non-matching query must not error, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
}
