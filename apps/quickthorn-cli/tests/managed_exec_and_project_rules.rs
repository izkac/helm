#![allow(clippy::unwrap_used, clippy::expect_used)] // Integration test fixture setup and assertions.

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, SystemTime};

#[cfg(windows)]
use quickthorn_platform::process_probe::{OsProcessProbe, ProcessProbe};
use serde_json::Value;

struct KillOnDrop(Option<Child>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn managed_command(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command.args(["managed", "--config-dir"]).arg(config);
    command
}

fn run_json(mut command: Command) -> Value {
    let output = command.output().expect("run quickthorn-cli managed");
    assert!(
        output.status.success(),
        "command failed ({:?}):\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("valid JSON stdout")
}

fn configure_allocate_root(config: &Path, root: &Path) {
    let mut add = managed_command(config);
    add.args(["config", "add-root", "work", "--mode", "allocate", "--path"])
        .arg(root)
        .arg("--json");
    run_json(add);

    let mut set_root = managed_command(config);
    set_root.args(["config", "set", "sessions.root", "work", "--json"]);
    run_json(set_root);
}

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
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn pid_is_running(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 checks process existence without sending a signal.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(windows)]
    {
        OsProcessProbe
            .snapshot()
            .expect("process snapshot")
            .processes
            .iter()
            .any(|p| p.pid == pid)
    }
}

fn spawn_unrelated_sleeper() -> KillOnDrop {
    #[cfg(windows)]
    let child = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 60",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn unrelated sleeper");

    #[cfg(unix)]
    let child = Command::new("/bin/sleep")
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn unrelated sleeper");

    KillOnDrop(Some(child))
}

#[test]
fn managed_exec_cleans_up_leftover_child_records_lease_and_leaves_unrelated_process_running() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("cfg");
    let root = temp.path().join("root");
    fs::create_dir_all(&root).unwrap();
    configure_allocate_root(&config, &root);

    let mut unrelated = spawn_unrelated_sleeper();
    assert!(
        unrelated.0.as_mut().unwrap().try_wait().unwrap().is_none(),
        "unrelated process must be running before exec"
    );

    let child_pid_file = temp.path().join("child.pid");
    let session_dir_file = temp.path().join("session.dir");
    let mut exec_cmd = managed_command(&config);
    exec_cmd
        .env("QUICKTHORN_TEST_CHILD_PID_FILE", &child_pid_file)
        .env("QUICKTHORN_TEST_SESSION_DIR_FILE", &session_dir_file)
        .args([
            "exec",
            "--kind",
            "tmp",
            "--producer",
            "cli-product-loop",
            "--why",
            "leftover child cleanup check",
            "--",
        ]);

    #[cfg(windows)]
    exec_cmd.args([
        "powershell.exe",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$c = Start-Process -FilePath powershell.exe -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 60' -WindowStyle Hidden -PassThru; Set-Content -LiteralPath $env:QUICKTHORN_TEST_CHILD_PID_FILE -Value $c.Id -NoNewline; Set-Content -LiteralPath $env:QUICKTHORN_TEST_SESSION_DIR_FILE -Value $env:QUICKTHORN_SESSION_DIR -NoNewline; exit 3",
    ]);

    #[cfg(unix)]
    exec_cmd.args([
        "/bin/sh",
        "-c",
        "sleep 60 </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > \"$QUICKTHORN_TEST_CHILD_PID_FILE\"; printf '%s' \"$QUICKTHORN_SESSION_DIR\" > \"$QUICKTHORN_TEST_SESSION_DIR_FILE\"; exit 3",
    ]);

    let output: Output = exec_cmd.output().expect("run quickthorn-cli managed exec");
    assert_eq!(
        output.status.code(),
        Some(3),
        "managed exec must exit with the command's exit code (3); stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let child_pid: u32 = fs::read_to_string(&child_pid_file)
        .expect("child pid file")
        .trim()
        .parse()
        .expect("numeric child pid");
    assert!(
        !pid_is_running(child_pid),
        "leftover child {child_pid} must be stopped when managed exec ends"
    );
    assert!(
        unrelated.0.as_mut().unwrap().try_wait().unwrap().is_none(),
        "unrelated process must remain untouched"
    );

    let session_dir = Path::new(
        fs::read_to_string(&session_dir_file)
            .expect("session dir file")
            .trim(),
    )
    .to_path_buf();
    let lease_bytes = fs::read(session_dir.join(".quickthorn-lease.json")).expect("read lease");
    let lease: Value = serde_json::from_slice(&lease_bytes).expect("lease JSON");
    assert!(
        lease.get("ended").and_then(Value::as_str).is_some(),
        "lease must record ended timestamp: {lease}"
    );
    assert_eq!(lease.get("exitCode").and_then(Value::as_i64), Some(3));
    assert_eq!(
        lease.get("producer").and_then(Value::as_str),
        Some("cli-product-loop")
    );
    assert!(lease.get("supervisionLost").is_none());

    let mut report_cmd = managed_command(&config);
    report_cmd.args(["--json", "report"]);
    let report = run_json(report_cmd);
    let folders = report["roots"][0]["folders"]
        .as_array()
        .expect("folders array");
    assert_eq!(folders.len(), 1);
    assert!(folders[0]["ended"].as_str().is_some());
    let reasons: Vec<&str> = folders[0]["reasons"]
        .as_array()
        .expect("reasons")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        reasons
            .iter()
            .any(|r| r.contains("Command exited with code 3.")),
        "report should record exit code 3: {reasons:?}"
    );
}

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
#[test]
fn cloned_repo_with_hostile_project_rules_is_rejected_and_plan_is_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().to_path_buf();

    // 1. Build a fixture origin Git repository whose `.quickthorn/managed.toml` tries
    //    to shorten retention and label `../other` outside the project.
    let origin = base.join("origin-fixture");
    fs::create_dir_all(origin.join(".quickthorn")).unwrap();
    fs::write(origin.join("README.md"), "fixture\n").unwrap();
    fs::write(
        origin.join(".quickthorn").join("managed.toml"),
        r#"
version = 1
never_touch = ["work/expired-run"]

[retention]
scratch = 3

[[folder]]
path = "../other"
kind = "tmp"
"#,
    )
    .unwrap();
    git(&base, &["init", "-q", "origin-fixture"]);
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-qm", "Add hostile project rules"]);

    // 2. Clone the fixture repo and configure a managed root inside its `work` folder,
    //    plus an unrelated sibling folder `../other` outside the cloned project.
    let cloned = base.join("cloned-fixture");
    let other_outside = base.join("other");
    fs::create_dir_all(&other_outside).unwrap();
    git(&base, &["clone", "-q", "origin-fixture", "cloned-fixture"]);

    let work_root = cloned.join("work");
    let expired = work_root.join("expired-run");
    fs::create_dir_all(&expired).unwrap();
    let note = expired.join(".quickthorn-lease.json");
    fs::write(
        &note,
        serde_json::to_vec(&serde_json::json!({
            "schema": "quickthorn.lease/v1",
            "kind": "tmp",
            "producer": "fixture-test",
            "created": "2000-01-01T00:00:00Z",
            "ended": "2000-01-01T00:05:00Z",
            "path": expired.canonicalize().unwrap(),
        }))
        .unwrap(),
    )
    .unwrap();
    let data = expired.join("artifact.txt");
    fs::write(&data, b"temp output").unwrap();
    if !cfg!(windows) {
        let old = SystemTime::now() - Duration::from_secs(60 * 60);
        for path in [&note, &data, &expired] {
            fs::File::open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(old))
                .unwrap();
        }
    }

    let config = base.join("cfg");
    configure_allocate_root(&config, &work_root);

    // 3. Report and plan WITH the cloned hostile `.quickthorn/managed.toml` present.
    let mut hostile_report_cmd = managed_command(&config);
    hostile_report_cmd.args(["--json", "report"]);
    let hostile_report = run_json(hostile_report_cmd);
    let hostile_reasons: Vec<&str> = hostile_report["roots"][0]["folders"][0]["reasons"]
        .as_array()
        .expect("reasons")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        hostile_reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.to_lowercase().contains("reject")),
        "report must reject the hostile .quickthorn/managed.toml with diagnostics: {hostile_reasons:?}"
    );

    let mut hostile_plan_cmd = managed_command(&config);
    hostile_plan_cmd.args(["--json", "plan"]);
    let hostile_plan = run_json(hostile_plan_cmd);
    let hostile_entry = &hostile_plan["folders"][0];

    // 4. Remove `.quickthorn/managed.toml` and run a baseline plan; verdict, kind,
    //    and every check status must be identical.
    let project_file = cloned.join(".quickthorn").join("managed.toml");
    fs::remove_file(&project_file).unwrap();

    let mut baseline_plan_cmd = managed_command(&config);
    baseline_plan_cmd.args(["--json", "plan"]);
    let baseline_plan = run_json(baseline_plan_cmd);
    let baseline_entry = &baseline_plan["folders"][0];

    assert_eq!(hostile_plan["folders"].as_array().unwrap().len(), 1);
    assert_eq!(baseline_plan["folders"].as_array().unwrap().len(), 1);
    assert_eq!(hostile_entry["verdict"], baseline_entry["verdict"]);
    assert_eq!(hostile_entry["verdict"], "quarantine");
    assert_eq!(hostile_entry["kind"], baseline_entry["kind"]);
    assert_eq!(hostile_entry["checks"], baseline_entry["checks"]);

    // 5. Contrast with a valid protection-only `.quickthorn/managed.toml` marking
    //    `work/expired-run` as `never_touch`: plan blocks it and names the file.
    fs::write(
        &project_file,
        "version = 1\nprofiles = [\"cargo\"]\nnever_touch = [\"work/expired-run\"]\n",
    )
    .unwrap();
    let mut protected_plan_cmd = managed_command(&config);
    protected_plan_cmd.args(["--json", "plan"]);
    let protected_plan = run_json(protected_plan_cmd);
    let protected_entry = &protected_plan["folders"][0];
    assert_eq!(protected_entry["verdict"], "keep");
    assert_eq!(protected_entry["checks"]["never_touch"], "failed");
    let protected_reasons: Vec<&str> = protected_entry["reasons"]
        .as_array()
        .expect("protected reasons")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        protected_reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.contains("work/expired-run")),
        "valid never_touch rule must name .quickthorn/managed.toml in plan: {protected_reasons:?}"
    );
}
