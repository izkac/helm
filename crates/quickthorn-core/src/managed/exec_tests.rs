use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use chrono::{Duration, Utc};
use quickthorn_api::{
    ManagedCheck, ManagedCheckStatus, ManagedReportQuery, ManagedRootMode, ManagedVerdict,
};
use quickthorn_platform::managed_exec::{ExecOutcome, ExecRequest, ManagedExecRunner, Supervision};
use quickthorn_platform::process_probe::{ProcessProbe, ProcessProbeError, ProcessSnapshot};

use super::config::{LOCAL, PORTABLE};
use super::exec::ExecOptions;
use super::lease;
use super::ManagedStore;

struct FakeRunner {
    outcome: Mutex<Option<io::Result<ExecOutcome>>>,
    captured: Mutex<Option<CapturedRequest>>,
}

struct CapturedRequest {
    program: OsString,
    args: Vec<OsString>,
    env: BTreeMap<String, String>,
    session_dir: PathBuf,
}

impl FakeRunner {
    fn returning(outcome: io::Result<ExecOutcome>) -> Self {
        Self {
            outcome: Mutex::new(Some(outcome)),
            captured: Mutex::new(None),
        }
    }

    fn captured(&self) -> CapturedRequest {
        self.captured
            .lock()
            .unwrap()
            .take()
            .expect("runner should have been invoked")
    }
}

impl ManagedExecRunner for FakeRunner {
    fn run(&self, request: &ExecRequest<'_>) -> io::Result<ExecOutcome> {
        *self.captured.lock().unwrap() = Some(CapturedRequest {
            program: request.program.to_os_string(),
            args: request.args.to_vec(),
            env: request.env.clone(),
            session_dir: request.session_dir.to_path_buf(),
        });
        self.outcome
            .lock()
            .unwrap()
            .take()
            .expect("fake runner outcome")
    }
}

struct EmptyProbe;

impl ProcessProbe for EmptyProbe {
    fn snapshot(&self) -> Result<ProcessSnapshot, ProcessProbeError> {
        Ok(ProcessSnapshot::default())
    }
}

fn setup_store() -> (tempfile::TempDir, ManagedStore, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("cfg");
    let run_root = dir.path().join("run");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&run_root).unwrap();
    let run_str = run_root.to_string_lossy().replace('\\', "\\\\");
    fs::write(
        cfg.join(PORTABLE),
        format!(
            "version = 1\n\
             [sessions]\n\
             root = \"run\"\n\
             [[root]]\n\
             id = \"run\"\n\
             mode = \"{}\"\n",
            match ManagedRootMode::Allocate {
                ManagedRootMode::Allocate => "allocate",
                ManagedRootMode::Observe => "observe",
            }
        ),
    )
    .unwrap();
    fs::write(
        cfg.join(LOCAL),
        format!("version = 1\n[paths]\nrun = \"{run_str}\"\n"),
    )
    .unwrap();
    (dir, ManagedStore::at(cfg), run_root)
}

#[test]
fn exec_allocates_session_passes_env_and_records_ended_and_exit_code() {
    let (_tmp, store, _root) = setup_store();
    let runner = FakeRunner::returning(Ok(ExecOutcome {
        exit_code: 3,
        supervision: Supervision::Confirmed,
    }));
    let argv = vec![
        OsString::from("my-tool"),
        OsString::from("--flag"),
        OsString::from("a & b | c"),
    ];
    let result = store
        .exec_with_runner(
            ExecOptions {
                kind: None,
                repo: None,
                producer: Some("unit-test"),
                why: Some("check exit code"),
                cwd: None,
            },
            &argv,
            &runner,
        )
        .expect("exec succeeds");

    assert_eq!(result.exit_code, 3);
    assert!(result.supervision_lost.is_none());

    let captured = runner.captured();
    assert_eq!(captured.program, OsString::from("my-tool"));
    assert_eq!(
        captured.args,
        vec![OsString::from("--flag"), OsString::from("a & b | c")]
    );
    assert_eq!(captured.session_dir, result.path);
    assert_eq!(
        captured
            .env
            .get("QUICKTHORN_SESSION_ID")
            .map(String::as_str),
        Some(result.session.as_str())
    );
    assert_eq!(
        captured.env.get("TMP").map(String::as_str),
        Some(result.path.to_str().unwrap())
    );

    let recorded = lease::read_disk(&result.path.join(lease::FILE_NAME))
        .unwrap()
        .expect("lease written");
    assert!(recorded.ended.is_some(), "ended timestamp must be recorded");
    assert_eq!(recorded.exit_code, Some(3));
    assert!(recorded.supervision_lost.is_none());
    assert_eq!(recorded.producer, "unit-test");
    assert_eq!(recorded.reason.as_deref(), Some("check exit code"));
}

#[test]
fn exec_rejects_empty_argv_without_creating_session() {
    let (_tmp, store, root) = setup_store();
    let runner = FakeRunner::returning(Ok(ExecOutcome {
        exit_code: 0,
        supervision: Supervision::Confirmed,
    }));
    let err = store
        .exec_with_runner(ExecOptions::default(), &[], &runner)
        .unwrap_err();
    assert!(err.to_string().contains("missing command"));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}

#[test]
fn exec_closes_session_when_spawn_fails() {
    let (_tmp, store, root) = setup_store();
    let runner = FakeRunner::returning(Err(io::Error::new(
        io::ErrorKind::NotFound,
        "program missing",
    )));
    let err = store
        .exec_with_runner(
            ExecOptions::default(),
            &[OsString::from("no-such-binary")],
            &runner,
        )
        .unwrap_err();
    assert!(err.to_string().contains("program missing"));
    let entries: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(entries.len(), 1);
    let recorded = lease::read_disk(&entries[0].join(lease::FILE_NAME))
        .unwrap()
        .expect("lease present");
    assert!(
        recorded.ended.is_some(),
        "failed spawn must close the allocated session"
    );
}

#[test]
fn exec_breakaway_keeps_lease_open_reports_supervision_lost_and_blocks_plan() {
    let (_tmp, store, _root) = setup_store();
    let runner = FakeRunner::returning(Ok(ExecOutcome {
        exit_code: 0,
        supervision: Supervision::Lost(
            "child process(es) 4242 escaped the job object and remained running".into(),
        ),
    }));
    let result = store
        .exec_with_runner(
            ExecOptions::default(),
            &[OsString::from("escaper")],
            &runner,
        )
        .expect("exec returns outcome even on breakaway");

    assert_eq!(result.exit_code, 0);
    assert!(result
        .supervision_lost
        .as_deref()
        .is_some_and(|r| r.contains("escaped the job object")));

    let lease_path = result.path.join(lease::FILE_NAME);
    let recorded = lease::read_disk(&lease_path).unwrap().expect("lease");
    assert!(
        recorded.ended.is_none(),
        "breakaway session must have no ended timestamp"
    );
    assert_eq!(recorded.exit_code, Some(0));
    assert!(recorded
        .supervision_lost
        .as_deref()
        .is_some_and(|r| r.contains("4242")));

    // Report must mention that supervision was lost and session is open.
    let report = store
        .report(ManagedReportQuery { root: None })
        .expect("report");
    let folder = &report.roots[0].folders[0];
    assert!(folder.ended.is_none());
    assert!(
        folder
            .reasons
            .iter()
            .any(|r| r.contains("Supervision was lost") && r.contains("4242")),
        "report reasons must say supervision was lost, got {:?}",
        folder.reasons
    );

    // Backdate created so retention would otherwise have expired, and verify
    // plan STILL keeps the folder because supervision was lost.
    let mut raw: serde_json::Value =
        serde_json::from_slice(&fs::read(&lease_path).unwrap()).unwrap();
    let old = (Utc::now() - Duration::days(10)).to_rfc3339();
    raw["created"] = serde_json::Value::String(old);
    fs::write(&lease_path, serde_json::to_vec(&raw).unwrap()).unwrap();

    let plan = store
        .plan_with_process_probe(None, None, &EmptyProbe)
        .expect("plan");
    let planned = &plan.folders[0];
    assert_eq!(planned.verdict, ManagedVerdict::Keep);
    assert_eq!(
        planned.checks.get(&ManagedCheck::InUse),
        Some(&ManagedCheckStatus::Failed)
    );
    assert!(
        planned
            .reasons
            .iter()
            .any(|r| r.contains("Supervision was lost")),
        "plan reasons must cite supervision loss, got {:?}",
        planned.reasons
    );
}
