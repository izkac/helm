//! Session-scoped versioned terminal-issue acknowledgement — task 2.7 of
//! `workspace-operations-redesign`.
//!
//! `tests/queue.rs` and `tests/conflicts.rs` already exist and are guarded
//! against edits this session, so — like `tests/queue_views.rs` for task 2.1
//! and `tests/observation.rs` for task 2.2 — this unit's tests live in a new
//! file. Every expected number below is read back from the fixture through
//! the engine's own API (`Engine::failures`'s `total`), never copied from
//! anywhere else.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_ops::{ConflictDecision, ConflictPolicy, Engine, JobRequest, JobSpec, JobState};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn engine(vfs: &Arc<FakeVfs>) -> Engine {
    Engine::new(Arc::clone(vfs) as Arc<_>, |_| {})
}

fn read_fault(path: &str) -> FaultRule {
    FaultRule::fail(
        OpKind::Read,
        VfsError::Io {
            message: "disk error".to_owned(),
        },
    )
    .on_path(&vp(path))
}

/// Two independently failing sources, copied under `ConflictPolicy::Fail` so
/// nothing parks — the job runs straight to `CompletedWithErrors` with
/// exactly two recorded failures.
fn two_failures_vfs() -> Arc<FakeVfs> {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(10))
            .file_with_content("/b.bin", payload(20))
            .dir("/dst")
            .build(),
    );
    vfs.schedule(read_fault("/a.bin"));
    vfs.schedule(read_fault("/b.bin"));
    vfs
}

fn two_failures_job(vfs: &Arc<FakeVfs>) -> (Engine, quickthorn_api::JobId) {
    let engine = engine(vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin"), vp("/b.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    (engine, id)
}

// ------------------------------------------------------------- baseline ---

/// A terminal job with recorded failures starts unreviewed — nothing has
/// acknowledged anything yet in this fresh session.
#[test]
fn a_terminal_job_with_failures_starts_unreviewed() {
    let vfs = two_failures_vfs();
    let (engine, id) = two_failures_job(&vfs);
    assert_eq!(engine.has_unreviewed_issues(id), Some(true));
}

/// A `CompletedWithErrors` job with skips but no recorded failures is never
/// "unreviewed" — there is nothing an Issues view (`Engine::failures`) would
/// ever show it, so acknowledgement has nothing to apply to.
#[test]
fn a_terminal_job_with_no_recorded_failures_is_never_unreviewed() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(10))
            .dir("/dst")
            .file_with_content("/dst/a.bin", payload(999))
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Skip,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(engine.failures(id, 0, 10).expect("failures").total, 0);
    assert_eq!(engine.has_unreviewed_issues(id), Some(false));
}

// --------------------------------------------------------- acknowledging ---

/// Acknowledging the version a caller actually saw takes the job out of the
/// unreviewed set.
#[test]
fn acknowledging_the_current_version_clears_unreviewed() {
    let vfs = two_failures_vfs();
    let (engine, id) = two_failures_job(&vfs);
    let version = engine.failures(id, 0, 10).expect("failures").total;
    assert_eq!(version, 2, "both scheduled reads must fail");

    engine.acknowledge_issues(id, version).expect("job exists");

    assert_eq!(engine.has_unreviewed_issues(id), Some(false));
}

/// Acknowledging a version behind the job's real failure count — because
/// more failures had already landed by the time the caller's stale view was
/// sent — must not silence the newer ones.
#[test]
fn acknowledging_a_stale_version_does_not_silence_newer_issues() {
    let vfs = two_failures_vfs();
    let (engine, id) = two_failures_job(&vfs);
    let current = engine.failures(id, 0, 10).expect("failures").total;
    assert_eq!(current, 2);

    engine
        .acknowledge_issues(id, current - 1)
        .expect("job exists");

    assert_eq!(
        engine.has_unreviewed_issues(id),
        Some(true),
        "a version behind the real count must not clear unreviewed"
    );
}

/// A failure that lands *after* an acknowledgement moves the job back into
/// the unreviewed set — the version the acknowledgement named no longer
/// covers everything the job now has. Built by acknowledging while the job
/// is genuinely still open (parked on a collision, not yet terminal), then
/// letting a second failure happen before it settles.
#[test]
fn a_new_failure_after_acknowledgement_returns_the_job_to_unreviewed() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(10))
            .file_with_content("/b.bin", payload(20))
            .file_with_content("/c.bin", payload(30))
            .dir("/dst")
            .file_with_content("/dst/b.bin", payload(999))
            .build(),
    );
    vfs.schedule(read_fault("/a.bin"));
    vfs.schedule(read_fault("/c.bin"));
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin"), vp("/b.bin"), vp("/c.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit copy");

    // a.bin has already failed (ErrorPolicy::Continue is the default) and
    // b.bin has parked on its collision by the time `wait` returns here.
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let version_at_park = engine.failures(id, 0, 10).expect("failures").total;
    assert_eq!(version_at_park, 1, "only a.bin has failed so far");

    engine
        .acknowledge_issues(id, version_at_park)
        .expect("job exists");

    // Continue past the park; c.bin fails too, and nothing settles it until
    // every item is done.
    engine
        .resolve_conflict(id, ConflictDecision::Skip, false)
        .expect("resolve the park");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let final_version = engine.failures(id, 0, 10).expect("failures").total;
    assert_eq!(final_version, 2, "a.bin and c.bin both failed");
    assert_eq!(
        engine.has_unreviewed_issues(id),
        Some(true),
        "c.bin's failure arrived after the acknowledgement named version {version_at_park}"
    );

    // Acknowledging the now-current version clears it again.
    engine
        .acknowledge_issues(id, final_version)
        .expect("job exists");
    assert_eq!(engine.has_unreviewed_issues(id), Some(false));
}

/// Acknowledging a version far ahead of the job's real failure count must
/// not pre-silence failures that have not happened yet — the clamp in
/// `Engine::acknowledge_issues` exists exactly to stop an inflated version
/// from permanently masking future failures on a job that is still open.
#[test]
fn acknowledging_a_version_ahead_of_current_failures_does_not_pre_silence_future_ones() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(10))
            .file_with_content("/b.bin", payload(20))
            .file_with_content("/c.bin", payload(30))
            .dir("/dst")
            .file_with_content("/dst/b.bin", payload(999))
            .build(),
    );
    vfs.schedule(read_fault("/a.bin"));
    vfs.schedule(read_fault("/c.bin"));
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin"), vp("/b.bin"), vp("/c.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit copy");

    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let seen_so_far = engine.failures(id, 0, 10).expect("failures").total;
    assert_eq!(seen_so_far, 1);

    // Acknowledge a version far beyond anything this job has recorded.
    engine.acknowledge_issues(id, 100).expect("job exists");

    engine
        .resolve_conflict(id, ConflictDecision::Skip, false)
        .expect("resolve the park");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let final_version = engine.failures(id, 0, 10).expect("failures").total;
    assert_eq!(final_version, 2);
    assert_eq!(
        engine.has_unreviewed_issues(id),
        Some(true),
        "an inflated version acknowledged early must not mask c.bin's later failure"
    );
}

/// Acknowledging an unknown job is reported, not silently accepted.
#[test]
fn acknowledging_an_unknown_job_returns_none() {
    let vfs = two_failures_vfs();
    let engine = engine(&vfs);
    let bogus = quickthorn_api::JobId::new(999_999);
    assert_eq!(engine.acknowledge_issues(bogus, 0), None);
    assert_eq!(engine.has_unreviewed_issues(bogus), None);
}

// ------------------------------------------------- untouched by design ---

/// `Engine::failures` reports the identical records before and after
/// acknowledgement — acknowledgement is a read-side fact about this session,
/// never a mutation of durable error state.
#[test]
fn acknowledgement_never_touches_recorded_failures() {
    let vfs = two_failures_vfs();
    let (engine, id) = two_failures_job(&vfs);
    let before = engine.failures(id, 0, 10).expect("failures before");

    engine.acknowledge_issues(id, before.total).expect("ack");

    let after = engine.failures(id, 0, 10).expect("failures after");
    assert_eq!(before.total, after.total);
    let before_paths: Vec<&str> = before.failures.iter().map(|f| f.path.as_str()).collect();
    let after_paths: Vec<&str> = after.failures.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(before_paths, after_paths);
}

/// Acknowledgement never changes the job's own summary — state, progress,
/// failure count or skip count all read identically before and after.
#[test]
fn acknowledgement_never_changes_job_state_or_progress() {
    let vfs = two_failures_vfs();
    let (engine, id) = two_failures_job(&vfs);
    let before = engine.job(id).expect("job before");

    engine.acknowledge_issues(id, 2).expect("ack");

    let after = engine.job(id).expect("job after");
    assert_eq!(before.state, after.state);
    assert_eq!(before.progress, after.progress);
    assert_eq!(before.failure_count, after.failure_count);
    assert_eq!(before.skipped, after.skipped);
    assert_eq!(
        before.generation, after.generation,
        "no new event/generation bump"
    );
}

/// Acknowledging a parked (non-terminal) job does not disturb its conflict
/// state or how it eventually resolves — acknowledgement is defined on
/// terminal-issue review, but calling it early must still be inert.
#[test]
fn acknowledging_a_parked_job_does_not_change_its_resolution() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(10))
            .dir("/dst")
            .file_with_content("/dst/a.bin", payload(999))
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));

    engine.acknowledge_issues(id, 0).expect("ack while parked");

    let parked = engine.job(id).expect("job").parked_on.clone();
    assert!(parked.is_some(), "must still be parked after acknowledging");

    engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect("resolve");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
}

/// Acknowledging a cancelled job — terminal, but with no recorded failures —
/// does not disturb its state, and it is never counted unreviewed.
#[test]
fn acknowledgement_does_not_disturb_a_cancelled_jobs_state() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(10))
            .dir("/dst")
            .file_with_content("/dst/a.bin", payload(999))
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));

    engine.cancel(id).expect("cancel a parked job");
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));

    engine
        .acknowledge_issues(id, 5)
        .expect("ack even with no failures");

    assert_eq!(engine.job(id).expect("job").state, JobState::Cancelled);
    assert_eq!(
        engine.has_unreviewed_issues(id),
        Some(false),
        "a cancelled job with no recorded failures is never unreviewed"
    );
}

// ---------------------------------------------------- queue_summary tie ---

/// Task 2.1's registered deferral: the closed band's featured priority must
/// cover a terminal job whose issues are unreviewed, not just
/// `AwaitingDecision`. Acknowledging it drops it back out.
#[test]
fn queue_summary_features_a_terminal_job_with_unreviewed_issues_until_acknowledged() {
    let vfs = two_failures_vfs();
    let (engine, id) = two_failures_job(&vfs);

    let summary = engine.queue_summary();
    assert_eq!(
        summary.featured,
        vec![id],
        "an unreviewed terminal job must be featured"
    );
    assert_eq!(summary.history_total, 1);
    assert_eq!(summary.active_total, 0);

    let version = engine.failures(id, 0, 10).expect("failures").total;
    engine.acknowledge_issues(id, version).expect("ack");

    let after = engine.queue_summary();
    assert!(
        after.featured.is_empty(),
        "an acknowledged terminal job must not stay featured: {:?}",
        after.featured
    );
    assert_eq!(
        after.history_total, 1,
        "acknowledgement must not move it out of history"
    );
    assert_eq!(after.active_total, 0);
}

/// An `AwaitingDecision` job and a terminal job with unreviewed issues share
/// the same "needs attention" priority tier, tied by submission id.
#[test]
fn queue_summary_ranks_unreviewed_terminal_and_awaiting_decision_together() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(10))
            .file_with_content("/b.bin", payload(20))
            .dir("/dst_a")
            .dir("/dst_b")
            .file_with_content("/dst_b/b.bin", payload(999))
            .build(),
    );
    vfs.schedule(read_fault("/a.bin"));
    let engine = engine(&vfs);

    let failing = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin")],
                destination: vp("/dst_a"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit failing copy");
    assert_eq!(engine.wait(failing), Some(JobState::CompletedWithErrors));

    let parked = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/b.bin")],
                destination: vp("/dst_b"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit parking copy");
    assert_eq!(engine.wait(parked), Some(JobState::AwaitingDecision));

    let summary = engine.queue_summary();
    assert_eq!(
        summary.featured,
        vec![failing, parked],
        "both need attention, tied and ordered by submission id"
    );

    // Settle the parked job so nothing is left mid-flight past this test.
    engine
        .resolve_conflict(parked, ConflictDecision::Skip, false)
        .expect("resolve parked job");
    engine.wait(parked);
}

/// `QueueSummary.featured` caps at two ids by construction
/// (`the_summary_stays_fixed_size_as_unfinished_jobs_grow` in
/// `tests/queue_views.rs`), but a header's attention count must not
/// undercount past that cap. Three independently-failing, independently
/// unreviewed terminal jobs on one engine: `unreviewed_issue_total` must
/// read `3`, the true count, while `featured` still names at most two.
#[test]
fn queue_summary_unreviewed_issue_total_counts_every_unreviewed_terminal_job_past_the_featured_cap()
{
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a1.bin", payload(10))
            .file_with_content("/b1.bin", payload(20))
            .file_with_content("/a2.bin", payload(10))
            .file_with_content("/b2.bin", payload(20))
            .file_with_content("/a3.bin", payload(10))
            .file_with_content("/b3.bin", payload(20))
            .dir("/dst")
            .build(),
    );
    for path in [
        "/a1.bin", "/b1.bin", "/a2.bin", "/b2.bin", "/a3.bin", "/b3.bin",
    ] {
        vfs.schedule(read_fault(path));
    }
    let engine = engine(&vfs);

    let mut ids = Vec::new();
    for (a, b) in [
        ("/a1.bin", "/b1.bin"),
        ("/a2.bin", "/b2.bin"),
        ("/a3.bin", "/b3.bin"),
    ] {
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp(a), vp(b)],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit failing copy");
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        ids.push(id);
    }

    let summary = engine.queue_summary();
    assert_eq!(
        summary.unreviewed_issue_total, 3,
        "all three terminal jobs have unreviewed issues — the exact count \
         must not be capped the way `featured` is"
    );
    assert!(
        summary.featured.len() <= 2,
        "featured itself must still stay bounded: got {:?}",
        summary.featured
    );

    // Control: acknowledging one drops the total back to 2, proving this
    // reads the live unreviewed state and not a fixed job count.
    let version = engine.failures(ids[0], 0, 10).expect("failures").total;
    engine.acknowledge_issues(ids[0], version).expect("ack");
    assert_eq!(engine.queue_summary().unreviewed_issue_total, 2);
}
