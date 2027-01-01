#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
// Some helpers serve only the tests that macOS leaves out.
#![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn invoke(base: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .env("QUICKTHORN_WIRING_SANDBOX", base.join("wiring"))
        .args(["managed", "--config-dir"])
        .arg(base.join("config"))
        .args(["--json", "protect"])
        .args(args)
        .output()
        .unwrap()
}

fn run(base: &Path, args: &[&str]) -> Value {
    let output = invoke(base, args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn setup(base: &Path) -> std::path::PathBuf {
    let root = base.join("projects");
    fs::create_dir(&root).unwrap();
    let result = run(
        base,
        &[
            "configure",
            "--watch",
            root.to_str().unwrap(),
            "--keep-free",
            "1M",
            "--manual",
            "--yes",
        ],
    );
    assert_eq!(result["scheduled"], false);
    assert_eq!(result["drives"][0]["reserve"], 1048576);
    root
}

#[test]
fn preview_and_legacy_settings_are_independent() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let root = base.join("projects");
    fs::create_dir(&root).unwrap();
    let text = root.to_str().unwrap();
    let plan = run(
        base,
        &[
            "configure",
            "--watch",
            text,
            "--keep-free",
            "2G",
            "--dry-run",
        ],
    );
    assert_eq!(plan["drives"][0]["reserve"], 2_u64 << 30);
    assert!(!base.join("config").exists());
    for bad in ["0", "-1M", "18446744073709551615G", "3junk"] {
        assert!(!invoke(
            base,
            &[
                "configure",
                "--watch",
                text,
                "--keep-free",
                bad,
                "--manual",
                "--yes"
            ]
        )
        .status
        .success());
    }
    assert!(fs::read_dir(root).unwrap().next().is_none());
}

#[test]
fn profile_free_inventory_stays_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let root = setup(base);
    for path in [
        "repo/target/debug",
        "cache/cargo/example-hash/release",
        "repo/node_modules",
        "npm-cache",
        "sccache",
        "pnpm-store",
        "pip-cache",
        "uv-cache",
        "test-results",
        "user-temp",
    ] {
        fs::create_dir_all(root.join(path)).unwrap();
        fs::write(root.join(path).join("keep"), b"data").unwrap();
    }
    fs::write(root.join("repo/Cargo.toml"), b"[workspace]").unwrap();
    fs::write(
        root.join("cache/cargo/example-hash/CACHEDIR.TAG"),
        b"Signature: 8a477f597d28d172789f06886806bc55",
    )
    .unwrap();
    let scan = run(base, &["scan"]);
    let items = scan["items"].as_array().unwrap();
    assert!(items.len() >= 10, "{scan}");
    assert!(items.iter().all(|i| i["eligible"] == false));
    assert_eq!(run(base, &["clean", "--dry-run"])["removed"], 0);
    assert!(root.join("repo/target/debug/keep").is_file());
    assert!(!root.join(".quickthorn-lease.json").exists());
    assert!(!base.join("config/managed.toml").exists());
    let first = run(base, &["scan", "--limit", "1"]);
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["total"], scan["total"]);
}

#[test]
fn active_check_does_not_block_job_admission_or_report_a_background_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let root = setup(base);
    let config = base.join("config");
    let check = fs::File::create_new(config.join("protection-run.lock")).unwrap();
    check.try_lock().unwrap();
    let launch = |growth: &str| {
        invoke(
            base,
            &[
                "run",
                "--volume",
                root.to_str().unwrap(),
                "--growth",
                growth,
                "--",
                env!("CARGO_BIN_EXE_quickthorn-cli"),
                "--help",
            ],
        )
    };
    let fits = launch("1M");
    assert!(
        fits.status.success(),
        "{}",
        String::from_utf8_lossy(&fits.stderr)
    );
    assert!(!config.join("protection-check-error.json").exists());
    assert!(String::from_utf8_lossy(&fits.stdout).contains("Usage:"));
    let held = launch("999999G");
    assert!(!held.status.success());
    assert!(
        String::from_utf8_lossy(&held.stderr).contains("shortfall"),
        "{held:?}"
    );
    let status = run(base, &["status"]);
    assert_eq!(status["drives"][0]["reserved"], 0);
    assert!(!config.join("protection-check-error.json").exists());
}

#[test]
fn admission_and_release_do_not_change_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let root = setup(base);
    let path = root.to_str().unwrap();
    let exe = env!("CARGO_BIN_EXE_quickthorn-cli");
    let held = invoke(
        base,
        &[
            "run",
            "--volume",
            path,
            "--growth",
            "999999G",
            "--",
            exe,
            "--version",
        ],
    );
    assert!(!held.status.success());
    assert!(
        String::from_utf8_lossy(&held.stderr).contains("shortfall"),
        "{held:?}"
    );
    let child = invoke(
        base,
        &[
            "run", "--volume", path, "--growth", "1M", "--", exe, "--help",
        ],
    );
    assert!(child.status.success(), "{child:?}");
    let failure = invoke(
        base,
        &[
            "run",
            "--volume",
            path,
            "--growth",
            "1M",
            "--",
            exe,
            "--invalid",
        ],
    );
    assert_eq!(failure.status.code(), Some(2));
    assert_eq!(run(base, &["status"])["drives"][0]["reserved"], 0);
    assert!(fs::read_dir(&root).unwrap().next().is_none());
    assert!(!invoke(
        base,
        &[
            "run",
            "--volume",
            path,
            "--growth",
            "1M",
            "--",
            "unknown-exe-for-test-quickthorn"
        ]
    )
    .status
    .success());
    assert_eq!(run(base, &["status"])["drives"][0]["reserved"], 0);
    run(base, &["disable", "--yes"]);
    assert_eq!(run(base, &["status"])["enabled"], false);
}

fn cargo_session(root: &Path) -> std::path::PathBuf {
    fs::create_dir_all(root.join("repo")).unwrap();
    fs::write(root.join("repo/Cargo.toml"), b"[workspace]").unwrap();
    cargo_output(&root.join("repo/target"))
}

fn cargo_output(target: &Path) -> std::path::PathBuf {
    let path = target.join("debug/incremental/crate-id/s-aaaa-bbbb-cccccccccccc");
    fs::create_dir_all(&path).unwrap();
    fs::write(
        target.join("CACHEDIR.TAG"),
        b"Signature: 8a477f597d28d172789f06886806bc55",
    )
    .unwrap();
    fs::write(target.join(".rustc_info.json"), b"{}").unwrap();
    fs::write(path.with_file_name("s-aaaa-bbbb.lock"), b"").unwrap();
    for name in [
        "dep-graph.bin",
        "query-cache.bin",
        "work-products.bin",
        "abcdefghijkl.o",
    ] {
        let file = path.join(name);
        fs::write(&file, b"data").unwrap();
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86400))
            .unwrap();
    }
    path
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn independent_cargo_trees_preserve_binaries_and_active_work() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let projects = setup(base);
    let active = cargo_session(&projects);
    let lock = fs::File::open(active.with_file_name("s-aaaa-bbbb.lock")).unwrap();
    lock.try_lock().unwrap();
    let tree = projects.join("cache/cargo/other-worktree");
    let inactive = cargo_output(&tree);
    let hook = tree.join("debug/quickthorn-cli.exe");
    fs::write(&hook, b"referenced hook executable").unwrap();
    let plan = run(base, &["clean", "--dry-run"]);
    assert_eq!(plan["estimated"], 16, "{plan}");
    let result = run(
        base,
        &["clean", "--plan", plan["plan"].as_str().unwrap(), "--yes"],
    );
    assert_eq!(result["removed"], 4, "{result}");
    assert!(active.join("dep-graph.bin").exists());
    assert!(hook.is_file());
    assert!(!inactive.exists());
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn only_reviewed_idle_sessions_may_be_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let root = setup(base);
    let path = cargo_session(&root);
    let preview = || run(base, &["clean", "--dry-run"]);
    let commit = |v: &Value| {
        invoke(
            base,
            &["clean", "--plan", v["plan"].as_str().unwrap(), "--yes"],
        )
    };
    let lock = fs::File::open(path.with_file_name("s-aaaa-bbbb.lock")).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(preview()["estimated"], 0);
    drop(lock);
    fs::write(root.join(".keep"), "").unwrap();
    assert_eq!(preview()["estimated"], 0);
    fs::remove_file(root.join(".keep")).unwrap();
    let first = preview();
    assert_eq!(first["estimated"], 16, "{first}");
    fs::write(path.join("important.txt"), "preserve").unwrap();
    assert!(!commit(&first).status.success());
    assert!(path.join("dep-graph.bin").exists());
    fs::remove_file(path.join("important.txt")).unwrap();
    let stale = preview();
    run(base, &["cancel", "--yes"]);
    assert!(!commit(&stale).status.success());
    assert!(!invoke(base, &["clean", "--plan", "1-old", "--yes"])
        .status
        .success());
    let current = preview();
    let result = commit(&current);
    assert!(result.status.success(), "{result:?}");
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["removed"], 4, "{report}");
    assert!(!path.exists(), "{report}");
    assert!(root.join("repo/Cargo.toml").exists());
}

#[test]
fn configured_cache_paths_and_vm_data_are_review_only() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let root = setup(base);
    let mut cli = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    cli.args(["managed", "--config-dir"])
        .arg(base.join("config"))
        .args(["--json", "protect", "scan"]);
    for (i, key) in [
        "SCCACHE_DIR",
        "NPM_CONFIG_CACHE",
        "PNPM_STORE_DIR",
        "PIP_CACHE_DIR",
        "UV_CACHE_DIR",
    ]
    .iter()
    .enumerate()
    {
        let path = root.join(format!("custom-{i}"));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("data"), [0; 2048]).unwrap();
        cli.env(key, path);
    }
    cli.env("SCCACHE_CACHE_SIZE", "1K");
    for name in ["worktrees", "Docker", "WSL", "node_modules"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("preserve"), "data").unwrap();
    }
    let output = cli.output().unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let items = report["items"].as_array().unwrap();
    assert_eq!(items.len(), 9, "{report}");
    assert!(items.iter().all(|i| i["eligible"] == false));
    assert!(items
        .iter()
        .any(|i| i["kind"] == "sccache" && i["reason"].as_str().unwrap().contains("1024")));
    assert_eq!(report["estimated"], 0);
    assert_eq!(fs::read(root.join("custom-0/data")).unwrap(), vec![0; 2048]);
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn project_rules_hardlinks_and_tracked_files_prevent_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let root = setup(base);
    let path = cargo_session(&root);
    let repo = root.join("repo");
    let review = || run(base, &["clean", "--dry-run"]);
    fs::create_dir(repo.join(".quickthorn")).unwrap();
    fs::write(repo.join(".quickthorn/managed.toml"), "oops = [").unwrap();
    assert_eq!(review()["estimated"], 0);
    fs::remove_file(repo.join(".quickthorn/managed.toml")).unwrap();
    let object = path.join("abcdefghijkl.o");
    let alias = repo.join("important.bin");
    fs::hard_link(&object, &alias).unwrap();
    assert_eq!(review()["estimated"], 0);
    fs::remove_file(alias).unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(git(&["init", "--quiet"]));
    assert_eq!(review()["estimated"], 16);
    assert!(git(&[
        "add",
        "-f",
        "--",
        object.strip_prefix(&repo).unwrap().to_str().unwrap()
    ]));
    assert_eq!(review()["estimated"], 0);
    assert!(object.exists());
}

#[test]
fn settings_preview_is_invalid_after_another_change() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let root = setup(base);
    let dir = root.to_str().unwrap();
    let args = ["configure", "--manual", "--watch", dir, "--keep-free", "2M"];
    let preview = run(base, &[&args[..], &["--dry-run"]].concat());
    let token = preview["plan"].as_str().unwrap();
    run(base, &["cancel", "--yes"]);
    assert!(
        !invoke(base, &[&args[..], &["--plan", token, "--yes"]].concat())
            .status
            .success()
    );
    assert_eq!(run(base, &["status"])["drives"][0]["reserve"], 1048576);
}

#[test]
fn background_worker_only_accepts_a_saved_check() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    setup(base);
    let worker = |op: &str| {
        Command::new(env!("CARGO_BIN_EXE_quickthorn-storage-check"))
            .args(["managed", "--config-dir"])
            .arg(base.join("config"))
            .args(["protect", op])
            .status()
            .unwrap()
    };
    assert!(!worker("clean").success());
    assert!(!base.join("config/protection-history.json").exists());
    assert!(worker("check").success());
    assert!(base.join("config/protection-history.json").is_file());
}

#[test]
fn manual_setup_rejects_scheduler_repair() {
    let tmp = tempfile::tempdir().unwrap();
    setup(tmp.path());
    assert!(!invoke(tmp.path(), &["repair", "--dry-run"])
        .status
        .success());
}

fn organized(base: &Path, tool: &str) -> std::path::PathBuf {
    let projects = setup(base);
    let home = base.join("developer");
    fs::create_dir(&home).unwrap();
    let mut args = vec![
        "configure",
        "--watch",
        projects.to_str().unwrap(),
        "--manual",
        "--keep-free",
        "1M",
        "--home",
        home.to_str().unwrap(),
        "--route",
        tool,
    ];
    args.push("--dry-run");
    let preview = run(base, &args);
    assert!(!base.join("wiring/user-env.json").exists());
    args.pop();
    args.extend(["--yes", "--plan", preview["plan"].as_str().unwrap()]);
    let saved = run(base, &args);
    assert_eq!(saved["preferences"]["routes"][0], tool);
    home
}

#[test]
fn storage_redirect() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let home = organized(base, "npm");
    let env = fs::read_to_string(base.join("wiring/user-env.json")).unwrap();
    assert!(env.contains("npm_config_cache") && env.contains("developer"));
    assert!(!env.contains("TEMP"));
    assert!(!base.join("wiring/home").exists());
    assert!(home.join("cache/npm").is_dir());
    let projects = base.join("projects");
    let args = [
        "configure",
        "--watch",
        projects.to_str().unwrap(),
        "--manual",
        "--keep-free",
        "1M",
        "--restore",
        "npm",
    ];
    let mut args = args.to_vec();
    args.push("--dry-run");
    let preview = run(base, &args);
    args.pop();
    args.extend(["--yes", "--plan", preview["plan"].as_str().unwrap()]);
    run(base, &args);
    assert!(!fs::read_to_string(base.join("wiring/user-env.json"))
        .unwrap_or_default()
        .contains("npm_config_cache"));
    assert!(home.join("cache/npm").exists());
}

#[test]
fn storage_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let home = organized(base, "cargo");
    let projects = base.join("projects");
    let p = projects.to_str().unwrap();
    let args = [
        "run", "--volume", p, "--growth", "1M", "--tool", "cargo", "--repo", p,
    ];
    let mut dry = args.to_vec();
    dry.push("--dry-run");
    let preview = run(base, &dry);
    let target = preview["CARGO_TARGET_DIR"].as_str().unwrap();
    assert!(Path::new(target).starts_with(home.join("builds/cargo")));
    assert!(!Path::new(target).exists());
    let mut actual = args.to_vec();
    #[cfg(windows)]
    actual.extend(["--", "cmd.exe", "/d", "/c", "set CARGO_TARGET_DIR"]);
    #[cfg(not(windows))]
    actual.extend(["--", "printenv", "CARGO_TARGET_DIR"]);
    let out = invoke(base, &actual);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains(target));
    assert_eq!(run(base, &["status"])["drives"][0]["reserved"], 0);
}

#[test]
fn storage_redirect_does_not_recreate_a_deleted_user_setting() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    organized(base, "npm");
    let path = base.join("wiring/user-env.json");
    fs::remove_file(&path).unwrap();
    let project = base.join("projects");
    let result = invoke(
        base,
        &[
            "configure",
            "--manual",
            "--watch",
            project.to_str().unwrap(),
            "--keep-free",
            "1M",
            "--route",
            "npm",
            "--dry-run",
        ],
    );
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("removed outside Quickthorn"));
    assert!(!path.exists());
}

#[test]
fn storage_launch_isolates_test_temp_from_supervision() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let home = organized(base, "jest");
    let project = base.join("projects");
    let p = project.to_str().unwrap();
    let mut args = vec![
        "run", "--volume", p, "--growth", "1M", "--tool", "jest", "--repo", p,
    ];
    #[cfg(windows)]
    args.extend(["--", "cmd.exe", "/d", "/c", "echo %TEMP% & exit /b 17"]);
    #[cfg(not(windows))]
    args.extend(["--", "sh", "-c", "echo $TEMP; exit 17"]);
    let out = invoke(base, &args);
    assert_eq!(out.status.code(), Some(17), "{out:?}");
    let dest = std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    assert!(
        dest.starts_with(home.join("temp/jest")) && dest.ends_with("tmp"),
        "{dest:?}"
    );
    assert!(dest.is_dir());
    let record = fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .flatten()
        .find(|f| f.path().is_file())
        .unwrap();
    let text = fs::read_to_string(record.path()).unwrap();
    assert!(text.contains("ended") && text.contains("17"), "{text}");
    assert_eq!(run(base, &["status"])["drives"][0]["reserved"], 0);
}

#[test]
fn storage_regression_routed_package_caches_are_review_only() {
    let tmp = tempfile::tempdir().unwrap();
    let root = setup(tmp.path());
    let mut cli = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    cli.env("QUICKTHORN_WIRING_SANDBOX", tmp.path().join("wiring"))
        .args(["managed", "--config-dir"])
        .arg(tmp.path().join("config"))
        .args(["--json", "protect", "scan"]);
    for (name, folder) in [
        ("pnpm_config_store_dir", "one"),
        ("npm_config_cache", "two"),
    ] {
        let path = root.join(folder);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("data"), b"keep").unwrap();
        cli.env(name, path);
    }
    let output = cli.output().unwrap();
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    for tool in ["pnpm", "npm"] {
        assert!(
            report["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| { i["kind"] == tool && i["eligible"] == false }),
            "{report}"
        );
    }
}
