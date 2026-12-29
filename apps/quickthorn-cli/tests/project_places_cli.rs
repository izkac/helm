//! Project-places task 6.2: `project-places list` and `check`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Component, Path, Prefix};
use std::process::{Command, Output};

struct Place {
    label: &'static str,
    group: Option<&'static str>,
    target: &'static str,
}

fn places() -> Vec<Place> {
    vec![
        Place {
            label: "Blueprints",
            group: None,
            target: "docs/guide",
        },
        Place {
            label: "Guide",
            group: Some("Lattice"),
            target: "docs/readme",
        },
    ]
}

fn document(places: &[Place]) -> String {
    let mut text = String::from("version = 1\n");
    for place in places {
        text.push_str(&format!(
            "\n[[place]]\nlabel = \"{}\"\ntarget = \"{}\"\n",
            place.label, place.target
        ));
        if let Some(group) = place.group {
            text.push_str(&format!("group = \"{group}\"\n"));
        }
    }
    text
}

fn logical(path: &Path) -> Result<String, String> {
    let canonical = path
        .canonicalize()
        .map_err(|error| format!("canonical path: {error}"))?;
    let mut parts = Vec::new();
    for component in canonical.components() {
        match component {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    parts.push((letter as char).to_ascii_uppercase().to_string());
                }
                other => return Err(format!("unsupported path prefix {other:?}")),
            },
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::RootDir => {}
            other => return Err(format!("unexpected path component {other:?}")),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

fn destination(root: &str, target: &str) -> String {
    if target == "." {
        root.to_owned()
    } else {
        format!("{root}/{target}")
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(args)
        .output()
        .expect("quickthorn-cli")
}

fn run_with_settings(args: &[&str], settings: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(args)
        .env("QUICKTHORN_SETTINGS_FILE", settings)
        .output()
        .expect("quickthorn-cli")
}

fn text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout utf-8")
}

fn error_text(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr utf-8")
}

fn project() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let root = tempfile::tempdir().expect("project root");
    let quickthorn = root.path().join(".quickthorn");
    std::fs::create_dir_all(root.path().join("crates").join("core")).expect("nested folder");
    std::fs::create_dir_all(&quickthorn).expect("project dir");
    let file = quickthorn.join("places.toml");
    std::fs::write(&file, document(&places())).expect("places file");
    let nested = root.path().join("crates").join("core");
    (root, nested, file)
}

fn record(stdout: &str) -> serde_json::Value {
    let line = stdout
        .lines()
        .find(|line| line.starts_with("project-places: "))
        .expect("project-places record");
    serde_json::from_str(line.trim_start_matches("project-places: ")).expect("record json")
}

#[test]
fn list_from_a_nested_folder_prints_root_targets_and_destinations() {
    let (root, nested, file) = project();
    let places = places();
    let root_path = logical(root.path()).expect("fixture root path");
    let file_path = logical(&file).expect("fixture places file path");
    let output = run(&[
        "project-places",
        "list",
        nested.to_str().expect("utf-8 nested path"),
    ]);
    assert!(
        output.status.success(),
        "list exits 0 for an active project: {}",
        error_text(&output)
    );
    let stdout = text(&output);
    assert!(stdout.contains("active"), "{stdout}");
    assert!(stdout.contains(&root_path), "{stdout}");
    assert!(stdout.contains(&file_path), "{stdout}");
    for place in &places {
        let destination = destination(&root_path, place.target);
        assert!(stdout.contains(place.target), "{stdout}");
        assert!(stdout.contains(&destination), "{stdout}");
        assert!(stdout.contains(place.label), "{stdout}");
        if let Some(group) = place.group {
            assert!(stdout.contains(group), "{stdout}");
        }
    }

    let json = run(&[
        "project-places",
        "list",
        nested.to_str().expect("utf-8 nested path"),
        "--json",
    ]);
    assert!(json.status.success(), "{}", error_text(&json));
    let value = record(&text(&json));
    assert_eq!(value["status"], "active");
    assert_eq!(value["root"], root_path);
    assert_eq!(value["file"], file_path);
    assert!(value["revision"]
        .as_str()
        .is_some_and(|revision| !revision.is_empty()));
    let entries = value["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), places.len());
    let mut ids = Vec::new();
    for (entry, place) in entries.iter().zip(&places) {
        assert_eq!(entry["label"], place.label);
        assert_eq!(entry["relative_target"], place.target);
        assert_eq!(entry["destination"], destination(&root_path, place.target));
        assert_eq!(entry["group"].as_str(), place.group);
        let id = entry["id"].as_str().expect("id");
        assert!(!id.is_empty());
        assert_ne!(id, place.label);
        ids.push(id.to_owned());
    }
    assert_ne!(ids[0], ids[1]);
    let again = record(&text(&run(&[
        "project-places",
        "list",
        nested.to_str().expect("utf-8 nested path"),
        "--json",
    ])));
    assert_eq!(again["entries"][0]["id"], ids[0]);
    assert_eq!(again["entries"][1]["id"], ids[1]);
}

#[test]
fn list_exits_zero_for_none_and_invalid_and_check_exits_nonzero() {
    let empty = tempfile::tempdir().expect("empty folder");
    let none = run(&[
        "project-places",
        "list",
        empty.path().to_str().expect("utf-8"),
    ]);
    assert!(none.status.success(), "{}", error_text(&none));
    assert!(text(&none).contains("none"), "{}", text(&none));

    let dir = tempfile::tempdir().expect("invalid project");
    let quickthorn = dir.path().join(".quickthorn");
    std::fs::create_dir_all(&quickthorn).expect("quickthorn dir");
    let marker = format!("RAWFILEBODY-{}", "x".repeat(300));
    let body = format!(
        "version = 1\npayload = \"{marker}\"\n[[place]]\nlabel = \"Bad\"\ntarget = \"../x\"\n"
    );
    let file = quickthorn.join("places.toml");
    std::fs::write(&file, body).expect("invalid places");
    let listed = run(&[
        "project-places",
        "list",
        dir.path().to_str().expect("utf-8"),
    ]);
    assert!(listed.status.success(), "{}", error_text(&listed));
    let listed_text = text(&listed);
    assert!(listed_text.contains("invalid"), "{listed_text}");
    assert!(listed_text.contains(".."), "{listed_text}");
    assert!(!listed_text.contains("RAWFILEBODY"), "{listed_text}");

    let checked = run(&[
        "project-places",
        "check",
        file.to_str().expect("utf-8"),
        "--json",
    ]);
    assert!(
        !checked.status.success(),
        "check exits non-zero for an invalid file"
    );
    let checked_text = text(&checked);
    assert!(checked_text.contains(".."), "{checked_text}");
    assert!(!checked_text.contains("RAWFILEBODY"), "{checked_text}");
    let value = record(&checked_text);
    let diagnostics = value["diagnostics"].as_array().expect("diagnostics");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["index"] == 0
            && diagnostic["message"]
                .as_str()
                .is_some_and(|message| message.contains(".."))
    }));
}

#[test]
fn list_rejects_a_missing_path_and_a_file_and_ignores_the_disabled_setting() {
    let parent = tempfile::tempdir().expect("parent");
    let missing = parent.path().join("missing-project-folder");
    let unresolved = run(&["project-places", "list", missing.to_str().expect("utf-8")]);
    assert!(!unresolved.status.success());
    let err = error_text(&unresolved);
    assert!(err.contains("InvalidPath"), "{err}");
    assert!(err.contains(&missing.display().to_string()), "{err}");

    let file = tempfile::NamedTempFile::new().expect("file");
    let not_folder = run(&[
        "project-places",
        "list",
        file.path().to_str().expect("utf-8"),
    ]);
    assert!(!not_folder.status.success());
    let err = error_text(&not_folder);
    assert!(err.contains("InvalidPath"), "{err}");
    assert!(err.contains("not a folder"), "{err}");

    let (root, nested, _) = project();
    let settings = root.path().join("settings.toml");
    std::fs::write(
        &settings,
        "version = 1\n\n[navigation]\nproject_places = false\n",
    )
    .expect("disabled settings");
    let listed = run_with_settings(
        &[
            "project-places",
            "list",
            nested.to_str().expect("utf-8"),
            "--json",
        ],
        &settings,
    );
    assert!(listed.status.success(), "{}", error_text(&listed));
    assert_eq!(record(&text(&listed))["status"], "active");
}
