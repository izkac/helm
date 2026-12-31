#![cfg(feature = "dev-fixtures")]
#![allow(clippy::unwrap_used)] // Test fixture setup and assertions.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn managed(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command.args(["managed", "--config-dir"]).arg(config);
    command
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn write_expired_session(root: &Path, name: &str, session: &str, ended: Option<&str>) -> PathBuf {
    let folder = root.join(name);
    fs::create_dir(&folder).unwrap();
    let canonical = folder.canonicalize().unwrap();
    let mut lease = serde_json::json!({
        "schema": "quickthorn.lease/v1",
        "kind": "tmp",
        "producer": "product-loop-test",
        "created": "2000-01-01T00:00:00Z",
        "path": canonical,
        "session": session,
    });
    if let Some(ended) = ended {
        lease["ended"] = serde_json::json!(ended);
    }
    fs::write(
        folder.join(".quickthorn-lease.json"),
        serde_json::to_vec(&lease).unwrap(),
    )
    .unwrap();
    fs::write(folder.join("data.txt"), format!("data-{name}")).unwrap();
    quickthorn_testkit::age_folder(&folder).unwrap();
    folder
}

fn collect_quarantine_receipts(dir: &Path) -> Vec<PathBuf> {
    let mut receipts = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return receipts;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            receipts.extend(collect_quarantine_receipts(&path));
        } else if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".receipt.json"))
        {
            receipts.push(path);
        }
    }
    receipts
}

#[test]
fn schedule_print_emits_user_scoped_definition_without_installing() {
    let dir = tempfile::tempdir().unwrap();
    let plain = stdout(
        managed(dir.path())
            .args(["schedule", "print"])
            .output()
            .unwrap(),
    );
    assert!(
        plain.contains("Nothing was installed."),
        "plain schedule print should confirm nothing was installed:\n{plain}"
    );
    assert!(
        plain.contains("run-scheduled"),
        "schedule print must target managed run-scheduled:\n{plain}"
    );

    let json_text = stdout(
        managed(dir.path())
            .args(["schedule", "print", "--json"])
            .output()
            .unwrap(),
    );
    let value: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(value["userScope"], serde_json::Value::Bool(true));
    let definition = value["definition"].as_str().unwrap();
    assert!(definition.contains("managed") && definition.contains("run-scheduled"));
    #[cfg(windows)]
    {
        assert!(definition.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(definition.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(definition.contains("<LogonType>InteractiveToken</LogonType>"));
    }
    #[cfg(target_os = "macos")]
    {
        assert!(definition.contains("<key>StartCalendarInterval</key>"));
        assert!(definition.contains("<key>KeepAlive</key>"));
    }
    #[cfg(target_os = "linux")]
    {
        assert!(
            definition.contains("Persistent=true")
                || definition.contains("# quickthorn-managed-folders-check")
        );
    }
}

#[test]
fn run_scheduled_default_and_opt_in_policy() {
    let temp = tempfile::tempdir().unwrap();
    let config_dir = temp.path().join("config");
    let root = temp.path().join("managed");
    fs::create_dir(&root).unwrap();

    stdout(
        managed(&config_dir)
            .args([
                "config", "add-root", "scratch", "--mode", "observe", "--path",
            ])
            .arg(&root)
            .output()
            .unwrap(),
    );

    let closed = write_expired_session(
        &root,
        "closed-expired",
        "sess-closed",
        Some("2000-01-01T02:00:00Z"),
    );
    let open = write_expired_session(&root, "open-expired", "sess-open", None);

    // 1. Default policy: writes last-report.json and changes nothing on disk.
    let default_json = stdout(
        managed(&config_dir)
            .args(["run-scheduled", "--json"])
            .output()
            .unwrap(),
    );
    let default_report: serde_json::Value = serde_json::from_str(&default_json).unwrap();
    assert_eq!(default_report["readyToQuarantineCount"], 2);
    assert!(default_report["readyToQuarantineBytes"].as_u64().unwrap() > 0);
    assert_eq!(default_report["quarantinedCount"], 0);
    assert_eq!(default_report["purgedCount"], 0);
    assert!(closed.join("data.txt").is_file());
    assert!(open.join("data.txt").is_file());
    assert!(!root.join(".quickthorn-quarantine").exists());
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(config_dir.join("last-report.json")).unwrap()).unwrap();
    assert_eq!(persisted, default_report);

    // 2. Opt in to auto_quarantine + low_free_space threshold above real volume capacity.
    let portable_path = config_dir.join("managed.toml");
    let portable = fs::read_to_string(&portable_path).unwrap();
    let opted_in = format!(
        "{portable}\nauto_quarantine = true\nquarantine_days = 0\nlow_free_space_bytes = 999999999999999999\n"
    );
    fs::write(&portable_path, opted_in).unwrap();

    let quarantine_json = stdout(
        managed(&config_dir)
            .args(["run-scheduled", "--json"])
            .output()
            .unwrap(),
    );
    let quarantine_report: serde_json::Value = serde_json::from_str(&quarantine_json).unwrap();
    assert_eq!(
        quarantine_report["quarantinedCount"], 1,
        "{quarantine_report:#}"
    );
    assert!(quarantine_report["quarantinedBytes"].as_u64().unwrap() > 0);
    assert_eq!(quarantine_report["purgedCount"], 0);
    assert_eq!(quarantine_report["readyToQuarantineCount"], 1);
    assert!(
        !closed.exists(),
        "closed expired session must be quarantined"
    );
    assert!(
        open.join("data.txt").is_file(),
        "open expired session must never be auto-quarantined"
    );
    assert!(root.join(".quickthorn-quarantine").is_dir());
    let quarantined_receipts = collect_quarantine_receipts(&root.join(".quickthorn-quarantine"));
    assert_eq!(
        quarantined_receipts.len(),
        1,
        "expected one quarantined folder receipt after auto_quarantine"
    );
    let receipt_path = quarantined_receipts[0].clone();
    let receipt_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
    let quarantined_entry = PathBuf::from(receipt_json["destination"].as_str().unwrap());
    assert!(
        quarantined_entry.is_dir(),
        "quarantined folder should exist at {}",
        quarantined_entry.display()
    );

    let skipped = quarantine_report["openSessionsSkipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0]["session"], "sess-open");
    assert!(skipped[0]["reason"]
        .as_str()
        .unwrap()
        .to_lowercase()
        .contains("still open"));

    let low_space = quarantine_report["lowFreeSpace"].as_array().unwrap();
    assert_eq!(low_space.len(), 1);
    assert_eq!(low_space[0]["root"], "scratch");
    assert!(
        low_space[0]["freeBytes"].as_u64().unwrap()
            < low_space[0]["thresholdBytes"].as_u64().unwrap()
    );

    // 3. Opt in to auto_purge (with quarantine_days = 0) and verify the quarantined folder is purged.
    let with_purge = format!(
        "{}\nauto_purge = true\n",
        fs::read_to_string(&portable_path).unwrap()
    );
    fs::write(&portable_path, with_purge).unwrap();

    let purge_json = stdout(
        managed(&config_dir)
            .args(["run-scheduled", "--json"])
            .output()
            .unwrap(),
    );
    let purge_report: serde_json::Value = serde_json::from_str(&purge_json).unwrap();
    assert_eq!(purge_report["purgedCount"], 1, "{purge_report:#}");
    assert!(purge_report["purgedBytes"].as_u64().unwrap() > 0);
    assert!(
        !quarantined_entry.exists(),
        "quarantined closed session must be removed from .quickthorn-quarantine after auto_purge"
    );
    assert!(
        !receipt_path.exists(),
        "quarantine receipt must be removed after auto_purge"
    );
    assert!(
        collect_quarantine_receipts(&root.join(".quickthorn-quarantine")).is_empty(),
        "no quarantined receipts should remain after auto_purge"
    );
    assert!(
        open.join("data.txt").is_file(),
        "open session still untouched after auto_purge"
    );

    // Persisted last-report.json matches latest output.
    let latest_persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(config_dir.join("last-report.json")).unwrap()).unwrap();
    assert_eq!(latest_persisted, purge_report);
}

#[test]
fn schedule_print_and_config_loop() {
    let temp = tempfile::tempdir().unwrap();
    let config_dir = temp.path().join("config");
    let root = temp.path().join("managed");
    fs::create_dir(&root).unwrap();

    // schedule print returns a user-scoped definition without installing anything.
    let print_json = stdout(
        managed(&config_dir)
            .args(["schedule", "print", "--json"])
            .output()
            .unwrap(),
    );
    let printed: serde_json::Value = serde_json::from_str(&print_json).unwrap();
    assert_eq!(printed["userScope"], serde_json::Value::Bool(true));
    let printed_def = printed["definition"].as_str().unwrap();
    assert!(printed_def.contains("managed") && printed_def.contains("run-scheduled"));

    // describe exposes all schedule & automatic option records with plain descriptions and risk notes.
    let describe_json = stdout(
        managed(&config_dir)
            .args(["describe", "--json"])
            .output()
            .unwrap(),
    );
    let described: Vec<serde_json::Value> = serde_json::from_str(&describe_json).unwrap();
    for id in [
        "schedule.daily",
        "root.<id>.auto_quarantine",
        "root.<id>.auto_purge",
        "root.<id>.low_free_space_bytes",
    ] {
        let item = described
            .iter()
            .find(|item| item["id"] == id)
            .unwrap_or_else(|| panic!("describe missing {id}"));
        assert!(
            !item["description"].as_str().unwrap_or("").trim().is_empty(),
            "describe missing plain description for {id}"
        );
    }
    let auto_q = described
        .iter()
        .find(|item| item["id"] == "root.<id>.auto_quarantine")
        .unwrap();
    assert!(
        auto_q["riskNote"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .contains("quarantine"),
        "expected consequence sentence on auto_quarantine: {auto_q:#}"
    );
    let auto_p = described
        .iter()
        .find(|item| item["id"] == "root.<id>.auto_purge")
        .unwrap();
    assert!(
        auto_p["riskNote"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .contains("deleted"),
        "expected consequence sentence on auto_purge: {auto_p:#}"
    );

    stdout(
        managed(&config_dir)
            .args([
                "config", "add-root", "scratch", "--mode", "observe", "--path",
            ])
            .arg(&root)
            .output()
            .unwrap(),
    );

    // config show exposes schedule status.
    let show_json = stdout(
        managed(&config_dir)
            .args(["config", "show", "--json"])
            .output()
            .unwrap(),
    );
    let shown: serde_json::Value = serde_json::from_str(&show_json).unwrap();
    assert!(shown["schedule"]["installed"].is_boolean());

    // low_free_space_bytes supports dry-run, set, and reset.
    let dry_run = stdout(
        managed(&config_dir)
            .args([
                "config",
                "set",
                "root.scratch.low_free_space_bytes",
                "10G",
                "--dry-run",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    let dry_val: serde_json::Value = serde_json::from_str(&dry_run).unwrap();
    assert_eq!(dry_val["dryRun"], true);

    stdout(
        managed(&config_dir)
            .args([
                "config",
                "set",
                "root.scratch.low_free_space_bytes",
                "10G",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    let after_set: serde_json::Value = serde_json::from_str(&stdout(
        managed(&config_dir)
            .args(["config", "show", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(
        after_set["effective"]["roots"][0]["lowFreeSpaceBytes"],
        10u64 * 1024 * 1024 * 1024
    );

    stdout(
        managed(&config_dir)
            .args([
                "config",
                "reset",
                "root.scratch.low_free_space_bytes",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    let after_reset: serde_json::Value = serde_json::from_str(&stdout(
        managed(&config_dir)
            .args(["config", "show", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert!(
        after_reset["effective"]["roots"][0]["lowFreeSpaceBytes"].is_null(),
        "reset should clear low_free_space_bytes: {after_reset:#}"
    );

    // Running managed run-scheduled populates the last-report query read by frontends.
    let report_json = stdout(
        managed(&config_dir)
            .args(["run-scheduled", "--json"])
            .output()
            .unwrap(),
    );
    let report_val: serde_json::Value = serde_json::from_str(&report_json).unwrap();
    let queried_report = quickthorn_core::managed::ManagedStore::at(&config_dir)
        .last_report()
        .unwrap()
        .expect("last_report query must return the report written by run-scheduled");
    assert_eq!(
        queried_report.generated_at,
        report_val["generatedAt"].as_str().unwrap()
    );
    assert_eq!(
        queried_report.ready_to_quarantine_count,
        report_val["readyToQuarantineCount"].as_u64().unwrap() as usize
    );

    // Direct schedule.daily edit via config set is refused with guidance to managed schedule.
    let sched_err = managed(&config_dir)
        .args(["config", "set", "schedule.daily", "true"])
        .output()
        .unwrap();
    assert!(!sched_err.status.success());
    assert!(String::from_utf8_lossy(&sched_err.stderr).contains("managed schedule"));

    // Verify the live CLI behavior for whichever real OS scheduler state this machine has.
    if shown["schedule"]["installed"] == serde_json::Value::Bool(false) {
        let gate_err = managed(&config_dir)
            .args([
                "config",
                "set",
                "root.scratch.auto_quarantine",
                "true",
                "--yes",
            ])
            .output()
            .unwrap();
        assert!(!gate_err.status.success());
        assert!(
            String::from_utf8_lossy(&gate_err.stderr).contains("Check daily"),
            "expected Check daily gate error, got: {}",
            String::from_utf8_lossy(&gate_err.stderr)
        );
    } else {
        let dry_auto = stdout(
            managed(&config_dir)
                .args([
                    "config",
                    "set",
                    "root.scratch.auto_quarantine",
                    "true",
                    "--dry-run",
                    "--json",
                ])
                .output()
                .unwrap(),
        );
        let dry_auto_val: serde_json::Value = serde_json::from_str(&dry_auto).unwrap();
        assert_eq!(dry_auto_val["dryRun"], true);
        assert!(
            dry_auto_val["consequence"]
                .as_str()
                .is_some_and(|text| text.to_lowercase().contains("quarantine")),
            "dry-run must include consequence text: {dry_auto_val:#}"
        );

        let needs_yes = managed(&config_dir)
            .args(["config", "set", "root.scratch.auto_quarantine", "true"])
            .output()
            .unwrap();
        assert!(!needs_yes.status.success());
        assert!(
            String::from_utf8_lossy(&needs_yes.stderr).contains("--yes"),
            "enabling auto_quarantine without --yes must ask for confirmation: {}",
            String::from_utf8_lossy(&needs_yes.stderr)
        );
    }

    // Deterministically verify both installed=false (refused) and installed=true (allowed)
    // through ManagedStore::edit_config_with_scheduler regardless of host scheduler state.
    let writer = quickthorn_platform::scheduler::FakeSchedulerWriter::new();
    let scheduler = quickthorn_platform::scheduler::WindowsTaskScheduler::with_writer(
        writer.clone(),
        temp.path().to_path_buf(),
    );
    writer.set_next_command_exit(
        "schtasks",
        1,
        "",
        "ERROR: The system cannot find the file specified.",
    );
    let refused = quickthorn_core::managed::ManagedStore::at(&config_dir)
        .edit_config_with_scheduler(
            quickthorn_api::ManagedConfigEdit::Set {
                setting: "root.scratch.auto_quarantine".into(),
                value: "true".into(),
            },
            false,
            &scheduler,
        )
        .unwrap_err();
    assert!(
        refused.to_string().contains("Check daily"),
        "expected Check daily gate error, got: {refused}"
    );

    writer.set_next_command_exit("schtasks", 0, "TaskName: QuickthornManagedFoldersCheck", "");
    let allowed = quickthorn_core::managed::ManagedStore::at(&config_dir)
        .edit_config_with_scheduler(
            quickthorn_api::ManagedConfigEdit::Set {
                setting: "root.scratch.auto_quarantine".into(),
                value: "true".into(),
            },
            true,
            &scheduler,
        )
        .unwrap();
    assert!(allowed
        .consequence
        .as_deref()
        .is_some_and(|text| text.to_lowercase().contains("quarantine")));
}
