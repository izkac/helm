//! Recovery honesty — task 2.8 of `workspace-operations-redesign`: a
//! recovered job's observation exposes only what the journal genuinely
//! proves, unsupported detail stays explicitly unavailable rather than a
//! fabricated success/pending guess, and nothing auto-resumes.
//!
//! `tests/journal.rs` and `tests/crash.rs` already exist and are guarded
//! against edits this session, so — like `tests/queue_views.rs` for task 2.1
//! — this unit's tests live in a new file. `Journal`'s own record-writing
//! methods (`submitted`, `starting`, `finished`, …) are `pub(crate)`, so a
//! test in this separate integration-test crate cannot call them; instead
//! this file appends the identical JSON shape by hand, the same technique
//! `tests/crash.rs` already uses for its reverse-submission fixture. Every
//! expected number below is computed from the fixture's own `total_files`/
//! `settled` parameters in code, never copied from anywhere else.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;

use quickthorn_api::JobId;
use quickthorn_ops::{
    ConflictPolicy, ElapsedTime, Engine, FileOutcomeRow, JobRequest, JobSpec, JobState, Journal,
    Phase,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::VPath;
use tempfile::TempDir;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn journal_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("queue.jsonl")
}

fn append_line(path: &Path, value: &serde_json::Value) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open journal for raw append");
    serde_json::to_writer(&mut file, value).expect("encode raw record");
    file.write_all(b"\n").expect("terminate raw record");
}

fn path_record(segments: &[&str]) -> serde_json::Value {
    serde_json::json!({ "segments": segments, "exact": true })
}

/// A `total_files`-file copy job's `Submitted` + `Item` + `Planned` records,
/// plus a durable `Finished` checkpoint for the first `settled` of them —
/// everything a crash right after `settled` files landed would have made
/// durable, and nothing more.
fn write_partial_copy_journal(path: &Path, job: u64, total_files: usize, settled: usize) {
    assert!(
        settled <= total_files,
        "fixture must be internally consistent"
    );
    append_line(path, &serde_json::json!({ "Version": 3 }));
    append_line(
        path,
        &serde_json::json!({
            "Submitted": {
                "deferred_scan": false,
                "job": job,
                "request": {
                    "Copy": {
                        "sources": (0..total_files)
                            .map(|n| path_record(&["src", &format!("f{n}.bin")]))
                            .collect::<Vec<_>>(),
                        "destination": path_record(&["dst"]),
                    }
                },
                "conflict": "Fail",
                "error": "Continue",
            }
        }),
    );
    for n in 0..total_files {
        append_line(
            path,
            &serde_json::json!({
                "Item": {
                    "job": job,
                    "action": "CopyFile",
                    "source": path_record(&["src", &format!("f{n}.bin")]),
                    "target": path_record(&["dst", &format!("f{n}.bin")]),
                    "bytes": 100,
                    "guarded": false,
                    "is_dir": false,
                }
            }),
        );
    }
    append_line(path, &serde_json::json!({ "Planned": { "job": job } }));
    for n in 0..settled {
        append_line(
            path,
            &serde_json::json!({
                "Finished": {
                    "job": job,
                    "index": n,
                    "outcome": "Done",
                    "bytes": 100,
                    "effects": [],
                    "unavailable_reasons": [],
                }
            }),
        );
    }
}

/// The same fixture, plus one item `Started` and never `Finished` — an
/// in-flight write a kill left behind.
fn write_interrupted_copy_journal(path: &Path, job: u64, total_files: usize, settled: usize) {
    write_partial_copy_journal(path, job, total_files, settled);
    append_line(
        path,
        &serde_json::json!({
            "Started": {
                "job": job,
                "index": settled,
                "tag": format!("j{job}-i{settled}"),
                "target": path_record(&["dst", &format!("f{settled}.bin")]),
            }
        }),
    );
}

fn empty_vfs() -> Arc<FakeVfs> {
    Arc::new(FakeVfs::builder().dir("/dst").build())
}

fn open_recovered(dir: &TempDir) -> Engine {
    let journal = Journal::open(journal_path(dir)).expect("open journal");
    Engine::open(empty_vfs() as Arc<_>, journal, |_| {}).expect("open recovered engine")
}

// ------------------------------------------------------------- task 2.8a ---

/// A job recovered mid-plan reports `pending` for only the files genuinely
/// left unresolved — not every file the plan ever named.
#[test]
fn a_recovered_job_with_partial_progress_reports_only_genuinely_unresolved_pending() {
    let dir = TempDir::new().expect("tempdir");
    let total_files = 5usize;
    let settled = 2usize;
    write_partial_copy_journal(&journal_path(&dir), 1, total_files, settled);

    let engine = open_recovered(&dir);
    let id = JobId::new(1);
    let obs = engine.observation(id).expect("observation");

    assert_eq!(
        obs.file_outcomes.pending,
        (total_files - settled) as u64,
        "only the files after the settled boundary are genuinely unresolved"
    );
}

/// The degenerate case at the other end: nothing settled before the crash,
/// so every file is genuinely pending — the fix must not undercount either.
#[test]
fn a_recovered_job_with_zero_progress_reports_every_file_pending() {
    let dir = TempDir::new().expect("tempdir");
    let total_files = 4usize;
    write_partial_copy_journal(&journal_path(&dir), 1, total_files, 0);

    let engine = open_recovered(&dir);
    let obs = engine.observation(JobId::new(1)).expect("observation");
    assert_eq!(obs.file_outcomes.pending, total_files as u64);
}

/// A job recovered *fully* settled (every item finished before the crash)
/// reports zero pending — the fix must not overcount either.
#[test]
fn a_recovered_job_fully_settled_before_the_crash_reports_zero_pending() {
    let dir = TempDir::new().expect("tempdir");
    let total_files = 3usize;
    write_partial_copy_journal(&journal_path(&dir), 1, total_files, total_files);

    let engine = open_recovered(&dir);
    let obs = engine.observation(JobId::new(1)).expect("observation");
    assert_eq!(obs.file_outcomes.pending, 0);
}

// ------------------------------------------------------------- task 2.8b ---

/// A recovered job with pre-crash progress cannot honestly split that
/// progress into succeeded/skipped/failed — the journal kept only the
/// aggregate, mixed with directory steps. `split_known` must say so rather
/// than let the honest zeros below read as "definitely nothing succeeded".
#[test]
fn a_recovered_job_with_pre_crash_progress_marks_the_outcome_split_unknown() {
    let dir = TempDir::new().expect("tempdir");
    write_partial_copy_journal(&journal_path(&dir), 1, 5, 2);

    let engine = open_recovered(&dir);
    let obs = engine.observation(JobId::new(1)).expect("observation");

    assert_eq!(obs.file_outcomes.succeeded, 0);
    assert_eq!(obs.file_outcomes.skipped, 0);
    assert_eq!(obs.file_outcomes.failed, 0);
    assert!(
        !obs.file_outcomes.split_known,
        "0/0/0 here is a stand-in for unknown, not a real split, and must say so"
    );
}

/// A recovered job with *no* pre-crash progress has nothing to be unknown
/// about — its split is trivially known (there is nothing settled to
/// mis-describe).
#[test]
fn a_recovered_job_with_zero_pre_crash_progress_has_a_known_split() {
    let dir = TempDir::new().expect("tempdir");
    write_partial_copy_journal(&journal_path(&dir), 1, 4, 0);

    let engine = open_recovered(&dir);
    let obs = engine.observation(JobId::new(1)).expect("observation");
    assert!(obs.file_outcomes.split_known);
}

/// A job that has run entirely in this process (never recovered) always has
/// a known split — the honest-unknown case is specific to recovery.
#[test]
fn a_fresh_never_recovered_job_always_has_a_known_split() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.bin", payload(10))
            .file_with_content("/b.bin", payload(20))
            .dir("/dst")
            .build(),
    );
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.bin"), vp("/b.bin")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let obs = engine.observation(id).expect("observation");
    assert_eq!(obs.file_outcomes.succeeded, 2);
    assert!(obs.file_outcomes.split_known);
}

// ------------------------------------------------------------- task 2.8c ---

/// An `Item` record written before `is_dir` existed (the key is simply
/// absent) reads back as `is_dir: false` — `#[serde(default)]`'s documented
/// trade-off in `journal.rs`: an old directory-removal step is undercounted
/// as a file until the job is next replanned, never overcounted, never a
/// panic. Proven by observing the lone `Remove` item land in `pending` as
/// though it were file-shaped.
#[test]
fn an_item_record_without_is_dir_reads_as_not_a_directory_removal() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    append_line(&path, &serde_json::json!({ "Version": 3 }));
    append_line(
        &path,
        &serde_json::json!({
            "Submitted": {
                "deferred_scan": false,
                "job": 1,
                "request": {
                    "Delete": { "targets": [path_record(&["old-dir"])], "recursive": true }
                },
                "conflict": "Fail",
                "error": "Continue",
            }
        }),
    );
    // Deliberately no "is_dir" key — the exact shape an old journal wrote.
    append_line(
        &path,
        &serde_json::json!({
            "Item": {
                "job": 1,
                "action": "Remove",
                "source": null,
                "target": path_record(&["old-dir"]),
                "bytes": 0,
                "guarded": false,
            }
        }),
    );
    append_line(&path, &serde_json::json!({ "Planned": { "job": 1 } }));

    let journal = Journal::open(&path).expect("a journal without `is_dir` must still open");
    let engine =
        Engine::open(empty_vfs() as Arc<_>, journal, |_| {}).expect("open recovered engine");

    let obs = engine.observation(JobId::new(1)).expect("observation");
    assert_eq!(
        obs.file_outcomes.pending, 1,
        "an old journal's directory-removal step reads back as file-shaped, not lost"
    );
}

/// A recovered job exposes only what the journal proved and nothing else:
/// no current item, no elapsed time before this process resumes it, and —
/// this is the load-bearing part — nothing runs on its own. Recovery alone,
/// with no explicit `resume_recovered`/`resume_recovered_job` call, must
/// leave the job parked exactly where the journal left it.
#[test]
fn an_interrupted_operation_exposes_only_recoverable_facts_and_nothing_auto_resumes() {
    let dir = TempDir::new().expect("tempdir");
    let total_files = 5usize;
    let settled = 2usize;
    write_interrupted_copy_journal(&journal_path(&dir), 1, total_files, settled);

    let engine = open_recovered(&dir);
    let id = JobId::new(1);

    let job = engine.job(id).expect("job");
    assert_eq!(
        job.state,
        JobState::Queued,
        "a non-terminal recovery parks at Queued, never Running"
    );
    assert!(
        job.awaiting_resume,
        "must wait for an explicit resume before anything can start"
    );
    assert_eq!(
        job.progress.items_done, settled as u64,
        "only the durably finished items count as done"
    );

    let obs = engine.observation(id).expect("observation");
    assert_eq!(
        obs.phase,
        Phase::Preparing,
        "no worker is transferring in this process yet"
    );
    assert!(
        obs.current_item.is_none(),
        "no worker has claimed anything in this process"
    );
    assert_eq!(
        obs.timing.elapsed,
        ElapsedTime::Unavailable,
        "pre-recovery duration is honestly unavailable, never a fabricated zero"
    );
    assert_eq!(
        obs.file_outcomes.pending,
        (total_files - settled) as u64,
        "the settled files plus the interrupted in-flight one are genuinely unresolved"
    );

    // Every settled row is `Expired` (detail was never captured in this
    // process); every position at or after the boundary is `Pending`, read
    // straight from plan/cursor truth — never a guess either way.
    let window = engine
        .file_outcomes(id, 0, total_files as u32)
        .expect("file outcomes window");
    assert_eq!(window.total, total_files as u64);
    for (index, row) in window.rows.iter().enumerate() {
        if index < settled {
            assert!(
                matches!(row, FileOutcomeRow::Expired),
                "row {index} must be Expired, not a fabricated Settled or Pending guess: {row:?}"
            );
        } else {
            assert!(
                matches!(row, FileOutcomeRow::Pending { .. }),
                "row {index} must be Pending, read from plan/cursor truth: {row:?}"
            );
        }
    }
}

// ------------------------------------------------------------- task 2.7 ---

/// Design decision 4's "on restart, recovered terminal issues may be shown
/// again" is a named behaviour, not an oversight: `JobRecord::recovered`
/// hard-codes `acknowledged_issue_version: None`, because acknowledgement is
/// session-scoped and never journaled. Proven end to end on the same durable
/// journal: acknowledge a terminal job's one recorded failure against a
/// *live* engine, reopen that exact journal, and check the recovered engine
/// reports the failure unreviewed again — even though nothing about the
/// failure itself changed, only the process did.
#[test]
fn a_terminal_jobs_acknowledgement_survives_a_restart() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    append_line(&path, &serde_json::json!({ "Version": 3 }));
    append_line(
        &path,
        &serde_json::json!({
            "Submitted": {
                "deferred_scan": false,
                "job": 1,
                "request": {
                    "Copy": {
                        "sources": [path_record(&["src", "a.bin"])],
                        "destination": path_record(&["dst"]),
                    }
                },
                "conflict": "Fail",
                "error": "Continue",
            }
        }),
    );
    append_line(
        &path,
        &serde_json::json!({
            "Item": {
                "job": 1,
                "action": "CopyFile",
                "source": path_record(&["src", "a.bin"]),
                "target": path_record(&["dst", "a.bin"]),
                "bytes": 100,
                "guarded": false,
                "is_dir": false,
            }
        }),
    );
    append_line(&path, &serde_json::json!({ "Planned": { "job": 1 } }));
    append_line(
        &path,
        &serde_json::json!({
            "Finished": {
                "job": 1,
                "index": 0,
                "outcome": "Failed",
                "bytes": 0,
                "effects": [],
                "unavailable_reasons": [],
            }
        }),
    );
    // Durably terminal: recovery only ever restores `acknowledged_issue_
    // version: None` for a job whose journal already says it stopped for
    // good (`JobRecord::recovered`'s `state` derivation checks `job.state.
    // is_terminal()` first).
    append_line(
        &path,
        &serde_json::json!({ "Terminal": { "job": 1, "state": "CompletedWithErrors" } }),
    );

    let id = JobId::new(1);
    {
        let journal = Journal::open(&path).expect("open journal");
        let engine =
            Engine::open(empty_vfs() as Arc<_>, journal, |_| {}).expect("open recovered engine");
        assert_eq!(
            engine.has_unreviewed_issues(id),
            Some(true),
            "a terminal job with a recorded failure starts unreviewed"
        );
        engine
            .acknowledge_issues(id, 1)
            .expect("acknowledge the one recorded failure");
        assert_eq!(
            engine.has_unreviewed_issues(id),
            Some(false),
            "acknowledging the only recorded failure clears it for this session"
        );
    }

    // Reopen the identical journal path: acknowledgement is persisted in the
    // journal so reviewed terminal failures stay reviewed across restarts
    // instead of re-triggering the attention badge on every launch.
    let journal = Journal::open(&path).expect("reopen journal");
    let engine =
        Engine::open(empty_vfs() as Arc<_>, journal, |_| {}).expect("open recovered engine again");
    assert_eq!(
        engine.has_unreviewed_issues(id),
        Some(false),
        "durable acknowledgement must survive a restart"
    );
}

// ------------------------------------------------------------ finish time ---

/// A job recovered already-terminal — fully settled before the crash, then a
/// durable `Terminal` checkpoint written for it, exactly like
/// `a_terminal_jobs_acknowledgement_does_not_survive_a_restart`'s fixture —
/// has **no** finish time, even though it does get a (best-effort,
/// submission-order) `terminal_sequence` so it still sorts into History. The
/// old journal recorded no wall-clock moment for it, and there is no honest
/// way to invent one: not the recovery time (that is when the *process*
/// restarted, not when the job finished), not zero. Same honesty rule as
/// `ElapsedTime::Unavailable` and `FileOutcomeRow::Expired`.
#[test]
fn a_recovered_terminal_job_reports_no_finish_time() {
    let dir = TempDir::new().expect("tempdir");
    let path = journal_path(&dir);
    write_partial_copy_journal(&path, 1, 3, 3);
    append_line(
        &path,
        &serde_json::json!({ "Terminal": { "job": 1, "state": "Completed" } }),
    );

    let engine = open_recovered(&dir);
    let id = JobId::new(1);
    let info = engine.job(id).expect("recovered job must be known");
    assert_eq!(
        info.state,
        JobState::Completed,
        "the fixture's own Terminal record must have taken effect"
    );
    assert_eq!(
        info.finish_time, None,
        "a recovered terminal job has no real finish moment to report — \
         must be absent, not a fabricated recovery-time or zero value"
    );
}
