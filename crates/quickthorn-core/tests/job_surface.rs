//! The wire's job surface, driven the way a frontend drives it.
//!
//! Every fact these tests assert is reached through `quickthorn_core::handle_command`
//! and `quickthorn_core::handle_query` — the two functions a transport calls — plus
//! the filesystem the job acted on. Nothing here calls `quickthorn_ops::Engine`
//! after construction, and that restraint is the point rather than a style
//! preference: the frontend-api spec's scenario is "a job is submitted,
//! paused, resumed and cancelled using only commands, with its state read only
//! through queries", and a test that peeked at the engine would pass against a
//! dispatch layer that answered nothing at all.
//!
//! An integration test rather than a `#[cfg(test)]` module for the same
//! reason: from out here the engine is reachable only through what the crate
//! exports, so "only through the wire" is enforced by the compiler and not by
//! the author remembering.
//!
//! **Assert work, not wall-clock** (`AGENTS.md`). Nothing here sleeps for a
//! fixed duration and hopes: a job is held still at a known point by a gated
//! provider, and every wait is a bounded poll on a condition that the code
//! under test is what makes true.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, ConflictDecision, ConflictPolicy, ErrorPolicy, JobId, JobInfo,
    JobState, JobSubmission, Query, QueryResult, VPathRepr,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{ListOptions, MountTable, VPath, VfsError, VfsProvider};

// ------------------------------------------------------------- fixtures ---

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn rp(path: &str) -> VPathRepr {
    VPathRepr::from(path)
}

#[test]
fn collision_facts_6_1_public_query_preserves_observation_without_provider_work() {
    let vfs = three_collisions();
    let reported_times = (-1, 86_401);
    let provider = Arc::new(GatedProvider {
        inner: vfs.clone(),
        gate: Gate::new(u64::MAX),
        reported_times: Some(reported_times),
    });
    let mut wire = Wire::with_engine(&vfs, provider);
    let id = wire.submit(copy_three(), ConflictPolicy::Ask);
    until("collision facts question", || {
        wire.state(id) == JobState::AwaitingDecision
    });
    let first = wire.job(id);
    let source = read(&vfs, "/a.txt");
    let existing = read(&vfs, "/dst/a.txt");
    let encoded = serde_json::to_value(first.parked_on.as_ref().unwrap()).unwrap();
    assert_eq!(encoded["incoming"]["size"], source.len() as u64);
    assert_eq!(encoded["existing"]["size"], existing.len() as u64);
    assert_eq!(encoded["incoming"]["kind"], "File");
    assert_eq!(encoded["incoming"]["modified"], reported_times.0);
    assert_eq!(encoded["existing"]["modified"], reported_times.1);
    vfs.schedule(quickthorn_testkit::FaultRule::delay(
        quickthorn_testkit::OpKind::Metadata,
        Duration::ZERO,
    ));
    for _ in 0..3 {
        assert_eq!(wire.job(id).parked_on, first.parked_on);
    }
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
    wire.send(Command::ResolveConflict {
        job: id,
        decision: ConflictDecision::Skip,
        apply_to_all: true,
        expected_generation: Some(first.generation),
    })
    .unwrap();
    until("actual skip", || wire.state(id).is_terminal());
    assert_eq!(read(&vfs, "/dst/a.txt"), existing);
}

/// A mount table serving `vfs` at the root.
fn mounts(vfs: Arc<dyn VfsProvider + Send + Sync>) -> MountTable {
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), vfs);
    table
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

/// Ten files to copy, a destination to copy them into, and a quiet directory
/// for the two panes to sit in so watch traffic on the destination has nothing
/// to do with what is being asserted.
fn ten_files() -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder().dir("/panes").dir("/src").dir("/dst");
    for n in 0..10 {
        builder = builder.file_with_content(&format!("/src/f{n}.bin"), payload(100 + n));
    }
    Arc::new(builder.build())
}

/// Three sources whose destinations are all already occupied.
fn three_collisions() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"mine-a".to_vec())
            .file_with_content("/b.txt", b"mine-b".to_vec())
            .file_with_content("/c.txt", b"mine-c".to_vec())
            .dir("/dst")
            .file_with_content("/dst/a.txt", b"theirs-a".to_vec())
            .file_with_content("/dst/b.txt", b"theirs-b".to_vec())
            .file_with_content("/dst/c.txt", b"theirs-c".to_vec())
            .build(),
    )
}

fn copy_ten() -> JobSubmission {
    JobSubmission::Copy {
        options: Default::default(),
        sources: (0..10).map(|n| rp(&format!("/src/f{n}.bin"))).collect(),
        destination: rp("/dst"),
    }
}

#[test]
fn unpack_submission_refuses_non_archive_before_queueing() {
    let vfs = ten_files();
    let mut wire = Wire::with_engine(&vfs, vfs.clone());
    // Use the wire shape and omit preserve_paths, which defaults to true.
    let command = serde_json::from_value(serde_json::json!({
        "SubmitJob": {
            "submission": { "Unpack": { "sources": ["/src/f0.bin"], "destination": "/dst" } },
            "conflict": "Fail",
            "error": "Continue"
        }
    }))
    .expect("decode unpack submission");
    assert!(matches!(
        &command,
        Command::SubmitJob {
            submission: JobSubmission::Unpack {
                preserve_paths: true,
                ..
            },
            ..
        }
    ));

    let error = wire.send(command).expect_err("non-archive must be refused");

    assert_eq!(error.kind, ApiErrorKind::Vfs);
    let QueryResult::Jobs(jobs) = wire.ask(Query::Jobs).expect("queue query") else {
        panic!("expected jobs reply");
    };
    assert!(jobs.is_empty());
    assert!(names(&vfs, "/dst").is_empty());
}

fn copy_three() -> JobSubmission {
    JobSubmission::Copy {
        options: Default::default(),
        sources: vec![rp("/a.txt"), rp("/b.txt"), rp("/c.txt")],
        destination: rp("/dst"),
    }
}

fn names(vfs: &FakeVfs, dir: &str) -> Vec<String> {
    let mut out: Vec<String> = vfs
        .list(&vp(dir), ListOptions::default())
        .expect("list")
        .map(|entry| entry.expect("entry").name.display())
        .collect();
    out.sort();
    out
}

fn read(vfs: &FakeVfs, path: &str) -> Vec<u8> {
    vfs.read(&vp(path))
        .expect("read must open")
        .read_to_end()
        .expect("read must drain")
}

/// Block until `predicate` holds, failing rather than hanging.
///
/// The deadline bounds a *failure*: a passing run leaves as soon as the
/// condition is true, so this costs milliseconds when the code works.
fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

// ----------------------------------------------------------------- wire ---

/// A workspace and the two context values every dispatch needs, exposing
/// nothing but the wire.
struct Wire {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
}

impl Wire {
    /// A workspace over `vfs` with an engine attached, where the engine drives
    /// `engine_provider` — the same tree, optionally behind a gate.
    fn with_engine(
        vfs: &Arc<FakeVfs>,
        engine_provider: Arc<dyn VfsProvider + Send + Sync>,
    ) -> Self {
        let mut wire = Self::without_engine(vfs);
        let engine = quickthorn_ops::Engine::new(engine_provider, wire.ws.job_event_sink());
        wire.ws.attach_engine(Arc::new(engine));
        wire
    }

    /// A workspace whose engine was reopened over `journal_dir` — recovered
    /// jobs sit `Queued` until something asks them to start.
    fn with_reopened_engine(
        vfs: &Arc<FakeVfs>,
        engine_provider: Arc<dyn VfsProvider + Send + Sync>,
        journal_dir: &std::path::Path,
    ) -> Self {
        let mut wire = Self::without_engine(vfs);
        let journal = quickthorn_ops::Journal::open(journal_dir.join("queue.jsonl"))
            .expect("journal must open");
        let engine =
            quickthorn_ops::Engine::open(engine_provider, journal, wire.ws.job_event_sink())
                .expect("engine must reopen");
        wire.ws.attach_engine(Arc::new(engine));
        wire
    }

    /// The same workspace with no engine — what 8.7's refusal is about.
    fn without_engine(vfs: &Arc<FakeVfs>) -> Self {
        let ws = Workspace::new(
            mounts(Arc::clone(vfs) as Arc<dyn VfsProvider + Send + Sync>),
            vp("/panes"),
            vp("/panes"),
        )
        .expect("workspace must open");
        Self {
            ws,
            registry: build_registry().expect("registry must build"),
            keymap: default_keymap().expect("shipped default keymap must load"),
        }
    }

    fn send(&mut self, cmd: Command) -> Result<Option<QueryResult>, ApiError> {
        handle_command(&mut self.ws, &self.registry, cmd)
    }

    fn ask(&mut self, q: Query) -> Result<QueryResult, ApiError> {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, q)
    }

    /// Submit `submission` under `conflict` and answer with the id the wire
    /// reported — the whole reason `QueryResult::JobQueued` exists.
    fn submit(&mut self, submission: JobSubmission, conflict: ConflictPolicy) -> JobId {
        match self.send(Command::SubmitJob {
            submission,
            conflict,
            error: ErrorPolicy::Continue,
        }) {
            Ok(Some(QueryResult::JobQueued(id))) => id,
            other => panic!("SubmitJob must answer with the queued job's id, got {other:?}"),
        }
    }

    /// One job's state, read through `Query::Job`.
    fn job(&mut self, id: JobId) -> JobInfo {
        match self.ask(Query::Job { job: id }) {
            Ok(QueryResult::Job(Some(info))) => info,
            other => panic!("Query::Job must find {id}, got {other:?}"),
        }
    }

    fn state(&mut self, id: JobId) -> JobState {
        self.job(id).state
    }
}

// ----------------------------------------------------------------- gate ---

/// Holds a worker at a chosen operation, so a test can observe a job
/// mid-flight instead of racing it.
///
/// `allow` is a budget of arrivals, raised by the test: a worker blocked at
/// the second write stays blocked until the test says otherwise, which is what
/// makes "pause landed while the job was running" a fact rather than a hope.
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    arrivals: u64,
    allow: u64,
    open: bool,
}

impl Gate {
    fn new(allow: u64) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(GateState {
                allow,
                ..GateState::default()
            }),
            changed: Condvar::new(),
        })
    }

    /// Called on the worker thread. Returns once this operation may proceed.
    fn arrive(&self) {
        let mut state = self.state.lock().expect("lock");
        state.arrivals += 1;
        self.changed.notify_all();
        while !state.open && state.arrivals > state.allow {
            state = self.changed.wait(state).expect("wait");
        }
    }

    fn arrivals(&self) -> u64 {
        self.state.lock().expect("lock").arrivals
    }

    /// Raise the budget to `allow` arrivals in total.
    fn allow(&self, allow: u64) {
        self.state.lock().expect("lock").allow = allow;
        self.changed.notify_all();
    }

    /// Let everything through from now on.
    fn open(&self) {
        self.state.lock().expect("lock").open = true;
        self.changed.notify_all();
    }
}

/// A provider that goes through the gate once per write — one arrival per
/// copied item.
struct GatedProvider {
    inner: Arc<FakeVfs>,
    gate: Arc<Gate>,
    reported_times: Option<(i64, i64)>,
}

impl VfsProvider for GatedProvider {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        let mut meta = self.inner.metadata(path)?;
        if let Some((source, destination)) = self.reported_times {
            meta.mtime = match path.display().as_str() {
                "/a.txt" => Some(source),
                "/dst/a.txt" => Some(destination),
                _ => meta.mtime,
            };
        }
        Ok(meta)
    }

    fn list(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        self.inner.list(path, opts)
    }

    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
        self.inner.read(path)
    }

    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        self.gate.arrive();
        self.inner.write(path, opts)
    }

    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> Result<(), VfsError> {
        self.inner.delete(path, mode)
    }

    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> Result<(), VfsError> {
        self.inner.rename(from, to, opts)
    }

    fn discard_incomplete(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::StagingTag,
    ) -> Result<(), VfsError> {
        self.inner.discard_incomplete(path, tag)
    }
}

fn gated(vfs: &Arc<FakeVfs>, allow: u64) -> (Arc<dyn VfsProvider + Send + Sync>, Arc<Gate>) {
    let gate = Gate::new(allow);
    let provider = Arc::new(GatedProvider {
        inner: Arc::clone(vfs),
        gate: Arc::clone(&gate),
        reported_times: None,
    });
    (provider as Arc<dyn VfsProvider + Send + Sync>, gate)
}

// ------------------------------------------------------------- the tests ---

/// The frontend-api spec's headline scenario: submitted, paused, resumed and
/// cancelled using only commands, with its state read only through queries.
///
/// Held at a known write each time, so every transition is asserted on the
/// job's own reported state and on what landed in the destination — never on a
/// command having returned `Ok`.
#[test]
fn a_job_is_drivable_entirely_over_the_wire() {
    let vfs = ten_files();
    let (provider, gate) = gated(&vfs, 1);
    let mut wire = Wire::with_engine(&vfs, provider);

    let id = wire.submit(copy_ten(), ConflictPolicy::Fail);

    // One file copied, the second held at its write.
    until("the job to reach its second write", || gate.arrivals() == 2);
    assert_eq!(wire.state(id), JobState::Running);
    assert_eq!(wire.job(id).progress.items_done, 1);
    assert_eq!(wire.job(id).progress.items_total, 10);

    wire.send(Command::PauseJob { job: id })
        .expect("PauseJob must be accepted");
    // Release the held write; the worker abandons the item it was on (nothing
    // is published) and stops at the boundary, which is what a pause means.
    gate.allow(2);
    until("the job to report itself paused", || {
        wire.state(id) == JobState::Paused
    });
    assert_eq!(
        names(&vfs, "/dst"),
        vec!["f0.bin".to_owned()],
        "a paused copy stops where it was: one file landed, and no more"
    );

    wire.send(Command::ResumeJob { job: id })
        .expect("ResumeJob must be accepted");
    until("the job to be running again", || {
        wire.state(id) == JobState::Running
    });
    until("the resumed job to reach its next write", || {
        gate.arrivals() == 3
    });

    wire.send(Command::CancelJob { job: id })
        .expect("CancelJob must be accepted");
    gate.open();
    until("the job to settle cancelled", || {
        wire.state(id) == JobState::Cancelled
    });
    assert_eq!(
        names(&vfs, "/dst"),
        vec!["f0.bin".to_owned()],
        "a cancelled copy copies nothing further — nine files stayed put"
    );
    assert!(
        wire.job(id).state.is_terminal(),
        "Cancelled is terminal, so nothing more will happen on its own"
    );
}

/// `SubmitJob` answers with the id, and the id names that job — the reason a
/// command produces a value at all (`QueryResult::JobQueued`'s doc comment).
#[test]
fn submit_answers_with_an_id_that_names_the_job_it_queued() {
    let vfs = ten_files();
    let (provider, gate) = gated(&vfs, 0);
    let mut wire = Wire::with_engine(&vfs, provider);

    let first = wire.submit(copy_ten(), ConflictPolicy::Fail);
    let second = wire.submit(
        JobSubmission::Mkdir {
            path: rp("/dst/made"),
        },
        ConflictPolicy::Fail,
    );
    assert_ne!(
        first, second,
        "two submissions must be told apart by their ids"
    );

    let found = wire.job(second);
    assert_eq!(found.id, second);
    assert_eq!(found.verb, "mkdir");

    let listed = match wire.ask(Query::Jobs).expect("Query::Jobs must answer") {
        QueryResult::Jobs(jobs) => jobs,
        other => panic!("expected QueryResult::Jobs, got {other:?}"),
    };
    assert_eq!(
        listed.iter().map(|j| j.id).collect::<Vec<_>>(),
        vec![first, second],
        "the queue lists every job it holds, oldest first"
    );

    // And the second job really runs: the directory it names appears.
    gate.open();
    until("the mkdir job to finish", || {
        wire.state(second).is_terminal()
    });
    assert!(
        names(&vfs, "/dst").contains(&"made".to_owned()),
        "a queued mkdir must actually create the directory"
    );
}

/// 8.7's refusal, still bought: with no engine attached, every one of the job
/// commands and three queries is refused explicitly rather than accepted and
/// dropped.
#[test]
fn the_whole_job_surface_still_refuses_a_workspace_with_no_engine() {
    let vfs = ten_files();
    let mut wire = Wire::without_engine(&vfs);
    let job = JobId::new(1);

    let commands = [
        Command::SubmitJob {
            submission: copy_ten(),
            conflict: ConflictPolicy::Fail,
            error: ErrorPolicy::Continue,
        },
        Command::PauseJob { job },
        Command::ResumeJob { job },
        Command::ResumeRecovered { job },
        Command::CancelJob { job },
        Command::ResolveConflict {
            job,
            decision: ConflictDecision::Skip,
            apply_to_all: false,
            expected_generation: None,
        },
    ];
    for command in commands {
        let err = wire
            .send(command.clone())
            .expect_err("a workspace with no engine must refuse {command:?}");
        assert_eq!(err.kind, ApiErrorKind::NoEngine, "for {command:?}");
    }

    let queries = [
        Query::Jobs,
        Query::Job { job },
        Query::JobErrors {
            job,
            offset: 0,
            len: 10,
        },
    ];
    for query in queries {
        let err = wire
            .ask(query.clone())
            .expect_err("a workspace with no engine must refuse {query:?}");
        assert_eq!(err.kind, ApiErrorKind::NoEngine, "for {query:?}");
    }

    assert!(
        names(&vfs, "/dst").is_empty(),
        "a refused submission must not have moved a byte"
    );
}

/// An id naming no job: a successful "no such job" for the query whose result
/// type says so, and a refusal for the commands, which the engine treats as a
/// caller that has lost track of what it is talking to.
///
/// The asymmetry between the two queries is deliberate and is pinned here so
/// that nobody "fixes" it into consistency. `QueryResult::Job` is an `Option`,
/// so it can say *no such job* — and does. `JobErrorWindow` cannot: an empty
/// window is the answer a real job that failed nothing gives, so answering one
/// for an id that names nothing would make the two indistinguishable. Inside
/// the pinned v3 shape a refusal is the only non-lying answer available.
#[test]
fn an_unknown_job_id_answers_none_for_the_query_and_fails_for_the_commands() {
    let vfs = ten_files();
    let (provider, _gate) = gated(&vfs, 0);
    let mut wire = Wire::with_engine(&vfs, provider);
    let job = JobId::new(4_242);

    assert_eq!(
        wire.ask(Query::Job { job })
            .expect("Query::Job must answer"),
        QueryResult::Job(None),
        "an unknown id is a successful `no such job`, not an error"
    );

    let err = wire
        .ask(Query::JobErrors {
            job,
            offset: 0,
            len: 10,
        })
        .expect_err("an error window cannot express `no such job`, so it refuses");
    assert_eq!(err.kind, ApiErrorKind::Ops);
    assert!(
        err.reason.contains("4242"),
        "the refusal must name the id it could not find, got: {}",
        err.reason
    );

    for command in [
        Command::PauseJob { job },
        Command::ResumeJob { job },
        Command::ResumeRecovered { job },
        Command::CancelJob { job },
        Command::ResolveConflict {
            job,
            decision: ConflictDecision::Skip,
            apply_to_all: false,
            expected_generation: None,
        },
    ] {
        let err = wire
            .send(command.clone())
            .expect_err("a command naming no job must fail");
        assert_eq!(err.kind, ApiErrorKind::Ops, "for {command:?}");
        assert!(
            err.reason.contains("4242"),
            "the refusal must name the id it could not find, got: {}",
            err.reason
        );
    }
}

fn paused_copy_before_reopen(
    provider: Arc<dyn VfsProvider + Send + Sync>,
    directory: &std::path::Path,
) -> JobId {
    let (arrived, arrivals) = std::sync::mpsc::channel();
    let (release, releases) = std::sync::mpsc::channel();
    let releases = Mutex::new(releases);
    let journal = quickthorn_ops::Journal::open(directory.join("queue.jsonl")).expect("journal");
    let engine = Arc::new(
        quickthorn_ops::Engine::open(provider, journal, move |event| {
            if event.generation == 1 {
                arrived.send(event.job).expect("initial event");
                releases
                    .lock()
                    .expect("gate")
                    .recv_timeout(Duration::from_secs(30))
                    .expect("release");
            }
        })
        .expect("engine"),
    );
    let submitter = engine.clone();
    let thread = std::thread::spawn(move || {
        submitter.submit(quickthorn_ops::JobSpec::new(
            quickthorn_ops::JobRequest::Copy {
                sources: vec![vp("/a.txt")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
    });
    let id = arrivals
        .recv_timeout(Duration::from_secs(30))
        .expect("submission boundary");
    engine.pause(id).expect("pause before worker admission");
    release.send(()).expect("release submission");
    assert_eq!(thread.join().expect("submitter").expect("submit"), id);
    until("paused producer", || {
        engine.job(id).unwrap().state == JobState::Paused
    });
    let paused = engine.job(id).expect("paused job");
    assert!(paused.parked_on.is_none());
    assert!(paused.parked_failure.is_none());
    assert_eq!(paused.progress.items_done, 0);
    drop(engine);
    id
}

/// Recovered work is `Queued`, not `Paused`: `ResumeJob` must refuse it, and
/// only `ResumeRecovered` may start it — the frontend-api / FINDING-7 wire.
///
/// The fixture is a real journal reopen (not an in-memory pause): recovery
/// puts the unfinished job back and starts nothing until the command asks.
#[test]
fn a_recovered_queued_job_resumes_only_via_resume_recovered() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"mine".to_vec())
            .dir("/dst")
            .file_with_content("/dst/a.txt", b"theirs".to_vec())
            .build(),
    );
    let provider = Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>;

    let id = paused_copy_before_reopen(provider.clone(), dir.path());

    let mut wire = Wire::with_reopened_engine(&vfs, provider, dir.path());
    assert_eq!(
        wire.state(id),
        JobState::Queued,
        "recovery puts unfinished work back and starts nothing"
    );

    let refused = wire
        .send(Command::ResumeJob { job: id })
        .expect_err("ResumeJob must refuse a recovered Queued job");
    assert_eq!(refused.kind, ApiErrorKind::Ops);
    assert!(
        refused.reason.contains("not paused") || refused.reason.contains("Queued"),
        "the refusal must say why ResumeJob cannot start it, got: {}",
        refused.reason
    );
    assert_eq!(
        wire.state(id),
        JobState::Queued,
        "a refused ResumeJob must leave the recovered job idle"
    );
    assert_eq!(
        read(&vfs, "/dst/a.txt"),
        b"theirs",
        "nothing may land until ResumeRecovered starts the job"
    );

    wire.send(Command::ResumeRecovered { job: id })
        .expect("ResumeRecovered must be accepted for a recovered Queued job");
    until("the resumed recovered job to park again", || {
        wire.state(id) == JobState::AwaitingDecision
    });

    wire.send(Command::ResolveConflict {
        job: id,
        decision: ConflictDecision::Overwrite,
        apply_to_all: false,
        expected_generation: None,
    })
    .expect("ResolveConflict must be accepted");
    until("the recovered job to finish after resolve", || {
        wire.state(id).is_terminal()
    });
    assert_eq!(
        read(&vfs, "/dst/a.txt"),
        b"mine",
        "ResumeRecovered must have started real work, not merely returned Ok"
    );
}

/// command-registry spec (phase-3b): `queue.resume_recovered` via
/// `Command::Execute` reaches the same resume path as `Command::ResumeRecovered`.
#[test]
fn execute_queue_resume_recovered_starts_the_named_recovered_job() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"mine".to_vec())
            .dir("/dst")
            .file_with_content("/dst/a.txt", b"theirs".to_vec())
            .build(),
    );
    let provider = Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>;

    let id = paused_copy_before_reopen(provider.clone(), dir.path());

    let mut wire = Wire::with_reopened_engine(&vfs, provider, dir.path());
    assert_eq!(wire.state(id), JobState::Queued);

    wire.send(Command::Execute {
        binding_chord: None,
        id: "queue.resume_recovered".into(),
        args: serde_json::json!({ "job": id.get() }),
    })
    .expect("Execute queue.resume_recovered must be accepted");
    until("the registry-resumed recovered job to park again", || {
        wire.state(id) == JobState::AwaitingDecision
    });

    wire.send(Command::ResolveConflict {
        job: id,
        decision: ConflictDecision::Overwrite,
        apply_to_all: false,
        expected_generation: None,
    })
    .expect("ResolveConflict must be accepted");
    until("the recovered job to finish after registry resume", || {
        wire.state(id).is_terminal()
    });
    assert_eq!(
        read(&vfs, "/dst/a.txt"),
        b"mine",
        "Execute queue.resume_recovered must have started real work"
    );
}

/// command-registry spec (phase-3b): missing job id is a typed argument error
/// and leaves recovered work idle.
#[test]
fn execute_queue_resume_recovered_without_job_id_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"mine".to_vec())
            .dir("/dst")
            .file_with_content("/dst/a.txt", b"theirs".to_vec())
            .build(),
    );
    let provider = Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>;

    let id = paused_copy_before_reopen(provider.clone(), dir.path());

    let mut wire = Wire::with_reopened_engine(&vfs, provider, dir.path());
    assert_eq!(wire.state(id), JobState::Queued);

    for bad in [
        serde_json::Value::Null,
        serde_json::json!({}),
        serde_json::json!({ "name": "nope" }),
    ] {
        let err = wire
            .send(Command::Execute {
                binding_chord: None,
                id: "queue.resume_recovered".into(),
                args: bad.clone(),
            })
            .expect_err("missing job id must be refused");
        assert_eq!(
            err.kind,
            ApiErrorKind::InvalidArguments,
            "refusal must be typed InvalidArguments for {bad}, got {err:?}"
        );
        assert_eq!(
            wire.state(id),
            JobState::Queued,
            "a refused Execute must leave the recovered job idle for {bad}"
        );
        assert_eq!(
            read(&vfs, "/dst/a.txt"),
            b"theirs",
            "nothing may land after a refused Execute for {bad}"
        );
    }
}

/// `ResumeRecovered` names one job: with two recovered Queued siblings, naming
/// the higher id must start that job and leave the lower-id sibling idle.
///
/// A naive `start_ready()` after validating the id would start the lowest
/// startable Queued job instead — which this fixture makes distinguishable by
/// holding the first write so the wrongly-chosen sibling would be the one
/// observed Running.
#[test]
fn resume_recovered_starts_the_named_job_not_a_lower_queued_sibling() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/low.txt", b"low-src".to_vec())
            .file_with_content("/high.txt", b"high-src".to_vec())
            .dir("/dst")
            .build(),
    );

    let (lower, higher) = {
        struct Tombstone(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Tombstone {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }

        let (provider, gate) = gated(&vfs, 0);
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let journal =
            quickthorn_ops::Journal::open(dir.path().join("queue.jsonl")).expect("journal");
        let tombstone = Tombstone(Arc::clone(&stopped));
        let engine = quickthorn_ops::Engine::open(provider, journal, move |_| {
            let _ = &tombstone;
        })
        .expect("engine");

        let lower = engine
            .submit(quickthorn_ops::JobSpec::new(
                quickthorn_ops::JobRequest::Copy {
                    sources: vec![vp("/low.txt")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit lower");
        until("the lower job to block on its first write", || {
            gate.arrivals() == 1
        });
        assert_eq!(
            engine.job(lower).map(|j| j.state),
            Some(JobState::Running),
            "the lower job must be held mid-write so capacity stays full"
        );

        let higher = engine
            .submit(quickthorn_ops::JobSpec::new(
                quickthorn_ops::JobRequest::Copy {
                    sources: vec![vp("/high.txt")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit higher");
        assert!(
            higher.get() > lower.get(),
            "the fixture needs a higher id to name; got lower={lower:?} higher={higher:?}"
        );
        assert_eq!(
            engine.job(higher).map(|j| j.state),
            Some(JobState::Queued),
            "capacity is full, so the higher job must stay Queued until named"
        );

        drop(engine);
        gate.open();
        until("the first engine's workers to exit", || {
            stopped.load(std::sync::atomic::Ordering::SeqCst)
        });
        (lower, higher)
    };

    let (provider, gate) = gated(&vfs, 0);
    let mut wire = Wire::with_reopened_engine(&vfs, provider, dir.path());
    assert_eq!(wire.state(lower), JobState::Queued);
    assert_eq!(wire.state(higher), JobState::Queued);
    assert!(
        higher.get() > lower.get(),
        "naming the higher id is what discriminates start_ready from start-this-id"
    );

    wire.send(Command::ResumeRecovered { job: higher })
        .expect("ResumeRecovered must accept the named recovered job");

    until("either recovered job to leave Queued", || {
        wire.state(higher) != JobState::Queued || wire.state(lower) != JobState::Queued
    });
    assert_eq!(
        wire.state(higher),
        JobState::Running,
        "ResumeRecovered must start the named job, not a lower-id Queued sibling"
    );
    assert_eq!(
        wire.state(lower),
        JobState::Queued,
        "a sibling recovered job must stay Queued until capacity allows or it is also resumed"
    );
    assert!(
        vfs.metadata(&vp("/dst/high.txt")).is_err(),
        "nothing from the named job may land while its write is held"
    );
    assert!(
        vfs.metadata(&vp("/dst/low.txt")).is_err(),
        "the unnamed sibling must not have copied"
    );

    gate.open();
    until("the named job to finish after the gate opens", || {
        wire.state(higher).is_terminal()
    });
    assert_eq!(
        read(&vfs, "/dst/high.txt"),
        b"high-src",
        "the named job must be the one whose bytes land"
    );
}

/// The conflict-policy spec's boundary scenario: the collision is readable as
/// plain data through a query and settled by an ordinary command, and the
/// filesystem shows the decision.
#[test]
fn a_parked_conflict_is_readable_and_resolvable_as_plain_data() {
    let vfs = three_collisions();
    let mut wire = Wire::with_engine(&vfs, Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>);

    let id = wire.submit(copy_three(), ConflictPolicy::Ask);
    until("the job to park on its first collision", || {
        wire.state(id) == JobState::AwaitingDecision
    });

    let parked = wire
        .job(id)
        .parked_on
        .expect("a parked job says what it hit");
    assert_eq!(parked.target.as_str(), "/dst/a.txt");
    assert_eq!(
        parked.source.as_ref().map(|path| path.as_str()),
        Some("/a.txt"),
        "a parked conflict must name the colliding source"
    );
    assert!(
        !parked.existing_is_dir,
        "a file is in the way, not a folder"
    );
    assert_eq!(parked.existing_size, 8, "`theirs-a` is eight bytes");
    assert_eq!(
        read(&vfs, "/dst/a.txt"),
        b"theirs-a",
        "a parked job has written nothing"
    );

    wire.send(Command::ResolveConflict {
        job: id,
        decision: ConflictDecision::Overwrite,
        apply_to_all: true,
        expected_generation: None,
    })
    .expect("ResolveConflict must be accepted");

    until("the resolved job to finish", || {
        wire.state(id).is_terminal()
    });
    assert_eq!(
        read(&vfs, "/dst/a.txt"),
        b"mine-a",
        "the decision must reach the filesystem, not merely the job's state"
    );
    assert_eq!(read(&vfs, "/dst/b.txt"), b"mine-b");
    assert_eq!(read(&vfs, "/dst/c.txt"), b"mine-c");
}

/// Task 8.8: an omitted `apply_to_all` means *this one*, never *all of them* —
/// asserted on a command deserialized without the field, so the default the
/// wire actually applies is the one under test.
#[test]
fn apply_to_all_omitted_settles_only_this_collision() {
    let vfs = three_collisions();
    let mut wire = Wire::with_engine(&vfs, Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>);

    let id = wire.submit(copy_three(), ConflictPolicy::Ask);
    until("the job to park on its first collision", || {
        wire.state(id) == JobState::AwaitingDecision
    });

    let resolve: Command = serde_json::from_str(&format!(
        r#"{{"ResolveConflict":{{"job":{},"decision":"Overwrite"}}}}"#,
        id.get()
    ))
    .expect("a resolution without `apply_to_all` must deserialize");
    wire.send(resolve)
        .expect("ResolveConflict must be accepted");

    until("the job to park again on the next collision", || {
        wire.job(id)
            .parked_on
            .is_some_and(|c| c.target.as_str() == "/dst/b.txt")
    });
    assert_eq!(wire.state(id), JobState::AwaitingDecision);
    assert_eq!(
        read(&vfs, "/dst/a.txt"),
        b"mine-a",
        "the answered collision was settled"
    );
    assert_eq!(
        read(&vfs, "/dst/b.txt"),
        b"theirs-b",
        "a decision about one file must not settle the next"
    );
}

/// The submitted conflict policy is carried through verbatim, not defaulted:
/// the same job under `Skip` and under `Overwrite` leaves the destination in
/// two different states.
#[test]
fn the_submitted_conflict_policy_is_honoured_not_defaulted() {
    let skipped = three_collisions();
    let mut wire = Wire::with_engine(
        &skipped,
        Arc::clone(&skipped) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let id = wire.submit(copy_three(), ConflictPolicy::Skip);
    until("the skipping job to finish", || {
        wire.state(id).is_terminal()
    });
    assert_eq!(
        read(&skipped, "/dst/a.txt"),
        b"theirs-a",
        "`Skip` must leave the occupant alone"
    );
    assert_eq!(wire.job(id).skipped, 3);
    assert_eq!(wire.state(id), JobState::CompletedWithErrors);

    let overwritten = three_collisions();
    let mut wire = Wire::with_engine(
        &overwritten,
        Arc::clone(&overwritten) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let id = wire.submit(copy_three(), ConflictPolicy::Overwrite);
    until("the overwriting job to finish", || {
        wire.state(id).is_terminal()
    });
    assert_eq!(
        read(&overwritten, "/dst/a.txt"),
        b"mine-a",
        "`Overwrite` must replace it — the policy the caller sent is the one that runs"
    );
    assert_eq!(wire.job(id).skipped, 0);
}

/// ADR-0002 for jobs: a job's failures are read through a window, with the
/// total beside it, so a job over a hundred thousand entries answers in
/// bounded bytes.
#[test]
fn job_errors_are_windowed_with_the_total_reported_separately() {
    let vfs = three_collisions();
    let mut wire = Wire::with_engine(&vfs, Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>);

    // `Fail` records each occupied destination as a failure and touches
    // nothing — three failures, in plan order.
    let id = wire.submit(copy_three(), ConflictPolicy::Fail);
    until("the failing job to finish", || wire.state(id).is_terminal());
    assert_eq!(wire.job(id).failure_count, 3);

    let mut window = |offset: u64, len: u32| match wire
        .ask(Query::JobErrors {
            job: id,
            offset,
            len,
        })
        .expect("Query::JobErrors must answer")
    {
        QueryResult::JobErrors(window) => window,
        other => panic!("expected QueryResult::JobErrors, got {other:?}"),
    };

    let all = window(0, 10);
    assert_eq!(all.total, 3);
    assert_eq!(
        all.errors
            .iter()
            .map(|e| e.path.as_str().to_owned())
            .collect::<Vec<_>>(),
        vec!["/dst/a.txt", "/dst/b.txt", "/dst/c.txt"]
    );
    assert!(
        all.errors.iter().all(|e| !e.reason.is_empty()),
        "every recorded failure must say why"
    );

    let narrow = window(1, 1);
    assert_eq!(
        narrow.errors.len(),
        1,
        "`len` bounds the answer, whatever the job's size"
    );
    assert_eq!(narrow.errors[0].path.as_str(), "/dst/b.txt");
    assert_eq!(
        narrow.total, 3,
        "the total is reported beside the window, not derived from it"
    );

    let past_the_end = window(99, 10);
    assert!(past_the_end.errors.is_empty());
    assert_eq!(past_the_end.total, 3);
}

#[test]
fn job_errors_keep_the_same_paths_and_reasons_after_reopen_and_compaction() {
    let vfs = three_collisions();
    let dir = tempfile::tempdir().expect("journal directory");
    let provider = Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>;
    let mut wire = Wire::with_reopened_engine(&vfs, Arc::clone(&provider), dir.path());
    let id = wire.submit(copy_three(), ConflictPolicy::Fail);
    until("the failing job to finish", || wire.state(id).is_terminal());
    let query = Query::JobErrors {
        job: id,
        offset: 0,
        len: wire.job(id).failure_count as u32,
    };
    let QueryResult::JobErrors(expected) = wire.ask(query.clone()).expect("live job errors") else {
        panic!("expected job errors");
    };
    assert!(!expected.errors.is_empty());
    drop(wire);

    let mut reopened = Wire::with_reopened_engine(&vfs, Arc::clone(&provider), dir.path());
    assert_eq!(
        reopened.ask(query.clone()).expect("recovered job errors"),
        QueryResult::JobErrors(expected.clone()),
    );
    drop(reopened);

    let mut journal =
        quickthorn_ops::Journal::open(dir.path().join("queue.jsonl")).expect("journal");
    assert!(journal.compact().expect("compact failed job"));
    drop(journal);

    let mut compacted = Wire::with_reopened_engine(&vfs, provider, dir.path());
    assert_eq!(
        compacted.ask(query).expect("compacted job errors"),
        QueryResult::JobErrors(expected),
    );
}

/// A submission carrying a path the VFS cannot parse fails as the same typed
/// error every other path on the wire gets — before anything is queued.
#[test]
fn a_submission_with_an_unparseable_path_is_a_typed_error_and_queues_nothing() {
    let vfs = ten_files();
    let (provider, _gate) = gated(&vfs, 0);
    let mut wire = Wire::with_engine(&vfs, provider);

    let err = wire
        .send(Command::SubmitJob {
            submission: JobSubmission::Copy {
                options: Default::default(),
                sources: vec![rp("src/f0.bin")],
                destination: rp("/dst"),
            },
            conflict: ConflictPolicy::Fail,
            error: ErrorPolicy::Continue,
        })
        .expect_err("a relative path is not a VPath");
    assert_eq!(err.kind, ApiErrorKind::InvalidPath);

    match wire.ask(Query::Jobs).expect("Query::Jobs must answer") {
        QueryResult::Jobs(jobs) => assert!(jobs.is_empty(), "a rejected submission queues nothing"),
        other => panic!("expected QueryResult::Jobs, got {other:?}"),
    }
}

#[test]
fn transfer_wire_submission_filters_and_types_speed_limit_refusals() {
    let vfs = ten_files();
    let mut wire = Wire::with_engine(&vfs, Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>);
    let mut submission = copy_ten();
    let JobSubmission::Copy {
        options, sources, ..
    } = &mut submission
    else {
        panic!("copy fixture");
    };
    let excluded = sources.len() as u64 - 1;
    options.filter = Some(quickthorn_api::TransferFilter {
        include: vec!["f0.bin".into()],
        ..Default::default()
    });
    let job = wire.submit(submission, ConflictPolicy::Fail);
    until("filtered copy settles", || wire.state(job).is_terminal());
    assert_eq!(names(&vfs, "/dst"), ["f0.bin"]);
    let transfer = wire.job(job).transfer.expect("copy reports transfer facts");
    assert_eq!(
        transfer
            .progress
            .filter_counts
            .expect("filter counts")
            .files_excluded,
        excluded
    );

    let terminal = wire
        .send(Command::SetJobSpeedLimit { job, limit: None })
        .expect_err("finished job refuses");
    assert_eq!(
        terminal.kind,
        ApiErrorKind::TerminalTransferSpeedLimit { job }
    );
    let invalid = quickthorn_ops::MIN_TRANSFER_SPEED_LIMIT - 1;
    let out_of_range = wire
        .send(Command::SetJobSpeedLimit {
            job,
            limit: Some(invalid),
        })
        .expect_err("rate below minimum refuses");
    assert_eq!(
        out_of_range.kind,
        ApiErrorKind::InvalidTransferSpeedLimit {
            limit: invalid,
            min: quickthorn_ops::MIN_TRANSFER_SPEED_LIMIT,
            max: quickthorn_ops::MAX_TRANSFER_SPEED_LIMIT,
        }
    );
}

#[test]
fn review_43_serialized_bad_filter_pattern_gets_the_typed_refusal() {
    let vfs = ten_files();
    let mut wire = Wire::with_engine(&vfs, Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>);
    let cap = quickthorn_api::FIND_MAX_EXCLUDE_PATTERNS;
    for (field, patterns, index) in [
        ("exclude_folders", vec!["a/b".to_owned()], 0),
        ("include", vec!["*".to_owned(); cap + 1], cap),
    ] {
        let mut submission = serde_json::to_value(copy_ten()).expect("encode copy");
        submission["Copy"]["options"] = serde_json::json!({ "filter": { (field): patterns } });
        let wire_command = serde_json::json!({
            "SubmitJob": {
                "submission": submission,
                "conflict": "Fail",
                "error": "Continue",
            }
        });
        let command: Command =
            serde_json::from_value(wire_command).expect("a well-formed request decodes");
        let refused = wire.send(command).expect_err("an invalid pattern refuses");
        assert_eq!(
            refused.kind,
            ApiErrorKind::InvalidTransferPattern {
                field: field.to_owned(),
                index,
            }
        );
    }
    match wire.ask(Query::Jobs).expect("Query::Jobs must answer") {
        QueryResult::Jobs(jobs) => assert!(jobs.is_empty(), "{jobs:?}"),
        other => panic!("expected QueryResult::Jobs, got {other:?}"),
    }
}

#[test]
fn clear_history_dismiss_and_palette_command_remove_terminal_jobs_and_keep_active_work() {
    let vfs = three_collisions();
    let mut wire = Wire::with_engine(&vfs, Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>);

    let failed_one = wire.submit(copy_three(), ConflictPolicy::Fail);
    until("first failing job to settle", || {
        wire.state(failed_one).is_terminal()
    });
    let failed_two = wire.submit(copy_three(), ConflictPolicy::Fail);
    until("second failing job to settle", || {
        wire.state(failed_two).is_terminal()
    });
    let parked = wire.submit(copy_three(), ConflictPolicy::Ask);
    until("third job to park on collision", || {
        wire.state(parked) == JobState::AwaitingDecision
    });

    // Active/parked jobs cannot be dismissed.
    let err = wire
        .send(Command::DismissHistoryJob { job: parked })
        .expect_err("parked job must refuse history dismissal");
    assert_eq!(err.kind, ApiErrorKind::Ops);

    // Dismiss one finished job.
    wire.send(Command::DismissHistoryJob { job: failed_one })
        .expect("dismissing terminal job must succeed");
    assert!(matches!(
        wire.ask(Query::Job { job: failed_one }),
        Ok(QueryResult::Job(None))
    ));
    let summary = match wire.ask(Query::QueueSummary).expect("summary") {
        QueryResult::QueueSummary(s) => s,
        other => panic!("expected QueueSummary, got {other:?}"),
    };
    assert_eq!(summary.history_total, 1);
    assert_eq!(summary.active_total, 1);

    // Clear the remaining history through the registered palette command id.
    wire.send(Command::Execute {
        id: "queue.clear_history".into(),
        args: serde_json::Value::Null,
        binding_chord: None,
    })
    .expect("queue.clear_history command must execute");
    let summary = match wire.ask(Query::QueueSummary).expect("summary after clear") {
        QueryResult::QueueSummary(s) => s,
        other => panic!("expected QueueSummary, got {other:?}"),
    };
    assert_eq!(summary.history_total, 0);
    assert_eq!(summary.unreviewed_issue_total, 0);
    assert_eq!(summary.active_total, 1);
    assert_eq!(wire.state(parked), JobState::AwaitingDecision);

    // Clean up the parked job before dropping the engine.
    wire.send(Command::CancelJob { job: parked })
        .expect("cancel parked job");
    until("parked job cancelled", || wire.state(parked).is_terminal());
}

#[test]
fn terminal_issue_acknowledgement_survives_reopen_through_the_wire() {
    let vfs = three_collisions();
    let dir = tempfile::tempdir().expect("journal dir");
    let failed_id;
    {
        let mut wire = Wire::with_reopened_engine(
            &vfs,
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
            dir.path(),
        );
        failed_id = wire.submit(copy_three(), ConflictPolicy::Fail);
        until("failing job to settle", || {
            wire.state(failed_id).is_terminal()
        });
        let before = match wire.ask(Query::QueueSummary).expect("summary before ack") {
            QueryResult::QueueSummary(s) => s,
            other => panic!("expected QueueSummary, got {other:?}"),
        };
        assert_eq!(before.unreviewed_issue_total, 1);

        let failure_count = wire.job(failed_id).failure_count;
        wire.send(Command::AcknowledgeIssues {
            job: failed_id,
            version: failure_count,
        })
        .expect("AcknowledgeIssues must succeed");
        let after = match wire.ask(Query::QueueSummary).expect("summary after ack") {
            QueryResult::QueueSummary(s) => s,
            other => panic!("expected QueueSummary, got {other:?}"),
        };
        assert_eq!(after.unreviewed_issue_total, 0);
    }

    let mut reopened = Wire::with_reopened_engine(
        &vfs,
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        dir.path(),
    );
    let summary = match reopened
        .ask(Query::QueueSummary)
        .expect("summary after reopen")
    {
        QueryResult::QueueSummary(s) => s,
        other => panic!("expected QueueSummary, got {other:?}"),
    };
    assert_eq!(summary.history_total, 1);
    assert_eq!(
        summary.unreviewed_issue_total, 0,
        "acknowledged terminal error must not resurrect after reopen"
    );
    assert_eq!(reopened.job(failed_id).failure_count, 3);
}

#[test]
fn elevated_retry_reviews_only_failure_evidence_and_checks_the_digest() {
    use quickthorn_testkit::{FakeElevationPort, FaultRule, OpKind};
    let root = if cfg!(windows) {
        r"C:\fixture"
    } else {
        "/fixture"
    };
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .dir("/dst")
            .file_with_content("/source", b"data")
            .build()
            .with_native_root(root.into()),
    );
    let mut wire = Wire::with_engine(&vfs, vfs.clone());
    let engine = wire.ws.engine().unwrap().clone();
    let port = Arc::new(FakeElevationPort::new(vfs.clone()));
    engine.set_elevation_port(port.clone());
    let target = vp("/dst/out");
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::AccessDenied {
                path: target.display(),
            },
        )
        .on_path(&target),
    );
    let job = engine
        .submit(
            quickthorn_ops::JobSpec::new(
                quickthorn_ops::JobRequest::CopyTo {
                    source: vp("/source"),
                    target: target.clone(),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Continue),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    // Both panes read their folder in the background. Those reads must not count
    // as work the question below caused.
    until("both panes to list", || vfs.call_count(OpKind::List) >= 2);
    let before = vfs.call_count(OpKind::List);
    let query = Query::JobErrors {
        job,
        offset: 0,
        len: 1,
    };
    let QueryResult::JobErrors(errors) = wire.ask(query.clone()).unwrap() else {
        panic!()
    };
    assert_eq!(
        errors.errors[0].elevation.as_ref().unwrap().eligibility,
        quickthorn_api::ElevationEligibility::Eligible
    );
    assert_eq!(before, vfs.call_count(OpKind::List));
    let request = |dry_run, expect_digest, len| Command::RetryElevated {
        job,
        items: vec![],
        generation: None,
        dry_run,
        expect_digest,
        offset: 0,
        len,
    };
    assert!(matches!(
        wire.send(request(true, None, 129)).unwrap_err().kind,
        ApiErrorKind::WindowLenExceeded { .. }
    ));
    let Some(QueryResult::ElevationPlan(plan)) = wire.send(request(true, None, 128)).unwrap()
    else {
        panic!()
    };
    assert_eq!(plan.count, 1);
    assert!(vfs.metadata(&target).is_err());
    engine.set_elevation_enabled(false);
    let QueryResult::JobErrors(errors) = wire.ask(query).unwrap() else {
        panic!()
    };
    assert_eq!(
        errors.errors[0].elevation.as_ref().unwrap().eligibility,
        quickthorn_api::ElevationEligibility::Ineligible {
            reason: quickthorn_api::ElevationReason::DisabledBySetting
        }
    );
    assert!(wire.send(request(false, None, 128)).is_err());
    engine.set_elevation_enabled(true);
    vfs.set_attributes(
        &vp("/source"),
        &quickthorn_vfs::SetAttributesRequest {
            mtime: Some(42),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(wire.send(request(false, Some(plan.digest), 128)).is_err());
    assert!(port.requests().is_empty());
}

#[test]
fn elevated_retry_pages_five_hundred_actions_and_reports_other_failures() {
    use quickthorn_testkit::{FakeElevationPort, FaultRule, OpKind};
    let root = if cfg!(windows) {
        r"C:\fixture"
    } else {
        "/fixture"
    };
    let mut builder = FakeVfs::builder().dir("/panes").dir("/dst");
    let mut sources = Vec::new();
    for i in 0..501 {
        let path = format!("/file-{i}");
        builder = builder.file_with_content(&path, b"data");
        sources.push(vp(&path));
    }
    let vfs = Arc::new(builder.build().with_native_root(root.into()));
    for i in 0..501 {
        let target = vp(&format!("/dst/file-{i}"));
        let error = if i == 500 {
            VfsError::Io {
                message: "access denied".into(),
            }
        } else {
            VfsError::AccessDenied {
                path: target.display(),
            }
        };
        vfs.schedule(FaultRule::fail(OpKind::Write, error).on_path(&target));
    }
    let mut wire = Wire::with_engine(&vfs, vfs.clone());
    let engine = wire.ws.engine().unwrap().clone();
    let port = Arc::new(FakeElevationPort::new(vfs.clone()));
    engine.set_elevation_port(port.clone());
    let job = engine
        .submit(
            quickthorn_ops::JobSpec::new(
                quickthorn_ops::JobRequest::Copy {
                    sources,
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Continue),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    let mut review = |offset| {
        let Some(QueryResult::ElevationPlan(plan)) = wire
            .send(Command::RetryElevated {
                job,
                items: vec![],
                generation: None,
                dry_run: true,
                expect_digest: None,
                offset,
                len: 128,
            })
            .unwrap()
        else {
            panic!("missing plan")
        };
        plan
    };
    let first = review(0);
    assert_eq!(
        (first.count, first.prompts, first.actions.len()),
        (500, 1, 128)
    );
    assert_eq!(first.ineligible_count, 1);
    assert_eq!(
        first.ineligible[0].reason,
        quickthorn_api::ElevationReason::NotAccessDenied
    );
    let last = review(384);
    assert_eq!(last.digest, first.digest);
    assert_eq!(last.actions.len(), 116);
    assert!(port.requests().is_empty());
    assert!(vfs.metadata(&vp("/dst/file-1")).is_err());
}
