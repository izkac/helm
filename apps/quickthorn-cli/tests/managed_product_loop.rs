use std::path::Path;
use std::process::{Command, Output, Stdio};

fn managed_command(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command.args(["managed", "--config-dir"]).arg(config);
    command
}

#[allow(clippy::expect_used)] // Shared test helper.
fn managed(config: &Path, args: &[&str]) -> Output {
    managed_command(config)
        .args(args)
        .output()
        .expect("run quickthorn-cli managed")
}

#[allow(clippy::expect_used)] // Shared test fixture.
fn session_config(base: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let config = base.join("config");
    let root = base.join("session owner's scratch");
    std::fs::create_dir(&root).expect("create session root");
    json(managed(
        &config,
        &[
            "config",
            "add-root",
            "scratch",
            "--path",
            root.to_str().expect("UTF-8 test path"),
            "--mode",
            "allocate",
        ],
    ));
    for setting in ["sessions.root", "sessions.caches", "sessions.scratch"] {
        json(managed(&config, &["config", "set", setting, "scratch"]));
    }
    (config, root)
}

#[allow(clippy::expect_used)] // Shared test fixture.
fn git(in_dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(in_dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", in_dir.join("absent.gitconfig"))
        .args([
            "-c",
            "user.name=Quickthorn test",
            "-c",
            "user.email=quickthorn@example.test",
        ])
        .args(args)
        .output()
        .expect("run Git for worktree fixture");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn concurrent_cargo_sessions_report_open_and_close_by_id_or_path() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let (config, root) = session_config(&base);
    let first = base.join("first");
    let second = base.join("second");
    git(&base, &["init", "-q", "first"]);
    std::fs::write(first.join("Cargo.toml"), "[workspace]\n").unwrap();
    git(&first, &["add", "Cargo.toml"]);
    git(&first, &["commit", "-qm", "Fixture"]);
    git(&first, &["worktree", "add", "--detach", "../second"]);
    json(managed(&config, &["profiles", "enable", "cargo"]));

    let start = |repo: &Path, pid: Option<u32>| {
        let mut command = managed_command(&config);
        command
            .args([
                "env",
                "--shell",
                "json",
                "--producer",
                "cargo-loop",
                "--repo",
            ])
            .arg(repo);
        if let Some(pid) = pid {
            command.args(["--pid", &pid.to_string()]);
        }
        command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first_child = start(&first, Some(std::process::id()));
    let second_child = start(&second, None);
    let first_session = json(first_child.wait_with_output().unwrap());
    let second_session = json(second_child.wait_with_output().unwrap());
    assert_ne!(first_session["path"], second_session["path"]);
    assert_ne!(
        first_session["env"]["CARGO_TARGET_DIR"],
        second_session["env"]["CARGO_TARGET_DIR"]
    );

    let repeat = json(managed(
        &config,
        &[
            "env",
            "--shell",
            "json",
            "--repo",
            first.to_str().unwrap(),
            "--dry-run",
        ],
    ));
    assert_eq!(
        repeat["env"]["CARGO_TARGET_DIR"],
        first_session["env"]["CARGO_TARGET_DIR"]
    );
    assert!(!Path::new(repeat["path"].as_str().unwrap()).exists());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);

    for session in [&first_session, &second_session] {
        let path = Path::new(session["path"].as_str().unwrap());
        let id = session["session"].as_str().unwrap();
        assert_eq!(id.len(), 8);
        assert!(id.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(&format!("-session-{id}")));
        for key in ["TMP", "TEMP", "TMPDIR", "QUICKTHORN_SESSION_DIR"] {
            assert_eq!(session["env"][key], session["path"]);
        }
        assert_eq!(session["env"]["QUICKTHORN_SESSION_ID"], id);
        let lease = path.join(".quickthorn-lease.json");
        let bytes = std::fs::read_to_string(&lease).unwrap();
        let fields: serde_json::Value = serde_json::from_str(&bytes).unwrap();
        assert_eq!(fields["path"], session["path"]);
        assert_eq!(fields["kind"], "tmp");
        assert_eq!(fields["producer"], "cargo-loop");
        assert_eq!(fields["session"], id);
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        {
            assert_eq!(fields["pid"], std::process::id());
            assert!(fields["pidStarted"]
                .as_str()
                .is_some_and(|time| time.ends_with('Z')));
        }
        // Keep the extension in its original spelling, including number precision.
        std::fs::write(lease, format!("{{\"extension\":1e1000,{}", &bytes[1..])).unwrap();
    }
    let report = || json(managed(&config, &["report", "--root", "scratch", "--json"]));
    let before = report();
    let rows = before["roots"][0]["folders"].as_array().unwrap();
    for session in [&first_session, &second_session] {
        assert!(rows.iter().any(|row| row["session"] == session["session"]
            && row.get("ended").is_some_and(serde_json::Value::is_null)));
    }
    let id = first_session["session"].as_str().unwrap();
    let path = first_session["path"].as_str().unwrap();
    let closed = json(managed(&config, &["close", id, "--json"]));
    assert!(closed["ended"]
        .as_str()
        .is_some_and(|time| time.ends_with('Z')));
    let closed_again = json(managed(&config, &["close", path, "--json"]));
    assert_eq!(closed["ended"], closed_again["ended"]);
    let after = report();
    let rows = after["roots"][0]["folders"].as_array().unwrap();
    let updated = rows.iter().find(|row| row["session"] == id).unwrap();
    assert_eq!(updated["ended"], closed["ended"]);
    let bytes = std::fs::read_to_string(Path::new(path).join(".quickthorn-lease.json")).unwrap();
    assert!(bytes.contains("\"extension\":1e1000"));
}

#[test]
fn profiles_list_advisory_labels_and_enable_or_disable_with_preview() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let (config, root) = session_config(&base);
    let settings = root.join("tool-settings.toml");
    std::fs::write(&settings, "version = 1").unwrap();
    let repo = base.join("project");
    std::fs::create_dir_all(repo.join(".gradle")).unwrap();
    std::fs::write(repo.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(repo.join("build.gradle"), "").unwrap();
    let user_profiles = config.join("profiles");
    std::fs::create_dir(&user_profiles).unwrap();
    std::fs::write(
        user_profiles.join("gradle.toml"),
        r#"version = 1
id = "gradle"
description = "Gradle override"
detect = ["build.gradle"]
[env]
GRADLE_USER_HOME = "{caches}/custom-gradle"
EXAMPLE_TOOL_SETTINGS = "{scratch}/tool-settings.toml"
EXAMPLE_TOOL_RUN_LOG = "{tmp}/run.log"
[[folder]]
path = ".gradle"
kind = "cache"
[[folder]]
path = "build"
kind = "evidence"
"#,
    )
    .unwrap();
    let repo = repo.to_str().unwrap();
    let list = json(managed(
        &config,
        &["profiles", "list", "--repo", repo, "--json"],
    ));
    let items = list.as_array().unwrap();
    let cargo = items
        .iter()
        .find(|profile| profile["id"] == "cargo")
        .unwrap();
    assert_eq!(cargo["source"], "bundled");
    assert_eq!(cargo["detected"], true);
    assert_eq!(cargo["active"], false);
    let gradle = items
        .iter()
        .find(|profile| profile["id"] == "gradle")
        .unwrap();
    assert_eq!(gradle["source"], "user");
    assert_eq!(gradle["description"], "Gradle override");
    assert_eq!(gradle["detected"], true);
    assert_eq!(gradle["advisoryFolders"][0]["kind"], "cache");
    assert_eq!(gradle["advisoryFolders"][0]["exists"], true);
    assert_eq!(gradle["advisoryFolders"][1]["exists"], false);
    assert_eq!(
        Path::new(gradle["advisoryFolders"][0]["path"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        Path::new(repo).join(".gradle").canonicalize().unwrap()
    );
    let env = || {
        json(managed(
            &config,
            &["env", "--shell", "json", "--repo", repo, "--dry-run"],
        ))
    };
    assert!(env()["env"].get("GRADLE_USER_HOME").is_none());
    let preview = json(managed(
        &config,
        &["profiles", "enable", "cargo", "--json", "--dry-run"],
    ));
    assert_eq!(preview["dryRun"], true);
    assert!(env()["env"].get("CARGO_TARGET_DIR").is_none());
    json(managed(&config, &["profiles", "enable", "cargo", "--json"]));
    json(managed(
        &config,
        &["profiles", "enable", "gradle", "--json"],
    ));
    let active = env();
    assert!(active["env"]["CARGO_TARGET_DIR"].is_string());
    assert!(active["env"]["GRADLE_USER_HOME"]
        .as_str()
        .unwrap()
        .ends_with("custom-gradle"));
    assert_eq!(
        Path::new(active["env"]["EXAMPLE_TOOL_SETTINGS"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        settings.canonicalize().unwrap()
    );
    assert_eq!(
        Path::new(active["env"]["EXAMPLE_TOOL_RUN_LOG"].as_str().unwrap()),
        Path::new(active["path"].as_str().unwrap()).join("run.log")
    );
    json(managed(
        &config,
        &["profiles", "disable", "cargo", "--dry-run", "--json"],
    ));
    assert!(env()["env"].get("CARGO_TARGET_DIR").is_some());
    json(managed(
        &config,
        &["profiles", "disable", "cargo", "--json"],
    ));
    assert!(env()["env"].get("CARGO_TARGET_DIR").is_none());
}

#[test]
fn session_settings_validate_and_all_bundled_profiles_expand() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let (config, root) = session_config(&base);
    let repo = base.join("project");
    std::fs::create_dir(&repo).unwrap();
    let repo = repo.to_str().unwrap();
    let profiles = [
        ("cargo", Some("CARGO_TARGET_DIR")),
        ("sccache", Some("SCCACHE_DIR")),
        ("npm", Some("npm_config_cache")),
        ("pnpm", Some("pnpm_config_store_dir")),
        ("jest", None),
        ("vitest", None),
        ("playwright", Some("PLAYWRIGHT_BROWSERS_PATH")),
        ("pip", Some("PIP_CACHE_DIR")),
        ("uv", Some("UV_CACHE_DIR")),
        ("gradle", Some("GRADLE_USER_HOME")),
        ("go", Some("GOCACHE")),
    ];
    let list = json(managed(&config, &["profiles", "list", "--json"]));
    assert_eq!(list.as_array().unwrap().len(), profiles.len());
    for (profile, _) in profiles {
        json(managed(&config, &["profiles", "enable", profile]));
    }
    let output = json(managed(
        &config,
        &["env", "--shell", "json", "--repo", repo, "--dry-run"],
    ));
    let vars = output["env"].as_object().unwrap();
    assert_eq!(
        vars.len(),
        5 + profiles.iter().filter(|(_, key)| key.is_some()).count()
    );
    for key in profiles.into_iter().filter_map(|(_, key)| key) {
        let value = Path::new(vars[key].as_str().unwrap());
        assert!(value.is_absolute());
        assert!(value.ancestors().any(|parent| {
            parent
                .canonicalize()
                .is_ok_and(|parent| parent == root.canonicalize().unwrap())
        }));
    }
    let output = json(managed(&config, &["env", "--shell", "json", "--dry-run"]));
    assert!(output["env"].get("CARGO_TARGET_DIR").is_none());
    assert_eq!(output["skipped"][0]["profile"], "cargo");
    assert!(output["skipped"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("--repo"));

    let failed = |args: &[&str], message: &str| {
        let output = managed(&config, args);
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(message), "{error}");
    };
    failed(&["config", "set", "sessions.root", "unknown"], "unknown");
    failed(&["profiles", "enable", "unknown"], "unknown");
    json(managed(
        &config,
        &["config", "add-root", "watch", "--mode", "observe"],
    ));
    failed(&["config", "set", "sessions.root", "watch"], "allocate");
    json(managed(
        &config,
        &[
            "config",
            "set",
            "sessions.caches",
            "unset",
            "--dry-run",
            "--json",
        ],
    ));
    json(managed(
        &config,
        &["env", "--shell", "json", "--repo", repo, "--dry-run"],
    ));
    json(managed(
        &config,
        &["config", "set", "sessions.caches", "unset"],
    ));
    failed(
        &["env", "--shell", "json", "--repo", repo],
        "quickthorn-cli managed config set sessions.caches",
    );
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
}

#[allow(clippy::expect_used)] // Shared test helper.
fn json(output: Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("managed command JSON")
}

#[test]
fn large_scan_does_not_report_pending_as_zero_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let project = base.join("project");
    let cache = project.join("npm-cache");
    std::fs::create_dir_all(&cache).unwrap();
    for i in 0..25_001 {
        std::fs::write(cache.join(i.to_string()), b"x").unwrap();
    }
    let config = base.join("config");
    let args = ["scan", project.to_str().unwrap()];
    let result = managed(&config, &args);
    assert!(result.status.success(), "{:?}", result.stderr);
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(text.contains("total pending"), "{text}");
    let report = json(managed(&config, &[args[0], args[1], "--json"]));
    assert_eq!(report["pendingCount"], 1);
    assert_eq!(report["totalComplete"], false);
    let measured = json(managed(
        &config,
        &[args[0], args[1], "--max-entries", "30000", "--json"],
    ));
    assert_eq!(measured["totalComplete"], true);
    assert_eq!(measured["totalBytes"], 25_001);
}

#[test]
fn adoption_requires_explicit_replacement_of_an_invalid_note() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let config = base.join("config");
    let root = base.join("root");
    let folder = root.join("job");
    std::fs::create_dir_all(&folder).unwrap();
    json(managed(
        &config,
        &[
            "config",
            "add-root",
            "scratch",
            "--path",
            root.to_str().unwrap(),
            "--mode",
            "observe",
            "--json",
        ],
    ));
    let note = folder.join(".quickthorn-lease.json");
    let invalid = br#"{"schema":"quickthorn.lease/v2","arbitrary":1}"#;
    std::fs::write(&note, invalid).unwrap();
    let report = json(managed(&config, &["report", "--json"]));
    let row = &report["roots"][0]["folders"][0];
    assert_eq!(row["state"], "invalid");
    let reason = row["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|value| {
            value
                .as_str()
                .filter(|reason| reason.contains("quickthorn.lease/v2"))
        })
        .unwrap();
    assert!(
        reason.contains(".quickthorn-lease.json") && reason.contains("--replace"),
        "{reason}"
    );
    let adopt = [
        "adopt",
        folder.to_str().unwrap(),
        "--kind",
        "scratch",
        "--json",
    ];
    let rejected = managed(&config, &adopt);
    assert!(!rejected.status.success());
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        stderr.contains(".quickthorn-lease.json") && stderr.contains("--replace"),
        "{stderr}"
    );
    assert_eq!(std::fs::read(&note).unwrap(), invalid);
    let preview = json(managed(
        &config,
        &[adopt.as_slice(), &["--replace", "--dry-run"]].concat(),
    ));
    assert_eq!(preview["replacesInvalidLease"], true);
    assert_eq!(preview["lease"]["schema"], "quickthorn.lease/v1");
    assert_eq!(std::fs::read(&note).unwrap(), invalid);
    let adopted = json(managed(
        &config,
        &[adopt.as_slice(), &["--replace"]].concat(),
    ));
    assert_eq!(adopted["state"], "bound");
    let fresh: serde_json::Value = serde_json::from_slice(&std::fs::read(&note).unwrap()).unwrap();
    assert_eq!(fresh["schema"], "quickthorn.lease/v1");
    assert!(fresh.get("arbitrary").is_none());
}

#[cfg(windows)]
#[test]
fn user_pin_survives_windows_case_only_rename() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let root = temp.path().join("root");
    let old = root.join("Job");
    let renamed = root.join("job");
    std::fs::create_dir_all(&old).unwrap();
    json(managed(
        &config,
        &[
            "config",
            "add-root",
            "scratch",
            "--path",
            root.to_str().unwrap(),
            "--mode",
            "observe",
            "--json",
        ],
    ));
    json(managed(
        &config,
        &[
            "adopt",
            old.to_str().unwrap(),
            "--kind",
            "scratch",
            "--json",
        ],
    ));
    json(managed(&config, &["pin", old.to_str().unwrap(), "--json"]));
    std::fs::rename(&old, &renamed).unwrap();
    let report = json(managed(&config, &["report", "--json"]));
    let folder = &report["roots"][0]["folders"][0];
    assert!(folder["path"].as_str().unwrap().ends_with("job"));
    assert_eq!(folder["state"], "bound");
    assert_eq!(folder["pins"], serde_json::json!(["user"]));
    assert!(folder["retainUntil"].is_null());
    json(managed(
        &config,
        &["unpin", renamed.to_str().unwrap(), "--json"],
    ));
    let report = json(managed(&config, &["report", "--json"]));
    assert_eq!(
        report["roots"][0]["folders"][0]["pins"],
        serde_json::json!([])
    );
}

#[test]
fn empty_config_enrolls_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let report = json(managed(&config, &["report", "--json"]));
    assert_eq!(report["roots"], serde_json::json!([]));
    assert!(!config.exists());
}

#[test]
fn descriptions_cover_each_setting_in_plain_language() {
    let temp = tempfile::tempdir().unwrap();
    let description = json(managed(temp.path(), &["describe", "--json"]));
    let records = description.as_array().unwrap();
    for id in [
        "version",
        "policy.max_retain_days",
        "root.id",
        "root.mode",
        "paths.<id>",
        "kind.id",
        "kind.retain_days",
        "pin.path",
        "pin.identity",
        "profiles",
        "sessions.root",
        "sessions.caches",
        "sessions.scratch",
    ] {
        let record = records
            .iter()
            .find(|setting| setting["id"] == id)
            .unwrap_or_else(|| panic!("missing {id}"));
        for field in ["label", "description", "allowedValues", "default"] {
            assert!(
                record[field].as_str().is_some_and(|text| !text.is_empty()),
                "{id} {field}"
            );
        }
    }
}

#[test]
fn cmd_rejects_unrepresentable_environment_before_creating_a_folder() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("100% scratch");
    let config = base.join("config");
    std::fs::create_dir(&root).unwrap();
    json(managed(
        &config,
        &[
            "config",
            "add-root",
            "scratch",
            "--path",
            root.to_str().unwrap(),
            "--mode",
            "allocate",
        ],
    ));
    json(managed(
        &config,
        &["config", "set", "sessions.root", "scratch"],
    ));
    let output = managed(&config, &["env", "--shell", "cmd"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("QUICKTHORN_SESSION_DIR") && error.contains("--shell json"),
        "{error}"
    );
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);

    let another_root = base.join("plain root");
    std::fs::create_dir(&another_root).unwrap();
    json(managed(
        &config,
        &[
            "config",
            "set",
            "paths.scratch",
            another_root.to_str().unwrap(),
        ],
    ));
    json(managed(
        &config,
        &["config", "set", "sessions.caches", "scratch"],
    ));
    let profiles = config.join("profiles");
    std::fs::create_dir(&profiles).unwrap();
    for path in ["{caches}/double\"quote", "{caches}/new\nline"] {
        std::fs::write(
            profiles.join("probe.toml"),
            format!(
                "version = 1\nid = 'probe'\ndescription = 'Shell quoting test'\n[env]\nEXAMPLE_OUTPUT = {}\n",
                serde_json::to_string(path).unwrap()
            ),
        )
        .unwrap();
        json(managed(&config, &["profiles", "enable", "probe"]));
        let output = managed(&config, &["env", "--shell", "cmd"]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("EXAMPLE_OUTPUT") && error.contains("--shell json"),
            "{error}"
        );
    }
    assert_eq!(std::fs::read_dir(another_root).unwrap().count(), 0);
}

#[test]
fn enroll_create_copy_pin_and_adopt_through_cli() {
    let temp = tempfile::tempdir().unwrap();
    // macOS may spell its temporary directory through the /var symlink.
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("folders");
    let config = base.join("config");
    let portable = config.join("managed.toml");
    let local = config.join("managed.local.toml");
    std::fs::create_dir(&root).unwrap();
    let add = [
        "config",
        "add-root",
        "scratch",
        "--path",
        root.to_str().unwrap(),
        "--mode",
        "allocate",
        "--json",
    ];
    let preview = json(managed(&config, &[add.as_slice(), &["--dry-run"]].concat()));
    assert_eq!(preview["dryRun"], true);
    assert_eq!(preview["files"][0]["file"], "managed.toml");
    assert_eq!(preview["files"][0]["after"]["root"][0]["id"], "scratch");
    assert_eq!(preview["files"][1]["file"], "managed.local.toml");
    assert!(preview["files"][1]["after"]["paths"]["scratch"].is_string());
    assert!(!config.exists());
    json(managed(&config, &add));
    let oversized_reason = "x".repeat(16 * 1024);
    let rejected_new = managed(&config, &["new", "scratch", "--why", &oversized_reason]);
    assert!(!rejected_new.status.success());
    assert!(String::from_utf8_lossy(&rejected_new.stderr).contains("16 KiB"));
    assert!(std::fs::read_dir(&root).unwrap().next().is_none());
    let before = [
        std::fs::read(&portable).unwrap(),
        std::fs::read(&local).unwrap(),
    ];
    let sub = root.join("sub");
    std::fs::create_dir(&sub).unwrap();
    let rejected = managed(
        &config,
        &[
            "config",
            "add-root",
            "inside",
            "--path",
            sub.to_str().unwrap(),
            "--mode",
            "observe",
            "--json",
        ],
    );
    assert!(!rejected.status.success());
    let error = String::from_utf8_lossy(&rejected.stderr);
    for term in [
        "managed.local.toml",
        "paths.inside",
        "scratch",
        "inside",
        "overlap",
        "Fix",
    ] {
        assert!(error.contains(term), "{error}");
    }
    assert_eq!(
        before,
        [
            std::fs::read(&portable).unwrap(),
            std::fs::read(&local).unwrap()
        ]
    );
    json(managed(
        &config,
        &[
            "config",
            "add-kind",
            "bench",
            "--retain-days",
            "3",
            "--json",
        ],
    ));
    let created = managed(&config, &["new", "scratch", "--why", "parser repro"]);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let path = String::from_utf8(created.stdout).unwrap().trim().to_owned();
    let path = Path::new(&path);
    assert!(path.is_absolute() && path.is_dir());
    assert!(path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .contains("-parser-repro-"));
    let lease: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.join(".quickthorn-lease.json")).unwrap())
            .unwrap();
    assert_eq!(lease["kind"], "scratch");
    assert_eq!(lease["reason"], "parser repro");
    let copy = root.join("copied");
    std::fs::create_dir(&copy).unwrap();
    std::fs::copy(
        path.join(".quickthorn-lease.json"),
        copy.join(".quickthorn-lease.json"),
    )
    .unwrap();
    let external = root.join("external");
    std::fs::create_dir(&external).unwrap();
    std::fs::write(external.join(".quickthorn-lease.json"), br#"{"schema":"quickthorn.lease/v1","kind":"bench","producer":"runner","created":"2026-12-03T08:00:00Z","future":{"key":true}}"#).unwrap();
    let pinned = json(managed(
        &config,
        &["new", "scratch", "--why", "pinned", "--json"],
    ));
    let pinned_path = pinned["path"].as_str().unwrap();
    json(managed(
        &config,
        &["pin", pinned_path, "--dry-run", "--json"],
    ));
    let before_pin = json(managed(&config, &["report", "--json"]));
    assert!(before_pin["roots"][0]["folders"]
        .as_array()
        .unwrap()
        .iter()
        .all(|folder| folder["pins"] == serde_json::json!([])));
    json(managed(&config, &["pin", pinned_path, "--json"]));
    json(managed(
        &config,
        &["adopt", sub.to_str().unwrap(), "--kind", "bench", "--json"],
    ));
    let report = json(managed(&config, &["report", "--root", "scratch", "--json"]));
    let folders = report["roots"][0]["folders"].as_array().unwrap();
    let record = |name| {
        folders
            .iter()
            .find(|folder| {
                folder["path"]
                    .as_str()
                    .is_some_and(|p| Path::new(p).ends_with(name))
            })
            .unwrap()
    };
    let copied = record("copied");
    assert_eq!(copied["state"], "path-mismatch");
    assert!(copied["reasons"][0]
        .as_str()
        .unwrap()
        .contains("path-mismatch"));
    let adopted = record("sub");
    assert_eq!(adopted["kind"], "bench");
    assert_eq!(adopted["state"], "bound");
    assert_ne!(adopted["retainUntil"], serde_json::Value::Null);
    let external_record = record("external");
    assert_eq!(external_record["state"], "unbound");
    assert_eq!(external_record["kind"], "bench");
    assert_eq!(external_record["retainUntil"], "2026-12-06T08:00:00+00:00");
    assert!(external_record["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .any(|reason| reason
            .as_str()
            .unwrap()
            .contains("cannot tell whether this folder was copied")));
    let rebound = json(managed(
        &config,
        &[
            "adopt",
            external.to_str().unwrap(),
            "--kind",
            "scratch",
            "--json",
        ],
    ));
    assert_eq!(rebound["state"], "bound");
    assert_eq!(rebound["kind"], "scratch");
    let rewritten: serde_json::Value =
        serde_json::from_slice(&std::fs::read(external.join(".quickthorn-lease.json")).unwrap())
            .unwrap();
    assert_eq!(rewritten["path"], rebound["path"]);
    assert_eq!(rewritten["future"], serde_json::json!({"key":true}));
    let rebound_copy = json(managed(
        &config,
        &[
            "adopt",
            copy.to_str().unwrap(),
            "--kind",
            "scratch",
            "--json",
        ],
    ));
    assert_eq!(rebound_copy["state"], "bound");
    let pinned = folders
        .iter()
        .find(|folder| folder["path"] == pinned_path)
        .unwrap();
    assert_eq!(pinned["pins"], serde_json::json!(["user"]));
    assert!(pinned["retainUntil"].is_null());
    json(managed(&config, &["unpin", pinned_path, "--json"]));
    json(managed(
        &config,
        &["config", "set", "paths.scratch", "unset", "--json"],
    ));
    assert_eq!(
        json(managed(&config, &["report", "--json"]))["roots"][0]["dormant"],
        true
    );
    json(managed(
        &config,
        &["config", "remove-kind", "bench", "--json"],
    ));
    json(managed(
        &config,
        &["config", "remove-root", "scratch", "--json"],
    ));
    assert_eq!(
        json(managed(&config, &["config", "validate", "--json"]))["valid"],
        true
    );
    assert_eq!(
        json(managed(&config, &["config", "show", "--json"]))["effective"]["roots"],
        serde_json::json!([])
    );
}

#[test]
fn remove_missing_reviews_mapped_locations_and_preserves_existing_folders() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    for id in ["first", "second", "live", "offline"] {
        let path = dir
            .path()
            .join(if id == "offline" { "drive/offline" } else { id });
        std::fs::create_dir_all(&path).unwrap();
        json(managed(
            &config,
            &[
                "config",
                "add-root",
                id,
                "--mode",
                "observe",
                "--path",
                path.to_str().unwrap(),
            ],
        ));
        if id != "live" {
            std::fs::remove_dir(path).unwrap();
        }
    }
    std::fs::remove_dir(dir.path().join("drive")).unwrap();
    let preview = json(managed(&config, &["config", "remove-missing", "--dry-run"]));
    assert_eq!(preview["missingLocations"].as_object().unwrap().len(), 2);
    assert_eq!(
        json(managed(&config, &["config", "show"]))["effective"]["roots"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let saved = json(managed(&config, &["config", "remove-missing"]));
    assert_eq!(saved["missingLocations"], preview["missingLocations"]);
    let settings = json(managed(&config, &["config", "show"]));
    let roots = settings["effective"]["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 2);
    assert!(roots.iter().any(|r| r["id"] == "offline"));
    assert!(roots.iter().any(|r| r["id"] == "live"));
    assert!(dir.path().join("live").is_dir());
}
