//! Killing the engine, for real, at every checkpoint.
//!
//! # Why a child process
//!
//! `ARCHITECTURE.md` §8.1 asks for the engine to be killed at each persisted
//! checkpoint and restarted. Nothing inside one process can do that honestly.
//! A panic *unwinds*, which runs `WriteHandle::Drop`, which abandons the
//! staging artefact cleanly — so a crash simulated by panicking would exercise
//! the one path that already works and pass while proving nothing about the
//! case that produces orphans.
//!
//! So the engine runs in a child, and the parent sends `SIGKILL`. No
//! destructors, no unwinding, no cleanup: exactly what a user's machine does
//! when it loses power or when someone reaches for the power button.
//!
//! # Why the kill point is chosen by reading the journal
//!
//! The parent watches the journal file for checkpoint records and kills once
//! it has seen N of them. That is durable, observable state rather than a
//! sleep — and if the child races ahead between the parent seeing N and the
//! signal landing, nothing is lost: the invariants must hold **wherever** it
//! died, which is the whole claim.
//!
//! Unix-only. `SIGKILL` has no portable equivalent, and this is the one test
//! that genuinely needs the un-catchable one.

#![cfg(unix)]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
// Some helpers serve only the tests that macOS leaves out.
#![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::JobId;
use quickthorn_ops::{
    plan_reversal, BackupOwnership, ConflictPolicy, EffectPath, Engine, JobRequest, JobSpec,
    Journal, ProviderIdentity, RecoveredUndo, RelocationIdentity, UndoEffect, UndoOrigin,
    UndoReceipt,
};
use quickthorn_vfs::{
    Capabilities, GuardedRelocationOutcome, LocalProvider, Metadata, MutationProof, ProviderKind,
    UndoBackupTag, VPath, VfsError, VfsProvider,
};

const FILES: usize = 5;
const SIZE: usize = 400_000;

/// Set in the child, so the same binary knows which side it is.
const ROLE: &str = "QUICKTHORN_CRASH_CHILD_ROOT";

/// Set when the child should leave a staging artefact standing and wait to be
/// killed, rather than copying a tree.
///
/// # Why this mode exists
///
/// Two tests need an artefact to be in flight *at the moment of the kill*, and
/// timing cannot deliver that. The first attempt watched for one to appear and
/// then signalled — but the child could publish that item and start the next
/// between the observation and the signal landing, so the assertion failed
/// intermittently. Making the item bigger narrows the window; it does not
/// close it, and a test that fails one run in ten is a test nobody trusts.
///
/// So the child creates an artefact that provably never finishes — a tagged
/// write it leaks — records it in the journal exactly as the engine would, and
/// then blocks. What the kill proves is what only a kill can: that nothing ran
/// to clean it up.
const HOLD: &str = "QUICKTHORN_CRASH_CHILD_HOLD";

/// Written by the holding child once its artefact is on disk and journaled.
const HOLDING: &str = "child-holding";

/// Select one durable undo checkpoint for the child to reach before it waits.
const UNDO_CHECKPOINT: &str = "QUICKTHORN_CRASH_CHILD_UNDO_CHECKPOINT";
const CHECKPOINT_HELD: &str = "undo-checkpoint-held";
const RECEIPT_ONLY: &str = "receipt-only";
const READY: &str = "ready";
const SPEND_PREPARED: &str = "spend-prepared";
const REVERSE_SUBMITTED: &str = "reverse-submitted";
const SPENT: &str = "spent";
const INVERSE_ITEM: &str = "inverse-item";
const CLEANUP_PENDING: &str = "cleanup-pending";
const CLEANUP_DISCARDED: &str = "cleanup-discarded";
const CLEANUP_COMPLETE: &str = "cleanup-complete";

fn crash_provider_identity(root: &Path) -> ProviderIdentity {
    ProviderIdentity::new(
        LocalProvider::new(root.to_path_buf())
            .stable_undo_identity()
            .unwrap_or_else(|| "crash:local".to_owned()),
    )
}

fn crash_receipt(root: &Path) -> UndoReceipt {
    UndoReceipt::new(
        JobId::new(81),
        UndoOrigin::Copy,
        901,
        vec![UndoEffect::Created {
            target: EffectPath::new(crash_provider_identity(root), vp("/created.txt")),
            proof: MutationProof::new(1, [81; MutationProof::TOKEN_LEN]),
        }],
    )
}

fn crash_backup(root: &Path) -> BackupOwnership {
    BackupOwnership::new(
        JobId::new(81),
        0,
        EffectPath::new(crash_provider_identity(root), vp("/owned.txt")),
        UndoBackupTag::new("crash-exact-backup-tag").expect("valid backup tag"),
    )
}

fn record_reverse_submission(root: &Path, receipt: &UndoReceipt, reverse_job: JobId) {
    use std::io::Write as _;

    let plan = plan_reversal(receipt).expect("plan reverse crash fixture");
    let mut journal = std::fs::OpenOptions::new()
        .append(true)
        .open(root.join("queue.jsonl"))
        .expect("open journal for reverse submission");
    let submitted = serde_json::json!({
        "Submitted": {
            "job": reverse_job.get(),
            "request": { "Undo": { "source_job": receipt.source_job_id().get() } },
            "conflict": "Fail",
            "error": "Stop"
        }
    });
    serde_json::to_writer(&mut journal, &submitted).expect("write reverse Submitted");
    journal.write_all(b"\n").expect("terminate Submitted");
    for item in plan.items() {
        let record = serde_json::json!({
            "ReverseItem": {
                "version": 1,
                "job": reverse_job.get(),
                "item": item
            }
        });
        serde_json::to_writer(&mut journal, &record).expect("write reverse item");
        journal.write_all(b"\n").expect("terminate reverse item");
    }
    let planned = serde_json::json!({ "Planned": { "job": reverse_job.get() } });
    serde_json::to_writer(&mut journal, &planned).expect("write reverse Planned");
    journal.write_all(b"\n").expect("terminate Planned");
    journal.sync_data().expect("sync reverse submission");
}

/// A local disk that reports itself held, then waits for the kill, when undo
/// asks it to move `/first.txt` back.
struct HeldAtSecondStep {
    inner: Arc<LocalProvider>,
    marker: PathBuf,
}

impl VfsProvider for HeldAtSecondStep {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }

    fn metadata_no_follow(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata_no_follow(path)
    }

    fn supports_guarded_relocation(&self, from: &VPath, to: &VPath) -> bool {
        self.inner.supports_guarded_relocation(from, to)
    }

    fn inspect_relocation_identity(
        &self,
        path: &VPath,
        recorded: &str,
    ) -> quickthorn_vfs::Result<String> {
        self.inner.inspect_relocation_identity(path, recorded)
    }

    fn relocate_if_identity_matches(
        &self,
        from: &VPath,
        to: &VPath,
        identity: &str,
        guard_tag: &UndoBackupTag,
    ) -> quickthorn_vfs::Result<GuardedRelocationOutcome> {
        if *from == vp("/first.txt") {
            std::fs::write(&self.marker, INVERSE_ITEM).expect("write checkpoint marker");
            loop {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        self.inner
            .relocate_if_identity_matches(from, to, identity, guard_tag)
    }
}

fn hold_at_undo_checkpoint(root: &Path, checkpoint: &str) {
    let receipt = crash_receipt(root);
    if checkpoint == INVERSE_ITEM {
        let identity = crash_provider_identity(root);
        let provider = Arc::new(LocalProvider::new(root.to_path_buf()));
        std::fs::write(root.join("second.txt"), b"second-before-kill").expect("write second");
        let identity_of_second = provider
            .capture_relocation_identity(&vp("/second.txt"))
            .map(|token| RelocationIdentity::new(token).expect("valid identity"))
            .expect("second identity");
        let inverse_receipt = UndoReceipt::new(
            JobId::new(82),
            UndoOrigin::Copy,
            902,
            vec![
                // One file moved twice. Undoing the first move needs the second
                // undone, so the two never run side by side.
                UndoEffect::Relocated {
                    from: EffectPath::new(identity.clone(), vp("/original.txt")),
                    to: EffectPath::new(identity.clone(), vp("/first.txt")),
                    identity: identity_of_second.clone(),
                },
                UndoEffect::Relocated {
                    from: EffectPath::new(identity.clone(), vp("/first.txt")),
                    to: EffectPath::new(identity.clone(), vp("/second.txt")),
                    identity: identity_of_second,
                },
            ],
        );
        Journal::open(root.join("queue.jsonl"))
            .expect("journal")
            .record_undo_ready(&inverse_receipt)
            .expect("record ready");

        // The second step starts after the first is journaled. Hold it there,
        // before it touches anything.
        let engine = Engine::open_with_provider_identity(
            Arc::new(HeldAtSecondStep {
                inner: provider,
                marker: root.join(CHECKPOINT_HELD),
            }) as Arc<_>,
            identity,
            Journal::open(root.join("queue.jsonl")).expect("reopen journal"),
            |_| {},
        )
        .expect("open reverse engine");
        let _reverse = engine.submit_undo().expect("submit actual reverse job");
        loop {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    if matches!(checkpoint, SPEND_PREPARED | REVERSE_SUBMITTED | SPENT) {
        let reverse_job = JobId::new(1);
        {
            let mut journal = Journal::open(root.join("queue.jsonl")).expect("journal");
            journal.record_undo_ready(&receipt).expect("record ready");
            journal
                .record_undo_spend_prepared(&receipt, reverse_job)
                .expect("record spend preparation");
        }
        if checkpoint == SPEND_PREPARED {
            std::fs::write(root.join(CHECKPOINT_HELD), checkpoint)
                .expect("write checkpoint marker");
            loop {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        record_reverse_submission(root, &receipt, reverse_job);
        if checkpoint == REVERSE_SUBMITTED {
            std::fs::write(root.join(CHECKPOINT_HELD), checkpoint)
                .expect("write checkpoint marker");
            loop {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        if checkpoint == SPENT {
            Journal::open(root.join("queue.jsonl"))
                .expect("reopen journal")
                .record_undo_spent(&receipt)
                .expect("record spent");
        }
        std::fs::write(root.join(CHECKPOINT_HELD), checkpoint).expect("write checkpoint marker");
        loop {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    if matches!(
        checkpoint,
        CLEANUP_PENDING | CLEANUP_DISCARDED | CLEANUP_COMPLETE
    ) {
        let backup = crash_backup(root);
        std::fs::write(root.join("owned.txt"), b"exact old bytes").expect("write old bytes");
        let provider = LocalProvider::new(root.to_path_buf());
        provider
            .stash_undo_backup(backup.destination().path(), backup.tag())
            .expect("stash exact backup");
        {
            let mut journal = Journal::open(root.join("queue.jsonl")).expect("journal");
            journal
                .record_backup_owned(&backup)
                .expect("record ownership");
            journal
                .record_backup_stashed(&backup)
                .expect("record stash");
            journal
                .record_backup_cleanup_pending(&backup)
                .expect("record cleanup pending");
        }
        if checkpoint == CLEANUP_DISCARDED || checkpoint == CLEANUP_COMPLETE {
            provider
                .discard_undo_backup(backup.destination().path(), backup.tag())
                .expect("discard exact backup");
        }
        if checkpoint == CLEANUP_COMPLETE {
            Journal::open(root.join("queue.jsonl"))
                .expect("reopen journal")
                .record_backup_cleanup_complete(&backup)
                .expect("record cleanup complete");
        }
        std::fs::write(root.join(CHECKPOINT_HELD), checkpoint).expect("write checkpoint marker");
        loop {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    let mut journal = Journal::open(root.join("queue.jsonl")).expect("journal");
    match checkpoint {
        RECEIPT_ONLY => {
            let backup = crash_backup(root);
            std::fs::write(root.join("owned.txt"), b"exact old bytes").expect("write old bytes");
            LocalProvider::new(root.to_path_buf())
                .stash_undo_backup(backup.destination().path(), backup.tag())
                .expect("stash exact backup");
            journal
                .record_backup_owned(&backup)
                .expect("record ownership");
            journal
                .record_backup_stashed(&backup)
                .expect("record stash");
            journal
                .record_undo_receipt(&receipt)
                .expect("record receipt");
        }
        READY => journal.record_undo_ready(&receipt).expect("record ready"),
        other => panic!("unknown undo crash checkpoint {other}"),
    }
    drop(journal);
    std::fs::write(root.join(CHECKPOINT_HELD), checkpoint).expect("write checkpoint marker");
    loop {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn payload(seed: usize) -> Vec<u8> {
    (0..SIZE)
        .map(|i| ((i * 31 + seed * 7 + 11) % 251) as u8)
        .collect()
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn fixture(root: &Path) {
    std::fs::create_dir_all(root.join("src")).expect("mkdir src");
    std::fs::create_dir_all(root.join("dst")).expect("mkdir dst");
    for n in 0..FILES {
        std::fs::write(root.join("src").join(format!("f{n}.bin")), payload(n)).expect("write");
    }
}

/// A fixture for the artefact tests: one small source the child stages and
/// never publishes.
fn hold_fixture(root: &Path) {
    std::fs::create_dir_all(root.join("src")).expect("mkdir src");
    std::fs::create_dir_all(root.join("dst")).expect("mkdir dst");
    std::fs::write(root.join("src").join("held.bin"), payload(0)).expect("write");
}

/// The tag the holding child stages under, known to both sides.
const HELD_TAG: &str = "j1-i0";

/// Leave an artefact standing, journaled, and wait to be killed.
///
/// See [`HOLD`] for why this is deliberate rather than a shortcut.
fn hold_and_wait(root: &Path) {
    let engine = open_engine(root);
    // A real job, so the journal is a real journal with a real plan.
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Mkdir {
                path: vp("/dst/made"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    engine.resume_recovered();
    engine.wait(id);
    drop(engine);

    // What the engine writes immediately before opening a write handle. The
    // artefact below is what a kill between those two moments leaves.
    let started = format!(
        "{{\"Started\":{{\"job\":{},\"index\":0,\"tag\":\"{HELD_TAG}\",\"target\":         {{\"segments\":[\"dst\",\"held.bin\"],\"exact\":true}}}}}}\n",
        id.get()
    );
    let mut journal = std::fs::OpenOptions::new()
        .append(true)
        .open(root.join("queue.jsonl"))
        .expect("append to the journal");
    use std::io::Write as _;
    journal.write_all(started.as_bytes()).expect("write");
    journal.sync_data().expect("fsync");
    drop(journal);

    let provider = LocalProvider::new(root.to_path_buf());
    let mut handle = quickthorn_vfs::VfsProvider::write(
        &provider,
        &vp("/dst/held.bin"),
        quickthorn_vfs::WriteOptions {
            staging_tag: Some(quickthorn_vfs::StagingTag::new(HELD_TAG).expect("tag")),
            ..Default::default()
        },
    )
    .expect("stage");
    handle.write_all(&payload(0)).expect("bytes");
    // Leaked on purpose: the kill must be the only reason nothing cleans it up.
    std::mem::forget(handle);

    std::fs::write(root.join(HOLDING), b"1").expect("marker");
    loop {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn copy_all() -> JobRequest {
    JobRequest::Copy {
        sources: (0..FILES).map(|n| vp(&format!("/src/f{n}.bin"))).collect(),
        destination: vp("/dst"),
    }
}

fn open_engine(root: &Path) -> Engine {
    let journal = Journal::open(root.join("queue.jsonl")).expect("journal");
    let provider = Arc::new(LocalProvider::new(root.to_path_buf()));
    Engine::open(provider as Arc<_>, journal, |_| {}).expect("engine")
}

/// The child: run the copy and wait to be killed.
///
/// Deliberately never exits on its own. If the parent's kill never arrives the
/// parent's own deadline fails the test, which is a better failure than a
/// child that quietly finished and made the run look like a crash.
#[test]
#[ignore = "spawned by the parent test; not a test on its own"]
fn crash_child() {
    let Ok(root) = std::env::var(ROLE) else {
        return;
    };
    let root = PathBuf::from(root);
    // First act: say so. A parent that never sees this knows the child failed
    // to start at all — which is a different problem from a child that
    // started and made no progress, and the two are worth telling apart.
    let _ = std::fs::write(root.join("child-started"), b"1");
    if let Ok(checkpoint) = std::env::var(UNDO_CHECKPOINT) {
        hold_at_undo_checkpoint(&root, &checkpoint);
        return;
    }
    if std::env::var(HOLD).is_ok() {
        hold_and_wait(&root);
        return;
    }
    let engine = open_engine(&root);
    let id = engine
        .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
        .expect("submit");
    engine.resume_recovered();
    engine.wait(id);
    // Finished without being killed: hold still so the parent's assertions run
    // against a settled medium rather than a moving one.
    loop {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn spawn_child(root: &Path) -> Child {
    spawn_child_inner(root, false)
}

/// A child copying one long-lived item, so an artefact is provably in flight.
fn spawn_holding_child(root: &Path) -> Child {
    spawn_child_inner(root, true)
}

fn spawn_undo_checkpoint_child(root: &Path, checkpoint: &str) -> Child {
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    command
        .args(["--exact", "crash::crash_child", "--ignored", "--nocapture"])
        .env(ROLE, root)
        .env(UNDO_CHECKPOINT, checkpoint)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn undo checkpoint child")
}

fn spawn_child_inner(root: &Path, hold: bool) -> Child {
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    if hold {
        command.env(HOLD, "1");
    }
    command
        .args(["--exact", "crash::crash_child", "--ignored", "--nocapture"])
        .env(ROLE, root)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the child engine")
}

/// How many checkpoints the journal has recorded so far.
fn checkpoints(root: &Path) -> usize {
    std::fs::read_to_string(root.join("queue.jsonl"))
        .map(|text| text.matches("\"Finished\"").count())
        .unwrap_or(0)
}

/// Staging artefacts really present under `dst`, read with `std::fs`.
///
/// Beneath the VFS on purpose: `LocalProvider` hides these from its own
/// listing (ADR-0014), so this is the only vantage point from which an orphan
/// is visible at all.
fn artefacts(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root.join("dst"))
        .map(|entries| {
            entries
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".quickthorn-staging."))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// Every destination is the complete source or is absent. Nothing else.
fn assert_sound(root: &Path, what: &str) {
    for entry in std::fs::read_dir(root.join("dst")).expect("read_dir") {
        let entry = entry.expect("entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".quickthorn-staging.") {
            continue;
        }
        let n: usize = name
            .trim_start_matches('f')
            .trim_end_matches(".bin")
            .parse()
            .unwrap_or_else(|_| panic!("{what}: {name} is not a name the job could create"));
        assert_eq!(
            std::fs::read(entry.path()).expect("read"),
            payload(n),
            "{what}: {name} is present but is not the complete source — a \
             partial file wearing a real name is the outcome this change \
             exists to prevent"
        );
    }
}

/// Wait for the child to announce itself before waiting for anything it does.
///
/// Without this, a child that never ran at all — the binary being relinked
/// underneath us by a concurrent `cargo` invocation is the realistic way —
/// shows up as a bare sixty-second timeout on "checkpoint 3", which sends the
/// reader looking at the engine instead of at the process that never existed.
fn wait_for_child(root: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !root.join("child-started").exists() {
        assert!(
            Instant::now() < deadline,
            "the child engine never started: it wrote no marker within 30s. \
             That is a process problem, not an engine one — check that the \
             test binary was not being rebuilt underneath this run"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn kill_at_undo_checkpoint(root: &Path, checkpoint: &str) {
    let mut child = spawn_undo_checkpoint_child(root, checkpoint);
    wait_for_child(root);
    wait_until(checkpoint, || root.join(CHECKPOINT_HELD).exists());
    child.kill().expect("kill checkpoint child");
    let status = child.wait().expect("reap checkpoint child");
    assert!(!status.success(), "checkpoint child must be killed");
}

// macOS has no exact Undo backups or relocations yet.
#[cfg(target_os = "linux")]
#[test]
fn kill_after_receipt_before_ready_recovers_empty_and_keeps_exact_backup() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    kill_at_undo_checkpoint(root, RECEIPT_ONLY);

    let recovered =
        quickthorn_ops::replay(root.join("queue.jsonl")).expect("replay receipt checkpoint");
    assert_eq!(recovered.undo, RecoveredUndo::Empty);
    assert_eq!(recovered.pending_backups.len(), 1);
    let backup = &recovered.pending_backups[0];
    assert_eq!(backup.ownership, crash_backup(root));
    LocalProvider::new(root.to_path_buf())
        .restore_undo_backup(
            backup.ownership.destination().path(),
            backup.ownership.tag(),
        )
        .expect("restore using only the exact recovered tag");
    assert_eq!(
        std::fs::read(root.join("owned.txt")).expect("read restored bytes"),
        b"exact old bytes"
    );
}

#[test]
fn kill_after_ready_marker_recovers_the_exact_ready_receipt() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    kill_at_undo_checkpoint(root, READY);

    let recovered =
        quickthorn_ops::replay(root.join("queue.jsonl")).expect("replay ready checkpoint");
    assert_eq!(recovered.undo, RecoveredUndo::Ready(crash_receipt(root)));
}

#[test]
fn kill_after_spend_preparation_before_reverse_submission_is_conservative() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    kill_at_undo_checkpoint(root, SPEND_PREPARED);

    let recovered =
        quickthorn_ops::replay(root.join("queue.jsonl")).expect("replay prepared spend");
    assert!(
        recovered.jobs.is_empty(),
        "the pre-submission kill must not have durably submitted a reverse job"
    );
    assert_eq!(
        recovered.undo,
        RecoveredUndo::Consuming {
            receipt: crash_receipt(root),
            reverse_job: JobId::new(1),
        },
        "durable preparation must consume the ready offer before reverse submission"
    );
}

#[test]
fn kill_after_reverse_submission_before_spend_cannot_offer_ready_twice() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    kill_at_undo_checkpoint(root, REVERSE_SUBMITTED);

    let recovered =
        quickthorn_ops::replay(root.join("queue.jsonl")).expect("replay reverse submission");
    assert_eq!(recovered.jobs.len(), 1);
    assert_eq!(recovered.jobs[0].id, JobId::new(1));
    assert_eq!(
        recovered.undo,
        RecoveredUndo::Consuming {
            receipt: crash_receipt(root),
            reverse_job: JobId::new(1),
        }
    );
}

#[test]
fn kill_after_spend_marker_recovers_spent() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    kill_at_undo_checkpoint(root, SPENT);

    let recovered =
        quickthorn_ops::replay(root.join("queue.jsonl")).expect("replay spent checkpoint");
    assert_eq!(recovered.jobs.len(), 1);
    assert_eq!(recovered.undo, RecoveredUndo::Spent(crash_receipt(root)));
}

// macOS has no exact Undo backups or relocations yet.
#[cfg(target_os = "linux")]
#[test]
fn kill_after_one_inverse_item_checkpoint_does_not_repeat_it() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    kill_at_undo_checkpoint(root, INVERSE_ITEM);

    assert!(
        !root.join("second.txt").exists(),
        "first inverse ran before kill"
    );
    assert!(
        root.join("first.txt").exists(),
        "remaining inverse did not run"
    );
    std::fs::write(root.join("second.txt"), b"second-after-kill")
        .expect("recreate checkpointed output");
    let engine = Engine::open_with_provider_identity(
        Arc::new(LocalProvider::new(root.to_path_buf())) as Arc<_>,
        crash_provider_identity(root),
        Journal::open(root.join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("reopen reverse engine");
    let recovered = engine
        .jobs()
        .into_iter()
        .find(|job| job.verb == "undo")
        .expect("recovered reverse job");
    assert_eq!(recovered.progress.items_done, 1);
    assert!(recovered.awaiting_resume);

    engine
        .resume_recovered_job(recovered.id)
        .expect("resume remaining inverse work");
    engine.wait(recovered.id);
    let completed = engine.job(recovered.id).expect("completed reverse job");
    assert_eq!(completed.progress.items_done, 2);
    assert_eq!(
        std::fs::read(root.join("second.txt")).expect("read recreated output"),
        b"second-after-kill",
        "the checkpointed inverse must not repeat after restart"
    );
    assert_eq!(
        std::fs::read(root.join("original.txt")).expect("read moved-back output"),
        b"second-before-kill"
    );
    assert!(
        !root.join("first.txt").exists(),
        "remaining inverse completed"
    );
}

fn reopen_crash_cleanup(root: &Path) -> Engine {
    Engine::open_with_provider_identity(
        Arc::new(LocalProvider::new(root.to_path_buf())) as Arc<_>,
        crash_provider_identity(root),
        Journal::open(root.join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("open cleanup recovery engine")
}

// macOS has no exact Undo backups or relocations yet.
#[cfg(target_os = "linux")]
#[test]
fn kill_after_cleanup_pending_retries_the_exact_discard() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    kill_at_undo_checkpoint(root, CLEANUP_PENDING);

    let before = quickthorn_ops::replay(root.join("queue.jsonl")).expect("replay cleanup pending");
    assert_eq!(before.pending_backup_cleanups, vec![crash_backup(root)]);
    assert_eq!(before.pending_backups.len(), 1);
    let engine = reopen_crash_cleanup(root);
    assert!(engine.pending_backup_cleanups().is_empty());
    assert!(matches!(
        LocalProvider::new(root.to_path_buf()).restore_undo_backup(
            crash_backup(root).destination().path(),
            crash_backup(root).tag(),
        ),
        Err(VfsError::NotFound { .. })
    ));
    drop(engine);
    let after = quickthorn_ops::replay(root.join("queue.jsonl")).expect("replay cleanup retry");
    assert!(after.pending_backup_cleanups.is_empty());
    assert!(after.pending_backups.is_empty());
}

// macOS has no exact Undo backups or relocations yet.
#[cfg(target_os = "linux")]
#[test]
fn kill_after_cleanup_discard_before_complete_retries_idempotently() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    kill_at_undo_checkpoint(root, CLEANUP_DISCARDED);

    let before =
        quickthorn_ops::replay(root.join("queue.jsonl")).expect("replay discarded cleanup");
    assert_eq!(before.pending_backup_cleanups, vec![crash_backup(root)]);
    assert!(matches!(
        LocalProvider::new(root.to_path_buf()).restore_undo_backup(
            crash_backup(root).destination().path(),
            crash_backup(root).tag(),
        ),
        Err(VfsError::NotFound { .. })
    ));
    let engine = reopen_crash_cleanup(root);
    assert!(engine.pending_backup_cleanups().is_empty());
    drop(engine);
    let after =
        quickthorn_ops::replay(root.join("queue.jsonl")).expect("replay cleanup completion");
    assert!(after.pending_backup_cleanups.is_empty());
    assert!(after.pending_backups.is_empty());
}

// macOS has no exact Undo backups or relocations yet.
#[cfg(target_os = "linux")]
#[test]
fn kill_after_cleanup_complete_recovers_no_pending_work() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    kill_at_undo_checkpoint(root, CLEANUP_COMPLETE);

    let recovered =
        quickthorn_ops::replay(root.join("queue.jsonl")).expect("replay completed cleanup");
    assert!(recovered.pending_backup_cleanups.is_empty());
    assert!(recovered.pending_backups.is_empty());
    assert!(matches!(
        LocalProvider::new(root.to_path_buf()).restore_undo_backup(
            crash_backup(root).destination().path(),
            crash_backup(root).tag(),
        ),
        Err(VfsError::NotFound { .. })
    ));
}

/// The whole point: kill at each checkpoint in turn, and assert the invariants
/// after every one.
#[test]
fn killing_the_engine_at_every_checkpoint_leaves_the_medium_sound() {
    for target in 0..FILES {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fixture(root);

        let mut child = spawn_child(root);
        wait_for_child(root);
        wait_until(&format!("checkpoint {target}"), || {
            checkpoints(root) >= target
        });
        child.kill().expect("kill the child");
        let status = child.wait().expect("reap");
        assert!(
            !status.success(),
            "the child must have been killed, not have exited on its own"
        );

        let what = format!("killed at checkpoint {target}");
        assert_sound(root, &what);

        // Recovery, then the invariants again — this time with nothing left
        // over at all.
        let engine = open_engine(root);
        assert!(
            artefacts(root).is_empty(),
            "{what}: recovery must remove what the kill left, found {:?}",
            artefacts(root)
        );
        assert_sound(root, &format!("{what}, after recovery"));

        // And the work can be finished — by the recovered job itself, under
        // the `Fail` policy it was submitted with: a destination it published
        // before the kill but had not yet recorded complete is its own output,
        // not a collision (queue-persistence: "An item published before the
        // kill but not yet recorded complete is not redone"). Only a kill that
        // landed before the job was journaled leaves nothing to resume; then a
        // fresh copy does the work.
        engine.resume_recovered();
        let recovered = engine.jobs();
        for job in &recovered {
            engine.wait(job.id);
            let summary = engine.job(job.id).expect("recovered job");
            assert_eq!(
                (summary.failure_count, summary.skipped),
                (0, 0),
                "{what}: the recovered job must finish its own work: {summary:?}"
            );
        }
        if recovered.is_empty() {
            let finisher = engine
                .submit(JobSpec::new(copy_all(), ConflictPolicy::Fail))
                .expect("submit");
            engine.resume_recovered();
            engine.wait(finisher);
        }
        drop(engine);

        for n in 0..FILES {
            assert_eq!(
                std::fs::read(root.join("dst").join(format!("f{n}.bin"))).expect("read"),
                payload(n),
                "{what}: the resumed job must finish what the kill interrupted"
            );
        }
        assert!(artefacts(root).is_empty(), "{what}: after the resume");
    }
}

/// The kill must not unwind, and this is how that is known.
///
/// A crash simulated by panicking would run `WriteHandle::Drop`, which
/// abandons the staging artefact cleanly — and every assertion about recovery
/// removing one would pass without recovery doing anything at all. So the
/// artefact is asserted **present before recovery runs**. If this ever stops
/// finding one, the kill has become a tidy shutdown and the rest of this file
/// has quietly stopped testing anything.
#[test]
fn a_killed_engine_leaves_an_artefact_that_only_recovery_removes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    hold_fixture(root);

    let mut child = spawn_holding_child(root);
    wait_for_child(root);
    // Wait until a write is genuinely in flight: the journal has recorded the
    // intent, and the artefact it names is on disk.
    wait_until("the child to hold an artefact", || {
        root.join(HOLDING).exists()
    });
    let before = artefacts(root);
    child.kill().expect("kill");
    child.wait().expect("reap");

    assert!(
        !artefacts(root).is_empty(),
        "the kill must leave the artefact standing: it did not unwind, so \
         nothing ran to clean it up. Found none, which means this test — and \
         every recovery assertion resting on it — is proving nothing"
    );
    assert_eq!(artefacts(root), before);

    let _engine = open_engine(root);
    assert!(
        artefacts(root).is_empty(),
        "recovery is the only thing that removes it, and it must"
    );
}

/// A second, unrelated in-flight write in the same directory survives
/// recovery. Cleaning up after a dead job must be safe to run while a live one
/// is still working.
#[test]
fn recovery_after_a_kill_leaves_another_writers_artefact_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    hold_fixture(root);

    let mut child = spawn_holding_child(root);
    wait_for_child(root);
    wait_until("the child to hold an artefact", || {
        root.join(HOLDING).exists()
    });
    child.kill().expect("kill");
    child.wait().expect("reap");
    assert!(!artefacts(root).is_empty());

    // Somebody else's write, in flight, under a tag this queue never issued.
    let provider = LocalProvider::new(root.to_path_buf());
    let mut theirs = quickthorn_vfs::VfsProvider::write(
        &provider,
        &vp("/dst/theirs.bin"),
        quickthorn_vfs::WriteOptions {
            staging_tag: Some(quickthorn_vfs::StagingTag::new("another-process").expect("tag")),
            ..Default::default()
        },
    )
    .expect("write");
    theirs.write_all(b"still working").expect("bytes");

    let _engine = open_engine(root);
    let survivors = artefacts(root);
    assert_eq!(
        survivors.len(),
        1,
        "exactly the other writer's artefact must survive, found {survivors:?}"
    );
    assert!(survivors[0].contains("another-process"));

    // And it can still publish, which is the property that matters.
    theirs
        .finish()
        .expect("the untouched write must still publish");
    assert_eq!(
        std::fs::read(root.join("dst/theirs.bin")).expect("read"),
        b"still working"
    );
}

/// A killed queue reopens knowing what it had already done.
#[test]
fn a_killed_queue_reopens_at_its_last_checkpoint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fixture(root);

    let mut child = spawn_child(root);
    wait_for_child(root);
    wait_until("two checkpoints", || checkpoints(root) >= 2);
    child.kill().expect("kill");
    child.wait().expect("reap");
    let recorded = checkpoints(root);

    let engine = open_engine(root);
    let job = engine.jobs().into_iter().next().expect("one job");
    assert_eq!(
        job.progress.items_done, recorded as u64,
        "the reopened queue must agree with the journal about how far it got"
    );
    // The kill can land after the last `Finished` and before the terminal
    // settle, or after a clean completion, or mid-job. The journal and the
    // reopened progress must agree; when progress is short of the plan the
    // job must still be runnable.
    if recorded < FILES {
        assert!(
            !job.state.is_terminal(),
            "a job interrupted after {recorded} of {FILES} items must still \
             have work to do, got {:?}",
            job.state
        );
    }
}
