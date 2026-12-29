#![allow(clippy::unwrap_used)] // Test fixture setup and assertions.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
use quickthorn_api::{
    ManagedApplyOutcome, ManagedApplyReport, ManagedPlan, ManagedPurgeMode, ManagedPurgeReport,
    ManagedPurgeStatus, ManagedRestoreReport, ManagedSessionEnv, ManagedVerdict,
};

struct Fixture {
    _temp: tempfile::TempDir,
    config: PathBuf,
    root: PathBuf,
    plan: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        #[cfg(target_os = "macos")]
        let base = temp.path().canonicalize().unwrap();
        #[cfg(not(target_os = "macos"))]
        let base = temp.path().to_path_buf();
        let config = base.join("config");
        let root = base.join("managed");
        let plan = base.join("plan.json");
        fs::create_dir(&root).unwrap();
        let fixture = Self {
            _temp: temp,
            config,
            root,
            plan,
        };
        fixture.success(&[
            "config",
            "add-root",
            "fixture",
            "--mode",
            "observe",
            "--path",
            fixture.root.to_str().unwrap(),
        ]);
        fixture
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command.args(["managed", "--config-dir"]).arg(&self.config);
        command
    }

    fn success(&self, args: &[&str]) -> Output {
        let output = self.command().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn save_plan(&self) {
        self.success(&["plan", "--out", self.plan.to_str().unwrap()]);
    }

    fn apply_json(&self) -> serde_json::Value {
        serde_json::from_slice(
            &self
                .success(&["apply", self.plan.to_str().unwrap(), "--json"])
                .stdout,
        )
        .unwrap()
    }

    fn expired_folder(&self, name: &str) -> PathBuf {
        let folder = self.root.join(name);
        fs::create_dir(&folder).unwrap();
        let note = folder.join(".quickthorn-lease.json");
        fs::write(
            &note,
            serde_json::to_vec(&serde_json::json!({
                "schema": "quickthorn.lease/v1",
                "kind": "tmp",
                "producer": "managed-apply-test",
                "created": "2000-01-01T00:00:00Z",
                "path": folder.canonicalize().unwrap(),
            }))
            .unwrap(),
        )
        .unwrap();
        let data = folder.join("data.txt");
        fs::write(&data, b"preserve me").unwrap();
        #[cfg(unix)]
        backdate(&[&note, &data, &folder]);
        folder
    }

    fn edit_plan(&self, change: impl FnOnce(&mut serde_json::Value)) {
        let mut plan = serde_json::from_slice(&fs::read(&self.plan).unwrap()).unwrap();
        change(&mut plan);
        fs::write(&self.plan, serde_json::to_vec(&plan).unwrap()).unwrap();
    }

    fn assert_refused(&self, reason: &str) {
        let output = self
            .command()
            .arg("apply")
            .arg(&self.plan)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(reason), "{error}");
        assert!(!self.root.join(".quickthorn-quarantine").exists());
    }
}

#[cfg(unix)]
fn backdate(paths: &[&Path]) {
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
    for path in paths {
        fs::File::open(path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(old))
            .unwrap();
    }
}

#[cfg(any(windows, unix))]
struct RunningProcess(Child);

#[cfg(any(windows, unix))]
impl RunningProcess {
    fn in_folder(path: &Path) -> Self {
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("ping.exe");
            command.args(["-n", "120", "127.0.0.1"]);
            command
        };
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sleep");
            command.arg("120");
            command
        };
        Self(
            command
                .current_dir(path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }
}

#[cfg(any(windows, unix))]
impl Drop for RunningProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(any(windows, unix))]
fn directory_link(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let output = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
struct ExpiredSession {
    path: PathBuf,
    note: Vec<u8>,
    data: &'static [u8],
}

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
impl ExpiredSession {
    fn allocate(fixture: &Fixture, producer: &str, pid: &str, data: &'static [u8]) -> Self {
        let response = fixture.success(&[
            "env",
            "--shell",
            "json",
            "--producer",
            producer,
            "--pid",
            pid,
        ]);
        let session: ManagedSessionEnv = serde_json::from_slice(&response.stdout).unwrap();
        let closed = fixture.success(&["close", &session.session, "--json"]);
        let closed: serde_json::Value = serde_json::from_slice(&closed.stdout).unwrap();
        assert!(closed["ended"].as_str().is_some(), "{closed:#}");
        let path = PathBuf::from(session.path);
        assert_eq!(path.parent(), Some(fixture.root.as_path()));
        let note_path = path.join(".quickthorn-lease.json");
        let mut note: serde_json::Value =
            serde_json::from_slice(&fs::read(&note_path).unwrap()).unwrap();
        assert_eq!(note["session"], session.session);
        assert_eq!(note["pid"].to_string(), pid);
        note["created"] = "2000-01-01T00:00:00Z".into();
        note["ended"] = "2000-01-01T01:00:00Z".into();
        let note = serde_json::to_vec(&note).unwrap();
        let data_path = path.join("data.txt");
        fs::write(&note_path, &note).unwrap();
        fs::write(&data_path, data).unwrap();
        #[cfg(unix)]
        backdate(&[&note_path, &data_path, &path]);
        Self { path, note, data }
    }

    fn bytes(&self) -> u64 {
        (self.note.len() + self.data.len()) as u64
    }

    fn assert_contents(&self, path: &Path) {
        assert_eq!(fs::read(path.join("data.txt")).unwrap(), self.data);
        assert_eq!(
            fs::read(path.join(".quickthorn-lease.json")).unwrap(),
            self.note
        );
    }

    #[allow(clippy::panic)] // Test-only assertion with the unexpected report row.
    fn quarantined(&self, report: &ManagedApplyReport, root: &Path) -> (PathBuf, PathBuf) {
        let row = report
            .folders
            .iter()
            .find(|row| Path::new(&row.path) == self.path)
            .unwrap();
        let ManagedApplyOutcome::Quarantined {
            destination,
            receipt,
            bytes,
            ..
        } = &row.outcome
        else {
            panic!("session did not quarantine: {row:#?}");
        };
        let destination = PathBuf::from(destination);
        let receipt = PathBuf::from(receipt);
        assert_eq!(destination.parent(), receipt.parent());
        assert!(destination.starts_with(root.join(".quickthorn-quarantine")));
        assert_eq!(
            receipt.file_name().unwrap().to_string_lossy(),
            format!(
                "{}.receipt.json",
                destination.file_name().unwrap().to_string_lossy()
            )
        );
        assert_eq!(*bytes, self.bytes());
        assert!(!self.path.exists());
        self.assert_contents(&destination);
        let recorded: serde_json::Value =
            serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
        assert_eq!(recorded["root"], "fixture");
        assert_eq!(recorded["planId"], report.plan_id);
        assert_eq!(recorded["original"], self.path.to_str().unwrap());
        assert_eq!(recorded["destination"], destination.to_str().unwrap());
        assert_eq!(recorded["bytes"], self.bytes());
        (destination, receipt)
    }
}

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
#[test]
fn plan_apply_restore_and_purge() {
    let fixture = Fixture::new();
    fixture.success(&["config", "set", "root.fixture.mode", "allocate"]);
    fixture.success(&["config", "set", "sessions.root", "fixture"]);
    fixture.success(&["config", "set", "root.fixture.quarantine_days", "0"]);

    let producer = RunningProcess::in_folder(fixture.root.parent().unwrap());
    let pid = producer.0.id().to_string();
    let busy = ExpiredSession::allocate(&fixture, "busy-session", &pid, b"still being used");
    let recoverable =
        ExpiredSession::allocate(&fixture, "restore-session", &pid, b"keep this session");
    let disposable = ExpiredSession::allocate(
        &fixture,
        "purge-session",
        &pid,
        b"remove this expired session",
    );
    drop(producer);

    fixture.save_plan();
    let plan: ManagedPlan = serde_json::from_slice(&fs::read(&fixture.plan).unwrap()).unwrap();
    assert_eq!(plan.folders.len(), 3, "{plan:#?}");
    for session in [&busy, &recoverable, &disposable] {
        let row = plan
            .folders
            .iter()
            .find(|row| Path::new(&row.path) == session.path)
            .unwrap();
        assert_eq!(row.verdict, ManagedVerdict::Quarantine, "{row:#?}");
        assert_eq!(row.bytes, Some(session.bytes()));
        session.assert_contents(&session.path);
    }
    assert!(!fixture.root.join(".quickthorn-quarantine").exists());
    #[cfg(windows)]
    let _reader = {
        use std::os::windows::fs::OpenOptionsExt as _;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0x7)
            .open(busy.path.join("data.txt"))
            .unwrap()
    };
    #[cfg(unix)]
    let (_reader, _process) = (
        fs::File::open(busy.path.join("data.txt")).unwrap(),
        RunningProcess::in_folder(&busy.path),
    );

    let applied: ManagedApplyReport = serde_json::from_value(fixture.apply_json()).unwrap();
    assert_eq!(applied.folders.len(), 3, "{applied:#?}");
    assert!(applied
        .queue
        .as_deref()
        .is_some_and(|path| Path::new(path).is_dir()));
    assert_eq!(
        applied.quarantined_bytes,
        recoverable.bytes() + disposable.bytes(),
        "{applied:#?}"
    );
    assert_eq!(applied.freed_bytes, 0);
    let busy_row = applied
        .folders
        .iter()
        .find(|row| Path::new(&row.path) == busy.path)
        .unwrap();
    let ManagedApplyOutcome::Skipped { reasons } = &busy_row.outcome else {
        panic!("busy session was not skipped: {busy_row:#?}");
    };
    #[cfg(windows)]
    let in_use = "in use";
    #[cfg(unix)]
    let in_use = "uses this folder";
    assert!(
        reasons.iter().any(|reason| reason.contains(in_use)),
        "{reasons:?}"
    );
    busy.assert_contents(&busy.path);
    let (to_restore, restore_receipt) = recoverable.quarantined(&applied, &fixture.root);
    let (to_purge, purge_receipt) = disposable.quarantined(&applied, &fixture.root);

    let restored = fixture.success(&["restore", restore_receipt.to_str().unwrap(), "--json"]);
    let restored: ManagedRestoreReport = serde_json::from_slice(&restored.stdout).unwrap();
    assert_eq!(restored.restored, recoverable.path);
    assert!(restored.receipt_remaining.is_none());
    assert!(!to_restore.exists());
    assert!(!restore_receipt.exists());
    recoverable.assert_contents(&recoverable.path);

    let purge = |flags: &[&str]| {
        let mut args = vec!["purge", "--root", "fixture", "--json"];
        args.extend_from_slice(flags);
        serde_json::from_slice::<ManagedPurgeReport>(&fixture.success(&args).stdout).unwrap()
    };
    let preview = purge(&[]);
    assert_eq!(preview.mode, ManagedPurgeMode::Preview);
    assert_eq!(preview.folders.len(), 1, "{preview:#?}");
    assert_eq!(preview.folders[0].status, ManagedPurgeStatus::Eligible);
    assert_eq!(preview.folders[0].folder.as_ref(), Some(&to_purge));
    assert_eq!(preview.folders[0].receipt, purge_receipt);
    assert_eq!(preview.eligible_bytes, disposable.bytes());
    assert_eq!(preview.freed_bytes, 0);
    assert!(purge_receipt.is_file());
    disposable.assert_contents(&to_purge);

    let purged = purge(&["--yes"]);
    assert_eq!(purged.mode, ManagedPurgeMode::Delete);
    assert_eq!(purged.folders.len(), 1, "{purged:#?}");
    assert_eq!(purged.folders[0].status, ManagedPurgeStatus::Deleted);
    assert_eq!(purged.folders[0].receipt, purge_receipt);
    assert_eq!(purged.freed_bytes, disposable.bytes());
    assert_eq!(purged.trashed_bytes, 0);
    assert!(!purge_receipt.exists());
    assert!(!to_purge.exists());
    assert!(!disposable.path.exists());
    assert_eq!(fs::read_dir(to_purge.parent().unwrap()).unwrap().count(), 0);
    recoverable.assert_contents(&recoverable.path);
    busy.assert_contents(&busy.path);
}

#[test]
fn refuses_altered_expired_and_stale_config_plans() {
    let fixture = Fixture::new();
    let folder = fixture.root.join("keep-me");
    fs::create_dir(&folder).unwrap();
    let data = folder.join("data.txt");
    fs::write(&data, b"preserve me").unwrap();

    fixture.save_plan();
    fixture.edit_plan(|plan| plan["folders"][0]["verdict"] = "quarantine".into());
    fixture.assert_refused("altered");

    fixture.save_plan();
    fixture.edit_plan(|plan| {
        plan["created"] = "2001-02-03T03:05:06Z".into();
        plan["expires"] = "2001-02-03T04:05:06Z".into();
        plan.as_object_mut().unwrap().remove("integrity");
        plan.sort_all_objects();
        let body = serde_json::to_vec(plan).unwrap();
        plan["integrity"] = blake3::hash(&body).to_hex().to_string().into();
    });
    fixture.assert_refused("expired");

    fixture.save_plan();
    fixture.success(&["config", "add-never-touch", "another-folder"]);
    fixture.assert_refused("configuration changed");
    assert_eq!(fs::read(data).unwrap(), b"preserve me");
}

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
#[test]
fn rechecks_link_pin_process_and_identity_before_moving() {
    let fixture = Fixture::new();
    let linked = fixture.expired_folder("became-link");
    let pinned = fixture.expired_folder("became-pinned");
    let active = fixture.expired_folder("became-active");
    let replaced = fixture.expired_folder("became-replaced");
    fixture.save_plan();
    let plan: quickthorn_api::ManagedPlan =
        serde_json::from_slice(&fs::read(&fixture.plan).unwrap()).unwrap();
    assert_eq!(
        plan.folders.len(),
        fs::read_dir(&fixture.root).unwrap().count()
    );
    assert!(
        plan.folders
            .iter()
            .all(|folder| folder.verdict == quickthorn_api::ManagedVerdict::Quarantine),
        "{plan:#?}"
    );

    let base = fixture.root.parent().unwrap();
    let outside = base.join("outside-link-target");
    let prior = base.join("original-replaced-folder");
    fs::rename(&linked, &outside).unwrap();
    directory_link(&outside, &linked);
    fs::write(pinned.join(".keep"), b"keep for future work").unwrap();
    let _process = RunningProcess::in_folder(&active);
    fs::rename(&replaced, &prior).unwrap();
    fixture.expired_folder("became-replaced");

    let report = fixture.apply_json();
    let rows = report["folders"].as_array().unwrap();
    assert_eq!(rows.len(), plan.folders.len());
    for (folder, reason) in [
        (&linked, "link"),
        (&pinned, "Pinned"),
        (&active, "Running process"),
        (&replaced, "identity changed"),
    ] {
        let row = rows
            .iter()
            .find(|row| Path::new(row["path"].as_str().unwrap()).file_name() == folder.file_name())
            .unwrap();
        assert_eq!(row["status"], "skipped");
        assert!(
            row["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| { message.as_str().unwrap().contains(reason) }),
            "{row:#}"
        );
        assert_eq!(fs::read(folder.join("data.txt")).unwrap(), b"preserve me");
    }
    assert_eq!(fs::read(prior.join("data.txt")).unwrap(), b"preserve me");
    assert!(!fixture.root.join(".quickthorn-quarantine").exists());
}

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
#[test]
fn queue_quarantines_then_undoes_in_a_fresh_process() {
    let fixture = Fixture::new();
    let folder = fixture.expired_folder("completed-session");
    let expected_note = fs::read(folder.join(".quickthorn-lease.json")).unwrap();
    let expected_data = fs::read(folder.join("data.txt")).unwrap();
    let expected_bytes = (expected_note.len() + expected_data.len()) as u64;
    fixture.save_plan();

    let report = fixture.apply_json();
    assert_eq!(report["quarantinedBytes"], expected_bytes, "{report:#}");
    assert_eq!(report["freedBytes"], 0);
    let row = &report["folders"][0];
    assert_eq!(row["status"], "quarantined");
    let destination = PathBuf::from(row["destination"].as_str().unwrap());
    let receipt = PathBuf::from(row["receipt"].as_str().unwrap());
    let queue = report["queue"].as_str().unwrap();
    assert_eq!(destination.parent(), receipt.parent());
    assert!(destination.starts_with(fixture.root.join(".quickthorn-quarantine")));
    assert!(receipt.is_file());
    assert!(!folder.exists());
    assert_eq!(
        fs::read(destination.join("data.txt")).unwrap(),
        expected_data
    );
    assert_eq!(
        fs::read(destination.join(".quickthorn-lease.json")).unwrap(),
        expected_note
    );

    fixture.save_plan();
    let after_plan: quickthorn_api::ManagedPlan =
        serde_json::from_slice(&fs::read(&fixture.plan).unwrap()).unwrap();
    assert!(after_plan.folders.is_empty(), "{after_plan:#?}");

    let job = row["job"].as_u64().unwrap().to_string();
    let status = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["queue", "show", &job, "--queue", queue])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    assert!(String::from_utf8_lossy(&status.stdout).contains("state=Completed"));
    let undo = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["undo", "--queue", queue])
        .output()
        .unwrap();
    assert!(
        undo.status.success(),
        "{}",
        String::from_utf8_lossy(&undo.stderr)
    );
    assert!(!destination.exists());
    assert_eq!(fs::read(folder.join("data.txt")).unwrap(), expected_data);
    assert_eq!(
        fs::read(folder.join(".quickthorn-lease.json")).unwrap(),
        expected_note
    );
}

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
#[test]
fn restore_refuses_an_occupant_and_untrusted_receipt_then_returns_the_folder() {
    let fixture = Fixture::new();
    let original = fixture.expired_folder("restorable");
    let note = fs::read(original.join(".quickthorn-lease.json")).unwrap();
    let data = fs::read(original.join("data.txt")).unwrap();
    fixture.save_plan();
    let applied = fixture.apply_json();
    let row = &applied["folders"][0];
    assert_eq!(row["status"], "quarantined", "{applied:#}");
    let receipt = PathBuf::from(row["receipt"].as_str().unwrap());
    let stored = fs::read(&receipt).unwrap();
    let destination = PathBuf::from(row["destination"].as_str().unwrap());

    fs::create_dir(&original).unwrap();
    fs::write(original.join("occupant.txt"), b"keep the occupant").unwrap();
    let output = fixture
        .command()
        .arg("restore")
        .arg(&receipt)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("occupied") && error.contains("restorable"),
        "{error}"
    );
    assert_eq!(
        fs::read(original.join("occupant.txt")).unwrap(),
        b"keep the occupant"
    );
    assert_eq!(fs::read(destination.join("data.txt")).unwrap(), data);
    fs::remove_file(original.join("occupant.txt")).unwrap();
    fs::remove_dir(&original).unwrap();

    let elsewhere = fixture.root.parent().unwrap().join("outside");
    let mut altered: serde_json::Value = serde_json::from_slice(&stored).unwrap();
    altered["original"] = serde_json::to_value(&elsewhere).unwrap();
    fs::write(&receipt, serde_json::to_vec(&altered).unwrap()).unwrap();
    let output = fixture
        .command()
        .arg("restore")
        .arg(&receipt)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!elsewhere.exists());
    assert!(!original.exists());
    assert_eq!(fs::read(destination.join("data.txt")).unwrap(), data);
    fs::write(&receipt, stored).unwrap();

    let restored = fixture.success(&["restore", receipt.to_str().unwrap(), "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&restored.stdout).unwrap();
    assert_eq!(report["restored"], original.to_str().unwrap());
    assert!(report["receiptRemaining"].is_null());
    assert!(!receipt.exists());
    assert!(!destination.exists());
    assert_eq!(fs::read(original.join("data.txt")).unwrap(), data);
    assert_eq!(
        fs::read(original.join(".quickthorn-lease.json")).unwrap(),
        note
    );
}

#[test]
fn purge_previews_and_only_deletes_confirmed_eligible_complete_receipts() {
    let fixture = Fixture::new();
    fixture.expired_folder("eligible");
    fixture.expired_folder("edited");
    fixture.save_plan();
    let applied = fixture.apply_json();
    let folder = |name| {
        applied["folders"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["path"].as_str().unwrap().ends_with(name))
            .unwrap()
    };
    let eligible = folder("eligible");
    let edited = folder("edited");
    let eligible_path = Path::new(eligible["destination"].as_str().unwrap());
    let edited_path = Path::new(edited["destination"].as_str().unwrap());
    let eligible_receipt = Path::new(eligible["receipt"].as_str().unwrap());
    let edited_receipt = Path::new(edited["receipt"].as_str().unwrap());
    let purge = |options: &[&str]| {
        let mut args = vec!["purge", "--json"];
        args.extend_from_slice(options);
        serde_json::from_slice::<serde_json::Value>(&fixture.success(&args).stdout).unwrap()
    };
    let set = |days| fixture.success(&["config", "set", "root.fixture.quarantine_days", days]);

    // Both folders are protected by default. A positive duration protects
    // freshly quarantined folders even when permanent purge was confirmed.
    assert_eq!(purge(&["--yes"])["freedBytes"], 0);
    set("7");
    assert_eq!(purge(&["--yes"])["eligibleBytes"], 0);
    fixture.success(&[
        "config",
        "set",
        "root.fixture.quarantine_days",
        "0",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(purge(&[])["eligibleBytes"], 0);
    assert!(eligible_path.join("data.txt").is_file());
    assert!(edited_path.join("data.txt").is_file());

    // Editing the time disagrees with the verified directory date. Unknown,
    // malformed and pending siblings are not actions and must stay put.
    let date = edited_receipt.parent().unwrap();
    let unrelated = date.join("notes.receipt.json");
    let malformed = date.join("0000000000000000-malformed.receipt.json");
    let pending = date.join("0000000000000001-pending.pending.json");
    for path in [&unrelated, &malformed, &pending] {
        fs::write(path, b"keep this file").unwrap();
    }
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(edited_receipt).unwrap()).unwrap();
    metadata["quarantinedAt"] = "2020-06-07T08:09:10Z".into();
    fs::write(edited_receipt, serde_json::to_vec(&metadata).unwrap()).unwrap();
    set("0");

    let preview = purge(&[]);
    let bytes = preview["eligibleBytes"].as_u64().unwrap();
    assert!(bytes > 0, "{preview:#}");
    assert_eq!(preview["freedBytes"], 0);
    assert!(eligible_path.join("data.txt").is_file());
    assert!(eligible_receipt.is_file());

    let result = purge(&["--yes"]);
    assert_eq!(result["freedBytes"], bytes, "{result:#}");
    assert_eq!(result["trashedBytes"], 0);
    assert!(!eligible_path.exists());
    assert!(!eligible_receipt.exists());
    assert!(edited_path.join("data.txt").is_file());
    assert!(edited_receipt.is_file());
    for path in [&unrelated, &malformed, &pending] {
        assert_eq!(fs::read(path).unwrap(), b"keep this file");
    }
    set("unset");
    assert_eq!(purge(&[])["eligibleBytes"], 0);
}

#[test]
fn recovery_reconciles_pending_receipts_and_keeps_read_only_commands_read_only() {
    for stop_after_move in [false, true] {
        let fixture = Fixture::new();
        let original = fixture.expired_folder("recover-me");
        let payload = fs::read(original.join("data.txt")).unwrap();
        fixture.success(&["config", "set", "root.fixture.quarantine_days", "0"]);
        fixture.save_plan();
        let applied = fixture.apply_json();
        let row = &applied["folders"][0];
        assert_eq!(row["status"], "quarantined", "{applied:#}");
        let destination = PathBuf::from(row["destination"].as_str().unwrap());
        let final_receipt = PathBuf::from(row["receipt"].as_str().unwrap());
        let receipt_name = final_receipt.file_name().unwrap().to_str().unwrap();
        let pending =
            final_receipt.with_file_name(receipt_name.replace(".receipt.json", ".pending.json"));
        fs::rename(&final_receipt, &pending).unwrap();
        if !stop_after_move {
            fs::rename(&destination, &original).unwrap();
        }
        let location = if stop_after_move {
            &destination
        } else {
            &original
        };
        let other = if stop_after_move {
            &original
        } else {
            &destination
        };
        assert_eq!(fs::read(location.join("data.txt")).unwrap(), payload);
        assert!(!other.exists());
        let retained = fs::read(&pending).unwrap();

        fixture.success(&["plan", "--json"]);
        fixture.success(&["purge", "--json"]);
        let report = fixture.success(&["report", "--json"]);
        let report: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
        assert_eq!(fs::read(&pending).unwrap(), retained);
        assert!(!final_receipt.exists());
        assert_eq!(report["recovery"][0]["status"], "pending", "{report:#}");
        assert_eq!(
            report["recovery"][0]["location"],
            location.to_str().unwrap()
        );

        let response = fixture.success(&["recover", "--json"]);
        let recovery: serde_json::Value = serde_json::from_slice(&response.stdout).unwrap();
        let row = &recovery["entries"][0];
        assert_eq!(
            row["status"],
            if stop_after_move {
                "quarantined"
            } else {
                "returned"
            },
            "{recovery:#}"
        );
        assert_eq!(row["location"], location.to_str().unwrap());
        assert_eq!(
            row["receipt"],
            if stop_after_move {
                final_receipt.to_str().unwrap()
            } else {
                pending.to_str().unwrap()
            }
        );
        assert_eq!(fs::read(location.join("data.txt")).unwrap(), payload);
        assert!(!other.exists());
        assert!(!pending.exists());
        assert_eq!(final_receipt.is_file(), stop_after_move);

        let again = fixture.success(&["recover", "--json"]);
        let again: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
        assert_eq!(again["entries"].as_array().unwrap().len(), 0, "{again:#}");
    }
}

#[cfg(feature = "dev-fixtures")]
#[test]
fn recovery_restarts_a_real_apply_process_at_each_durable_boundary() {
    // Like crash_recovery.rs, abort the shipped CLI subprocess without unwinding.
    // These values select the durable intent, native rename and receipt boundaries.
    for (checkpoint, restart, after) in [
        ("intent-synced", "recover", false),
        ("before-rename", "apply", false),
        ("after-rename", "purge", true),
    ] {
        let fixture = Fixture::new();
        let original = fixture.expired_folder("restart-payload");
        let data = fs::read(original.join("data.txt")).unwrap();
        fixture.success(&["config", "set", "root.fixture.quarantine_days", "0"]);
        fixture.save_plan();
        let crashed = fixture
            .command()
            .current_dir(fixture.root.parent().unwrap())
            .env("QUICKTHORN_ABORT_MANAGED_APPLY_AT", checkpoint)
            .args(["apply", fixture.plan.to_str().unwrap(), "--json"])
            .output()
            .unwrap();
        assert!(!crashed.status.success(), "{checkpoint} did not abort");
        let mut pending = Vec::new();
        let base = fixture.root.join(".quickthorn-quarantine");
        for day in fs::read_dir(base)
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().is_dir())
        {
            for entry in fs::read_dir(day.path()).unwrap().flatten() {
                if entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".pending.json")
                {
                    pending.push(entry.path());
                }
            }
        }
        assert_eq!(
            pending.len(),
            1,
            "{checkpoint} must leave a durable pending intent"
        );
        let pending = &pending[0];
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(pending).unwrap()).unwrap();
        let destination = PathBuf::from(metadata["destination"].as_str().unwrap());
        let location = if after { &destination } else { &original };
        let other = if after { &original } else { &destination };
        let final_receipt = pending.with_file_name(
            pending
                .file_name()
                .unwrap()
                .to_string_lossy()
                .strip_suffix(".pending.json")
                .unwrap()
                .to_owned()
                + ".receipt.json",
        );
        assert_eq!(fs::read(location.join("data.txt")).unwrap(), data);
        assert!(!other.exists());
        assert!(!final_receipt.exists());

        let mut args = vec![restart, "--json"];
        match restart {
            "apply" => args.push(fixture.plan.to_str().unwrap()),
            "purge" => args.push("--yes"),
            _ => fs::remove_file(&fixture.plan).unwrap(),
        }
        let output = fixture.success(&args);
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let field = if restart == "recover" {
            "entries"
        } else {
            "recovery"
        };
        let entry = &report[field][0];
        assert_eq!(
            entry["status"],
            if after { "quarantined" } else { "returned" },
            "{report:#}"
        );
        assert_eq!(entry["location"], location.to_str().unwrap(), "{report:#}");
        assert_eq!(fs::read(location.join("data.txt")).unwrap(), data);
        assert!(!other.exists());
        assert!(!pending.exists());
        assert_eq!(final_receipt.is_file(), after);
        if after {
            assert_eq!(entry["receipt"], final_receipt.to_str().unwrap());
            assert_eq!(report["freedBytes"], 0);
        }
        let second = fixture.success(&["recover", "--json"]);
        let second: serde_json::Value = serde_json::from_slice(&second.stdout).unwrap();
        assert_eq!(second["entries"], serde_json::json!([]));
    }
}

#[test]
fn recovery_keeps_changed_ambiguous_and_forged_records_for_inspection() {
    let fixture = Fixture::new();
    let original = fixture.expired_folder("ambiguous");
    fixture.save_plan();
    let report = fixture.apply_json();
    let row = &report["folders"][0];
    let destination = PathBuf::from(row["destination"].as_str().unwrap());
    let receipt = PathBuf::from(row["receipt"].as_str().unwrap());
    let pending = receipt.with_file_name(
        receipt
            .file_name()
            .unwrap()
            .to_string_lossy()
            .strip_suffix(".receipt.json")
            .unwrap()
            .to_owned()
            + ".pending.json",
    );
    fs::rename(&receipt, &pending).unwrap();
    let recorded = fs::read(&pending).unwrap();
    let reject = |expected: &str| {
        let output = fixture
            .command()
            .args(["recover", "--json"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report["entries"][0]["status"], "needs-attention",
            "{report:#}"
        );
        assert!(
            report["entries"][0]["reason"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{report:#}"
        );
        assert!(!receipt.exists());
    };

    fs::create_dir(&original).unwrap();
    fs::write(original.join("occupant"), b"keep original occupant").unwrap();
    reject("occupied");
    assert_eq!(
        fs::read(original.join("occupant")).unwrap(),
        b"keep original occupant"
    );
    assert_eq!(
        fs::read(destination.join("data.txt")).unwrap(),
        b"preserve me"
    );
    assert_eq!(fs::read(&pending).unwrap(), recorded);
    fs::remove_file(original.join("occupant")).unwrap();
    fs::remove_dir(&original).unwrap();

    let preserved = destination.with_file_name("preserved");
    fs::rename(&destination, &preserved).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::write(destination.join("occupant"), b"keep quarantine occupant").unwrap();
    reject("identity");
    assert_eq!(
        fs::read(destination.join("occupant")).unwrap(),
        b"keep quarantine occupant"
    );
    assert_eq!(
        fs::read(preserved.join("data.txt")).unwrap(),
        b"preserve me"
    );
    assert_eq!(fs::read(&pending).unwrap(), recorded);
    fs::remove_file(destination.join("occupant")).unwrap();
    fs::remove_dir(&destination).unwrap();
    fs::rename(preserved, &destination).unwrap();

    let elsewhere = fixture.root.parent().unwrap().join("outside");
    let mut altered: serde_json::Value = serde_json::from_slice(&recorded).unwrap();
    altered["original"] = serde_json::to_value(&elsewhere).unwrap();
    let forged = serde_json::to_vec(&altered).unwrap();
    fs::write(&pending, &forged).unwrap();
    reject("disagree");
    assert!(!elsewhere.exists());
    assert_eq!(
        fs::read(destination.join("data.txt")).unwrap(),
        b"preserve me"
    );
    assert_eq!(fs::read(&pending).unwrap(), forged);
}

#[cfg(unix)]
#[test]
fn recovery_returns_a_parked_unix_folder_without_replacing_its_original_name() {
    let fixture = Fixture::new();
    let original = fixture.expired_folder("parked");
    fixture.save_plan();
    let report = fixture.apply_json();
    let row = &report["folders"][0];
    let destination = PathBuf::from(row["destination"].as_str().unwrap());
    let receipt = PathBuf::from(row["receipt"].as_str().unwrap());
    let metadata: serde_json::Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    let staging = PathBuf::from(metadata["staging"].as_str().unwrap());
    let pending = receipt.with_file_name(
        receipt
            .file_name()
            .unwrap()
            .to_string_lossy()
            .strip_suffix(".receipt.json")
            .unwrap()
            .to_owned()
            + ".pending.json",
    );
    fs::rename(&receipt, &pending).unwrap();
    fs::rename(&destination, &staging).unwrap();
    fs::create_dir(&original).unwrap();
    fs::write(original.join("occupant"), b"keep").unwrap();
    let blocked = fixture
        .command()
        .args(["recover", "--json"])
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert_eq!(fs::read(staging.join("data.txt")).unwrap(), b"preserve me");
    assert_eq!(fs::read(original.join("occupant")).unwrap(), b"keep");
    assert!(pending.is_file());
    fs::remove_file(original.join("occupant")).unwrap();
    fs::remove_dir(&original).unwrap();

    let returned = fixture.success(&["recover", "--json"]);
    let returned: serde_json::Value = serde_json::from_slice(&returned.stdout).unwrap();
    assert_eq!(returned["entries"][0]["status"], "returned", "{returned:#}");
    assert_eq!(
        returned["entries"][0]["location"],
        original.to_str().unwrap()
    );
    assert_eq!(fs::read(original.join("data.txt")).unwrap(), b"preserve me");
    assert!(!destination.exists());
    assert!(!staging.exists());
    assert!(!pending.exists());
}

#[cfg(any(windows, unix))]
#[test]
fn recovery_refuses_a_replaced_quarantine_route() {
    let fixture = Fixture::new();
    fixture.expired_folder("linked-route");
    fixture.save_plan();
    let report = fixture.apply_json();
    let row = &report["folders"][0];
    let destination = PathBuf::from(row["destination"].as_str().unwrap());
    let receipt = PathBuf::from(row["receipt"].as_str().unwrap());
    let pending = receipt.with_file_name(
        receipt
            .file_name()
            .unwrap()
            .to_string_lossy()
            .strip_suffix(".receipt.json")
            .unwrap()
            .to_owned()
            + ".pending.json",
    );
    fs::rename(&receipt, &pending).unwrap();
    let recorded = fs::read(&pending).unwrap();
    let base = fixture.root.join(".quickthorn-quarantine");
    let elsewhere = fixture.root.parent().unwrap().join("moved-quarantine");
    fs::rename(&base, &elsewhere).unwrap();
    directory_link(&elsewhere, &base);

    let response = fixture
        .command()
        .args(["recover", "--json"])
        .output()
        .unwrap();
    assert!(!response.status.success());
    let report: serde_json::Value = serde_json::from_slice(&response.stdout).unwrap();
    assert_eq!(
        report["entries"][0]["status"], "needs-attention",
        "{report:#}"
    );
    assert!(
        report["entries"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("link"),
        "{report:#}"
    );
    let inside = |path: &Path| elsewhere.join(path.strip_prefix(&base).unwrap());
    assert_eq!(fs::read(inside(&pending)).unwrap(), recorded);
    assert_eq!(
        fs::read(inside(&destination).join("data.txt")).unwrap(),
        b"preserve me"
    );
    assert!(!inside(&receipt).exists());
    #[cfg(windows)]
    fs::remove_dir(&base).unwrap();
    #[cfg(unix)]
    fs::remove_file(&base).unwrap();
}

#[test]
fn recovery_reports_the_final_receipt_when_the_requested_restore_fails() {
    let fixture = Fixture::new();
    fixture.expired_folder("recovered-on-error");
    fixture.save_plan();
    let applied = fixture.apply_json();
    let row = &applied["folders"][0];
    let destination = PathBuf::from(row["destination"].as_str().unwrap());
    let receipt = PathBuf::from(row["receipt"].as_str().unwrap());
    let pending = receipt.with_file_name(
        receipt
            .file_name()
            .unwrap()
            .to_string_lossy()
            .strip_suffix(".receipt.json")
            .unwrap()
            .to_owned()
            + ".pending.json",
    );
    fs::rename(&receipt, &pending).unwrap();
    let missing = receipt.with_file_name("0000000000000000-missing.receipt.json");
    let output = fixture
        .command()
        .arg("restore")
        .arg(missing)
        .arg("--json")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report["error"]
        .as_str()
        .unwrap()
        .contains("verify quarantine receipt"));
    assert_eq!(report["recovery"][0]["status"], "quarantined", "{report:#}");
    assert_eq!(report["recovery"][0]["receipt"], receipt.to_str().unwrap());
    assert_eq!(
        report["recovery"][0]["location"],
        destination.to_str().unwrap()
    );
    assert!(receipt.is_file());
    assert!(!pending.exists());
    assert_eq!(
        fs::read(destination.join("data.txt")).unwrap(),
        b"preserve me"
    );
}

#[cfg(windows)]
#[test]
fn queue_skips_a_new_open_file_even_with_delete_sharing() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let fixture = Fixture::new();
    let folder = fixture.expired_folder("now-open");
    let other = fixture.expired_folder("can-move");
    fixture.save_plan();
    let _reader = fs::OpenOptions::new()
        .read(true)
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        .share_mode(0x7)
        .open(folder.join("data.txt"))
        .unwrap();

    let report = fixture.apply_json();
    let opened = report["folders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["path"].as_str().unwrap().ends_with("now-open"))
        .unwrap();
    assert_eq!(opened["status"], "skipped", "{report:#}");
    assert!(
        opened["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| { message.as_str().unwrap().contains("in use") }),
        "{opened:#}"
    );
    assert_eq!(fs::read(folder.join("data.txt")).unwrap(), b"preserve me");
    assert!(!other.exists());
}
