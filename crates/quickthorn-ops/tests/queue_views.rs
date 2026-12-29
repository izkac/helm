//! Active/History queue views, the fixed-size summary and the ordering
//! generation — task 2.1 of `workspace-operations-redesign`.
//!
//! `tests/queue.rs` already exists and is guarded against edits this session,
//! so this unit's tests live here instead (a new file, per the implementer
//! brief's documented escape hatch). Same house rule as `queue.rs`: assert
//! work, not wall-clock — every test blocks on [`Engine::wait`] or holds a
//! job still with a gated fault until it has asserted what it came to
//! assert.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, Engine, JobRequest, JobSpec, JobState, QueueView, QueueWindow,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{ListOptions, VPath, VfsError, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn copy_one(source: &str, destination: &str) -> JobRequest {
    JobRequest::Copy {
        sources: vec![vp(source)],
        destination: vp(destination),
    }
}

/// Block until `predicate` holds, failing with a message rather than hanging.
fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

// -------------------------------------------------------- held provider ---
//
// Copied and trimmed from `tests/queue.rs`'s own `Gate`/`GatedProvider`: each
// integration test file is its own crate, so private test infrastructure
// cannot be shared across them. `raise_allow` is the one addition beyond the
// original — a second, later hold point in the same job, so a test can
// observe two rounds of byte progress without ever letting the job finish.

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

    /// Raise the hold point without fully opening — a second, later stop in
    /// the same job.
    fn raise_allow(&self, allow: u64) {
        let mut state = self.state.lock().expect("lock");
        state.allow = allow;
        self.changed.notify_all();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    Write,
    ReadChunk,
}

struct GatedReads {
    inner: quickthorn_vfs::ReadHandle,
    gate: Arc<Gate>,
}

impl quickthorn_vfs::ReadSource for GatedReads {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, VfsError> {
        self.gate.arrive();
        self.inner.read(buf)
    }
}

struct GatedProvider {
    inner: Arc<FakeVfs>,
    gate: Arc<Gate>,
    held: Held,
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
        opts: ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        self.inner.list(path, opts)
    }

    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
        let handle = self.inner.read(path)?;
        if self.held == Held::ReadChunk {
            return Ok(quickthorn_vfs::ReadHandle::new(Box::new(GatedReads {
                inner: handle,
                gate: Arc::clone(&self.gate),
            })));
        }
        Ok(handle)
    }

    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        if self.held == Held::Write {
            self.gate.arrive();
        }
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

fn gated_engine(vfs: &Arc<FakeVfs>, held: Held, allow: u64) -> (Engine, Arc<Gate>) {
    let gate = Gate::new(allow);
    let provider = Arc::new(GatedProvider {
        inner: Arc::clone(vfs),
        gate: Arc::clone(&gate),
        held,
    });
    (Engine::new(provider as Arc<_>, |_| {}), gate)
}

// -------------------------------------------------------------- fixtures ---

/// A tree with `n` small, distinctly named single-file sources and a
/// matching number of distinct destination directories, so `n` independent
/// copy jobs can run without colliding with each other.
fn many_sources(n: usize) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder();
    for i in 0..n {
        builder = builder
            .file_with_content(&format!("/src{i}.bin"), payload(8 + i))
            .dir(&format!("/dst{i}"));
    }
    Arc::new(builder.build())
}

fn source_ids(window: &QueueWindow) -> Vec<u64> {
    window.jobs.iter().map(|job| job.id.get()).collect()
}

// ------------------------------------------------------- active/history ---

/// The activity band's featured ids can both be terminal even with running
/// work. The fixed digest, not a sample of those ids, owns unfinished counts.
#[test]
fn activity_terminal_featured_ids_do_not_count_as_unfinished_running_work() {
    let vfs = many_sources(4);
    for path in ["/src0.bin", "/src1.bin"] {
        vfs.schedule(
            quickthorn_testkit::FaultRule::fail(
                quickthorn_testkit::OpKind::Read,
                VfsError::Io {
                    message: "fixture read failure".into(),
                },
            )
            .on_path(&vp(path)),
        );
    }
    let (engine, gate) = gated_engine(&vfs, Held::Write, 0);
    let mut failures = Vec::new();
    for index in 0..2 {
        let id = engine
            .submit(JobSpec::new(
                copy_one(&format!("/src{index}.bin"), &format!("/dst{index}")),
                ConflictPolicy::Fail,
            ))
            .expect("submit failing copy");
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        failures.push(id);
    }
    let running = engine
        .submit(JobSpec::new(
            copy_one("/src2.bin", "/dst2"),
            ConflictPolicy::Fail,
        ))
        .expect("running");
    until("write held", || gate.arrivals() == 1);
    let queued = engine
        .submit(JobSpec::new(
            copy_one("/src3.bin", "/dst3"),
            ConflictPolicy::Fail,
        ))
        .expect("queued");
    let summary = engine.queue_summary();
    let active = engine.queue_window(QueueView::Active, 0, 2, None);
    gate.open();
    assert_eq!(engine.wait(running), Some(JobState::Completed));
    assert_eq!(engine.wait(queued), Some(JobState::Completed));
    assert_eq!(
        active
            .jobs
            .iter()
            .find(|job| job.id == running)
            .map(|job| job.state),
        Some(JobState::Running),
        "the captured Active snapshot must name the genuinely held running job"
    );
    assert_eq!(
        active
            .jobs
            .iter()
            .find(|job| job.id == queued)
            .map(|job| job.state),
        Some(JobState::Queued),
        "the captured Active snapshot must name its queued sibling"
    );
    assert_eq!(summary.featured, failures);
    assert_eq!(summary.active_total, active.total);
    assert_eq!(summary.active_total, active.jobs.len() as u64);
    assert_eq!(
        summary.counts.running,
        active
            .jobs
            .iter()
            .filter(|job| job.state == JobState::Running)
            .count() as u64
    );
    assert_eq!(summary.history_total, failures.len() as u64);
    assert_eq!(summary.unreviewed_issue_total, failures.len() as u64);
    for index in 2..4 {
        let mut bytes = vfs
            .read(&vp(&format!("/dst{index}/src{index}.bin")))
            .expect("published copy");
        let mut actual = Vec::new();
        loop {
            let mut chunk = [0; 32];
            let count = bytes.read(&mut chunk).expect("read");
            if count == 0 {
                break;
            }
            actual.extend_from_slice(&chunk[..count]);
        }
        assert_eq!(actual, payload(8 + index));
    }
    for id in failures {
        let version = engine.failures(id, 0, 1).expect("issues").total;
        engine.acknowledge_issues(id, version).expect("ack");
    }
    let acknowledged = engine.queue_summary();
    assert_eq!(acknowledged.unreviewed_issue_total, 0);
    assert_eq!(
        acknowledged.history_total,
        summary.history_total + active.total
    );
}

/// Terminal history growing beyond a page must never make an unfinished job
/// unreachable through Active — the bug this whole change exists to fix
/// (`operation-engine` spec, scenario *An older active job survives a
/// history limit*).
#[test]
fn active_is_unaffected_by_how_history_is_paged() {
    const TERMINAL: usize = 5;
    let vfs = many_sources(TERMINAL + 2);
    // First `TERMINAL` writes pass straight through; the rest hold.
    let (engine, gate) = gated_engine(&vfs, Held::Write, TERMINAL as u64);

    for i in 0..TERMINAL {
        let id = engine
            .submit(JobSpec::new(
                copy_one(&format!("/src{i}.bin"), &format!("/dst{i}")),
                ConflictPolicy::Fail,
            ))
            .expect("submit terminal job");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
    }

    let running = engine
        .submit(JobSpec::new(
            copy_one(&format!("/src{TERMINAL}.bin"), &format!("/dst{TERMINAL}")),
            ConflictPolicy::Fail,
        ))
        .expect("submit running");
    until("the running job to be held", || {
        gate.arrivals() == TERMINAL as u64 + 1
    });
    let queued = engine
        .submit(JobSpec::new(
            copy_one(
                &format!("/src{}.bin", TERMINAL + 1),
                &format!("/dst{}", TERMINAL + 1),
            ),
            ConflictPolicy::Fail,
        ))
        .expect("submit queued");

    let active_before = engine.queue_window(QueueView::Active, 0, 10, None);
    assert_eq!(
        source_ids(&active_before),
        vec![running.get(), queued.get()]
    );

    // Read History at several offsets and lengths — a caller reading *any*
    // page of terminal work must not change what Active reports.
    for (offset, len) in [(0u64, 1u32), (2, 2), (10, 5), (0, 100)] {
        let history = engine.queue_window(QueueView::History, offset, len, None);
        assert_eq!(
            history.total, TERMINAL as u64,
            "reading offset {offset} len {len} must not change History's own total"
        );
        let active_after = engine.queue_window(QueueView::Active, 0, 10, None);
        assert_eq!(
            source_ids(&active_after),
            vec![running.get(), queued.get()],
            "Active must be unchanged after reading History at offset {offset} len {len}"
        );
    }

    gate.open();
    engine.wait(running);
    engine.wait(queued);
}

/// Byte progress is not an ordering event: it must not bump the ordering
/// generation, and it must not move a row.
#[test]
fn byte_progress_does_not_change_ordering_generation_or_reorder() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/big.bin", payload(10_000_000))
            .file_with_content("/small.bin", payload(16))
            .dir("/dst")
            .dir("/dst2")
            .build(),
    );
    // Calibrated like `tests/queue.rs`'s own large-copy test: `CHUNK` is
    // 64 KiB (`runner.rs`), so 20 chunks is comfortably mid-item for a
    // 10 MB file (~153 chunks total), and raising to 100 later stays well
    // short of the end.
    let (engine, gate) = gated_engine(&vfs, Held::ReadChunk, 20);

    let big = engine
        .submit(JobSpec::new(
            copy_one("/big.bin", "/dst"),
            ConflictPolicy::Fail,
        ))
        .expect("submit big");
    until("the copy to be held mid-item", || gate.arrivals() == 21);
    let small = engine
        .submit(JobSpec::new(
            copy_one("/small.bin", "/dst2"),
            ConflictPolicy::Fail,
        ))
        .expect("submit small");

    let generation_before = engine.queue_summary().order_generation;
    let window_before = engine.queue_window(QueueView::Active, 0, 10, None);
    assert_eq!(source_ids(&window_before), vec![big.get(), small.get()]);
    let bytes_before = engine.job(big).expect("job").progress.bytes_done;
    assert!(bytes_before > 0, "progress must already have moved");

    // Let a lot more chunks through without opening the gate: more byte
    // progress, no state change, still mid-item.
    gate.raise_allow(100);
    until("more bytes to have moved", || {
        engine
            .job(big)
            .is_some_and(|job| job.progress.bytes_done > bytes_before)
    });
    assert_eq!(
        engine.job(big).expect("job").state,
        JobState::Running,
        "must still be running — this is a progress-only observation"
    );

    let generation_after = engine.queue_summary().order_generation;
    let window_after = engine.queue_window(QueueView::Active, 0, 10, None);
    assert_eq!(
        generation_after, generation_before,
        "byte progress alone must not bump the ordering generation"
    );
    assert_eq!(
        source_ids(&window_after),
        source_ids(&window_before),
        "byte progress alone must not reorder Active"
    );

    gate.open();
    engine.wait(big);
    engine.wait(small);
}

/// A running job pausing, and the queued job that starts in its place, are
/// both membership/order changes and must bump the ordering generation. The
/// `pause` call itself must not — only the worker's later settlement does.
#[test]
fn a_regrouping_state_change_bumps_the_ordering_generation() {
    let vfs = Arc::new({
        let mut b = FakeVfs::builder().dir("/dst").dir("/dst2");
        for n in 0..10 {
            b = b.file_with_content(&format!("/f{n}.bin"), payload(20 + n));
        }
        b = b.file_with_content("/other.bin", payload(4));
        b.build()
    });
    let (engine, gate) = gated_engine(&vfs, Held::Write, 2);

    let ten_file_copy = JobRequest::Copy {
        sources: (0..10).map(|n| vp(&format!("/f{n}.bin"))).collect(),
        destination: vp("/dst"),
    };
    let running = engine
        .submit(JobSpec::new(ten_file_copy, ConflictPolicy::Fail))
        .expect("submit running");
    let queued = engine
        .submit(JobSpec::new(
            copy_one("/other.bin", "/dst2"),
            ConflictPolicy::Fail,
        ))
        .expect("submit queued");
    assert_eq!(engine.job(queued).expect("job").state, JobState::Queued);

    let generation_start = engine.queue_summary().order_generation;
    until("the third write to be held", || gate.arrivals() == 3);
    assert_eq!(engine.job(running).expect("job").state, JobState::Running);

    engine.pause(running).expect("pause");
    let generation_after_pause_call = engine.queue_summary().order_generation;
    assert_eq!(
        generation_after_pause_call, generation_start,
        "setting the pause flag is not itself a regroup — only the worker \
         settling into Paused is"
    );

    gate.open();
    until("the running job to settle into paused", || {
        engine
            .job(running)
            .is_some_and(|j| j.state == JobState::Paused)
    });
    until("the queued job to leave Queued", || {
        engine
            .job(queued)
            .is_some_and(|j| j.state != JobState::Queued)
    });

    let generation_end = engine.queue_summary().order_generation;
    assert!(
        generation_end > generation_after_pause_call,
        "a running job pausing and a queued job starting must both bump the \
         ordering generation: before={generation_after_pause_call} after={generation_end}"
    );

    engine.wait(running);
    engine.wait(queued);
}

/// The full Active priority order, and stable submission order within the
/// Queued group.
#[test]
fn active_priority_order_and_stable_submission_order_within_a_group() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/p_src.txt", b"p-mine".to_vec())
            .dir("/p_dst")
            .file_with_content("/p_dst/p_src.txt", b"p-existing".to_vec())
            .file_with_content("/u_src.txt", b"u-mine".to_vec())
            .dir("/u_dst")
            .file_with_content("/u_dst/u_src.txt", b"u-existing".to_vec())
            .file_with_content("/a_src.bin", payload(32))
            .dir("/a_dst")
            .file_with_content("/q1_src.bin", payload(8))
            .dir("/q1_dst")
            .file_with_content("/q2_src.bin", payload(8))
            .dir("/q2_dst")
            .build(),
    );
    let (engine, gate) = gated_engine(&vfs, Held::Write, 0);

    // `p`: parks and stays awaiting a decision.
    let p = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/p_src.txt")],
                destination: vp("/p_dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit p");
    assert_eq!(engine.wait(p), Some(JobState::AwaitingDecision));

    // `u`: parks, is paused while parked, then resolved — its worker's
    // first act is to read the pause and settle there, with zero items run
    // (`tests/queue.rs`'s own
    // `a_paused_job_that_is_unparked_is_still_started_so_the_pause_can_land`
    // proves this same sequence).
    let u = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/u_src.txt")],
                destination: vp("/u_dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit u");
    assert_eq!(engine.wait(u), Some(JobState::AwaitingDecision));
    engine.pause(u).expect("pause while parked");
    engine
        .resolve_conflict(u, ConflictDecision::Skip, false)
        .expect("resolve");
    until("u to settle into paused", || {
        engine.job(u).is_some_and(|j| j.state == JobState::Paused)
    });

    // `a`: starts as soon as `u` frees the slot, held at its first write.
    let a = engine
        .submit(JobSpec::new(
            copy_one("/a_src.bin", "/a_dst"),
            ConflictPolicy::Fail,
        ))
        .expect("submit a");
    until("a to be held running", || gate.arrivals() == 1);

    // `q1`, `q2`: submitted in this order, both stay queued behind `a`.
    let q1 = engine
        .submit(JobSpec::new(
            copy_one("/q1_src.bin", "/q1_dst"),
            ConflictPolicy::Fail,
        ))
        .expect("submit q1");
    let q2 = engine
        .submit(JobSpec::new(
            copy_one("/q2_src.bin", "/q2_dst"),
            ConflictPolicy::Fail,
        ))
        .expect("submit q2");
    assert_eq!(engine.job(q1).expect("job").state, JobState::Queued);
    assert_eq!(engine.job(q2).expect("job").state, JobState::Queued);

    let active = engine.queue_window(QueueView::Active, 0, 10, None);
    assert_eq!(
        source_ids(&active),
        vec![p.get(), a.get(), u.get(), q1.get(), q2.get()],
        "priority: awaiting decision, running, paused, then queued in \
         submission order"
    );

    gate.open();
    engine.wait(a);
    engine.wait(q1);
    engine.wait(q2);
}

/// A recovered job still awaiting an explicit resume sorts above a plain
/// running job — the codebase's own two-tier "recovered, then running"
/// priority.
#[test]
fn a_recovered_job_sorts_above_a_running_job() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(64))
            .dir("/dstA")
            .file_with_content("/c.bin", payload(8))
            .dir("/dstC")
            .build(),
    );

    let id_a = {
        let gate = Gate::new(0);
        let provider = Arc::new(GatedProvider {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
            held: Held::Write,
        });
        let journal =
            quickthorn_ops::Journal::open(dir.path().join("queue.jsonl")).expect("open journal");
        let engine1 = Engine::open(provider as Arc<_>, journal, |_| {}).expect("open engine");
        let id_a = engine1
            .submit(JobSpec::new(
                copy_one("/a.bin", "/dstA"),
                ConflictPolicy::Fail,
            ))
            .expect("submit a");
        until("a to be held running", || gate.arrivals() == 1);
        // The process going away with a worker mid-job: `Drop` only sets the
        // abandon flag and returns; it does not join the blocked thread.
        drop(engine1);
        id_a
    };

    let journal =
        quickthorn_ops::Journal::open(dir.path().join("queue.jsonl")).expect("reopen journal");
    let gate2 = Gate::new(0);
    let engine2 = Engine::open(
        Arc::new(GatedProvider {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate2),
            held: Held::Write,
        }) as Arc<_>,
        journal,
        |_| {},
    )
    .expect("reopen engine");

    let recovered = engine2.job(id_a).expect("recovered job must survive");
    assert_eq!(recovered.state, JobState::Queued);
    assert!(
        recovered.awaiting_resume,
        "measured claim from the brief: a non-exact-terminal recovery reopens \
         as Queued with awaiting_resume set"
    );

    // Deliberately do not arm `a` — it stays recovered-awaiting-resume.
    let id_c = engine2
        .submit(JobSpec::new(
            copy_one("/c.bin", "/dstC"),
            ConflictPolicy::Fail,
        ))
        .expect("submit c");
    until("c to be held running", || gate2.arrivals() == 1);
    assert_eq!(engine2.job(id_c).expect("job").state, JobState::Running);

    let active = engine2.queue_window(QueueView::Active, 0, 10, None);
    assert_eq!(
        source_ids(&active),
        vec![id_a.get(), id_c.get()],
        "a recovered job awaiting resume must sort above a plain running job"
    );

    gate2.open();
    engine2.wait(id_c);
}

/// The summary's payload does not grow with the queue: featured never
/// exceeds two entries, and every state count still adds up.
#[test]
fn the_summary_stays_fixed_size_as_unfinished_jobs_grow() {
    for &n in &[3usize, 10, 30] {
        let vfs = many_sources(n);
        let (engine, gate) = gated_engine(&vfs, Held::Write, 0);
        let mut ids = Vec::with_capacity(n);
        for i in 0..n {
            ids.push(
                engine
                    .submit(JobSpec::new(
                        copy_one(&format!("/src{i}.bin"), &format!("/dst{i}")),
                        ConflictPolicy::Fail,
                    ))
                    .expect("submit"),
            );
        }
        until("the first job to be held running", || gate.arrivals() == 1);

        let summary = engine.queue_summary();
        assert_eq!(summary.active_total, n as u64, "n={n}");
        assert_eq!(summary.history_total, 0, "n={n}");
        assert!(
            summary.featured.len() <= 2,
            "n={n}: featured must never exceed two entries, got {}",
            summary.featured.len()
        );
        assert_eq!(summary.counts.running, 1, "n={n}");
        assert_eq!(summary.counts.queued, n as u64 - 1, "n={n}");
        let counted = summary.counts.queued
            + summary.counts.running
            + summary.counts.paused
            + summary.counts.awaiting_decision
            + summary.counts.completed
            + summary.counts.completed_with_errors
            + summary.counts.failed
            + summary.counts.cancelled;
        assert_eq!(counted, n as u64, "n={n}: counts must add up to every job");

        gate.open();
        for id in ids {
            engine.wait(id);
        }
    }
}

/// Paging past the end of either view returns nothing, honestly reports the
/// true total, and the requested length is honored when enough rows exist.
#[test]
fn paging_past_the_end_returns_empty_with_the_true_total_and_honors_length() {
    let vfs = many_sources(5);
    let (engine, gate) = gated_engine(&vfs, Held::Write, 3);

    for i in 0..3 {
        let id = engine
            .submit(JobSpec::new(
                copy_one(&format!("/src{i}.bin"), &format!("/dst{i}")),
                ConflictPolicy::Fail,
            ))
            .expect("submit terminal job");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
    }

    let running = engine
        .submit(JobSpec::new(
            copy_one("/src3.bin", "/dst3"),
            ConflictPolicy::Fail,
        ))
        .expect("submit running");
    until("the running job to be held", || gate.arrivals() == 4);
    let queued = engine
        .submit(JobSpec::new(
            copy_one("/src4.bin", "/dst4"),
            ConflictPolicy::Fail,
        ))
        .expect("submit queued");

    let history_past_end = engine.queue_window(QueueView::History, 100, 5, None);
    assert!(history_past_end.jobs.is_empty());
    assert_eq!(history_past_end.total, 3);

    let active_past_end = engine.queue_window(QueueView::Active, 100, 5, None);
    assert!(active_past_end.jobs.is_empty());
    assert_eq!(active_past_end.total, 2);

    let history_page = engine.queue_window(QueueView::History, 0, 2, None);
    assert_eq!(
        history_page.jobs.len(),
        2,
        "the requested length must be honored when enough rows exist"
    );
    assert_eq!(history_page.total, 3);

    let active_page = engine.queue_window(QueueView::Active, 0, 1, None);
    assert_eq!(active_page.jobs.len(), 1);
    assert_eq!(active_page.total, 2);

    gate.open();
    engine.wait(running);
    engine.wait(queued);
}

// ------------------------------------------------------------ finish time ---

/// A job that genuinely settles in this session gets a real wall-clock
/// finish time — bracketed against `SystemTime::now()` taken just before and
/// after the wait, rather than pinned to an exact value: this crate's own
/// `Clock::wall_now` docs are explicit that a finish-time test asserts
/// *presence*, never a controlled/fake reading (elapsed/rate math is what
/// `Clock::now`'s injectable `Instant` is for).
#[test]
fn a_job_that_settles_this_session_gets_a_real_wall_clock_finish_time() {
    let vfs = many_sources(1);
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let id = engine
        .submit(JobSpec::new(
            copy_one("/src0.bin", "/dst0"),
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");

    let before = SystemTime::now();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let after = SystemTime::now();

    let finish_time = engine
        .job(id)
        .expect("job exists")
        .finish_time
        .expect("a job that settled this session must report a finish time");
    assert!(
        finish_time >= before && finish_time <= after,
        "finish_time must be a real, current wall-clock reading; got {finish_time:?}, \
         expected inside [{before:?}, {after:?}]"
    );
}

/// A job still running — genuinely not yet terminal — has no finish time.
/// Not a fabricated "now": the field must stay `None` until the job actually
/// settles.
#[test]
fn a_job_still_running_has_no_finish_time_yet() {
    let vfs = many_sources(1);
    let (engine, gate) = gated_engine(&vfs, Held::Write, 0);
    let id = engine
        .submit(JobSpec::new(
            copy_one("/src0.bin", "/dst0"),
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");
    until("the write to be held", || gate.arrivals() >= 1);

    assert_eq!(
        engine.job(id).expect("job exists").finish_time,
        None,
        "a still-running job has not settled yet"
    );

    gate.open();
    engine.wait(id);
}

#[test]
fn waiting_order_controls_execution_and_bulk_pause_holds_waiters() {
    // Give the worker a second chunk so it can observe Pause all after the gate opens.
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src0.bin", vec![0; 4 * 1024 * 1024])
            .file_with_content("/src1.bin", payload(9))
            .file_with_content("/src2.bin", payload(10))
            .dir("/dst0")
            .dir("/dst1")
            .dir("/dst2")
            .build(),
    );
    let (engine, gate) = gated_engine(&vfs, Held::Write, 0);
    let submit = |i| {
        engine
            .submit(JobSpec::new(
                copy_one(&format!("/src{i}.bin"), &format!("/dst{i}")),
                ConflictPolicy::Fail,
            ))
            .unwrap()
    };
    let running = submit(0);
    until("first worker", || gate.arrivals() == 1);
    let first = submit(1);
    let last = submit(2);
    let active = || engine.queue_window(QueueView::Active, 0, 10, None);
    let before = active().order_generation;
    assert!(engine.move_queued_job(last, running).is_err());
    engine.move_queued_job(last, first).unwrap();
    assert!(active().order_generation > before);
    assert_eq!(
        source_ids(&active()),
        vec![running.get(), last.get(), first.get()]
    );
    engine.pause_all();
    assert_eq!(engine.job(first).unwrap().state, JobState::Paused);
    assert_eq!(engine.job(last).unwrap().state, JobState::Paused);
    assert!(engine.move_queued_job(first, last).is_err());
    gate.open();
    until("bulk pause boundary", || {
        engine.job(running).unwrap().state != JobState::Running
    });
    assert_eq!(
        source_ids(&active()),
        vec![running.get(), last.get(), first.get()],
        "Pause all must keep interrupted work ahead of reordered waiters"
    );
    engine.resume_all();
    engine.wait(running);
    assert_eq!(engine.wait(last), Some(JobState::Completed));
    assert_eq!(engine.wait(first), Some(JobState::Completed));
    let history = engine.queue_window(QueueView::History, 0, 10, None);
    let ids = source_ids(&history);
    assert!(
        ids.iter().position(|id| *id == first.get()) < ids.iter().position(|id| *id == last.get())
    );
}
