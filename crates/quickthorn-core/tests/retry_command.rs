//! Retry dispatch as seen by a frontend or headless client.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{
    ApiErrorKind, Command, JobId, Query, QueryResult, RetryOutcome, RetryRefusal,
};
use quickthorn_core::{build_registry, default_keymap, handle_command, handle_query, Workspace};
use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{DeleteMode, MountTable, VPath, VfsProvider};
use serde_json::json;

fn vp(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}

#[test]
fn retry_dispatch_returns_typed_wire_outcomes_and_catalogue_executes() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", b"from original")
            .file_with_content("/target", b"collision")
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(vp("/"), vfs.clone());
    let mut ws = Workspace::new(mounts, vp("/"), vp("/")).unwrap();
    let registry = build_registry().unwrap();
    let unknown = JobId::new(999);
    let command = Command::RetryFailed {
        job: unknown,
        dry_run: false,
    };
    assert_eq!(
        handle_command(&mut ws, &registry, command.clone())
            .unwrap_err()
            .kind,
        ApiErrorKind::NoEngine,
    );
    let dir = tempfile::tempdir().unwrap();
    let engine = Arc::new(
        Engine::open(
            vfs.clone(),
            Journal::open(dir.path().join("queue.jsonl")).unwrap(),
            |_| {},
        )
        .unwrap(),
    );
    ws.attach_engine(engine.clone());
    let refused = handle_command(&mut ws, &registry, command).unwrap();
    assert_eq!(
        refused,
        Some(QueryResult::RetryFailed(RetryOutcome::Refused(
            RetryRefusal::NotInHistory
        )))
    );
    assert_eq!(
        serde_json::to_value(refused).unwrap(),
        json!({"RetryFailed":{"Refused":"NotInHistory"}})
    );

    let original = engine
        .submit(JobSpec::new(
            JobRequest::CopyTo {
                source: vp("/source"),
                target: vp("/target"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert!(engine.wait(original).unwrap().is_terminal());
    let command: Command =
        serde_json::from_value(json!({"RetryFailed":{"job":original,"dry_run":true}})).unwrap();
    let preview = handle_command(&mut ws, &registry, command).unwrap();
    assert_eq!(
        serde_json::to_value(preview).unwrap(),
        json!({"RetryFailed":{"DryRun":{"items":[{"source":"/source","target":"/target"}],"covered":1}}})
    );

    let QueryResult::Commands(commands) = handle_query(
        Some(&mut ws),
        &registry,
        &default_keymap().unwrap(),
        Query::Commands { query: None },
    )
    .unwrap() else {
        panic!("expected command catalogue");
    };
    let entry = commands
        .iter()
        .find(|entry| entry.id == "queue.retry_failed")
        .unwrap();
    assert_eq!(entry.args_schema["required"], json!(["job"]));
    assert_eq!(entry.args_schema["properties"]["job"]["type"], "integer");

    vfs.delete(&vp("/target"), DeleteMode::Single).unwrap();
    let retry = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: entry.id.clone(),
            args: json!({"job": original}),
            binding_chord: None,
        },
    )
    .unwrap();
    let Some(QueryResult::RetryFailed(RetryOutcome::Submitted {
        job,
        covered: 1,
        total: 1,
    })) = retry
    else {
        panic!("expected submitted retry, got {retry:?}");
    };
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(
        vfs.read(&vp("/target")).unwrap().read_to_end().unwrap(),
        b"from original"
    );
}
