//! Global undo status through the same bounded query used by frontends.

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ConflictPolicy, Event, JobState, Query, QueryResult, UndoInfo, UndoStackEntry, UndoState,
};
use quickthorn_core::{build_registry, default_keymap, handle_query, to_api_event, Workspace};
use quickthorn_ops::{Engine, JobRequest, JobSpec, ProviderIdentity};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath, VfsProvider};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid path")
}

fn workspace_with_engine(vfs: Arc<FakeVfs>) -> (Workspace, Arc<Engine>, tempfile::TempDir) {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_segments(Vec::new()),
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let mut workspace =
        Workspace::new(mounts, path("/panes"), path("/panes")).expect("workspace opens");
    let queue = tempfile::tempdir().expect("queue directory");
    let engine = Arc::new(
        Engine::open_with_provider_identity(
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
            ProviderIdentity::new("fake:undo-query"),
            quickthorn_ops::Journal::open(queue.path().join("queue.jsonl")).expect("queue journal"),
            workspace.job_event_sink(),
        )
        .expect("durable engine"),
    );
    workspace.attach_engine(Arc::clone(&engine));
    (workspace, engine, queue)
}

fn query_undo(workspace: &mut Workspace) -> UndoInfo {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("default keymap");
    match handle_query(Some(workspace), &registry, &keymap, Query::Undo)
        .expect("undo query succeeds")
    {
        QueryResult::Undo(info) => info,
        other => panic!("Query::Undo returned {other:?}"),
    }
}

#[test]
fn empty_undo_query_is_bounded_and_actionable() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let (mut workspace, _engine, _queue) = workspace_with_engine(vfs);

    let info = query_undo(&mut workspace);

    assert_eq!(
        info,
        UndoInfo {
            state: UndoState::Empty,
            source_job_id: None,
            operation_label: None,
            disabled_reason: Some("Nothing to undo".to_owned()),
            redo_state: UndoState::Empty,
            redo_disabled_reason: Some("Nothing to redo".to_owned()),
            ..UndoInfo::default()
        }
    );
    let encoded = serde_json::to_value(info).expect("serialize bounded undo info");
    let mut keys: Vec<&str> = encoded
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "disabled_reason",
            "redo_disabled_reason",
            "redo_state",
            "state"
        ]
    );
    assert!(encoded.get("effects").is_none());
    assert!(encoded.get("receipt").is_none());
    assert!(encoded.get("pane").is_none());
}

#[test]
fn completed_copy_projects_ready_with_source_and_operation() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/source.txt", b"source".to_vec())
            .dir("/out")
            .build(),
    );
    let (mut workspace, engine, _queue) = workspace_with_engine(vfs);
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(job), Some(JobState::Completed));

    assert_eq!(
        query_undo(&mut workspace),
        UndoInfo {
            state: UndoState::Ready,
            source_job_id: Some(job),
            operation_label: Some("copy".to_owned()),
            disabled_reason: None,
            redo_state: UndoState::Empty,
            redo_disabled_reason: Some("Nothing to redo".to_owned()),
            undo_depth: 1,
            undo_stack: vec![UndoStackEntry {
                source_job_id: job,
                operation_label: "copy".to_owned(),
                available: true,
                reason: None,
            }],
            ..UndoInfo::default()
        }
    );
}

#[test]
fn non_durable_engine_never_projects_ready() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/source.txt", b"source".to_vec())
            .dir("/out")
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_segments(Vec::new()),
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let mut workspace =
        Workspace::new(mounts, path("/panes"), path("/panes")).expect("workspace opens");
    let engine = Arc::new(
        Engine::new(
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
            workspace.job_event_sink(),
        )
        .with_provider_identity(ProviderIdentity::new("fake:undo-query")),
    );
    workspace.attach_engine(Arc::clone(&engine));
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(job), Some(JobState::Completed));

    let info = query_undo(&mut workspace);
    assert_eq!(info.state, UndoState::Unavailable);
    assert_eq!(info.source_job_id, Some(job));
    assert!(info
        .disabled_reason
        .as_deref()
        .is_some_and(|reason| reason.contains("durable queue")));
}

#[test]
fn active_mutation_projects_busy_without_leaking_an_older_receipt() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/older.txt", b"older".to_vec())
            .file_with_content("/active.txt", b"active".to_vec())
            .dir("/out")
            .build(),
    );
    let (mut workspace, engine, _queue) = workspace_with_engine(Arc::clone(&vfs));
    let older = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/older.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit older copy");
    assert_eq!(engine.wait(older), Some(JobState::Completed));

    let (rule, gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(rule.on_path(&path("/out/active.txt")));
    let active = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/active.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit active copy");
    assert!(gate.wait_until_entered(Duration::from_secs(10)));

    assert_eq!(
        query_undo(&mut workspace),
        UndoInfo {
            state: UndoState::Busy,
            source_job_id: None,
            operation_label: None,
            disabled_reason: Some("Wait for active file operations".to_owned()),
            redo_state: UndoState::Busy,
            redo_disabled_reason: Some("Wait for active file operations".to_owned()),
            undo_depth: 1,
            undo_stack: vec![UndoStackEntry {
                source_job_id: older,
                operation_label: "copy".to_owned(),
                available: true,
                reason: None,
            }],
            ..UndoInfo::default()
        }
    );

    gate.release();
    assert_eq!(engine.wait(active), Some(JobState::Completed));
}

#[test]
fn permanent_delete_projects_unavailable_barrier() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/victim.txt", b"victim".to_vec())
            .build(),
    );
    let (mut workspace, engine, _queue) = workspace_with_engine(vfs);
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![path("/victim.txt")],
                recursive: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit permanent delete");
    assert_eq!(engine.wait(job), Some(JobState::Completed));

    let info = query_undo(&mut workspace);
    assert_eq!(info.state, UndoState::Unavailable);
    assert_eq!(info.source_job_id, Some(job));
    assert_eq!(info.operation_label.as_deref(), Some("permanent-delete"));
    assert!(info
        .disabled_reason
        .as_deref()
        .is_some_and(|reason| reason.contains("permanently deleted")));
}

#[test]
fn job_updated_invalidates_undo_and_frontend_requeries_authoritative_state() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/source.txt", b"source".to_vec())
            .dir("/out")
            .build(),
    );
    let (mut workspace, engine, _queue) = workspace_with_engine(vfs);
    let events = workspace.subscribe();
    assert_eq!(query_undo(&mut workspace).state, UndoState::Empty);

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(job), Some(JobState::Completed));

    // `wait` can return just before the last update is sent.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_invalidation = false;
    while !saw_invalidation && Instant::now() < deadline {
        saw_invalidation = events.drain().into_iter().any(|tagged| {
            matches!(
                to_api_event(tagged),
                Some(Event::JobUpdated { job: updated, .. }) if updated == job
            )
        });
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(saw_invalidation, "job update must invalidate Jobs and Undo");
    assert_eq!(query_undo(&mut workspace).state, UndoState::Ready);
}

#[test]
fn a_step_whose_drive_is_gone_is_not_listed_as_ready() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let (mut workspace, engine, queue) = workspace_with_engine(Arc::clone(&vfs));
    let job = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/new.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit create");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert!(query_undo(&mut workspace).undo_stack[0].available);
    drop((workspace, engine));

    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_segments(Vec::new()),
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let mut workspace =
        Workspace::new(mounts, path("/panes"), path("/panes")).expect("workspace opens");
    let engine = Engine::open_with_provider_identity(
        vfs,
        ProviderIdentity::new("fake:another-drive"),
        quickthorn_ops::Journal::open(queue.path().join("queue.jsonl")).expect("queue journal"),
        workspace.job_event_sink(),
    )
    .expect("durable engine");
    workspace.attach_engine(Arc::new(engine));

    let info = query_undo(&mut workspace);
    assert_eq!(info.state, UndoState::Unavailable);
    assert!(!info.undo_stack[0].available);
    assert_eq!(info.undo_stack[0].reason, info.disabled_reason);
}
