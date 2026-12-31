// macOS has no exact, checked file access for synchronizing folders yet.
#![cfg(any(target_os = "linux", windows))]
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use serde_json::Value;

#[allow(clippy::expect_used)] // Shared test helper.
fn run(root: &Path, mode: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .current_dir(root)
        .args(["sync", mode, "left", "right", "--json"])
        .args(args)
        .output()
        .expect("run quickthorn-cli sync")
}

#[allow(clippy::expect_used)] // Shared test helper.
fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("sync JSON")
}

#[test]
fn filtered_windows_keep_the_full_plan_and_accept_explicit_limits_above_125000() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fs::create_dir(root.join("left")).unwrap();
    fs::create_dir(root.join("right")).unwrap();
    fs::write(root.join("left/a"), b"same").unwrap();
    fs::write(root.join("right/a"), b"same").unwrap();
    fs::write(root.join("left/b"), b"new").unwrap();
    fs::write(root.join("left/c"), b"also new").unwrap();
    let args = ["--entry-limit", "250000", "--ignore-date"];
    let all = success(run(root, "compare", &args));
    let mut filtered = args.to_vec();
    filtered.extend(["--show", "different", "--offset", "1", "--len", "1"]);
    let after = success(run(root, "compare", &filtered));
    assert_eq!(after["total_rows"], 2);
    assert_eq!(after["rows"][0]["relative_path"], "c");
    assert_eq!(after["preview"], all["preview"]);
    assert_eq!(after["preview"]["copy_count"], 2);
    assert!(!run(root, "compare", &["--entry-limit", "0"])
        .status
        .success());
}

#[test]
fn reviewed_cross_process_plan_copies_exact_bytes_and_preserves_skipped_files() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fs::create_dir_all(root.join("left/nested")).unwrap();
    fs::create_dir(root.join("right")).unwrap();
    let changed = b"left bytes";
    let created = [0, 255, 19, 42, 71];
    let skipped = b"retain this";
    fs::write(root.join("left/overwrite.txt"), changed).unwrap();
    fs::write(root.join("right/overwrite.txt"), b"old bytes!").unwrap();
    fs::write(root.join("left/nested/new.txt"), created).unwrap();
    fs::write(root.join("right/skipped.txt"), skipped).unwrap();
    fs::write(root.join("left/nested/not-selected.bin"), b"left only").unwrap();
    let options = [
        "--by-content",
        "--asymmetric",
        "--filter",
        "*.txt",
        "--skip",
        "skipped.txt",
    ];
    let answer = success(run(root, "compare", &options));
    let preview = &answer["preview"];
    assert_eq!(preview["copy_count"], 1);
    assert_eq!(preview["overwrite_count"], 1);
    assert_eq!(preview["delete_count"], 0);
    assert_eq!(preview["known_bytes"], changed.len() + created.len());
    let digest = preview["plan_digest"].as_str().expect("plan digest");
    assert!(!root.join("right/nested").exists());
    assert_eq!(
        fs::read(root.join("right/overwrite.txt")).unwrap(),
        b"old bytes!"
    );
    let wrong_selection = run(
        root,
        "apply",
        &[
            "--by-content",
            "--asymmetric",
            "--filter",
            "*.txt",
            "--plan-digest",
            digest,
        ],
    );
    assert!(!wrong_selection.status.success());
    assert!(String::from_utf8_lossy(&wrong_selection.stderr).contains("digest"));
    assert_eq!(fs::read(root.join("right/skipped.txt")).unwrap(), skipped);
    assert!(!root.join("right/nested").exists());

    let mut apply = options.to_vec();
    apply.extend(["--plan-digest", digest]);
    let _ = success(run(root, "apply", &apply));
    assert_eq!(fs::read(root.join("right/overwrite.txt")).unwrap(), changed);
    assert_eq!(
        fs::read(root.join("right/nested/new.txt")).unwrap(),
        created
    );
    assert_eq!(fs::read(root.join("right/skipped.txt")).unwrap(), skipped);
    assert!(!root.join("right/nested/not-selected.bin").exists());
}

#[test]
fn stale_bytes_and_incomplete_scan_refuse_mutation() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fs::create_dir_all(root.join("right/uninspected")).unwrap();
    fs::create_dir(root.join("left")).unwrap();
    let keeper = root.join("right/uninspected/keep.txt");
    let orphan = root.join("right/orphan.txt");
    let source = root.join("left/send.txt");
    fs::write(&keeper, b"uninspected child").unwrap();
    fs::write(&orphan, b"reviewed orphan").unwrap();
    fs::write(&source, b"before").unwrap();
    let compared = success(run(root, "compare", &["--asymmetric"]));
    let digest = compared["preview"]["plan_digest"].as_str().unwrap();
    fs::write(&source, b"edited").unwrap();
    let output = run(root, "apply", &["--asymmetric", "--plan-digest", digest]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("digest"));
    assert!(!root.join("right/send.txt").exists());
    assert_eq!(fs::read(&orphan).unwrap(), b"reviewed orphan");
    let options = ["--asymmetric", "--entry-limit", "1"];
    let partial = success(run(root, "compare", &options));
    assert_eq!(partial["status"], "truncated");
    assert_eq!(partial["preview"]["deletions_blocked"], true);
    let mut apply = options.to_vec();
    apply.extend([
        "--plan-digest",
        partial["preview"]["plan_digest"].as_str().unwrap(),
    ]);
    let output = run(root, "apply", &apply);
    assert!(!output.status.success());
    assert_eq!(fs::read(&keeper).unwrap(), b"uninspected child");
    assert_eq!(fs::read(&orphan).unwrap(), b"reviewed orphan");
    assert!(!root.join("right/send.txt").exists());
}

#[test]
fn mirror_removes_reviewed_descendants_and_leaves_unscanned_directories() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fs::create_dir_all(root.join("right/orphans/nested")).unwrap();
    fs::create_dir_all(root.join("right/keepers/nested")).unwrap();
    fs::create_dir(root.join("left")).unwrap();
    let protected = root.join("right/keepers/nested/protected.txt");
    fs::write(&protected, b"skip the child").unwrap();
    let nested = root.join("right/orphans/nested/old.txt");
    let top = root.join("right/top.txt");
    fs::write(&nested, b"nested").unwrap();
    fs::write(&top, b"top").unwrap();
    let options = ["--asymmetric", "--no-subdirs"];
    let shallow = success(run(root, "compare", &options));
    let mut apply = options.to_vec();
    apply.extend([
        "--plan-digest",
        shallow["preview"]["plan_digest"].as_str().unwrap(),
    ]);
    let _ = success(run(root, "apply", &apply));
    assert!(!top.exists());
    assert_eq!(fs::read(&nested).unwrap(), b"nested");
    let full_options = ["--asymmetric", "--skip", "keepers/nested/protected.txt"];
    let full = success(run(root, "compare", &full_options));
    assert_eq!(full["preview"]["delete_count"], 3);
    assert_eq!(full["preview"]["permanent_delete_count"], 3);
    let _ = success(run(
        root,
        "apply",
        &[
            "--asymmetric",
            "--skip",
            "keepers/nested/protected.txt",
            "--plan-digest",
            full["preview"]["plan_digest"].as_str().unwrap(),
        ],
    ));
    assert!(!root.join("right/orphans").exists());
    assert_eq!(fs::read(&protected).unwrap(), b"skip the child");
}

#[cfg(windows)]
#[test]
fn windows_junction_blocks_mirror_approval_and_preserves_the_owned_fixture() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fs::create_dir(root.join("left")).unwrap();
    fs::create_dir(root.join("right")).unwrap();
    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept.txt"), b"junction target").unwrap();
    fs::write(root.join("right/keeper.txt"), b"right fixture").unwrap();
    let junction = root.join("left/junction");
    let created = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", "New-Item -ItemType Junction -Path $env:QUICKTHORN_SYNC_FIXTURE_LINK -Target $env:QUICKTHORN_SYNC_FIXTURE_TARGET -ErrorAction Stop | Out-Null"])
        .env("QUICKTHORN_SYNC_FIXTURE_LINK", &junction)
        .env("QUICKTHORN_SYNC_FIXTURE_TARGET", &outside)
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let options = ["--asymmetric", "--by-content"];
    let compared = success(run(root, "compare", &options));
    let mut apply = options.to_vec();
    apply.extend([
        "--plan-digest",
        compared["preview"]["plan_digest"].as_str().unwrap(),
    ]);
    let refused = run(root, "apply", &apply);
    fs::remove_dir(&junction).unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("complete, readable scan"));
    let rows = compared["rows"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|row| row["relative_path"] == "junction" && row["classification"] == "unreadable"),
        "{compared}"
    );
    assert!(rows
        .iter()
        .all(|row| row["relative_path"] != "junction/kept.txt"));
    assert_eq!(compared["preview"]["deletions_blocked"], true);
    assert_eq!(
        fs::read(outside.join("kept.txt")).unwrap(),
        b"junction target"
    );
    assert_eq!(
        fs::read(root.join("right/keeper.txt")).unwrap(),
        b"right fixture"
    );
}
