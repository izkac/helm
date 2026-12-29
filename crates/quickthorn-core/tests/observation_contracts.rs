//! The observation contracts added by task 3.1 (`workspace-operations-redesign`),
//! driven the way a frontend drives them: only through `handle_command` and
//! `handle_query`, never by peeking at `quickthorn_ops::Engine` directly — the same
//! restraint `tests/job_surface.rs` documents and for the same reason.
//!
//! Covers: oversize row-window refusal (checked at the API boundary, before
//! the engine is ever asked), zero-length count-only reads, an unknown job
//! distinguished from a known job whose file-outcome detail has expired, the
//! acknowledgement command, and that mapping the engine's facts onto the wire
//! preserves them faithfully.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, Command, ConflictPolicy, ErrorPolicy, FileOutcomeRow, JobId, JobState,
    JobSubmission, Phase, Query, QueryResult, QueueView, RouteSummary, VPathRepr,
    MAX_ROW_WINDOW_LEN,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_ops::{Engine, MAX_FILE_OUTCOMES_PER_JOB, MAX_FILE_OUTCOME_WINDOW};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath, VfsError, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn rp(path: &str) -> VPathRepr {
    VPathRepr::from(path)
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn mounts(vfs: Arc<dyn VfsProvider + Send + Sync>) -> MountTable {
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), vfs);
    table
}

/// Block until `predicate` holds, failing with a message rather than hanging
/// — copied from `quickthorn-ops`'s `tests/queue_views.rs` (each integration test
/// file is its own crate, so private test infrastructure cannot be shared
/// across them).
fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

// -------------------------------------------------------- held provider ---
//
// Trimmed from `quickthorn-ops`'s `tests/queue_views.rs` `Gate`/`GatedProvider`:
// only the write-hold path this file's tests need. Lets a test observe a job
// mid-flight (genuinely `Running`, genuinely still `Active`) instead of
// racing a background worker thread that may already have finished by the
// time a query is sent.

struct Gate {
    state: Mutex<GateState>,
    changed: std::sync::Condvar,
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
            changed: std::sync::Condvar::new(),
        })
    }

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

    /// Let everything through from now on.
    fn open(&self) {
        self.state.lock().expect("lock").open = true;
        self.changed.notify_all();
    }
}

struct GatedProvider {
    inner: Arc<FakeVfs>,
    gate: Arc<Gate>,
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
        self.inner.metadata(path)
    }

    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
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

/// A [`Wire`] whose destination writes block on `Gate` until released — lets
/// a test observe a job while it is genuinely still `Running`/`Active`.
fn gated_wire(vfs: &Arc<FakeVfs>, allow: u64) -> (Wire, Arc<Gate>) {
    let gate = Gate::new(allow);
    let provider = Arc::new(GatedProvider {
        inner: Arc::clone(vfs),
        gate: Arc::clone(&gate),
    });
    (
        Wire::with_provider(provider as Arc<dyn VfsProvider + Send + Sync>),
        gate,
    )
}

struct Wire {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    engine: Arc<Engine>,
}

impl Wire {
    fn new(vfs: &Arc<FakeVfs>) -> Self {
        Self::with_provider(Arc::clone(vfs) as Arc<dyn VfsProvider + Send + Sync>)
    }

    /// Same wiring as [`Self::new`], but over any provider — the escape
    /// hatch [`gated_wire`] uses to run a real engine over a write-gated
    /// provider instead of a bare [`FakeVfs`].
    fn with_provider(provider: Arc<dyn VfsProvider + Send + Sync>) -> Self {
        let mut ws = Workspace::new(mounts(Arc::clone(&provider)), vp("/panes"), vp("/panes"))
            .expect("workspace must open");
        let engine = Arc::new(Engine::new(Arc::clone(&provider), ws.job_event_sink()));
        ws.attach_engine(Arc::clone(&engine));
        Self {
            ws,
            registry: build_registry().expect("registry must build"),
            keymap: default_keymap().expect("shipped default keymap must load"),
            engine,
        }
    }

    fn send(&mut self, cmd: Command) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
        handle_command(&mut self.ws, &self.registry, cmd)
    }

    fn ask(&mut self, q: Query) -> Result<QueryResult, quickthorn_api::ApiError> {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, q)
    }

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

    fn wait(&self, id: JobId) -> JobState {
        self.engine
            .wait(id)
            .unwrap_or_else(|| panic!("job {id} never reached a terminal state"))
    }
}

fn copy_one(from: &str, to_dir: &str) -> JobSubmission {
    JobSubmission::Copy {
        options: Default::default(),
        sources: vec![rp(from)],
        destination: rp(to_dir),
    }
}

// ------------------------------------------------------ bounded windows ---

/// `quickthorn_api::MAX_ROW_WINDOW_LEN`'s doc comment claims this equals
/// `quickthorn_ops::MAX_FILE_OUTCOME_WINDOW`; pinned here so the two constants
/// cannot silently drift apart (`quickthorn-api` cannot depend on `quickthorn-ops`, so
/// they cannot share one definition).
#[test]
fn the_api_row_window_cap_matches_the_engines_file_outcome_window_cap() {
    assert_eq!(MAX_ROW_WINDOW_LEN, MAX_FILE_OUTCOME_WINDOW);
}

#[test]
fn queue_window_rejects_oversize_request_without_touching_the_engine() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut wire = Wire::new(&vfs);

    let requested = MAX_ROW_WINDOW_LEN + 1;
    let err = wire
        .ask(Query::QueueWindow {
            filter: None,
            view: QueueView::Active,
            offset: 0,
            len: requested,
        })
        .expect_err("a request over the cap must be refused");
    assert_eq!(
        err.kind,
        ApiErrorKind::WindowLenExceeded {
            requested,
            max: MAX_ROW_WINDOW_LEN
        }
    );
}

#[test]
fn file_outcome_window_rejects_oversize_request_even_for_an_unknown_job() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut wire = Wire::new(&vfs);

    // The bound check must fire before the engine is ever asked whether the
    // job exists at all — an oversize request against a job that does not
    // exist still answers `WindowLenExceeded`, never `UnknownJob`
    // (frontend-api spec: "without materializing the full job").
    let requested = MAX_ROW_WINDOW_LEN + 1;
    let err = wire
        .ask(Query::FileOutcomeWindow {
            job: JobId::new(999_999),
            offset: 0,
            len: requested,
        })
        .expect_err("a request over the cap must be refused");
    assert_eq!(
        err.kind,
        ApiErrorKind::WindowLenExceeded {
            requested,
            max: MAX_ROW_WINDOW_LEN
        }
    );
}

#[test]
fn queue_window_zero_length_is_a_valid_count_only_read() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"a".to_vec())
            .dir("/out")
            .build(),
    );
    let mut wire = Wire::new(&vfs);
    let job = wire.submit(copy_one("/a.txt", "/out"), ConflictPolicy::Fail);
    assert_eq!(wire.wait(job), JobState::Completed);

    let window = match wire
        .ask(Query::QueueWindow {
            filter: None,
            view: QueueView::History,
            offset: 0,
            len: 0,
        })
        .expect("zero-length window must still succeed")
    {
        QueryResult::QueueWindow(window) => window,
        other => panic!("expected QueryResult::QueueWindow, got {other:?}"),
    };
    assert!(window.jobs.is_empty(), "len 0 must carry no row payload");
    assert_eq!(window.total, 1, "the count must still be reported");
}

#[test]
fn file_outcome_window_zero_length_is_a_valid_count_only_read() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"a".to_vec())
            .dir("/out")
            .build(),
    );
    let mut wire = Wire::new(&vfs);
    let job = wire.submit(copy_one("/a.txt", "/out"), ConflictPolicy::Fail);
    assert_eq!(wire.wait(job), JobState::Completed);

    let window = match wire
        .ask(Query::FileOutcomeWindow {
            job,
            offset: 0,
            len: 0,
        })
        .expect("zero-length window must still succeed")
    {
        QueryResult::FileOutcomeWindow(window) => window,
        other => panic!("expected QueryResult::FileOutcomeWindow, got {other:?}"),
    };
    assert!(window.rows.is_empty(), "len 0 must carry no row payload");
    assert_eq!(window.total, 1);
}

// -------------------------------------------------- unknown vs. expired ---

#[test]
fn transfer_detail_refuses_an_unknown_job_with_a_typed_error() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut wire = Wire::new(&vfs);

    let err = wire
        .ask(Query::TransferDetail {
            job: JobId::new(999_999),
        })
        .expect_err("an unknown job must be refused, not answered as empty success");
    assert_eq!(err.kind, ApiErrorKind::UnknownJob);
}

#[test]
fn file_outcome_window_refuses_an_unknown_job_with_a_typed_error() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut wire = Wire::new(&vfs);

    let err = wire
        .ask(Query::FileOutcomeWindow {
            job: JobId::new(999_999),
            offset: 0,
            len: 10,
        })
        .expect_err("an unknown job must be refused");
    assert_eq!(err.kind, ApiErrorKind::UnknownJob);
}

/// The scenario the frontend-api spec names "Missing history remains
/// distinguishable": a job whose file detail is no longer retained (evicted
/// under the per-job cap) is a *successful* window reporting
/// `FileOutcomeRow::Expired` at that position — never confused with, or
/// collapsed onto, the `UnknownJob` refusal an actually-nonexistent job gets.
#[test]
fn file_outcome_window_distinguishes_an_expired_row_from_an_unknown_job() {
    let over_cap = usize::try_from(MAX_FILE_OUTCOMES_PER_JOB).expect("fits usize") + 50;
    let mut builder = FakeVfs::builder().dir("/panes").dir("/out");
    for n in 0..over_cap {
        builder = builder.file_with_content(&format!("/src{n}.bin"), vec![n as u8]);
    }
    let vfs = Arc::new(builder.build());
    let mut wire = Wire::new(&vfs);

    let sources: Vec<VPathRepr> = (0..over_cap).map(|n| rp(&format!("/src{n}.bin"))).collect();
    let job = wire.submit(
        JobSubmission::Copy {
            options: Default::default(),
            sources,
            destination: rp("/out"),
        },
        ConflictPolicy::Fail,
    );
    assert_eq!(wire.wait(job), JobState::Completed);

    // The oldest position was evicted first — retained only the most recent
    // `MAX_FILE_OUTCOMES_PER_JOB` rows.
    let oldest = match wire
        .ask(Query::FileOutcomeWindow {
            job,
            offset: 0,
            len: 1,
        })
        .expect("Query::FileOutcomeWindow must answer for a real job")
    {
        QueryResult::FileOutcomeWindow(window) => window,
        other => panic!("expected QueryResult::FileOutcomeWindow, got {other:?}"),
    };
    assert_eq!(oldest.total, over_cap as u64);
    assert_eq!(
        oldest.rows,
        vec![FileOutcomeRow::Expired],
        "an evicted row must report Expired, never a fabricated Pending/Settled guess"
    );

    // The newest position is still retained.
    let newest_offset = (over_cap - 1) as u64;
    let newest = match wire
        .ask(Query::FileOutcomeWindow {
            job,
            offset: newest_offset,
            len: 1,
        })
        .expect("Query::FileOutcomeWindow must answer")
    {
        QueryResult::FileOutcomeWindow(window) => window,
        other => panic!("expected QueryResult::FileOutcomeWindow, got {other:?}"),
    };
    assert!(
        matches!(newest.rows.as_slice(), [FileOutcomeRow::Settled { .. }]),
        "the most recently settled row must still be retained, got {:?}",
        newest.rows
    );

    // And an id that genuinely names no job stays a refusal, not a window
    // full of Expired rows.
    let err = wire
        .ask(Query::FileOutcomeWindow {
            job: JobId::new(999_999),
            offset: 0,
            len: 1,
        })
        .expect_err("an unknown job must be refused");
    assert_eq!(err.kind, ApiErrorKind::UnknownJob);
}

// ------------------------------------------------------- faithful facts ---

#[test]
fn transfer_detail_maps_route_phase_and_file_outcomes_faithfully() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"hello".to_vec())
            .dir("/out")
            .build(),
    );
    let mut wire = Wire::new(&vfs);
    let job = wire.submit(copy_one("/a.txt", "/out"), ConflictPolicy::Fail);
    assert_eq!(wire.wait(job), JobState::Completed);

    let observation = match wire
        .ask(Query::TransferDetail { job })
        .expect("Query::TransferDetail must answer for a real job")
    {
        QueryResult::TransferDetail(observation) => observation,
        other => panic!("expected QueryResult::TransferDetail, got {other:?}"),
    };

    match &observation.route {
        RouteSummary::Transfer {
            sources,
            destination,
        } => {
            assert_eq!(sources.count, 1);
            assert_eq!(sources.representative.as_str(), "/a.txt");
            assert_eq!(destination.as_str(), "/out");
        }
        other => panic!("expected RouteSummary::Transfer, got {other:?}"),
    }
    assert_eq!(observation.phase, Phase::Settled);
    assert_eq!(observation.file_outcomes.succeeded, 1);
    assert_eq!(observation.file_outcomes.failed, 0);
    assert!(observation.file_outcomes.split_known);
    assert_eq!(observation.current_item, None);
}

#[test]
fn queue_window_and_summary_report_the_same_order_generation_at_rest() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"a".to_vec())
            .dir("/out")
            .build(),
    );
    let mut wire = Wire::new(&vfs);
    let job = wire.submit(copy_one("/a.txt", "/out"), ConflictPolicy::Fail);
    assert_eq!(wire.wait(job), JobState::Completed);

    let summary = match wire
        .ask(Query::QueueSummary)
        .expect("Query::QueueSummary must answer")
    {
        QueryResult::QueueSummary(summary) => summary,
        other => panic!("expected QueryResult::QueueSummary, got {other:?}"),
    };
    let window = match wire
        .ask(Query::QueueWindow {
            filter: None,
            view: QueueView::History,
            offset: 0,
            len: 10,
        })
        .expect("Query::QueueWindow must answer")
    {
        QueryResult::QueueWindow(window) => window,
        other => panic!("expected QueryResult::QueueWindow, got {other:?}"),
    };

    assert_eq!(summary.order_generation, window.order_generation);
    assert_eq!(summary.history_total, 1);
    assert_eq!(summary.counts.completed, 1);
    assert_eq!(window.jobs.len(), 1);
    assert_eq!(window.jobs[0].id, job);
}

// -------------------------------------------------------- acknowledgement ---

#[test]
fn acknowledge_issues_refuses_an_unknown_job() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut wire = Wire::new(&vfs);

    let err = wire
        .send(Command::AcknowledgeIssues {
            job: JobId::new(999_999),
            version: 0,
        })
        .expect_err("acknowledging an unknown job must be refused");
    assert_eq!(err.kind, ApiErrorKind::UnknownJob);
}

#[test]
fn acknowledge_issues_never_erases_the_job_errors_it_acknowledged() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"mine".to_vec())
            .dir("/out")
            .file_with_content("/out/a.txt", b"theirs".to_vec())
            .build(),
    );
    let mut wire = Wire::new(&vfs);
    let job = wire.submit(copy_one("/a.txt", "/out"), ConflictPolicy::Fail);
    assert_eq!(wire.wait(job), JobState::CompletedWithErrors);

    let before = match wire
        .ask(Query::JobErrors {
            job,
            offset: 0,
            len: 10,
        })
        .expect("Query::JobErrors must answer")
    {
        QueryResult::JobErrors(window) => window,
        other => panic!("expected QueryResult::JobErrors, got {other:?}"),
    };
    assert_eq!(before.total, 1);

    wire.send(Command::AcknowledgeIssues {
        job,
        version: before.total,
    })
    .expect("acknowledging a real job must succeed");

    let after = match wire
        .ask(Query::JobErrors {
            job,
            offset: 0,
            len: 10,
        })
        .expect("Query::JobErrors must still answer after acknowledgement")
    {
        QueryResult::JobErrors(window) => window,
        other => panic!("expected QueryResult::JobErrors, got {other:?}"),
    };
    assert_eq!(
        after, before,
        "acknowledgement must never erase failures or history"
    );
}

// ---------------------------------------------- existing shapes unchanged ---

/// Sanity guard for compatibility: the pre-existing `Jobs`/`Job`/`JobErrors`
/// shapes, exercised the same way `tests/job_surface.rs` already does,
/// still answer byte-identically alongside the new variants added in this
/// file's crate. `tests/job_surface.rs` and `tests/undo_query.rs` are the
/// authoritative coverage for this; this is a narrow smoke check that the
/// new `Query`/`Command` variants did not perturb them.
#[test]
fn existing_job_query_shapes_are_unperturbed_by_the_new_variants() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"a".to_vec())
            .dir("/out")
            .build(),
    );
    let mut wire = Wire::new(&vfs);
    let job = wire.submit(copy_one("/a.txt", "/out"), ConflictPolicy::Fail);
    assert_eq!(wire.wait(job), JobState::Completed);

    match wire.ask(Query::Jobs).expect("Query::Jobs must answer") {
        QueryResult::Jobs(jobs) => assert_eq!(jobs.len(), 1),
        other => panic!("expected QueryResult::Jobs, got {other:?}"),
    }
    match wire
        .ask(Query::Job { job })
        .expect("Query::Job must answer")
    {
        QueryResult::Job(Some(info)) => assert_eq!(info.id, job),
        other => panic!("expected QueryResult::Job(Some(_)), got {other:?}"),
    }
    match wire
        .ask(Query::JobErrors {
            job,
            offset: 0,
            len: 10,
        })
        .expect("Query::JobErrors must answer")
    {
        QueryResult::JobErrors(window) => assert_eq!(window.total, 0),
        other => panic!("expected QueryResult::JobErrors, got {other:?}"),
    }
    match wire.ask(Query::Undo).expect("Query::Undo must answer") {
        QueryResult::Undo(_) => {}
        other => panic!("expected QueryResult::Undo, got {other:?}"),
    }
}

// --------------------------------------------------------- pinned bound ---

/// Task 3.2, finding A2: coverage was `len = 0`, `len = 10`, `len = MAX + 1`
/// — nothing exercised exactly [`MAX_ROW_WINDOW_LEN`], so a `>=` regression
/// in either dispatch arm would still pass the whole suite. A request at
/// exactly the cap must be accepted, not refused.
#[test]
fn queue_window_accepts_a_request_at_exactly_the_maximum_length() {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut wire = Wire::new(&vfs);

    match wire
        .ask(Query::QueueWindow {
            filter: None,
            view: QueueView::Active,
            offset: 0,
            len: MAX_ROW_WINDOW_LEN,
        })
        .expect("a request at exactly the cap must be accepted, not refused")
    {
        QueryResult::QueueWindow(window) => assert_eq!(window.total, 0),
        other => panic!("expected QueryResult::QueueWindow, got {other:?}"),
    }
}

/// Same pin as above, for the other bounded window.
#[test]
fn file_outcome_window_accepts_a_request_at_exactly_the_maximum_length() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"a".to_vec())
            .dir("/out")
            .build(),
    );
    let mut wire = Wire::new(&vfs);
    let job = wire.submit(copy_one("/a.txt", "/out"), ConflictPolicy::Fail);
    assert_eq!(wire.wait(job), JobState::Completed);

    match wire
        .ask(Query::FileOutcomeWindow {
            job,
            offset: 0,
            len: MAX_ROW_WINDOW_LEN,
        })
        .expect("a request at exactly the cap must be accepted, not refused")
    {
        QueryResult::FileOutcomeWindow(window) => assert_eq!(window.total, 1),
        other => panic!("expected QueryResult::FileOutcomeWindow, got {other:?}"),
    }
}

// ----------------------------------------------------- order generation ---

/// Task 3.2, frontend-api spec scenario "Page generation prevents mixing
/// reordered history": a job crossing Active/History membership must change
/// the order generation a client sees, through the API a client actually
/// calls — not only through the engine `quickthorn-ops`'s own suite already
/// covers. Uses the write-gated provider so the read is genuinely taken
/// while the job is still `Running`/`Active`, never racing the background
/// worker thread to catch it there.
#[test]
fn a_job_crossing_from_active_to_history_bumps_the_order_generation_a_client_sees() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"hello".to_vec())
            .dir("/out")
            .build(),
    );
    let (mut wire, gate) = gated_wire(&vfs, 0);
    let job = wire.submit(copy_one("/a.txt", "/out"), ConflictPolicy::Fail);

    until("the destination write to be held", || gate.arrivals() >= 1);

    let active = match wire
        .ask(Query::QueueWindow {
            filter: None,
            view: QueueView::Active,
            offset: 0,
            len: 10,
        })
        .expect("Query::QueueWindow must answer while the job is active")
    {
        QueryResult::QueueWindow(window) => window,
        other => panic!("expected QueryResult::QueueWindow, got {other:?}"),
    };
    assert_eq!(
        active.jobs.len(),
        1,
        "the held job must still be visible in Active"
    );
    assert_eq!(active.jobs[0].id, job);
    let generation_while_active = active.order_generation;

    gate.open();
    assert_eq!(wire.wait(job), JobState::Completed);

    let history = match wire
        .ask(Query::QueueWindow {
            filter: None,
            view: QueueView::History,
            offset: 0,
            len: 10,
        })
        .expect("Query::QueueWindow must answer once the job is terminal")
    {
        QueryResult::QueueWindow(window) => window,
        other => panic!("expected QueryResult::QueueWindow, got {other:?}"),
    };
    assert_eq!(history.jobs.len(), 1, "the job must now be in History");
    assert_eq!(history.jobs[0].id, job);
    let generation_after_history = history.order_generation;

    let active_after = match wire
        .ask(Query::QueueWindow {
            filter: None,
            view: QueueView::Active,
            offset: 0,
            len: 10,
        })
        .expect("Query::QueueWindow must answer")
    {
        QueryResult::QueueWindow(window) => window,
        other => panic!("expected QueryResult::QueueWindow, got {other:?}"),
    };
    assert!(
        active_after.jobs.is_empty(),
        "the job must have left Active once it settled"
    );

    assert_ne!(
        generation_while_active, generation_after_history,
        "a job crossing Active -> History membership must change the order \
         generation a client sees, so a client holding the earlier \
         generation knows to re-anchor instead of combining an Active page \
         and a History page that describe two different memberships"
    );
}

// -------------------------------------------------------- acknowledgement ---

/// Task 3.2, finding A2/the task's own "stale acknowledgement" requirement:
/// acknowledging an old issue version must not silence a newer failure —
/// proved through the API (`Command::AcknowledgeIssues` / `Query::QueueSummary`
/// `featured`), not only through `quickthorn-ops`'s own engine-level
/// `acknowledging_a_stale_version_does_not_silence_newer_issues`. Two
/// independently-failing sources so the version genuinely advances from 1 to
/// 2, and a discriminating second half: acknowledging the *current* version
/// afterward really does clear it, proving the first assertion tested the
/// acknowledgement outcome and not something else.
#[test]
fn acknowledging_a_stale_version_through_the_api_does_not_silence_a_newer_failure() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.bin", payload(10))
            .file_with_content("/b.bin", payload(20))
            .dir("/out")
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Io {
                message: "disk error".to_owned(),
            },
        )
        .on_path(&vp("/a.bin")),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Io {
                message: "disk error".to_owned(),
            },
        )
        .on_path(&vp("/b.bin")),
    );
    let mut wire = Wire::new(&vfs);
    let job = wire.submit(
        JobSubmission::Copy {
            options: Default::default(),
            sources: vec![rp("/a.bin"), rp("/b.bin")],
            destination: rp("/out"),
        },
        ConflictPolicy::Fail,
    );
    assert_eq!(wire.wait(job), JobState::CompletedWithErrors);

    let current_version = match wire
        .ask(Query::JobErrors {
            job,
            offset: 0,
            len: 10,
        })
        .expect("Query::JobErrors must answer")
    {
        QueryResult::JobErrors(window) => window.total,
        other => panic!("expected QueryResult::JobErrors, got {other:?}"),
    };
    assert_eq!(current_version, 2, "both scheduled reads must fail");

    wire.send(Command::AcknowledgeIssues {
        job,
        version: current_version - 1,
    })
    .expect("acknowledging a real job must succeed");

    let summary_after_stale_ack = match wire
        .ask(Query::QueueSummary)
        .expect("Query::QueueSummary must answer")
    {
        QueryResult::QueueSummary(summary) => summary,
        other => panic!("expected QueryResult::QueueSummary, got {other:?}"),
    };
    assert!(
        summary_after_stale_ack.featured.contains(&job),
        "a version behind the real failure count must not clear the job's \
         featured/unreviewed state — the newer failure it did not cover \
         must still need a look"
    );

    // Control: acknowledging the version actually current does clear it —
    // proving the assertion above tested acknowledgement outcome, not some
    // unrelated reason the job stays featured.
    wire.send(Command::AcknowledgeIssues {
        job,
        version: current_version,
    })
    .expect("acknowledging a real job must succeed");

    let summary_after_current_ack = match wire
        .ask(Query::QueueSummary)
        .expect("Query::QueueSummary must answer")
    {
        QueryResult::QueueSummary(summary) => summary,
        other => panic!("expected QueryResult::QueueSummary, got {other:?}"),
    };
    assert!(
        !summary_after_current_ack.featured.contains(&job),
        "acknowledging the version actually displayed must clear the \
         featured/unreviewed state"
    );
}

// ---------------------------------------------------------- generation ---

/// Task 3.2 finding A1: `QueryResult::TransferDetail(Observation)` must carry
/// the job's authoritative generation, sourced from the same place
/// `JobInfo::generation` is, and it must actually agree with the `JobInfo`
/// read for the same job at the same moment — not a fixed or independently
/// derived number that only coincidentally matches once. Proved twice, at
/// two different real generations (`Running` under the write gate, then
/// `Completed`), so a hardcoded or stale value cannot pass by accident.
#[test]
fn transfer_detail_generation_matches_the_jobs_own_info_and_tracks_a_real_change() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"hello".to_vec())
            .dir("/out")
            .build(),
    );
    let (mut wire, gate) = gated_wire(&vfs, 0);
    let job = wire.submit(copy_one("/a.txt", "/out"), ConflictPolicy::Fail);

    until("the destination write to be held", || gate.arrivals() >= 1);

    let info_while_running = match wire
        .ask(Query::Job { job })
        .expect("Query::Job must answer while the job is active")
    {
        QueryResult::Job(Some(info)) => info,
        other => panic!("expected QueryResult::Job(Some(_)), got {other:?}"),
    };
    assert_eq!(info_while_running.state, JobState::Running);

    let observation_while_running = match wire
        .ask(Query::TransferDetail { job })
        .expect("Query::TransferDetail must answer while the job is active")
    {
        QueryResult::TransferDetail(observation) => observation,
        other => panic!("expected QueryResult::TransferDetail, got {other:?}"),
    };
    assert_eq!(
        observation_while_running.generation, info_while_running.generation,
        "the observation read while running must agree with the job's own \
         info read at the same moment"
    );

    gate.open();
    assert_eq!(wire.wait(job), JobState::Completed);

    let info_after = match wire
        .ask(Query::Job { job })
        .expect("Query::Job must answer once the job is terminal")
    {
        QueryResult::Job(Some(info)) => info,
        other => panic!("expected QueryResult::Job(Some(_)), got {other:?}"),
    };
    let observation_after = match wire
        .ask(Query::TransferDetail { job })
        .expect("Query::TransferDetail must answer once the job is terminal")
    {
        QueryResult::TransferDetail(observation) => observation,
        other => panic!("expected QueryResult::TransferDetail, got {other:?}"),
    };
    assert_eq!(
        observation_after.generation, info_after.generation,
        "the observation read after completion must agree with the job's \
         own info read at the same moment"
    );

    assert_ne!(
        info_while_running.generation, info_after.generation,
        "the job's own generation must have actually advanced between \
         Running and Completed, or this test cannot tell a tracking \
         generation apart from a fixed one"
    );
}

// -------------------------------------------------------- finish_time ---

/// `JobInfo::finish_time` is absent while a job is still active, and a real
/// wall-clock reading — bracketed, not pinned — once `dispatch.rs` maps its
/// settled `quickthorn_ops::JobSummary` onto the wire. Proves the mapping
/// (`to_api_job_info`/`to_api_finish_time`), not just the engine field
/// `quickthorn-ops`'s own `queue_views.rs` already covers.
#[test]
fn job_info_finish_time_is_absent_while_running_and_a_real_reading_once_settled() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a.txt", b"hello".to_vec())
            .dir("/out")
            .build(),
    );
    let (mut wire, gate) = gated_wire(&vfs, 0);
    let job = wire.submit(copy_one("/a.txt", "/out"), ConflictPolicy::Fail);
    until("the destination write to be held", || gate.arrivals() >= 1);

    let info_while_running = match wire
        .ask(Query::Job { job })
        .expect("Query::Job must answer while the job is active")
    {
        QueryResult::Job(Some(info)) => info,
        other => panic!("expected QueryResult::Job(Some(_)), got {other:?}"),
    };
    assert_eq!(
        info_while_running.finish_time, None,
        "a running job has not settled yet"
    );

    let before_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("real clock")
        .as_millis() as u64;
    gate.open();
    assert_eq!(wire.wait(job), JobState::Completed);
    let after_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("real clock")
        .as_millis() as u64;

    let info_after = match wire
        .ask(Query::Job { job })
        .expect("Query::Job must answer once the job is terminal")
    {
        QueryResult::Job(Some(info)) => info,
        other => panic!("expected QueryResult::Job(Some(_)), got {other:?}"),
    };
    let finish_time = info_after
        .finish_time
        .expect("a job that settled must carry a wire finish_time");
    assert!(
        (before_ms..=after_ms).contains(&finish_time),
        "finish_time must be a real, current wall-clock reading in \
         milliseconds; got {finish_time}, expected inside [{before_ms}, {after_ms}]"
    );
}

// ------------------------------------------------- unreviewed_issue_total ---

/// `QueueSummary.featured` caps at two ids, but the header's attention count
/// must not undercount past that cap — proved through the API
/// (`Query::QueueSummary`'s `unreviewed_issue_total`), the wire counterpart
/// of `quickthorn-ops`'s own
/// `queue_summary_unreviewed_issue_total_counts_every_unreviewed_terminal_job_past_the_featured_cap`.
/// Three independently-failing jobs, so the true count (3) is provably past
/// what two `featured` ids could ever represent.
#[test]
fn queue_summary_unreviewed_issue_total_through_the_api_counts_past_the_featured_cap() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/panes")
            .file_with_content("/a1.bin", payload(10))
            .file_with_content("/a2.bin", payload(10))
            .file_with_content("/a3.bin", payload(10))
            .dir("/out")
            .build(),
    );
    for path in ["/a1.bin", "/a2.bin", "/a3.bin"] {
        vfs.schedule(
            FaultRule::fail(
                OpKind::Read,
                VfsError::Io {
                    message: "disk error".to_owned(),
                },
            )
            .on_path(&vp(path)),
        );
    }
    let mut wire = Wire::new(&vfs);

    for path in ["/a1.bin", "/a2.bin", "/a3.bin"] {
        let job = wire.submit(copy_one(path, "/out"), ConflictPolicy::Fail);
        assert_eq!(wire.wait(job), JobState::CompletedWithErrors);
    }

    let summary = match wire
        .ask(Query::QueueSummary)
        .expect("Query::QueueSummary must answer")
    {
        QueryResult::QueueSummary(summary) => summary,
        other => panic!("expected QueryResult::QueueSummary, got {other:?}"),
    };
    assert_eq!(
        summary.unreviewed_issue_total, 3,
        "all three terminal jobs have unreviewed issues; featured's own \
         two-id cap must not leak into this count: featured={:?}",
        summary.featured
    );
    assert!(summary.featured.len() <= 2);
}
