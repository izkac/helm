//! Task 2.4: the native fast-copy path reports through the same runner-level
//! sink `engine.rs`'s current-item accounting is built on.
//!
//! `FakeVfs` never advertises `fast_copy` (`crates/quickthorn-testkit/src/fake_vfs/mod.rs`
//! sets it `false`), so no test built on it can ever enter `copy_bytes`'s
//! `fast_copy` branch — a fixture whose `fast_copy` is always `false` would
//! prove nothing about the native path no matter what it asserted. Driving
//! the real path means a real filesystem, so this file follows
//! `tests/copy_path_negotiation.rs`'s existing technique (guarded, read for
//! its shape, not edited): `LocalProvider` over a `tempfile::tempdir`,
//! calling `execute` directly with a spy `ctx.progress`.
//!
//! The first test below proves the runner's `on_segment` → `ctx.progress`
//! forwarding — the exact call shape `engine.rs`'s `run_job` sink closure
//! (and therefore `Observation::current_item`) consumes — actually fires for
//! a true native copy.
//!
//! # The engine-level mid-flight snapshot (round-2 review, finding 3)
//!
//! A previous round of this task claimed that alone was as far as this file
//! could go: "`LocalProvider`'s fast copy has no fault-injection hook this
//! crate's tests can reach ... so there is no deterministic way to pause a
//! real segmented copy without a sleep." That claim was checked and found
//! false. [`quickthorn_vfs::VfsProvider::fast_copy`] is an ordinary, overridable
//! trait method taking `on_segment: &mut dyn FnMut(FastCopyProgress) -> bool`
//! — the same shape `tests/observation.rs`'s `GatedProvider` already
//! decorates `metadata`/`write` with to hold `FakeVfs` open. Nothing stops a
//! decorator from doing the same to a *real* `LocalProvider`'s `fast_copy`:
//! forward to the real implementation, and block inside the wrapped
//! `on_segment` callback after it has already been called once. That is
//! exactly `GatedFastCopy`, below — no sleep, no fault-injection hook inside
//! `quickthorn-vfs` itself, just a decorator at the same seam every other gated
//! test in this crate already uses.
//!
//! The second test drives a real `Engine` over `GatedFastCopy` and asserts
//! `Observation::current_item` mid-copy, while `fast_copy` is still blocked
//! inside the provider call and has not returned to the runner. That is the
//! one place in the call stack where a passing assertion can only be
//! explained by the segment callback having reached `current_item` — the
//! `Executed::Done` top-up this module's docs elsewhere warn about cannot
//! have run yet, because `execute` itself has not returned.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use quickthorn_ops::{
    execute, ConflictPolicy, Control, Engine, Executed, ItemContext, JobRequest, JobSpec, JobState,
    PlanItem, WorkTotal,
};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_vfs::{LocalProvider, VPath, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// A payload larger than one 64 MiB fast-copy segment
/// (`crates/quickthorn-vfs/src/local_fast_copy.rs::FAST_COPY_SEGMENT_BYTES`), so a
/// host without reflink support reports through `on_segment` more than once.
/// A host that does support reflink still reports at least once — the
/// assertions below hold either way, and the report says which this host did.
fn oversized_payload() -> Vec<u8> {
    let len: usize = 70 * 1024 * 1024;
    (0..len)
        .map(|i| (((i as u64) * 31 + 7) % 251) as u8)
        .collect()
}

#[test]
fn local_provider_fast_copy_reports_cumulative_bytes_through_the_shared_progress_sink() {
    let dir = tempfile::tempdir().expect("tempdir");
    let payload = oversized_payload();
    std::fs::write(dir.path().join("a.bin"), &payload).expect("write source");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    assert!(
        provider.capabilities().fast_copy,
        "LocalProvider must advertise fast_copy on this host"
    );

    let calls: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    let sink = |bytes: u64| calls.lock().expect("lock").push(bytes);
    let trash = FakeTrash::default();
    let ctx = ItemContext {
        provider: &provider,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: Some(&sink),
        staging_tag: None,
        on_copy_path: None,
        force_generic_copy: false,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash: &trash,
        overwrite_backup: None,
    };
    let item = PlanItem::copy_file(vp("/a.bin"), vp("/b.bin"), payload.len() as u64);

    match execute(&item, &ctx) {
        Executed::Done { bytes, .. } => assert_eq!(bytes, payload.len() as u64),
        other => panic!("expected Done, got {other:?}"),
    }

    let seen = calls.lock().expect("lock").clone();
    assert!(
        !seen.is_empty(),
        "the fast-copy path must report through ctx.progress at least once — this is \
         the exact sink engine.rs's current-item accounting reads"
    );
    assert_eq!(
        *seen.last().expect("at least one call"),
        payload.len() as u64,
        "the final report must be the item's real full byte count, never a fabricated \
         or partial total"
    );
    assert!(
        seen.windows(2).all(|pair| pair[0] <= pair[1]),
        "cumulative bytes must never go backwards: {seen:?}"
    );

    let copied = std::fs::read(dir.path().join("b.bin")).expect("read destination");
    assert_eq!(copied, payload, "the fast copy must land the real bytes");
}

// ------------------------------------------ engine-level mid-flight test ---

/// Blocks the calling thread the first time it is entered, after signalling
/// that it has been entered — the same shape as `tests/observation.rs`'s
/// `Gate`/`HangGate`, reimplemented locally because each integration test
/// file in this crate is its own compilation unit and cannot share one.
struct SegmentGate {
    entered: Mutex<bool>,
    released: Mutex<bool>,
    changed: Condvar,
}

impl SegmentGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: Mutex::new(false),
            released: Mutex::new(false),
            changed: Condvar::new(),
        })
    }

    /// Poll until [`Self::enter_and_wait`] has been called, or `timeout` elapses.
    fn wait_until_entered(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if *self.entered.lock().expect("lock") {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Record entry, then block until [`Self::release`].
    fn enter_and_wait(&self) {
        *self.entered.lock().expect("lock") = true;
        self.changed.notify_all();
        let mut released = self.released.lock().expect("lock");
        while !*released {
            released = self.changed.wait(released).expect("wait");
        }
    }

    fn release(&self) {
        *self.released.lock().expect("lock") = true;
        self.changed.notify_all();
    }
}

/// Forwards every [`VfsProvider`] method to a real [`LocalProvider`]
/// unchanged, except `fast_copy`: its wrapped `on_segment` calls the real
/// callback first — so whatever it reports has already reached
/// `ctx.progress`/`current_item` before this decorator does anything else —
/// then blocks on [`SegmentGate`] the first time it is called. `fast_copy`
/// itself does not return to its caller until the gate releases, so nothing
/// downstream of that return (the runner's `Executed::Done`, `engine.rs`'s
/// top-up) can have run while a test is blocked on
/// [`SegmentGate::wait_until_entered`].
struct GatedFastCopy {
    inner: LocalProvider,
    gate: Arc<SegmentGate>,
}

impl VfsProvider for GatedFastCopy {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, quickthorn_vfs::VfsError> {
        self.inner.metadata(path)
    }

    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, quickthorn_vfs::VfsError> {
        self.inner.list(path, opts)
    }

    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, quickthorn_vfs::VfsError> {
        self.inner.read(path)
    }

    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, quickthorn_vfs::VfsError> {
        self.inner.write(path, opts)
    }

    fn mkdir(&self, path: &VPath) -> Result<(), quickthorn_vfs::VfsError> {
        self.inner.mkdir(path)
    }

    fn delete(
        &self,
        path: &VPath,
        mode: quickthorn_vfs::DeleteMode,
    ) -> Result<(), quickthorn_vfs::VfsError> {
        self.inner.delete(path, mode)
    }

    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> Result<(), quickthorn_vfs::VfsError> {
        self.inner.rename(from, to, opts)
    }

    fn discard_incomplete(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::StagingTag,
    ) -> Result<(), quickthorn_vfs::VfsError> {
        self.inner.discard_incomplete(path, tag)
    }

    fn fast_copy(
        &self,
        source: &VPath,
        dest: &VPath,
        opts: quickthorn_vfs::FastCopyOptions,
        on_segment: &mut dyn FnMut(quickthorn_vfs::FastCopyProgress) -> bool,
    ) -> Result<quickthorn_vfs::FastCopyReport, quickthorn_vfs::VfsError> {
        let gate = Arc::clone(&self.gate);
        let mut first = true;
        self.inner.fast_copy(source, dest, opts, &mut |progress| {
            // Forward first: whatever this segment reports must already be
            // visible to the engine (via `ctx.progress` → `current_item`)
            // before this call ever blocks, or the test below could not
            // trust what it reads while frozen here.
            let keep_going = on_segment(progress);
            if first {
                first = false;
                gate.enter_and_wait();
            }
            keep_going
        })
    }
}

/// The engine-level claim task 2.4 exists to prove: mid native-copy,
/// `Engine::observation`'s `current_item.transferred` already reflects a real
/// segment the runner's `on_segment` → `ctx.progress` forwarding reported —
/// not a value only `Executed::Done`'s end-of-item top-up could have
/// produced, because `fast_copy` has not returned when this is observed.
///
/// This is the regression the previous round's test could not catch: if the
/// engine ever stopped wiring `on_segment` into `current_item`, this
/// assertion would see `Unknown`/`Known(0)` the whole time `fast_copy` is
/// blocked here, because nothing else touches `current_item` before
/// `execute` returns. Checked directly below by disabling that wiring and
/// confirming this test goes red against it (see this task's report).
#[test]
fn engine_level_current_item_tracks_a_native_fast_copy_mid_flight() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("dst")).expect("mkdir dst");
    let payload = oversized_payload();
    std::fs::write(dir.path().join("a.bin"), &payload).expect("write source");

    let local = LocalProvider::new(dir.path().to_path_buf());
    assert!(
        local.capabilities().fast_copy,
        "LocalProvider must advertise fast_copy on this host"
    );

    let gate = SegmentGate::new();
    let provider = Arc::new(GatedFastCopy {
        inner: local,
        gate: Arc::clone(&gate),
    });
    let engine = Engine::new(provider as Arc<_>, |_| {});
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");

    assert!(
        gate.wait_until_entered(Duration::from_secs(20)),
        "the native fast-copy path must report at least one segment"
    );

    let obs = engine.observation(id).expect("observation");
    assert_eq!(
        engine.job(id).expect("job").state,
        JobState::Running,
        "must still be genuinely in flight when this is observed — fast_copy \
         has not returned, so nothing has topped current_item up yet"
    );
    let current = obs
        .current_item
        .clone()
        .expect("a current item while the fast copy is in flight");
    assert!(
        current.path.ends_with("a.bin"),
        "current item must name the file actually being copied: {}",
        current.path
    );
    let transferred = match current.transferred {
        WorkTotal::Known(bytes) => bytes,
        WorkTotal::Unknown => panic!(
            "a copy has known byte facts throughout — Unknown here would mean \
             the segment callback never reached current_item at all"
        ),
    };
    assert!(
        transferred > 0,
        "the segment callback must already have moved current_item off its \
         starting Known(0) — this can only come from on_segment → \
         ctx.progress, never from the Done top-up, which cannot have run yet"
    );
    assert!(
        transferred <= payload.len() as u64,
        "transferred must never exceed the real payload size: \
         {transferred}/{}",
        payload.len()
    );

    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let after = engine.observation(id).expect("observation");
    assert!(after.current_item.is_none());

    let copied = std::fs::read(dir.path().join("dst").join("a.bin")).expect("read destination");
    assert_eq!(copied, payload, "the fast copy must land the real bytes");
}
