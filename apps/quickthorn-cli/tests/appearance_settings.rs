//! Background, accent and device-dark settings through `quickthorn-cli`,
//! each command in a fresh process on a private settings file.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{json, Value};

fn settings(store: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["settings", "--store"])
        .arg(store)
        .args(args)
        .output()
        .unwrap()
}

fn text(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn json_of(store: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&text(settings(store, args))).unwrap()
}

fn refusal(output: Output) -> Value {
    assert!(!output.status.success());
    serde_json::from_slice(&output.stderr).unwrap()
}

#[test]
fn choices_are_previewed_saved_and_read_back_with_their_colors() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("settings.toml");
    for (field, default, input, value) in [
        ("ui.background", "standard", "modern", "modern"),
        ("ui.accent", "brass", "#2A9D8F", "#2a9d8f"),
        (
            "ui.system_dark_theme",
            "dark",
            "night-quickthorn",
            "night-quickthorn",
        ),
    ] {
        let before = fs::read(&store).ok();
        assert_eq!(
            json_of(&store, &["set", field, input, "--dry-run", "--json"]),
            json!({"field": field, "before": default, "value": value, "dry_run": true})
        );
        assert_eq!(fs::read(&store).ok(), before, "{field} preview wrote");
        assert_eq!(
            json_of(&store, &["set", field, input, "--json"])["value"],
            value
        );
        assert_eq!(json_of(&store, &["get", field, "--json"])["value"], value);
    }

    let shown = json_of(&store, &["show", "--json"]);
    let asked = json_of(
        &store,
        &[
            "accents",
            "--background",
            "modern",
            "--accent",
            "#2a9d8f",
            "--json",
        ],
    );
    assert_eq!(shown["ui"]["accent_colors"], asked["colors"]);
    // Without options the command answers for the stored choices.
    assert_eq!(json_of(&store, &["accents", "--json"]), asked);
    let modern = text(settings(&store, &["accents"]));
    for label in [
        "Porcelain [light]",
        "Carbon [dark]",
        "Harbor [night-quickthorn]",
    ] {
        assert!(modern.lines().any(|line| line == label), "{modern}");
    }
    assert_eq!(
        json_of(&store, &["accents", "--background", "soft", "--json"]),
        asked
    );
    let standard = json_of(&store, &["accents", "--background", "standard", "--json"]);
    assert_ne!(standard["colors"], asked["colors"]);

    let human = text(settings(&store, &["show"]));
    for part in [
        "ui.background=modern",
        "ui.accent=#2a9d8f",
        "ui.system_dark_theme=night-quickthorn",
    ] {
        assert!(human.contains(part), "{part} not in {human}");
    }
}

#[test]
fn resolving_an_accent_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("settings.toml");
    text(settings(&store, &["set", "ui.accent", "teal"]));
    let saved = fs::read(&store).unwrap();

    let preview = json_of(&store, &["accents", "--accent", "#FFFF00", "--json"]);
    assert_eq!(preview["accent"], "#ffff00");
    assert_eq!(preview["colors"]["light"]["adjustment"], "darker");
    assert_eq!(preview["colors"]["dark"]["adjustment"], "none");

    assert_eq!(fs::read(&store).unwrap(), saved);
    assert_eq!(
        json_of(&store, &["get", "ui.accent", "--json"])["value"],
        "teal"
    );
}

#[test]
fn the_listing_of_colors_says_what_happened_in_plain_words() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("settings.toml");
    let colors = json_of(&store, &["accents", "--accent", "#ffff00", "--json"])["colors"].clone();
    let human = text(settings(&store, &["accents", "--accent", "#ffff00"]));
    for theme in ["light", "dark", "night-quickthorn"] {
        assert!(human.lines().any(|line| line == theme), "{human}");
    }
    for role in [
        "accent",
        "accent_hover",
        "accent_ink",
        "accent_edge",
        "cursor_outline",
        "cursor_bg",
    ] {
        let hex = colors["light"][role].as_str().unwrap();
        assert!(
            human
                .lines()
                .any(|line| line.contains(role) && line.ends_with(hex)),
            "{role} {hex} not in {human}"
        );
    }
    assert!(human.contains("made darker to stay readable"), "{human}");

    let blue = text(settings(&store, &["accents", "--accent", "#1a73e8"]));
    assert!(blue.contains("close to the selection color"), "{blue}");
    let red = text(settings(&store, &["accents", "--accent", "#c0392b"]));
    assert!(red.contains("close to the warning colors"), "{red}");
    assert!(!store.exists());
}

#[test]
fn a_bad_value_is_refused_the_same_way_when_saved_or_previewed() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("settings.toml");
    text(settings(&store, &["set", "ui.accent", "teal"]));
    let saved = fs::read(&store).unwrap();

    let set = refusal(settings(
        &store,
        &["set", "ui.accent", "turquoise", "--json"],
    ));
    assert_eq!(set["target"], "ui.accent");
    assert!(
        set["action"].as_str().unwrap().contains("graphite"),
        "{set}"
    );
    assert!(set["action"].as_str().unwrap().contains("#2a9d8f"), "{set}");
    for args in [
        &["set", "ui.accent", "turquoise", "--dry-run", "--json"][..],
        &["accents", "--accent", "turquoise", "--json"],
    ] {
        let other = refusal(settings(&store, args));
        assert_eq!(other["kind"], set["kind"], "{args:?}");
        assert_eq!(other["target"], set["target"], "{args:?}");
        assert_eq!(other["action"], set["action"], "{args:?}");
    }
    for (field, value) in [("ui.background", "dim"), ("ui.system_dark_theme", "light")] {
        let refused = refusal(settings(&store, &["set", field, value, "--json"]));
        assert_eq!(refused["target"], field);
    }
    let background = refusal(settings(
        &store,
        &["accents", "--background", "dim", "--json"],
    ));
    assert_eq!(background["target"], "ui.background");
    assert_eq!(fs::read(&store).unwrap(), saved);
}
