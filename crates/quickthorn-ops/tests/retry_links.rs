//! Durable links between an original job and its retries.

#![allow(clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;

use quickthorn_api::JobId;
use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::VPath;
use serde_json::Value;

fn open_engine(path: &Path) -> Engine {
    Engine::open(
        Arc::new(FakeVfs::builder().build()),
        Journal::open(path).expect("open journal"),
        |_| {},
    )
    .expect("open engine")
}

fn submit(engine: &Engine, path: &str, retry_of: Option<JobId>) -> JobId {
    let mut spec = JobSpec::new(
        JobRequest::CreateFile {
            path: VPath::parse(path).expect("test path"),
        },
        ConflictPolicy::Fail,
    );
    spec.retry_of = retry_of;
    let id = engine.submit(spec).expect("submit create file");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    id
}

fn records(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .expect("read journal")
        .lines()
        .map(|line| serde_json::from_str(line).expect("journal record"))
        .collect()
}

#[test]
fn compaction_retains_retry_links_and_format_declaration() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let engine = open_engine(&path);
    let original = submit(&engine, "/original.txt", None);
    let unlinked = records(&path);
    assert!(unlinked
        .iter()
        .all(|record| record["Submitted"].get("retry_of").is_none()));
    let retry = submit(&engine, "/retry.txt", Some(original));
    drop(engine);

    let linked = records(&path);
    let submission = linked
        .iter()
        .position(|record| record["Submitted"]["job"] == retry.get())
        .expect("retry submission");
    assert_eq!(linked[submission]["Submitted"]["retry_of"], original.get());
    // The original job's outcome summary already moved the journal to 13.
    let declared: Vec<_> = linked[..submission]
        .iter()
        .filter_map(|record| record["Version"].as_u64())
        .collect();
    assert_eq!(declared, [3, 13]);

    let undeclared_path = dir.path().join("undeclared.jsonl");
    let undeclared = format!("{{\"Version\":11}}\n{}\n", linked[submission]);
    std::fs::write(&undeclared_path, undeclared).expect("write undeclared fixture");
    let error = Journal::open(&undeclared_path).expect_err("retry link needs format 12");
    assert!(
        error
            .to_string()
            .contains("retry link before format 12 transition"),
        "{error}"
    );

    let mut journal = Journal::open(&path).expect("open linked journal");
    assert!(journal.compact().expect("compact journal"));
    drop(journal);

    let compacted = records(&path);
    let retired_retry = compacted
        .iter()
        .find(|record| record["Retired"]["job"] == retry.get())
        .expect("retired retry");
    assert_eq!(retired_retry["Retired"]["retry_of"], original.get());
    // Both completed jobs have undo history, so compaction keeps stack semantics.
    assert_eq!(compacted[0]["Version"], 15);

    let reopened = open_engine(&path);
    assert_eq!(reopened.job(retry).expect("retry").retry_of, Some(original));
    assert_eq!(
        reopened.job(original).expect("original").retried_as,
        Some(retry)
    );

    // A newer retained job keeps the next id above the dismissed retry, so
    // compaction needs neither the retry link nor a dismissal marker.
    let latest = submit(&reopened, "/latest.txt", None);
    reopened.dismiss_history_job(retry).expect("dismiss retry");
    drop(reopened);
    let mut journal = Journal::open(&path).expect("open without retry");
    journal.compact().expect("compact after dismissal");
    let compacted = records(&path);
    assert!(compacted
        .iter()
        .any(|record| record["Retired"]["job"] == latest.get()));
    assert!(compacted
        .iter()
        .all(|record| record.get("HistoryDismissed").is_none()
            && record["Retired"].get("retry_of").is_none()));
    assert_eq!(compacted[0]["Version"], 15);
}

#[test]
fn newest_held_retry_wins_after_reopen_and_dismissal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let engine = open_engine(&path);
    let original = submit(&engine, "/original.txt", None);
    let retry_spec = |path| {
        let mut spec = JobSpec::new(
            JobRequest::Mkdir {
                path: VPath::parse(path).expect("test path"),
            },
            ConflictPolicy::Fail,
        );
        spec.retry_of = Some(original);
        spec
    };
    let first = engine
        .prepare_deferred_submission(retry_spec("/first"))
        .expect("reserve the first retry id");
    let second_retry = engine
        .submit_deferred(retry_spec("/second"))
        .expect("submit second retry first");
    assert_eq!(engine.wait(second_retry), Some(JobState::Completed));
    let first_retry = engine
        .submit_prepared_deferred(first)
        .expect("submit first retry second");
    assert_eq!(engine.wait(first_retry), Some(JobState::Completed));
    assert!(first_retry < second_retry);
    assert_eq!(
        engine.job(original).expect("original").retried_as,
        Some(second_retry)
    );
    drop(engine);

    let engine = open_engine(&path);
    assert_eq!(
        engine.job(second_retry).expect("retry").retry_of,
        Some(original)
    );
    assert_eq!(
        engine.job(original).expect("original").retried_as,
        Some(second_retry)
    );
    engine
        .dismiss_history_job(second_retry)
        .expect("dismiss second retry");
    assert_eq!(
        engine.job(original).expect("original").retried_as,
        Some(first_retry)
    );
    engine
        .dismiss_history_job(first_retry)
        .expect("dismiss first retry");
    assert_eq!(engine.job(original).expect("original").retried_as, None);
    drop(engine);

    let engine = open_engine(&path);
    assert_eq!(engine.job(original).expect("original").retried_as, None);
}

#[test]
fn retry_still_records_id_of_dismissed_original() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let engine = open_engine(&path);
    let original = submit(&engine, "/original.txt", None);
    let retry = submit(&engine, "/retry.txt", Some(original));
    engine
        .dismiss_history_job(original)
        .expect("dismiss original");
    assert!(engine.job(original).is_none());
    assert_eq!(engine.job(retry).expect("retry").retry_of, Some(original));
    drop(engine);

    let engine = open_engine(&path);
    assert!(engine.job(original).is_none());
    assert_eq!(engine.job(retry).expect("retry").retry_of, Some(original));
}
