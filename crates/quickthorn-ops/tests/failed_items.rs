//! Durable failure details, from terminal settlement through recovery.

#![allow(clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;

use quickthorn_api::JobId;
use quickthorn_ops::{
    ConflictPolicy, Engine, ErrorPolicy, FailureDetails, JobRequest, JobSpec, JobState, Journal,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError};
use serde_json::{json, Value};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("test path")
}

fn open_engine(vfs: FakeVfs, path: &Path) -> Engine {
    Engine::open(
        Arc::new(vfs),
        Journal::open(path).expect("open journal"),
        |_| {},
    )
    .expect("open engine")
}

fn records(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .expect("read journal")
        .lines()
        .map(|line| serde_json::from_str(line).expect("journal record"))
        .collect()
}

fn failed_items(records: &[Value], id: JobId) -> &Value {
    let markers: Vec<_> = records
        .iter()
        .enumerate()
        .filter_map(|(index, line)| line.get("FailedItems").map(|body| (index, body)))
        .collect();
    assert_eq!(markers.len(), 1, "one failed-items record for the job");
    let (index, body) = markers[0];
    assert_eq!(body["version"], 2);
    assert_eq!(body["job"], id.get());
    let versions: Vec<_> = records
        .iter()
        .enumerate()
        .filter(|(_, line)| line["Version"] == 18)
        .map(|(index, _)| index)
        .collect();
    assert_eq!(versions.len(), 1, "one format 18 declaration");
    assert!(versions[0] < index);
    assert!(records[index + 1..]
        .iter()
        .any(|line| line["Terminal"]["job"] == id.get()));
    body
}

fn failing_copy(path: &Path) -> (Engine, JobId, [&'static str; 3]) {
    let names = ["alpha.txt", "bravo.txt", "charlie.txt"];
    let mut builder = FakeVfs::builder().dir("/dst").dir("/src");
    let sources: Vec<_> = names
        .iter()
        .map(|name| vp(&format!("/src/{name}")))
        .collect();
    for source in &sources {
        builder = builder.file(&source.display(), 1);
    }
    let vfs = builder.build();
    for (name, source) in names.iter().zip(&sources) {
        vfs.schedule(
            FaultRule::fail(
                OpKind::Read,
                VfsError::Io {
                    message: format!("{name} cannot be read"),
                },
            )
            .on_path(source),
        );
    }
    let engine = open_engine(vfs, path);
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Copy {
                    sources,
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Continue),
        )
        .expect("submit copy");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    (engine, id, names)
}

#[test]
fn failing_copy_records_exact_pairs_and_job_error_reasons_before_terminal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let (engine, id, names) = failing_copy(&path);
    let live = engine.failures(id, 0, names.len() as u32).expect("errors");
    assert_eq!(live.total, names.len() as u64);

    let written = records(&path);
    let body = failed_items(&written, id);
    assert_eq!(body["total"], names.len());
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), names.len());
    for ((item, name), failure) in items.iter().zip(names).zip(live.failures) {
        assert_eq!(item["source"]["segments"], json!(["src", name]));
        assert_eq!(item["target"]["segments"], json!(["dst", name]));
        assert_eq!(item["reason"], failure.error.to_string());
    }

    drop(engine);
    drop(Journal::open(&path).expect("current reader opens format 18"));
    assert_eq!(records(&path), written, "reader keeps the complete journal");

    let without_declaration: String = written
        .iter()
        .filter(|line| line["Version"] != 18)
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&path, without_declaration).expect("remove the format declaration");
    let error = Journal::open(&path).expect_err("undeclared failed items must be refused");
    assert!(error.to_string().contains("format 18"), "{error}");
}

const FAILED_ITEMS_CHILD: &str = "QUICKTHORN_FAILED_ITEMS_CHILD_PATH";

#[test]
#[ignore = "spawned and killed by the parent test"]
fn failed_items_child() {
    let Some(path) = std::env::var_os(FAILED_ITEMS_CHILD) else {
        return;
    };
    let path = Path::new(&path);
    let (engine, id, names) = failing_copy(path);
    let rows = error_rows(&engine, id, names.len() as u32);
    let temp = path.with_extension("tmp");
    std::fs::write(
        &temp,
        serde_json::to_vec(&(id, rows)).expect("encode live rows"),
    )
    .expect("write live rows");
    std::fs::rename(temp, path.with_extension("ready")).expect("publish live rows");
    loop {
        std::thread::park();
    }
}

fn error_rows(engine: &Engine, id: JobId, len: u32) -> Vec<(String, String)> {
    engine
        .failures(id, 0, len)
        .expect("job errors")
        .failures
        .into_iter()
        .map(|failure| (failure.path, failure.error.to_string()))
        .collect()
}

#[test]
fn killed_engine_recovers_exact_failure_rows() {
    use std::process::Command;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let ready = path.with_extension("ready");
    let mut child = Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", "failed_items::failed_items_child", "--ignored"])
        .env(FAILED_ITEMS_CHILD, &path)
        .spawn()
        .expect("start child engine");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.exists() && Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let killed = child.kill();
    let status = child.wait().expect("reap child");
    killed.expect("kill the live child engine");
    assert!(!status.success());
    let (id, expected): (JobId, Vec<(String, String)>) = serde_json::from_slice(
        &std::fs::read(ready).expect("child published the live failure list"),
    )
    .expect("decode live failure rows");
    assert!(!expected.is_empty());
    let len = expected.len() as u32;

    let reopened = open_engine(FakeVfs::builder().build(), &path);
    assert_eq!(reopened.failure_details(id), Some(FailureDetails::Recorded));
    assert_eq!(error_rows(&reopened, id, len), expected);
}

#[test]
fn compaction_keeps_failure_rows_for_retained_jobs_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let (engine, id, names) = failing_copy(&path);
    let len = names.len() as u32;
    let expected = error_rows(&engine, id, len);
    drop(engine);

    let mut journal = Journal::open(&path).expect("open journal for compaction");
    assert!(journal.compact().expect("compact"));
    drop(journal);
    let compacted = records(&path);
    assert!(compacted
        .iter()
        .any(|line| line["Retired"]["job"] == id.get()));
    assert!(compacted
        .iter()
        .any(|line| line["FailedItems"]["job"] == id.get()));
    let reopened = open_engine(FakeVfs::builder().build(), &path);
    assert_eq!(reopened.failure_details(id), Some(FailureDetails::Recorded));
    assert_eq!(error_rows(&reopened, id, len), expected);
    reopened
        .dismiss_history_job(id)
        .expect("dismiss retired job");
    drop(reopened);

    let mut journal = Journal::open(&path).expect("open journal after dismissal");
    // Open may already have compacted the dismissal record.
    journal.compact().expect("compact after dismissal");
    let compacted = records(&path);
    assert!(compacted
        .iter()
        .all(|line| line.get("FailedItems").is_none()));
    assert!(compacted
        .iter()
        .any(|line| line["HistoryDismissed"]["jobs"] == json!([id.get()])));
    // Format 18 activates stack semantics. Even after dismissal the
    // reader must preserve the format 15 floor (UndoReplay::compacted_into).
    assert_eq!(compacted[0]["Version"], 15);
}

#[test]
fn format_12_rows_have_no_elevation_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let (engine, id, names) = failing_copy(&path);
    drop(engine);
    let mut legacy = records(&path);
    legacy.retain(|record| record.get("Redo").is_none());
    for record in &mut legacy {
        if let Some(fields) = record.get_mut("Terminal").and_then(Value::as_object_mut) {
            for name in [
                "elapsed_ms",
                "files_succeeded",
                "files_skipped",
                "files_failed",
            ] {
                fields.remove(name);
            }
        }
        if record["Version"] == 18 {
            record["Version"] = json!(12);
        }
        if let Some(body) = record.get_mut("FailedItems") {
            body["version"] = json!(1);
            for item in body["items"].as_array_mut().unwrap() {
                item.as_object_mut().unwrap().remove("evidence");
            }
        }
    }
    std::fs::write(
        &path,
        legacy
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>(),
    )
    .unwrap();
    let reopened = open_engine(FakeVfs::builder().build(), &path);
    let rows = reopened.failures(id, 0, 10).unwrap().failures;
    assert_eq!(rows.len(), names.len());
    assert!(rows.iter().all(|failure| failure.evidence.is_none()));
}

#[test]
fn legacy_journal_keeps_the_failure_count_without_inventing_rows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let (engine, id, names) = failing_copy(&path);
    drop(engine);
    let legacy: String = records(&path)
        .iter()
        .filter(|line| line.get("FailedItems").is_none())
        .map(|line| {
            if line["Version"] == 18 {
                format!("{}\n", json!({"Version":15}))
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    std::fs::write(&path, legacy).expect("write legacy fixture");

    let reopened = open_engine(FakeVfs::builder().build(), &path);
    assert_eq!(
        reopened.failure_details(id),
        Some(FailureDetails::Unavailable)
    );
    let window = reopened
        .failures(id, 0, names.len() as u32)
        .expect("legacy job");
    assert_eq!(window.total, names.len() as u64);
    assert!(
        window.failures.is_empty(),
        "legacy records have no rows to list"
    );
}

#[test]
fn failing_delete_records_first_thousand_and_counts_every_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let mut builder = FakeVfs::builder().dir("/src");
    let names: Vec<_> = (0..5_000).map(|i| format!("file-{i:04}")).collect();
    let targets: Vec<_> = names
        .iter()
        .map(|name| {
            let path = format!("/src/{name}");
            vp(&path)
        })
        .collect();
    for target in &targets {
        builder = builder.file(&target.display(), 1);
    }
    let vfs = builder.build();
    vfs.schedule(FaultRule::fail(
        OpKind::Delete,
        VfsError::Io {
            message: "delete denied".to_owned(),
        },
    ));

    let engine = open_engine(vfs, &path);
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Delete {
                    targets,
                    recursive: false,
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Continue),
        )
        .expect("submit delete");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let written = records(&path);
    let body = failed_items(&written, id);
    assert_eq!(body["total"], names.len());
    let expected = &names[..names.len().min(1_000)];
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), expected.len());
    for (item, name) in items.iter().zip(expected) {
        assert!(item["source"].is_null());
        assert_eq!(item["target"]["segments"], json!(["src", name]));
    }

    let live = engine
        .failures(id, 0, names.len() as u32)
        .expect("live job");
    assert_eq!(live.total, names.len() as u64);
    assert_eq!(live.failures.len(), expected.len());
    let live_rows = error_rows(&engine, id, names.len() as u32);

    drop(engine);
    let reopened = open_engine(FakeVfs::builder().build(), &path);
    assert_eq!(error_rows(&reopened, id, names.len() as u32), live_rows);
    let window = reopened
        .failures(id, 0, names.len() as u32)
        .expect("recovered job");
    assert_eq!(window.total, names.len() as u64);
    assert_eq!(window.failures.len(), expected.len());
    let past_recorded = reopened
        .failures(id, expected.len() as u64 + 1, 10)
        .expect("page past the last recorded failure");
    assert_eq!(past_recorded.total, names.len() as u64);
    assert!(past_recorded.failures.is_empty());
}

#[test]
fn successful_job_keeps_the_existing_journal_format() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let engine = open_engine(FakeVfs::builder().build(), &path);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: vp("/created.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit create");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let after = records(&path);
    let versions = |lines: &[Value]| {
        lines
            .iter()
            .filter_map(|line| line["Version"].as_u64())
            .collect::<Vec<_>>()
    };
    assert!(
        !versions(&after).contains(&12) && !versions(&after).contains(&18),
        "successful job writes no format 18 transition"
    );
    assert!(after.iter().all(|line| line.get("FailedItems").is_none()));
}

#[cfg(any(unix, windows))]
#[test]
fn aborting_an_asked_failure_records_the_native_source_name() {
    #[cfg(unix)]
    let raw = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'a', 0xff])
    };
    #[cfg(windows)]
    let raw = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[u16::from(b'a'), 0xd800])
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let vfs = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .file_named("/src", raw.clone(), 1)
        .build();
    let mut source = vp("/src");
    source.push(quickthorn_vfs::VfsName::from(raw));
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Io {
                message: "cannot read native name".to_owned(),
            },
        )
        .on_path(&source),
    );
    let engine = open_engine(vfs, &path);
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::CopyTo {
                    source,
                    target: vp("/dst/target.txt"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .expect("submit copy");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Abort, None)
        .expect("abort");
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));

    let written = records(&path);
    let planned = written
        .iter()
        .find_map(|line| line.get("Item"))
        .expect("planned transfer");
    assert!(planned["source"]["native_segments"].is_array());
    let saved = failed_items(&written, id);
    assert_eq!(saved["items"][0]["source"], planned["source"]);
    assert_eq!(saved["items"][0]["target"], planned["target"]);
    let details = written
        .iter()
        .position(|line| line.get("FailedItems").is_some());
    let abort = written
        .iter()
        .position(|line| line["FailureResolved"]["job"] == id.get());
    assert!(details.expect("failed items") < abort.expect("abort answer"));
}
