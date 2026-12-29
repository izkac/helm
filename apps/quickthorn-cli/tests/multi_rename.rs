//! Integration tests for `quickthorn-cli multi-rename` and workspace apply/undo.
//!
//! Asserts domain side effects on the real filesystem (new basenames present,
//! originals gone / restored), not mere exit 0.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
// Linux/Windows-only tests use some imports; they idle elsewhere.
#![cfg_attr(not(any(target_os = "linux", windows)), allow(unused_imports))]

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn names(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[cfg(any(target_os = "linux", windows))]
fn run_workspace_script(root: &Path, script: &str) -> Output {
    // Unique non-existent store path per spawn so a later process on the same
    // --root does not restore tabs from an earlier flush, and so we take the
    // missing-file → --root open path (not open_from_session on an empty file).
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(&session_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin must be piped")
        .write_all(script.as_bytes())
        .expect("write script to stdin");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion")
}

/// One-shot CLI: search `.txt` → `-[C].txt` renames alpha/beta on disk.
#[test]
fn multi_rename_cli_renames_two_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let alpha = dir.path().join("alpha.txt");
    let beta = dir.path().join("beta.txt");
    fs::write(&alpha, b"alpha-body").expect("write alpha");
    fs::write(&beta, b"beta-body").expect("write beta");

    let out = quickthorn_cli()
        .arg("multi-rename")
        .arg("--search=.txt")
        .arg("--replace=-[C].txt")
        .arg("--counter-start=1")
        .arg("--counter-width=1")
        .arg(&alpha)
        .arg(&beta)
        .output()
        .expect("quickthorn-cli multi-rename must spawn");
    assert!(
        out.status.success(),
        "multi-rename must exit 0; stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert_eq!(
        names(dir.path()),
        set(&["alpha-1.txt", "beta-2.txt"]),
        "files must exist under new basenames"
    );
    assert_eq!(
        fs::read(dir.path().join("alpha-1.txt")).expect("read alpha-1"),
        b"alpha-body"
    );
    assert_eq!(
        fs::read(dir.path().join("beta-2.txt")).expect("read beta-2"),
        b"beta-body"
    );
}

/// UX-11: `--mask` builds names from `[N]`/`[E]`/`[C]`, then a `--regex`
/// search rewrites them with a capture group.
#[test]
fn multi_rename_cli_mask_and_regex_rename_on_disk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let alpha = dir.path().join("alpha.txt");
    let beta = dir.path().join("beta.log");
    fs::write(&alpha, b"alpha-body").expect("write alpha");
    fs::write(&beta, b"beta-body").expect("write beta");

    let out = quickthorn_cli()
        .arg("multi-rename")
        .arg("--mask=[N]_[C].[E]")
        .arg("--counter-width=2")
        .arg("--regex")
        .arg(r"--search=^([a-z]+)_(\d+)")
        .arg("--replace=$2-$1")
        .arg(&alpha)
        .arg(&beta)
        .output()
        .expect("quickthorn-cli multi-rename must spawn");
    assert!(
        out.status.success(),
        "multi-rename must exit 0; stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(names(dir.path()), set(&["01-alpha.txt", "02-beta.log"]));
    assert_eq!(
        fs::read(dir.path().join("01-alpha.txt")).expect("read"),
        b"alpha-body"
    );
}

/// UX-11: an invalid `--regex` pattern is refused and nothing is renamed.
#[test]
fn multi_rename_cli_refuses_an_invalid_regex() {
    let dir = tempfile::tempdir().expect("tempdir");
    let alpha = dir.path().join("alpha.txt");
    fs::write(&alpha, b"alpha-body").expect("write alpha");

    let out = quickthorn_cli()
        .arg("multi-rename")
        .arg("--regex")
        .arg("--search=(")
        .arg(&alpha)
        .output()
        .expect("quickthorn-cli multi-rename must spawn");
    assert!(!out.status.success(), "an invalid pattern must fail");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("regular expression"),
        "stderr names the problem: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(names(dir.path()), set(&["alpha.txt"]));
}

#[test]
fn preset_round_trip() {
    let profile = tempfile::tempdir().expect("settings directory");
    let files = tempfile::tempdir().expect("files directory");
    let settings = profile.path().join("settings.toml");
    let cli = || {
        let mut command = quickthorn_cli();
        command.args(["multi-rename", "--store"]).arg(&settings);
        command
    };
    let run_preset = |args: &[&str]| {
        let output = cli()
            .arg("presets")
            .args(args)
            .output()
            .expect("run preset command");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("preset output")
    };

    run_preset(&[
        "save",
        "short-numbered",
        "--mask=[N1-2]_[C].[E]",
        "--counter-start=3",
        "--counter-width=2",
    ]);
    assert!(run_preset(&["list"]).contains("short-numbered"));
    assert!(run_preset(&["load", "short-numbered"]).contains("[N1-2]_[C].[E]"));

    let alpha = files.path().join("alpha.txt");
    let beta = files.path().join("beta.log");
    fs::write(&alpha, b"alpha\x00body").expect("write alpha");
    fs::write(&beta, b"beta\xffbody").expect("write beta");
    let output = cli()
        .args(["--preset", "short-numbered"])
        .args([&alpha, &beta])
        .output()
        .expect("run preset on a new selection");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(names(files.path()), set(&["al_03.txt", "be_04.log"]));
    assert_eq!(
        fs::read(files.path().join("al_03.txt")).expect("renamed alpha"),
        b"alpha\x00body"
    );
    assert_eq!(
        fs::read(files.path().join("be_04.log")).expect("renamed beta"),
        b"beta\xffbody"
    );
    // F112: these used to be ignored, so `save` kept a preset without its rules.
    for ignored in [
        ["--mask=x_[N]", "presets", "save", "lost-rules"].as_slice(),
        &["--preset", "short-numbered", "presets", "list"],
        &["a.txt", "presets", "list"],
    ] {
        let output = cli().args(ignored).output().expect("run misplaced flag");
        assert!(!output.status.success(), "{ignored:?} was accepted");
        assert!(String::from_utf8_lossy(&output.stderr).contains("--store"));
    }
    assert!(!run_preset(&["list"]).contains("lost-rules"));

    run_preset(&["delete", "short-numbered"]);
    assert!(!run_preset(&["list"]).contains("short-numbered"));
}

#[test]
fn names_file_round_trip() {
    let files = tempfile::tempdir().expect("source directory");
    let edits = tempfile::tempdir().expect("names file directory");
    let names_file = edits.path().join("names.txt");
    let alpha = files.path().join("alpha.txt");
    let beta = files.path().join("beta.txt");
    fs::write(&alpha, b"alpha\x00body").expect("write alpha");
    fs::write(&beta, b"beta\xffbody").expect("write beta");

    let run = || {
        quickthorn_cli()
            .args(["multi-rename", "--names-file"])
            .arg(&names_file)
            .args([&beta, &alpha])
            .output()
            .expect("run names file rename")
    };
    for rejected in [b"too-short\n".as_slice(), b"same.txt\r\nsame.txt\r\n"] {
        fs::write(&names_file, rejected).expect("write invalid names");
        let output = run();
        assert!(!output.status.success(), "invalid names were accepted");
        assert_eq!(names(files.path()), set(&["alpha.txt", "beta.txt"]));
        assert_eq!(fs::read(&alpha).expect("original alpha"), b"alpha\x00body");
        assert_eq!(fs::read(&beta).expect("original beta"), b"beta\xffbody");
    }

    fs::write(&names_file, "Béta edited.txt\r\nAlpha edited.txt\r\n").expect("write UTF-8 names");
    let output = run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        names(files.path()),
        set(&["Alpha edited.txt", "Béta edited.txt"])
    );
    assert_eq!(
        fs::read(files.path().join("Alpha edited.txt")).expect("renamed alpha"),
        b"alpha\x00body"
    );
    assert_eq!(
        fs::read(files.path().join("Béta edited.txt")).expect("renamed beta"),
        b"beta\xffbody"
    );
}

/// Review finding KF1: a names file saved by PowerShell 5.1 (`Out-File
/// -Encoding utf8`) starts with a BOM, which must not reach the first name.
#[test]
fn names_file_ignores_a_utf8_bom() {
    let files = tempfile::tempdir().expect("source directory");
    let edits = tempfile::tempdir().expect("names file directory");
    let names_file = edits.path().join("names.txt");
    let alpha = files.path().join("alpha.txt");
    let beta = files.path().join("beta.txt");
    fs::write(&alpha, b"alpha").expect("write alpha");
    fs::write(&beta, b"beta").expect("write beta");
    fs::write(&names_file, "\u{feff}one.txt\r\ntwo.txt\r\n").expect("write BOM names");
    let output = quickthorn_cli()
        .args(["multi-rename", "--names-file"])
        .arg(&names_file)
        .args([&alpha, &beta])
        .output()
        .expect("run names file rename");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(names(files.path()), set(&["one.txt", "two.txt"]));
}

/// Final-review finding KF2: `[exif.*]` masks start a metadata worker, so the
/// CLI must preview and wait for it before applying instead of failing with
/// "metadata pending". A corrupt header expands to empty text.
#[test]
fn exif_mask_waits_for_metadata_then_renames() {
    let files = tempfile::tempdir().expect("source directory");
    let photo = files.path().join("photo.tif");
    let broken = files.path().join("broken.tif");
    let tiff = tiff_header();
    fs::write(&photo, &tiff).expect("write TIFF fixture");
    fs::write(&broken, [0xff, 0xd8, 0xff, 0xe1, 0, 40, b'E', b'x']).expect("write corrupt fixture");
    let output = quickthorn_cli()
        .args(["multi-rename", "--mask=[exif.ymd]_[N].[E]"])
        .args([&photo, &broken])
        .output()
        .expect("run EXIF rename");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        names(files.path()),
        set(&["20240615_photo.tif", "_broken.tif"])
    );
    assert_eq!(
        fs::read(files.path().join("20240615_photo.tif")).expect("renamed photo"),
        tiff
    );
}

/// Minimal little-endian TIFF with DateTime 2024:06:15 (same shape as the
/// core `multi_rename_commands` fixture).
fn tiff_header() -> Vec<u8> {
    let date = b"2024:06:15 10:11:12\0";
    let fields = [(0x132_u16, 2_u16, date.len() as u32, 8_u32 + 2 + 12 + 4)];
    let mut bytes = b"II*\0\x08\0\0\0".to_vec();
    bytes.extend((fields.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in fields {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(kind.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(0_u32.to_le_bytes());
    bytes.extend(date);
    bytes
}

/// Workspace exec apply + undo: originals restored with content.
// Local undo (stash / mutation proofs) needs Linux or Windows NTFS identity; see
// `LocalProvider::strong_path_geometry`.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn workspace_multi_rename_apply_and_undo_restores_originals() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("alpha.txt"), b"alpha-body").expect("write alpha");
    fs::write(dir.path().join("beta.txt"), b"beta-body").expect("write beta");

    let script = "exec select.pattern {\"pattern\":\"*.txt\"}\n\
                  exec file.multi_rename.apply {\"search\":\".txt\",\"replace\":\"-[C].txt\",\"counter_start\":1,\"counter_width\":1}\n\
                  exec file.multi_rename.undo\n";
    let out = run_workspace_script(dir.path(), script);
    assert!(
        out.status.success(),
        "workspace apply+undo must succeed; stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert_eq!(
        names(dir.path()),
        set(&["alpha.txt", "beta.txt"]),
        "undo must restore original basenames"
    );
    assert_eq!(
        fs::read(dir.path().join("alpha.txt")).expect("read alpha"),
        b"alpha-body"
    );
    assert_eq!(
        fs::read(dir.path().join("beta.txt")).expect("read beta"),
        b"beta-body"
    );
}
