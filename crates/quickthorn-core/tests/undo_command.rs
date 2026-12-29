//! Global undo through the registered frontend command boundary.

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::{ApiError, ApiErrorKind, Command, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Registry, Workspace,
};
use quickthorn_ops::{
    ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal, ProviderIdentity,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath, VfsProvider, WriteOptions};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid path")
}

struct Harness {
    workspace: Workspace,
    registry: Registry<Workspace>,
    engine: Arc<Engine>,
    _journal_dir: tempfile::TempDir,
}

impl Harness {
    fn new(vfs: Arc<FakeVfs>) -> Self {
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let mut workspace =
            Workspace::new(mounts, path("/panes"), path("/panes")).expect("workspace opens");
        let journal_dir = tempfile::tempdir().expect("journal directory");
        let engine = Arc::new(
            Engine::open_with_provider_identity(
                Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
                ProviderIdentity::new("fake:undo-command"),
                Journal::open(journal_dir.path().join("queue.jsonl")).expect("journal opens"),
                workspace.job_event_sink(),
            )
            .expect("engine opens"),
        );
        workspace.attach_engine(Arc::clone(&engine));
        Self {
            workspace,
            registry: build_registry().expect("registry builds"),
            engine,
            _journal_dir: journal_dir,
        }
    }

    fn undo(&mut self) -> Result<Option<QueryResult>, ApiError> {
        handle_command(
            &mut self.workspace,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: "file.undo".to_owned(),
                args: serde_json::Value::Null,
            },
        )
    }
}

fn create_reversible_file(harness: &Harness, target: &str) -> quickthorn_api::JobId {
    let job = harness
        .engine
        .submit(JobSpec::new(
            JobRequest::CreateFile { path: path(target) },
            ConflictPolicy::Fail,
        ))
        .expect("submit original create");
    assert_eq!(harness.engine.wait(job), Some(JobState::Completed));
    job
}

#[test]
fn command_enumeration_reports_ctrl_z_for_global_undo() {
    let registry = build_registry().expect("registry builds");
    let keymap = default_keymap().expect("shipped keymap loads");
    let result = handle_query(None, &registry, &keymap, Query::Commands { query: None })
        .expect("command enumeration succeeds");
    let QueryResult::Commands(commands) = result else {
        panic!("expected command enumeration");
    };
    let undo = commands
        .iter()
        .find(|command| command.id == "file.undo")
        .expect("file.undo is enumerated");

    assert_eq!(undo.bindings, ["Ctrl+Z"]);
}

#[test]
fn empty_global_slot_returns_typed_undo_empty() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut harness = Harness::new(vfs);

    let error = harness.undo().expect_err("empty undo must refuse");

    assert_eq!(error.kind, ApiErrorKind::UndoEmpty);
    assert_eq!(error.target, None);
    assert!(error.reason.contains("no ready operation"));
}

#[test]
fn ready_global_slot_submits_one_ordinary_reverse_job() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut harness = Harness::new(Arc::clone(&vfs));
    let original = create_reversible_file(&harness, "/created.txt");

    assert_eq!(harness.undo().expect("undo submits"), None);

    let jobs = harness.engine.jobs();
    assert_eq!(jobs.len(), 2);
    let reverse = jobs
        .iter()
        .find(|job| job.id != original)
        .expect("one reverse job");
    assert_eq!(reverse.verb, "undo");
    assert_eq!(harness.engine.wait(reverse.id), Some(JobState::Completed));
    assert!(vfs.metadata(&path("/created.txt")).is_err());
}

#[test]
fn spent_global_slot_returns_typed_undo_empty_without_a_second_job() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut harness = Harness::new(vfs);
    create_reversible_file(&harness, "/created.txt");
    harness.undo().expect("first undo submits");
    let reverse = harness
        .engine
        .jobs()
        .into_iter()
        .find(|job| job.verb == "undo")
        .expect("reverse job");
    assert_eq!(harness.engine.wait(reverse.id), Some(JobState::Completed));

    let error = harness.undo().expect_err("spent undo must refuse");

    assert_eq!(error.kind, ApiErrorKind::UndoEmpty);
    assert_eq!(harness.engine.jobs().len(), 2);
}

#[test]
fn active_file_work_returns_typed_undo_busy() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/source.txt", b"source".to_vec())
            .dir("/out")
            .build(),
    );
    let mut harness = Harness::new(Arc::clone(&vfs));
    let (rule, gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(rule.on_path(&path("/out/source.txt")));
    let active = harness
        .engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit active copy");
    assert!(gate.wait_until_entered(Duration::from_secs(10)));

    let error = harness.undo().expect_err("active queue must refuse undo");

    assert_eq!(error.kind, ApiErrorKind::UndoBusy);
    assert_eq!(error.target, None);
    gate.release();
    assert_eq!(harness.engine.wait(active), Some(JobState::Completed));
}

#[test]
fn permanent_delete_barrier_returns_typed_undo_unsupported() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/victim.txt", b"victim".to_vec())
            .build(),
    );
    let mut harness = Harness::new(vfs);
    let deletion = harness
        .engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![path("/victim.txt")],
                recursive: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit permanent delete");
    assert_eq!(harness.engine.wait(deletion), Some(JobState::Completed));

    let error = harness
        .undo()
        .expect_err("permanent delete must block global undo");

    assert_eq!(error.kind, ApiErrorKind::UndoUnsupported);
    assert_eq!(error.target, None);
    assert!(error.reason.contains("permanently deleted"));
    assert_eq!(harness.engine.jobs().len(), 1);
}

#[test]
fn changed_created_output_returns_typed_stale_and_preserves_bytes() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut harness = Harness::new(Arc::clone(&vfs));
    create_reversible_file(&harness, "/created.txt");
    let mut writer = vfs
        .write(&path("/created.txt"), WriteOptions::default())
        .expect("open changed output");
    writer.write_all(b"changed").expect("write changed output");
    writer.finish().expect("publish changed output");

    let error = harness.undo().expect_err("changed output must refuse undo");

    assert_eq!(error.kind, ApiErrorKind::UndoStaleState);
    assert_eq!(error.target.as_deref(), Some("/created.txt"));
    assert_eq!(
        vfs.read(&path("/created.txt"))
            .expect("changed output remains")
            .read_to_end()
            .expect("read changed output"),
        b"changed"
    );
    assert_eq!(harness.engine.jobs().len(), 1);
}

#[test]
fn occupied_move_source_returns_typed_stale_with_original_path() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/from.txt", b"moved".to_vec())
            .dir("/out")
            .build(),
    );
    let mut harness = Harness::new(Arc::clone(&vfs));
    let original = harness
        .engine
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: vec![path("/from.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original move");
    assert_eq!(harness.engine.wait(original), Some(JobState::Completed));
    let mut writer = vfs
        .write(&path("/from.txt"), WriteOptions::default())
        .expect("recreate original source");
    writer.write_all(b"new").expect("write new source");
    writer.finish().expect("publish new source");

    let error = harness
        .undo()
        .expect_err("occupied original source must refuse undo");

    assert_eq!(error.kind, ApiErrorKind::UndoStaleState);
    assert_eq!(error.target.as_deref(), Some("/from.txt"));
    assert_eq!(
        vfs.read(&path("/from.txt"))
            .expect("new source remains")
            .read_to_end()
            .expect("read new source"),
        b"new"
    );
    assert_eq!(
        vfs.read(&path("/out/from.txt"))
            .expect("moved entry remains")
            .read_to_end()
            .expect("read moved entry"),
        b"moved"
    );
}

/// UX-12: F7 with `existing/new\deeper` creates the two missing folders in
/// one job, and Undo removes exactly the folders that job created — the
/// ancestor that already existed stays.
#[test]
fn undo_of_a_nested_mkdir_removes_only_the_folders_it_created() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .dir("/panes/existing")
            .build(),
    );
    let mut harness = Harness::new(Arc::clone(&vfs));

    handle_command(
        &mut harness.workspace,
        &harness.registry,
        Command::Execute {
            binding_chord: None,
            id: "file.mkdir".to_owned(),
            args: serde_json::json!({ "name": "existing/new\\deeper" }),
        },
    )
    .expect("nested mkdir dispatches");
    let jobs = harness.engine.jobs();
    assert_eq!(jobs.len(), 1, "one job for the whole nested path");
    assert_eq!(jobs[0].verb, "mkdir");
    assert_eq!(harness.engine.wait(jobs[0].id), Some(JobState::Completed));
    for created in ["/panes/existing/new", "/panes/existing/new/deeper"] {
        assert!(
            vfs.metadata(&path(created)).expect("created").is_dir(),
            "{created} must be a directory"
        );
    }

    assert_eq!(harness.undo().expect("undo submits"), None);
    let reverse = harness
        .engine
        .jobs()
        .into_iter()
        .find(|job| job.verb == "undo")
        .expect("one reverse job");
    assert_eq!(harness.engine.wait(reverse.id), Some(JobState::Completed));
    assert!(vfs.metadata(&path("/panes/existing/new/deeper")).is_err());
    assert!(vfs.metadata(&path("/panes/existing/new")).is_err());
    assert!(
        vfs.metadata(&path("/panes/existing")).is_ok(),
        "the ancestor that already existed is not the job's to remove"
    );
}
