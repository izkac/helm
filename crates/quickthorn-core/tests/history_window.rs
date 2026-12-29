//! History rows and windows through the query dispatcher.

#![allow(clippy::expect_used)]

use std::sync::Arc;

use quickthorn_api::{JobId, JobState, Query, QueryResult};
use quickthorn_core::{build_registry, default_keymap, handle_query, Workspace};
use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, Journal};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath, VfsError};
use serde_json::{json, Value};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("fixture path")
}

fn workspace(vfs: &Arc<FakeVfs>, engine: Arc<Engine>) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(vp("/"), vfs.clone());
    let mut ws = Workspace::new(mounts, vp("/src"), vp("/dst")).expect("workspace");
    ws.attach_engine(engine);
    ws
}

fn ask(ws: &mut Workspace, query: Query) -> QueryResult {
    handle_query(
        Some(ws),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        query,
    )
    .expect("query")
}

fn job(ws: &mut Workspace, id: JobId) -> Value {
    let QueryResult::Job(Some(info)) = ask(ws, Query::Job { job: id }) else {
        unreachable!("job query must return the submitted row")
    };
    serde_json::to_value(info).expect("job row serializes")
}

fn open_engine(vfs: &Arc<FakeVfs>, journal: &std::path::Path) -> Arc<Engine> {
    Arc::new(
        Engine::open(
            vfs.clone(),
            Journal::open(journal).expect("journal"),
            |_| {},
        )
        .expect("engine"),
    )
}

#[test]
fn job_row_shows_copy_paths_retry_coverage_links_and_legacy_refusal() {
    let names = ["first.txt", "second.txt", "third.txt"];
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    let sources: Vec<_> = names
        .iter()
        .map(|name| vp(&format!("/src/{name}")))
        .collect();
    for source in &sources {
        builder = builder.file(&source.display(), 1);
    }
    let vfs = Arc::new(builder.build());
    for source in &sources {
        vfs.schedule(
            FaultRule::fail(
                OpKind::Read,
                VfsError::Io {
                    message: "failed read".into(),
                },
            )
            .on_path(source),
        );
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let journal = dir.path().join("queue.jsonl");
    let engine = open_engine(&vfs, &journal);
    let mut ws = workspace(&vfs, engine.clone());
    let original = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: sources.clone(),
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("copy");
    assert_eq!(engine.wait(original), Some(JobState::CompletedWithErrors));
    let row = job(&mut ws, original);
    assert_eq!(row["failure_count"], names.len());
    assert_eq!(row["kind"], "copy");
    assert_eq!(
        row["source"],
        json!({ "path": sources[0].display(), "count": sources.len() })
    );
    assert_eq!(row["destination"], "/dst");
    assert_eq!(
        row["retry"],
        json!({"Available": {"covered": sources.len(), "total": names.len()}})
    );

    let mut spec = JobSpec::new(
        JobRequest::CreateFile {
            path: vp("/dst/retry.txt"),
        },
        ConflictPolicy::Fail,
    );
    spec.retry_of = Some(original);
    let retry = engine.submit(spec).expect("linked submission");
    assert_eq!(engine.wait(retry), Some(JobState::Completed));
    assert_eq!(job(&mut ws, original)["retried_as"], retry.get());
    let retry_row = job(&mut ws, retry);
    assert_eq!(retry_row["retry_of"], original.get());
    assert_eq!(retry_row["kind"], "new-folder");
    assert!(retry_row.get("destination").is_none());
    assert_eq!(
        retry_row["retry"],
        json!({"Unavailable": {"reason": "NothingToRetry"}})
    );
    drop(ws);
    drop(engine);

    let reopened = open_engine(&vfs, &journal);
    let mut ws = workspace(&vfs, reopened);
    assert_eq!(job(&mut ws, original)["retried_as"], retry.get());
    assert_eq!(job(&mut ws, retry)["retry_of"], original.get());
    drop(ws);

    let legacy: String = std::fs::read_to_string(&journal)
        .expect("read journal")
        .lines()
        .filter_map(|line| {
            let mut record: Value = serde_json::from_str(line).expect("JSONL");
            if record["Version"] == 12 || record.get("FailedItems").is_some() {
                return None;
            }
            if let Some(submitted) = record.get_mut("Submitted").and_then(Value::as_object_mut) {
                submitted.remove("retry_of");
            }
            Some(format!("{record}\n"))
        })
        .collect();
    std::fs::write(&journal, legacy).expect("create legacy journal");
    let reopened = open_engine(&vfs, &journal);
    let mut ws = workspace(&vfs, reopened);
    let row = job(&mut ws, original);
    assert_eq!(row["failure_count"], names.len());
    assert_eq!(
        row["retry"],
        json!({"Unavailable": {"reason": "DetailsUnavailable"}})
    );
}

fn window(ws: &mut Workspace, view: &str, offset: u64, len: u32, filter: Value) -> Value {
    let mut args = json!({"view": view, "offset": offset, "len": len});
    if !filter.is_null() {
        args["filter"] = filter;
    }
    let query = serde_json::from_value(json!({"QueueWindow": args})).expect("window query");
    let QueryResult::QueueWindow(page) = ask(ws, query) else {
        unreachable!("queue window query must return a page");
    };
    serde_json::to_value(page).expect("window serializes")
}

fn ids(window: &Value) -> Vec<u64> {
    window["jobs"]
        .as_array()
        .expect("jobs")
        .iter()
        .map(|job| job["id"].as_u64().expect("id"))
        .collect()
}

#[test]
fn history_filter_matches_failed_paths_and_keeps_counts_and_terminal_order() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/dst")
            .dir("/elsewhere")
            .file("/src/first.txt", 1)
            .file("/src/second-R\u{00e9}sum\u{00e9}.txt", 1)
            .file("/src/clean.txt", 1)
            .file("/src/other.txt", 1)
            .file("/dst/clean.txt", 1)
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Io {
                message: "failed read".into(),
            },
        )
        .on_path(&vp("/src/second-R\u{00e9}sum\u{00e9}.txt")),
    );
    let engine = Arc::new(Engine::new(vfs.clone(), |_| {}));
    let mut ws = workspace(&vfs, engine.clone());
    let copy = |sources: &[&str], destination: &str, policy| {
        engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: sources.iter().map(|path| vp(path)).collect(),
                    destination: vp(destination),
                },
                policy,
            ))
            .expect("copy")
    };
    let failed = copy(
        &["/src/first.txt", "/src/second-R\u{00e9}sum\u{00e9}.txt"],
        "/dst",
        ConflictPolicy::Fail,
    );
    assert_eq!(engine.wait(failed), Some(JobState::CompletedWithErrors));
    let skipped = copy(&["/src/clean.txt"], "/dst", ConflictPolicy::Skip);
    assert_eq!(engine.wait(skipped), Some(JobState::CompletedWithErrors));
    let unrelated = copy(&["/src/other.txt"], "/elsewhere", ConflictPolicy::Fail);
    assert_eq!(engine.wait(unrelated), Some(JobState::Completed));
    let created = engine
        .submit(JobSpec::new(
            JobRequest::Mkdir {
                path: vp("/dst/created"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("mkdir");
    assert_eq!(engine.wait(created), Some(JobState::Completed));
    let cancelled = copy(&["/src/clean.txt"], "/dst", ConflictPolicy::Ask);
    assert_eq!(engine.wait(cancelled), Some(JobState::AwaitingDecision));
    engine.cancel(cancelled).expect("cancel");
    assert_eq!(engine.wait(cancelled), Some(JobState::Cancelled));
    let active = copy(&["/src/clean.txt"], "/dst", ConflictPolicy::Ask);
    assert_eq!(engine.wait(active), Some(JobState::AwaitingDecision));

    let all = window(&mut ws, "History", 0, 10, Value::Null);
    let expected = [cancelled, created, unrelated, skipped, failed].map(JobId::get);
    assert_eq!(ids(&all), expected);
    assert_eq!(all["total"], expected.len());
    assert_eq!(
        ids(&window(&mut ws, "History", 1, 2, Value::Null)),
        expected[1..3]
    );
    assert_eq!(all, window(&mut ws, "History", 0, 10, json!({})));

    let matching = [cancelled, skipped, failed].map(JobId::get);
    let page = window(
        &mut ws,
        "History",
        0,
        2,
        json!({"kinds": ["copy"], "path": "/DST"}),
    );
    assert_eq!(ids(&page), matching[..2]);
    assert_eq!(page["total"], matching.len());
    let problems = [failed.get()];
    let completed = [skipped.get()];
    let cancelled = [cancelled.get()];
    let counts = json!({
        "problems": problems.len(),
        "completed": completed.len(),
        "cancelled": cancelled.len(),
    });
    assert_eq!(page["counts"], counts);
    for (status, expected) in [
        ("Problems", problems),
        ("Completed", completed),
        ("Cancelled", cancelled),
    ] {
        let page = window(
            &mut ws,
            "History",
            0,
            10,
            json!({
                "status": status, "kinds": ["copy"], "path": "/DST",
            }),
        );
        assert_eq!(ids(&page), expected);
        assert_eq!(page["total"], expected.len());
        assert_eq!(page["counts"], counts);
    }
    for path in [
        "/SRC/FIRST",
        "/SRC/SECOND-R\u{00c9}SUM\u{00c9}",
        "/DST/SECOND-R\u{00c9}SUM\u{00c9}",
    ] {
        let page = window(&mut ws, "History", 0, 10, json!({"path": path}));
        assert_eq!(ids(&page), [failed.get()]);
        assert_eq!(
            page["counts"],
            json!({"problems": problems.len(), "completed": 0, "cancelled": 0})
        );
    }
    let page = window(
        &mut ws,
        "Active",
        0,
        10,
        json!({
            "status": "Cancelled", "kinds": ["move"], "path": "no match",
        }),
    );
    assert_eq!(ids(&page), [active.get()]);
    assert!(page.get("counts").is_none());
    assert_eq!(
        page["jobs"][0]["retry"],
        json!({"Unavailable": {"reason": "NotFinished"}})
    );
    engine.cancel(active).expect("cancel active fixture");
    assert_eq!(engine.wait(active), Some(JobState::Cancelled));
}
