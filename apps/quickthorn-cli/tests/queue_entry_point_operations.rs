//! Task 3.4 (`workspace-operations-redesign`, group 3): integration tests at
//! the **actual CLI entry point** (`QueueSession`, exactly as
//! `apps/quickthorn-cli/tests/queue_ops.rs` drives it — own `TempDir`, filesystem
//! and queried-domain-state assertions, never a printed string) for a
//! controlled long copy: independent overall/file counters, bounded
//! outcomes, pause/resume/cancel, destination bytes, and the cross-process
//! honesty task 3.3 built.
//!
//! # The determinism constraint (read before touching this file)
//!
//! **Assert work, not wall-clock** (`AGENTS.md`), exactly like
//! `queue_ops.rs`. Nothing here sleeps. The available deterministic stopping
//! point is a job parked on a conflict under `ConflictPolicy::Ask`, which
//! lands at an **item boundary** — the CLI resolves its VFS provider from the
//! platform mount table, so (unlike `quickthorn-ops`'s own gated `FakeVfs` tests)
//! there is nowhere to inject a byte-level gate here. **What this file
//! cannot observe deterministically: a partially-transferred current file's
//! byte progress.** Every counter/outcome assertion below is made at an item
//! boundary — before a file starts or after it settles — never mid-write.
//! `crates/quickthorn-ops/tests/observation.rs`'s gated tests already cover
//! mid-file bytes against a controlled clock/VFS; this file's job is to prove
//! the *contract* (independent counters, bounded windows, cross-process
//! honesty) carries through the real product entry point, not to re-prove
//! the engine's own byte-level accounting.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, ConflictDecision, ConflictPolicy, ElapsedTime, JobId, JobState,
};
use quickthorn_cli::{CliError, QueueSession};
use tempfile::TempDir;

fn workspace() -> TempDir {
    tempfile::tempdir().expect("temporary directory")
}

fn queue_dir(dir: &TempDir) -> PathBuf {
    let path = dir.path().join("queue");
    fs::create_dir_all(&path).expect("queue directory");
    path
}

fn put(path: &Path, content: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent directory");
    }
    fs::write(path, content).expect("fixture file");
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|err| panic!("{} must be readable: {err}", path.display()))
}

/// Every file under `root`, `(path relative to root, bytes)`, sorted — the
/// structure-and-content comparison `diff -r` would make.
fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("readable directory") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .expect("walked below root")
                    .to_string_lossy()
                    .into_owned();
                out.push((relative, read(&path)));
            }
        }
    }
    out.sort();
    out
}

/// Every leftover staging artefact anywhere under `root`. Empty is the only
/// acceptable answer once a job has stopped.
fn staging_artefacts(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("readable directory") {
            let path = entry.expect("entry").path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with(".quickthorn-staging.") {
                found.push(name.into_owned());
            }
            if path.is_dir() {
                stack.push(path);
            }
        }
    }
    found
}

fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn state(session: &mut QueueSession, job: JobId) -> JobState {
    session
        .job(job)
        .expect("the job must still be in the queue")
        .state
}

/// A copy with a directory source (so the plan carries a non-file-shaped
/// `EnsureDir` item, `crates/quickthorn-ops/src/plan.rs::scan_copy_to`) plus a
/// deterministic collision, parked mid-job at the item boundary. `a.txt` and
/// `sub/inner.txt` settle before the park; `sub/lab.txt` is the collision. Files
/// of one depth are copied together, the upper ones first.
fn parked_mixed_copy(dir: &TempDir) -> (PathBuf, JobId, QueueSession) {
    put(&dir.path().join("src/sub/inner.txt"), b"nested-payload");
    put(&dir.path().join("src/a.txt"), b"alpha-payload");
    put(&dir.path().join("src/sub/lab.txt"), b"bravo-mine");
    put(&dir.path().join("dst/sub/lab.txt"), b"bravo-theirs");
    let queue = queue_dir(dir);
    let mut session = QueueSession::open(Some(&queue)).expect("the queue must open");
    let job = session
        .submit_copy(
            &[dir.path().join("src/sub"), dir.path().join("src/a.txt")],
            &dir.path().join("dst"),
            ConflictPolicy::Ask,
            false,
        )
        .expect("the submission must be accepted");
    until("the job to park on lab.txt", || {
        state(&mut session, job) == JobState::AwaitingDecision
    });
    (queue, job, session)
}

/// The spec's headline scenario at the parked boundary: plan-item counters
/// (`items=`) and file-outcome counters (`succeeded`/`pending`) are tracked
/// independently — `sub/`'s directory-creation step inflates the former but
/// not the latter.
///
/// # `current_item` at rest — the honest limit this file documents
///
/// `measured:` `quickthorn_ops::Engine` clears [`quickthorn_api::Observation::current_item`]
/// the instant an item stops moving, for **every** outcome — settled,
/// skipped, failed, or parked on a collision — not only once the job is
/// terminal. A parked job has, by definition, already stopped moving on the
/// item it parked on, so `current_item` is `None` here too: this CLI entry
/// point (and this crate's own `queue_ops.rs`, whose module doc this file's
/// own doc borrows the reasoning from) has no deterministic, non-racing way
/// to catch a job while `current_item` is actually populated — that window
/// exists only mid-transfer, inside one worker call, with nothing to hook a
/// gate into from outside the engine. `parked_on` (proven by the pre-existing
/// `queue_ops.rs::a_parked_job_is_shown_and_resolved_…`) is what names a
/// blocked path; this test pins the `current_item` half honestly instead of
/// leaving it undocumented.
#[test]
fn a_controlled_copy_shows_independent_counters_at_the_parked_boundary() {
    let dir = workspace();
    let (_queue, job, mut session) = parked_mixed_copy(&dir);

    let info = session.job(job).expect("job");
    assert_eq!(
        (info.progress.items_done, info.progress.items_total),
        (3, 4),
        "3 plan items (EnsureDir sub, a.txt, inner.txt) have settled of 4 \
         (+ lab.txt) — the plan-item counter"
    );
    assert!(
        info.parked_on
            .as_ref()
            .is_some_and(|conflict| conflict.target.as_str().ends_with("lab.txt")),
        "the blocked path is named by parked_on, got: {:?}",
        info.parked_on
    );

    let detail = session.detail(job).expect("TransferDetail must answer");
    assert!(
        detail.current_item.is_none(),
        "a parked item has already stopped moving, so current_item must be \
         None — see this test's own doc comment for why that is the honest \
         answer, not a gap. Got: {:?}",
        detail.current_item
    );
    assert_eq!(
        (
            detail.file_outcomes.succeeded,
            detail.file_outcomes.skipped,
            detail.file_outcomes.failed,
            detail.file_outcomes.pending,
            detail.file_outcomes.split_known,
        ),
        (2, 0, 0, 1, true),
        "a.txt and inner.txt succeeded (2), lab.txt is still pending (1) — the \
         file-only counter, independent of and unequal to the 3/4 plan-item \
         counter above"
    );
}

/// `Query::FileOutcomeWindow` returns exactly the retained rows it was asked
/// for, and an oversize request is refused with the identical typed error
/// the shared API produces (`ApiErrorKind::WindowLenExceeded`) — the product
/// boundary must not invent a CLI-specific failure shape.
#[test]
fn bounded_file_outcome_windows_are_honored_and_oversize_requests_share_the_typed_bound() {
    let dir = workspace();
    let (_queue, job, mut session) = parked_mixed_copy(&dir);

    let window = session
        .file_outcome_window(job, 0, 128)
        .expect("a request within the cap must answer");
    assert_eq!(window.total, 3, "3 file-shaped items in this plan");
    assert_eq!(window.rows.len(), 3);
    let inner_len = b"nested-payload".len() as u64;
    let a_len = b"alpha-payload".len() as u64;
    let b_len = b"bravo-mine".len() as u64;
    match &window.rows[0] {
        quickthorn_api::FileOutcomeRow::Settled {
            path,
            result,
            transferred,
            total,
        } => {
            assert!(path.as_str().ends_with("a.txt"));
            assert_eq!(result, &quickthorn_api::FileOutcomeResult::Succeeded);
            assert_eq!(transferred, &quickthorn_api::WorkTotal::Known(a_len));
            assert_eq!(total, &quickthorn_api::WorkTotal::Known(a_len));
        }
        other => panic!("expected the first settled row to be a.txt, got {other:?}"),
    }
    match &window.rows[1] {
        quickthorn_api::FileOutcomeRow::Settled {
            path,
            result,
            transferred,
            total,
        } => {
            assert!(path.as_str().ends_with("inner.txt"));
            assert_eq!(result, &quickthorn_api::FileOutcomeResult::Succeeded);
            assert_eq!(
                transferred,
                &quickthorn_api::WorkTotal::Known(inner_len),
                "a settled row's own transferred bytes, never borrowed from current_item"
            );
            assert_eq!(total, &quickthorn_api::WorkTotal::Known(inner_len));
        }
        other => panic!("expected the second settled row to be inner.txt, got {other:?}"),
    }
    match &window.rows[2] {
        quickthorn_api::FileOutcomeRow::Pending { path, total } => {
            assert!(path.as_str().ends_with("lab.txt"));
            assert_eq!(
                total,
                &quickthorn_api::WorkTotal::Known(b_len),
                "a pending row's total is the plan's own known size, not a live current_item guess"
            );
        }
        other => panic!("expected the pending row to be lab.txt, got {other:?}"),
    }

    let refused = session
        .file_outcome_window(job, 0, 200)
        .expect_err("a request over MAX_ROW_WINDOW_LEN must be refused");
    match refused {
        CliError::Api(api) => assert_eq!(
            api.kind,
            ApiErrorKind::WindowLenExceeded {
                requested: 200,
                max: quickthorn_api::MAX_ROW_WINDOW_LEN,
            },
            "the refusal must be the shared API's own typed bound, not a CLI-specific one"
        ),
        other => panic!("expected CliError::Api(WindowLenExceeded), got {other:?}"),
    }
}

/// The spec's other headline scenario: a clean copy's destination bytes
/// match the source, byte for byte.
#[test]
fn a_completed_copy_lands_bytes_matching_the_source() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/a.txt"), b"alpha");
    put(&dir.path().join("src/nested/b.txt"), b"bravo-bravo");
    fs::create_dir(dir.path().join("dst")).expect("destination");

    let mut session = QueueSession::open(Some(&queue)).expect("the queue must open");
    session
        .submit_copy(
            &[dir.path().join("src")],
            &dir.path().join("dst"),
            ConflictPolicy::Fail,
            true,
        )
        .expect("a clean copy must succeed");

    assert_eq!(
        tree(&dir.path().join("dst/src")),
        tree(&dir.path().join("src")),
        "the destination tree must match the source in structure and content"
    );
}

/// Pause, resume and cancel each land through the CLI entry point with
/// observed states following the commands, and the existing cancellation
/// contract holds: items already completed stay completed (no rollback), a
/// cancelled parked job writes nothing for the collision it never resolved,
/// and no staging artefact survives.
#[test]
fn pause_resume_and_cancel_observe_states_and_the_cleanup_contract_holds() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    for name in ["a", "b", "c", "d"] {
        put(&dir.path().join(format!("src/{name}.txt")), b"mine");
    }
    for name in ["b", "c", "d"] {
        put(&dir.path().join(format!("dst/{name}.txt")), b"theirs");
    }
    let sources: Vec<PathBuf> = ["a", "b", "c", "d"]
        .iter()
        .map(|name| dir.path().join(format!("src/{name}.txt")))
        .collect();

    let mut session = QueueSession::open(Some(&queue)).expect("the queue must open");
    let job = session
        .submit_copy(
            &sources,
            &dir.path().join("dst"),
            ConflictPolicy::Ask,
            false,
        )
        .expect("the submission must be accepted");

    until("the job to park on b.txt", || {
        state(&mut session, job) == JobState::AwaitingDecision
    });
    assert_eq!(
        read(&dir.path().join("dst/a.txt")),
        b"mine",
        "the item before the collision landed"
    );

    // `pause` on a parked job is accepted, but — per `QueueSession::pause`'s
    // own doc comment — the flag is read only "the moment the collision is
    // answered": a parked job has no worker running right now to notice it,
    // so the observed state stays `AwaitingDecision` until `resolve` below
    // lets the job move again.
    session.pause(job).expect("pause must be accepted");
    assert_eq!(
        state(&mut session, job),
        JobState::AwaitingDecision,
        "pause on a parked job changes nothing observable until the \
         collision is answered — asserted so a future change to that \
         contract is caught here, not just assumed"
    );

    session
        .resolve(job, ConflictDecision::Skip, false)
        .expect("resolve must be accepted");
    until("the paused job to stop at the next boundary", || {
        state(&mut session, job) == JobState::Paused
    });
    assert_eq!(
        read(&dir.path().join("dst/c.txt")),
        b"theirs",
        "a paused job stops where it was: it did not go on to the next item"
    );

    session.resume(job).expect("resume must be accepted");
    until("the resumed job to reach the next collision", || {
        session
            .job(job)
            .expect("job")
            .parked_on
            .is_some_and(|conflict| conflict.target.as_str().ends_with("c.txt"))
    });
    assert_eq!(
        state(&mut session, job),
        JobState::AwaitingDecision,
        "resume must be observed to reach the next boundary, not merely accepted"
    );

    session.cancel(job).expect("cancel must be accepted");
    until("the job to settle cancelled", || {
        state(&mut session, job) == JobState::Cancelled
    });

    // Cancellation is not a rollback: b.txt (skipped, a domain outcome the
    // caller asked for) and a.txt (completed before any of this) both stay
    // exactly as they landed.
    assert_eq!(read(&dir.path().join("dst/a.txt")), b"mine");
    assert_eq!(
        read(&dir.path().join("dst/b.txt")),
        b"theirs",
        "b.txt's collision was resolved Skip, which leaves the occupant alone \
         — cancellation afterwards must not touch it either way"
    );
    assert_eq!(
        read(&dir.path().join("dst/c.txt")),
        b"theirs",
        "the collision cancel actually landed on was never resolved, so \
         nothing was written for it"
    );
    assert_eq!(
        read(&dir.path().join("dst/d.txt")),
        b"theirs",
        "and nothing after it either — cancellation stops the job, it does \
         not finish the plan"
    );
    assert!(
        staging_artefacts(dir.path()).is_empty(),
        "a cancelled job leaves no partial destination or staging artefact behind"
    );
}

/// The cross-process boundary task 3.3 built, proven at the CLI's own entry
/// point: a later `QueueSession` — a fresh engine over the same durable
/// journal, standing in for a second process — reports the parked job's
/// durable facts (it is still `AwaitingDecision`, directly answerable) but answers its volatile
/// session state as unavailable rather than zero or a fabricated split, and
/// does not restart anything on its own.
#[test]
fn a_reopened_queue_reports_volatile_detail_unavailable_without_resuming() {
    let dir = workspace();
    let (queue, job, session) = parked_mixed_copy(&dir);
    // The "process" that ran the job exits — its engine, and every volatile
    // sample it held, goes with it.
    drop(session);

    let mut later = QueueSession::open(Some(&queue)).expect("the queue must reopen");
    assert_eq!(
        state(&mut later, job),
        JobState::AwaitingDecision,
        "an unanswered collision recovers directly answerable without restarting work"
    );
    let recovered = later.job(job).expect("the recovered job remains queryable");
    assert!(!recovered.awaiting_resume);
    assert!(recovered
        .parked_on
        .as_ref()
        .expect("the durable collision remains")
        .target
        .as_str()
        .ends_with("lab.txt"));

    let detail = later
        .detail(job)
        .expect("TransferDetail must still answer for a recovered job");
    assert!(
        detail.current_item.is_none(),
        "a session that never ran this job has no current item to report, got {:?}",
        detail.current_item
    );
    assert_eq!(
        detail.timing.elapsed,
        ElapsedTime::Unavailable,
        "a session that never ran this job cannot know how long it has been running"
    );
    assert_eq!(detail.timing.rate_bytes_per_sec, None);
    assert_eq!(detail.timing.eta_ms, None);
    assert!(
        !detail.file_outcomes.split_known,
        "the succeeded/skipped/failed split was never journaled, so a \
         reopened session must say so rather than answer a fabricated split"
    );
    assert_eq!(
        detail.file_outcomes.succeeded, 0,
        "must not claim the live succeeded count it never observed"
    );

    // The two files that had actually settled (a.txt, inner.txt) are
    // structurally known to exist (`files_settled_total` survives from the
    // journal cursor) but their per-row detail was never durable — `Expired`,
    // not a fabricated `Settled`/`Pending`. The still-pending lab.txt is a
    // structural fact of the recovered plan, so it is still named correctly.
    let window = later
        .file_outcome_window(job, 0, 128)
        .expect("FileOutcomeWindow must still answer for a recovered job");
    assert_eq!(window.total, 3);
    assert!(
        matches!(window.rows[0], quickthorn_api::FileOutcomeRow::Expired),
        "row 0 (a.txt, settled by the process that is gone) must be \
         Expired, got {:?}",
        window.rows[0]
    );
    assert!(
        matches!(window.rows[1], quickthorn_api::FileOutcomeRow::Expired),
        "row 1 (inner.txt, settled by the process that is gone) must be \
         Expired, got {:?}",
        window.rows[1]
    );
    match &window.rows[2] {
        quickthorn_api::FileOutcomeRow::Pending { path, total } => {
            assert!(path.as_str().ends_with("lab.txt"));
            assert_eq!(
                total,
                &quickthorn_api::WorkTotal::Known(b"bravo-mine".len() as u64),
                "a recovered session still knows the pending item's size from the live plan"
            );
        }
        other => panic!("expected lab.txt to still report Pending, got {other:?}"),
    }

    // And nothing here resumed anything: lab.txt (never resolved) is untouched.
    assert_eq!(read(&dir.path().join("dst/sub/lab.txt")), b"bravo-theirs");
}
