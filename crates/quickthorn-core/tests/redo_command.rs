//! Global redo and the bounded undo/redo stacks through the registered
//! command boundary and `Query::Undo`, as frontends drive them.

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, JobId, Query, QueryResult, RouteSummary, UndoInfo, UndoState,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Registry, SettingsStore,
    Workspace,
};
use quickthorn_ops::{
    ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal, ProviderIdentity,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use serde_json::{json, Value};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid path")
}

struct Harness {
    workspace: Workspace,
    registry: Registry<Workspace>,
    engine: Arc<Engine>,
    vfs: Arc<FakeVfs>,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn new(vfs: FakeVfs) -> Self {
        let vfs = Arc::new(vfs);
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let mut workspace =
            Workspace::new(mounts, path("/panes"), path("/panes")).expect("workspace opens");
        let dir = tempfile::tempdir().expect("temp directory");
        workspace.set_settings_store(SettingsStore::at(dir.path().join("settings.toml")));
        let engine = Arc::new(
            Engine::open_with_provider_identity(
                Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
                ProviderIdentity::new("fake:redo-command"),
                Journal::open(dir.path().join("queue.jsonl")).expect("journal opens"),
                workspace.job_event_sink(),
            )
            .expect("engine opens"),
        );
        workspace.attach_engine(Arc::clone(&engine));
        Self {
            workspace,
            registry: build_registry().expect("registry builds"),
            engine,
            vfs,
            _dir: dir,
        }
    }

    fn run(&self, request: JobRequest) -> JobId {
        let job = self
            .engine
            .submit(JobSpec::new(request, ConflictPolicy::Fail))
            .expect("submit job");
        assert_eq!(self.engine.wait(job), Some(JobState::Completed));
        job
    }

    fn execute(&mut self, id: &str) -> Result<Option<QueryResult>, ApiError> {
        handle_command(
            &mut self.workspace,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args: Value::Null,
            },
        )
    }

    /// Run `file.undo` or `file.redo` and wait for the one job it queued.
    fn execute_and_wait(&mut self, id: &str) -> JobId {
        let before: Vec<JobId> = self.engine.jobs().iter().map(|job| job.id).collect();
        assert_eq!(self.execute(id).expect("command submits"), None);
        let queued: Vec<JobId> = self
            .engine
            .jobs()
            .iter()
            .map(|job| job.id)
            .filter(|job| !before.contains(job))
            .collect();
        assert_eq!(queued.len(), 1, "{id} queues exactly one job");
        assert_eq!(self.engine.wait(queued[0]), Some(JobState::Completed));
        queued[0]
    }

    fn undo_info(&mut self) -> UndoInfo {
        let keymap = default_keymap().expect("default keymap");
        match handle_query(
            Some(&mut self.workspace),
            &self.registry,
            &keymap,
            Query::Undo,
        )
        .expect("undo query succeeds")
        {
            QueryResult::Undo(info) => info,
            other => panic!("Query::Undo returned {other:?}"),
        }
    }

    fn exists(&self, target: &str) -> bool {
        self.vfs.metadata(&path(target)).is_ok()
    }
}

fn rename_fixture() -> FakeVfs {
    FakeVfs::builder()
        .dir("/panes")
        .file_with_content("/a.txt", b"a".to_vec())
        .build()
}

fn rename(harness: &Harness) -> JobId {
    harness.run(JobRequest::Rename {
        from: path("/a.txt"),
        to: path("/b.txt"),
    })
}

#[test]
fn file_redo_reapplies_an_undone_rename_and_undo_can_reverse_it_again() {
    let mut harness = Harness::new(rename_fixture());
    let original = rename(&harness);
    assert!(harness.exists("/b.txt") && !harness.exists("/a.txt"));

    let undo_job = harness.execute_and_wait("file.undo");
    assert_ne!(undo_job, original);
    assert!(harness.exists("/a.txt") && !harness.exists("/b.txt"));
    let armed = harness.undo_info();
    assert_eq!(armed.redo_state, UndoState::Ready);
    assert_eq!(armed.redo_source_job_id, Some(original));
    assert_eq!(armed.redo_operation_label.as_deref(), Some("rename"));
    assert_eq!(armed.redo_disabled_reason, None);
    assert_eq!(armed.redo_depth, 1);
    assert_eq!(armed.redo_stack.len(), 1);
    assert_eq!(armed.redo_stack[0].source_job_id, original);
    assert!(armed.redo_stack[0].available);
    assert_eq!(armed.redo_stack[0].operation_label, "rename");
    assert_eq!(armed.undo_depth, 0);

    let redo_job = harness.execute_and_wait("file.redo");
    assert!(harness.exists("/b.txt") && !harness.exists("/a.txt"));
    let route = harness
        .engine
        .jobs()
        .into_iter()
        .find(|job| job.id == redo_job)
        .expect("redo job is listed");
    assert_eq!(route.verb, "redo");
    let detail = handle_query(
        Some(&mut harness.workspace),
        &harness.registry,
        &default_keymap().expect("keymap"),
        Query::TransferDetail { job: redo_job },
    )
    .expect("detail query");
    let QueryResult::TransferDetail(detail) = detail else {
        panic!("expected job detail");
    };
    assert_eq!(
        detail.route,
        RouteSummary::Redo {
            source_job: original
        }
    );

    let after_redo = harness.undo_info();
    assert_eq!(after_redo.state, UndoState::Ready);
    assert_eq!(after_redo.source_job_id, Some(original));
    assert_eq!(after_redo.operation_label.as_deref(), Some("rename"));
    assert_eq!(after_redo.redo_state, UndoState::Empty);
    assert_eq!(after_redo.redo_depth, 0);

    harness.execute_and_wait("file.undo");
    assert!(harness.exists("/a.txt") && !harness.exists("/b.txt"));
}

#[test]
fn a_new_mkdir_clears_redo_and_file_redo_refuses_with_a_typed_redo_error() {
    let mut harness = Harness::new(rename_fixture());
    rename(&harness);
    harness.execute_and_wait("file.undo");
    assert_eq!(harness.undo_info().redo_state, UndoState::Ready);

    harness.run(JobRequest::Mkdir {
        path: path("/fresh"),
    });

    let info = harness.undo_info();
    assert_eq!(info.redo_state, UndoState::Empty);
    assert_eq!(
        info.redo_disabled_reason.as_deref(),
        Some("Nothing to redo")
    );
    assert!(info.redo_stack.is_empty());
    let jobs_before = harness.engine.jobs().len();
    let error = harness.execute("file.redo").expect_err("redo must refuse");
    assert_eq!(error.kind, ApiErrorKind::RedoEmpty);
    assert_eq!(harness.engine.jobs().len(), jobs_before, "no job queued");
    assert!(harness.exists("/a.txt") && harness.exists("/fresh"));
}

#[test]
fn undo_query_lists_the_bounded_stack_newest_first() {
    let mut harness = Harness::new(FakeVfs::builder().dir("/panes").build());
    let first = harness.run(JobRequest::Mkdir { path: path("/one") });
    let second = harness.run(JobRequest::Mkdir { path: path("/two") });

    let info = harness.undo_info();

    assert_eq!(info.undo_depth, 2);
    let listed: Vec<JobId> = info
        .undo_stack
        .iter()
        .map(|entry| entry.source_job_id)
        .collect();
    assert_eq!(listed, [second, first]);
    assert!(info.undo_stack.iter().all(|entry| entry.available));
    assert_eq!(info.redo_state, UndoState::Empty);
}

#[test]
fn lowering_undo_max_steps_through_update_settings_evicts_at_once() {
    let mut harness = Harness::new(FakeVfs::builder().dir("/panes").build());
    let mut jobs = Vec::new();
    for name in ["/one", "/two", "/three"] {
        jobs.push(harness.run(JobRequest::Mkdir { path: path(name) }));
    }
    assert_eq!(harness.undo_info().undo_depth, jobs.len() as u32);
    let keep = 1_u32;

    let command: Command =
        serde_json::from_value(json!({"UpdateSettings": {"ops": {"undo_max_steps": keep}}}))
            .expect("ops update");
    handle_command(&mut harness.workspace, &harness.registry, command).expect("settings save");

    let info = harness.undo_info();
    assert_eq!(info.undo_depth, keep);
    let newest = *jobs.last().expect("three jobs");
    assert_eq!(info.source_job_id, Some(newest));
    assert_eq!(
        harness.engine.undo_limits().max_steps().get(),
        keep as usize
    );
}

#[test]
fn engine_redo_refusals_reach_the_wire_as_redo_kinds() {
    let mut harness = Harness::new(FakeVfs::builder().dir("/panes").build());

    let error = harness
        .execute("file.redo")
        .expect_err("empty redo refuses");

    assert_eq!(error.kind, ApiErrorKind::RedoEmpty);
    assert!(error.reason.contains("redo"), "{error:?}");
}

#[test]
fn command_enumeration_reports_both_redo_chords() {
    let registry = build_registry().expect("registry builds");
    let keymap = default_keymap().expect("shipped keymap loads");
    let result = handle_query(None, &registry, &keymap, Query::Commands { query: None })
        .expect("command enumeration succeeds");
    let QueryResult::Commands(commands) = result else {
        panic!("expected command enumeration");
    };
    let redo = commands
        .iter()
        .find(|command| command.id == "file.redo")
        .expect("file.redo is enumerated");

    let mut bindings = redo.bindings.clone();
    bindings.sort();
    assert_eq!(bindings, ["Ctrl+Shift+Z", "Ctrl+Y"]);
}
