//! `quickthorn-cli`'s queue subcommands, asserted against the **filesystem** and the
//! **queried job state** — never against something having printed.
//!
//! These are the shell-level counterpart of `crates/quickthorn-core/tests/job_surface.rs`:
//! every fact below is produced by a subcommand's own entry point, and every
//! fact checked is either a byte on disk or a `Query::Job` answer that the
//! subcommand is what made true. A `queue pause` that printed "paused" without
//! the job stopping would pass a string assertion and fail a user, which is the
//! whole reason group 10 exists.
//!
//! **Assert work, not wall-clock** (`AGENTS.md`). Nothing here sleeps for a
//! fixed duration and hopes. Where a job has to be held still, it is held by the
//! engine's own conflict protocol — a job submitted under `Ask` parks on the
//! first collision and stays parked until something answers it, which is a
//! stopping point the code under test creates rather than one the test races
//! for. `quickthorn-ops`' own tests reach the same determinism with a gated
//! `FakeVfs`; a CLI test cannot, because the CLI resolves its provider from the
//! platform mount table and there is nowhere to inject a gate — so the parked
//! state is this file's gate, and the choreography in
//! `pause_resume_and_cancel_each_reach_the_running_job` says exactly how.
//!
//! Every test owns a `TempDir` and removes it (`AGENTS.md`).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quickthorn_api::{ConflictDecision, ConflictPolicy, JobId, JobState};
use quickthorn_cli::{
    run_copy, run_mkdir, run_move, run_queue, CliConflictDecision, QueueAction, QueueLocation,
    QueueOptions, QueueSession,
};
use tempfile::TempDir;

use crate::queued_recovery;

// ------------------------------------------------------------- fixtures ---

fn workspace() -> TempDir {
    tempfile::tempdir().expect("temporary directory")
}

/// A queue directory inside `dir`, since the CLI deliberately has no default
/// location (there is no consumer for one until Phase 3B).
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

/// Every file under `root` as `(path relative to root, bytes)`, sorted — the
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

/// Names really present in `dir`, so a staging artefact the VFS hides is still
/// visible.
fn real_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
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

fn state(session: &mut QueueSession, job: JobId) -> JobState {
    session
        .job(job)
        .expect("the job must still be in the queue")
        .state
}

/// A foreground copy against a queue of its own.
fn copy_waiting(
    sources: &[PathBuf],
    destination: &Path,
    conflict: ConflictPolicy,
    queue: &Path,
) -> Result<String, quickthorn_cli::CliError> {
    run_copy(
        sources,
        destination,
        conflict,
        QueueOptions {
            location: Some(queue),
            wait: true,
        },
    )
}

// ------------------------------------------------- foreground completion ---

/// The spec's headline scenario: a populated tree copied in the foreground
/// exits zero and lands byte for byte.
#[test]
fn a_foreground_copy_reproduces_the_source_tree() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/a.txt"), b"alpha");
    put(&dir.path().join("src/b.txt"), b"beta");
    put(&dir.path().join("src/nested/c.txt"), b"deep");
    fs::create_dir(dir.path().join("dst")).expect("destination");

    copy_waiting(
        &[dir.path().join("src")],
        &dir.path().join("dst"),
        ConflictPolicy::Fail,
        &queue,
    )
    .expect("a clean copy must succeed");

    assert_eq!(
        tree(&dir.path().join("dst/src")),
        tree(&dir.path().join("src")),
        "the destination tree must match the source in structure and content"
    );
    assert!(
        staging_artefacts(dir.path()).is_empty(),
        "a finished copy leaves no staging artefact"
    );
}

/// The other half of 10.6: a foreground job that records an item failure is a
/// non-zero exit that says which item and why.
#[test]
fn a_foreground_job_with_a_failed_item_reports_the_item_and_the_reason() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/a.txt"), b"CHANGED");
    put(&dir.path().join("dst/a.txt"), b"alpha");

    let err = copy_waiting(
        &[dir.path().join("src/a.txt")],
        &dir.path().join("dst"),
        ConflictPolicy::Fail,
        &queue,
    )
    .expect_err("a conflict under the fail policy must not be a success");

    let message = err.to_string();
    assert!(
        message.contains("a.txt"),
        "the failure must name the item, got: {message}"
    );
    assert!(
        message.contains("already exists"),
        "the failure must say why, got: {message}"
    );
    assert_eq!(
        read(&dir.path().join("dst/a.txt")),
        b"alpha",
        "a refused item must leave the existing destination byte-identical"
    );
}

// ----------------------------------------------------- conflict policies ---

/// Each named policy behaves as named, with the exit status asserted for every
/// one — including that `skip` is a *clean* exit and `fail` is not.
#[test]
fn overwrite_skip_and_rename_each_behave_as_named() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/a.txt"), b"CHANGED");
    put(&dir.path().join("dst/a.txt"), b"alpha");
    let source = [dir.path().join("src/a.txt")];
    let destination = dir.path().join("dst");

    copy_waiting(&source, &destination, ConflictPolicy::Skip, &queue)
        .expect("skip is a clean outcome, not a failure");
    assert_eq!(
        read(&dir.path().join("dst/a.txt")),
        b"alpha",
        "skip must leave the occupant alone"
    );

    copy_waiting(&source, &destination, ConflictPolicy::Rename, &queue)
        .expect("rename writes beside, which is a clean outcome");
    assert_eq!(
        read(&dir.path().join("dst/a.txt")),
        b"alpha",
        "rename must not disturb the existing file"
    );
    assert_eq!(
        read(&dir.path().join("dst/a (2).txt")),
        b"CHANGED",
        "the engine derives `a (2).txt` beside `a.txt`"
    );

    copy_waiting(&source, &destination, ConflictPolicy::Overwrite, &queue)
        .expect("overwrite is a clean outcome");
    assert_eq!(
        read(&dir.path().join("dst/a.txt")),
        b"CHANGED",
        "overwrite must replace it"
    );
}

/// The conflict-policy spec's command-line scenario: a parked job's collision
/// is *shown*, and settled by an ordinary subcommand — once for this one, once
/// for all of them, with two collisions left so that "all" means something.
#[test]
fn a_parked_job_is_shown_and_resolved_with_and_without_apply_to_all() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    for name in ["a", "b", "c"] {
        put(&dir.path().join(format!("src/{name}.txt")), b"mine");
        put(&dir.path().join(format!("dst/{name}.txt")), b"theirs");
    }
    let sources: Vec<PathBuf> = ["a", "b", "c"]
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

    until("the job to park on its first collision", || {
        state(&mut session, job) == JobState::AwaitingDecision
    });
    let shown = session.show(job).expect("show must answer");
    assert!(
        shown.contains("a.txt"),
        "`queue show` must name the collision the job is parked on, got: {shown}"
    );
    assert_eq!(
        read(&dir.path().join("dst/a.txt")),
        b"theirs",
        "a parked job has written nothing"
    );

    // This one only: the job parks again on the next collision.
    session
        .resolve(job, ConflictDecision::Overwrite, false)
        .expect("resolve must be accepted");
    until("the job to park again on the next collision", || {
        session
            .job(job)
            .expect("job")
            .parked_on
            .is_some_and(|conflict| conflict.target.as_str().ends_with("b.txt"))
    });
    assert_eq!(read(&dir.path().join("dst/a.txt")), b"mine");
    assert_eq!(
        read(&dir.path().join("dst/b.txt")),
        b"theirs",
        "a decision about one file must not settle the next"
    );

    // And now all of them: two collisions are left, so `--all` is doing work.
    session
        .resolve(job, ConflictDecision::Overwrite, true)
        .expect("resolve --all must be accepted");
    until("the resolved job to finish", || {
        state(&mut session, job).is_terminal()
    });
    assert_eq!(read(&dir.path().join("dst/b.txt")), b"mine");
    assert_eq!(read(&dir.path().join("dst/c.txt")), b"mine");
}

// ------------------------------------------------------- queue inspection ---

/// The queue is inspectable: one line per job, each carrying state and
/// progress.
///
/// # Why this asserts the whole listing rather than a substring of it
///
/// An earlier version checked "one line, containing `state=Completed` and
/// `items=1/1`", and a `list_jobs` that returned a hardcoded string with no
/// query behind it passed — FINDING-1's exact shape. Tying the assertion to
/// the submitted `JobId` was not enough either: against a fresh queue the
/// first id is `1`, so a fabricated constant guesses it.
///
/// So nothing here is guessable. Three jobs, across two openings of the same
/// queue so the ids continue past the journal rather than starting at one;
/// two verbs; and three different byte totals, each the size of a file this
/// test wrote. The listing is compared whole, so a constant would have to
/// reproduce every id, verb and count that this run happened to produce.
#[test]
fn the_queue_lists_every_job_with_its_state_and_progress() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/a.txt"), b"alpha");
    put(&dir.path().join("src/b.txt"), b"bravo-bravo");
    put(&dir.path().join("src/c.txt"), b"cho");
    fs::create_dir(dir.path().join("dst")).expect("destination");
    let copy_of = |session: &mut QueueSession, name: &str| {
        session
            .submit_copy(
                &[dir.path().join("src").join(name)],
                &dir.path().join("dst"),
                ConflictPolicy::Fail,
                true,
            )
            .expect("the copy must complete")
    };

    let first = {
        let mut session = QueueSession::open(Some(&queue)).expect("the queue must open");
        copy_of(&mut session, "a.txt")
    };
    // A second opening, so the ids under test are not the ones a fresh queue
    // hands out.
    let mut session = QueueSession::open(Some(&queue)).expect("the queue must reopen");
    let second = copy_of(&mut session, "b.txt");
    let third = session
        .submit_move(
            &[dir.path().join("src/c.txt")],
            &dir.path().join("dst"),
            ConflictPolicy::Fail,
            true,
        )
        .expect("the move must complete");
    run_mkdir(&dir.path().join("made")).expect("an unrelated one-shot mkdir");

    // `concat!`, not a wrapped string literal with its continuation indent
    // stripped afterwards: the expected line is long enough to wrap, and a
    // `.replace("             ", "")` undoing rustfmt's indentation is one
    // reformat away from silently changing what this test compares against.
    let line = |job: JobId, verb: &str, bytes: u64| {
        format!(
            concat!(
                "job={job} verb={verb} state=Completed items=1/1 ",
                "bytes={bytes}/{bytes} failures=0 skipped=0\n"
            ),
            job = job.get(),
            verb = verb,
            bytes = bytes
        )
    };
    assert_eq!(
        session.list_jobs().expect("list must answer"),
        format!(
            "{}{}{}",
            line(first, "copy", 5),
            line(second, "copy", 11),
            line(third, "move", 3)
        ),
        "every job this test queued must be listed, oldest first, with the \
         state it reached and the bytes it actually moved — and nothing from \
         the unrelated one-shot's own ephemeral queue"
    );
}

/// 10.8: a queue written by one invocation is readable by the next.
#[test]
fn a_queue_written_by_one_invocation_is_listed_by_the_next() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/a.txt"), b"alpha");
    fs::create_dir(dir.path().join("dst")).expect("destination");

    copy_waiting(
        &[dir.path().join("src/a.txt")],
        &dir.path().join("dst"),
        ConflictPolicy::Fail,
        &queue,
    )
    .expect("copy");
    // Everything the first invocation held is gone; only the journal survives.

    let mut session = QueueSession::open(Some(&queue)).expect("the queue must reopen");
    let listing = session.list_jobs().expect("list must answer");
    assert_eq!(listing.lines().count(), 1, "got: {listing}");
    assert!(
        listing.contains("state=Completed"),
        "the job must come back with the state it ended in, got: {listing}"
    );

    let mut ephemeral = QueueSession::open(None).expect("an ephemeral queue must open");
    assert_eq!(
        ephemeral.list_jobs().expect("list").lines().count(),
        0,
        "and a queue nobody named starts empty, so the two are genuinely different queues"
    );
}

// ---------------------------------------------------- pause/resume/cancel ---

/// The spec's pause → resume → cancel scenario, each step asserted on the
/// job's own reported state and on the destination.
///
/// # Why the job is held by a conflict rather than by its size
///
/// "Pause a job that is still running" needs the job to be *held*, and a CLI
/// test has no gate to hold it with: `quickthorn-cli` resolves its provider from the
/// platform mount table, so there is nowhere to inject the gated provider
/// `quickthorn-ops`' own tests use. Copying something big enough to still be running
/// is not an answer — that is wall-clock hope, and `AGENTS.md` forbids it.
///
/// So the job is held at a point the *engine* creates: submitted under `Ask`,
/// it parks on its first collision and stays parked, indefinitely, until
/// something answers. From there:
///
/// - **pause** while parked, then answer the collision. The job leaves the
///   parked state, the worker restarts, sees the pause and stops at the
///   boundary — so `Paused` is reached only if the pause actually landed. A
///   `pause` that did nothing would let the job run on to the next collision
///   and park there instead, which is a different, visible state.
/// - **resume** it: the job runs again and parks on the *next* collision, which
///   is work only a resumed job could have done.
/// - **cancel** it while parked: terminal, and nothing further reaches the
///   destination.
#[test]
fn pause_resume_and_cancel_each_reach_the_running_job() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    for name in ["a", "b", "c", "d"] {
        put(&dir.path().join(format!("src/{name}.txt")), b"mine");
    }
    // `a.txt` has no occupant, so it copies; the other three collide.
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

    session.pause(job).expect("pause must be accepted");
    session
        .resolve(job, ConflictDecision::Skip, false)
        .expect("resolve must be accepted");
    until("the paused job to stop at the boundary", || {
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

    session.cancel(job).expect("cancel must be accepted");
    until("the job to settle cancelled", || {
        state(&mut session, job) == JobState::Cancelled
    });
    assert_eq!(
        read(&dir.path().join("dst/c.txt")),
        b"theirs",
        "a cancelled job leaves the destination it never reached alone"
    );
    assert_eq!(
        read(&dir.path().join("dst/d.txt")),
        b"theirs",
        "and nothing after it either"
    );
    // Weak on its own, and deliberately kept anyway: this cancel lands on a
    // *parked* job, so no write was ever in flight and there was never a
    // staging artefact for it to fail to clean up. The real invariant —
    // cancelling mid-write publishes nothing and leaves no staging slot — is
    // proven where it can be held mid-item, in
    // `crates/quickthorn-ops/tests/queue.rs::cancelling_during_a_write_publishes_nothing_and_leaves_no_staging_slot`,
    // against a gated `FakeVfs`. Read this line as "and nothing was left
    // lying around", not as that proof.
    assert!(
        staging_artefacts(dir.path()).is_empty(),
        "a cancelled job leaves no partial destination"
    );
}

// ------------------------------------------------- the subcommand surface ---

/// The `queue` subcommands driven through [`run_queue`] — the function
/// `run_main` actually calls — rather than through [`QueueSession`]'s methods.
///
/// Every other test in this file drives the session directly, which leaves the
/// subcommand dispatch (argument → session → output) unexercised: a `queue
/// show` wired to the wrong action, or a `--queue` that never reached
/// `QueueSession::open`, would pass all of them.
///
/// It also pins both halves of the durability split, at the shell's own layer:
///
/// - **`cancel` persists.** A job cancelled in one invocation is still
///   `Cancelled` when a later invocation reopens the queue. That is the
///   engine's guarantee (FINDING-6, `crates/quickthorn-ops/tests/journal.rs`), and
///   this is the shell-level proof that the subcommand really gets it.
/// - **`pause` refuses rather than misreporting.** A queued job in a reopened
///   queue is one no worker in this process will ever read the flag for, so
///   the subcommand says so and names the durable alternative instead of
///   printing a state it is about to throw away.
///
/// `resolve` and `recover` are dispatched here too, against the same reopened
/// queue, because "the argument reached the right action" is the only thing
/// this test is about and those two were the ones nothing checked. What they
/// answer *with* is the reopened queue's own truth: a job recovery put back is
/// `Queued`, so it is not parked on anything, so `resolve` is refused — and
/// `recover` reports it, since reporting what came back unfinished is the whole
/// of what `recover` does.
#[test]
fn the_queue_subcommands_dispatch_and_cancel_outlives_the_invocation() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/a.txt"), b"mine");
    put(&dir.path().join("dst/a.txt"), b"theirs");
    let at = || QueueLocation {
        queue: queue.clone(),
    };

    // Interrupted before any item or question: reopening gives genuine Queued
    // work, rather than a durable unanswered collision.
    let job = queued_recovery::paused_copy_jobs(
        &queue,
        &[dir.path().join("src/a.txt")],
        &dir.path().join("dst"),
    )
    .into_iter()
    .next()
    .expect("one interrupted job");

    // `queue list` and `queue show`, through the subcommand.
    let listed = run_queue(QueueAction::List { at: at() }).expect("queue list");
    assert!(
        listed.contains(&format!("job={}", job.get())),
        "queue list must report the queued job, got: {listed}"
    );
    let shown = run_queue(QueueAction::Show {
        job: job.get(),
        at: at(),
    })
    .expect("queue show");
    assert!(
        shown.contains("state=Queued"),
        "a reopened queue starts nothing, got: {shown}"
    );

    // `queue pause` refuses, and says what to do instead.
    let refused = run_queue(QueueAction::Pause {
        job: job.get(),
        at: at(),
    })
    .expect_err("pausing a job no worker here will read must not be reported as done");
    let message = refused.to_string();
    assert!(
        message.contains("queue cancel"),
        "the refusal must name the durable alternative, got: {message}"
    );
    assert_eq!(
        run_queue(QueueAction::Show {
            job: job.get(),
            at: at()
        })
        .expect("queue show"),
        shown,
        "and must have changed nothing it could report"
    );

    // `queue recover` reaches the queue and reports what came back unfinished.
    let reported = run_queue(QueueAction::Recover {
        resume: false,
        at: at(),
    })
    .expect("queue recover");
    assert_eq!(
        reported,
        run_queue(QueueAction::List { at: at() }).expect("queue list"),
        "the one job in this queue is unfinished, so `recover` and `list` must \
         agree about it line for line — `recover` differs only by leaving out \
         what has already settled"
    );

    // `queue resolve` reaches the engine, and the engine refuses: a job
    // recovery put back is queued, not parked, so there is no collision to
    // settle. The refusal is the dispatch proof — a `--decision` that never
    // arrived would be a silent success instead.
    let unresolvable = run_queue(QueueAction::Resolve {
        job: job.get(),
        decision: CliConflictDecision::Overwrite,
        all: false,
        at: at(),
    })
    .expect_err("there is nothing parked to resolve");
    assert!(
        unresolvable.to_string().contains("Queued"),
        "the refusal must say what state the job is actually in, got: {unresolvable}"
    );
    assert_eq!(
        run_queue(QueueAction::Show {
            job: job.get(),
            at: at()
        })
        .expect("queue show"),
        shown,
        "and a refused decision must leave the job exactly as it was"
    );
    assert_eq!(
        read(&dir.path().join("dst/a.txt")),
        b"theirs",
        "least of all may it overwrite the file it was told to overwrite"
    );

    // `queue cancel` takes effect, and outlives the invocation that made it.
    let cancelled = run_queue(QueueAction::Cancel {
        job: job.get(),
        at: at(),
    })
    .expect("queue cancel");
    assert!(
        cancelled.contains("state=Cancelled"),
        "cancel must report the state it reached, got: {cancelled}"
    );
    let later = run_queue(QueueAction::List { at: at() }).expect("queue list");
    assert!(
        later.contains("state=Cancelled"),
        "a terminal state must survive into the next invocation, got: {later}"
    );
    assert_eq!(
        read(&dir.path().join("dst/a.txt")),
        b"theirs",
        "and the cancelled job never wrote anything"
    );
    assert_eq!(
        run_queue(QueueAction::Recover {
            resume: false,
            at: at()
        })
        .expect("queue recover"),
        String::new(),
        "and `recover` stops reporting a job that has settled — a terminal job \
         is not something a later invocation has to finish"
    );
}

// ----------------------------------------------------------- recovery ---

/// `queue recover` reports what an earlier invocation left unfinished and does
/// **not** silently restart it; `--resume` is what restarts it.
///
/// The unfinished job is produced without killing anything: a job paused at an
/// item boundary is left non-terminal in the journal, which is the same state a
/// killed process leaves behind, reached deterministically.
///
/// The "did not restart" assertion is exact rather than hopeful:
/// `Command::ResumeRecovered` (via `Engine::resume_recovered_job`) sets a
/// started job's state to `Running` *synchronously*, before its worker thread
/// is spawned, so a job still reporting `Queued` when `recover` returns is
/// proof that nothing was started — not merely that nothing had happened yet.
#[test]
fn recover_reports_an_unfinished_job_without_restarting_it() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/a.txt"), b"mine-a");
    put(&dir.path().join("src/b.txt"), b"mine-b");
    put(&dir.path().join("dst/a.txt"), b"theirs-a");
    let sources = vec![dir.path().join("src/a.txt"), dir.path().join("src/b.txt")];

    let job = {
        let mut session = QueueSession::open(Some(&queue)).expect("the queue must open");
        let job = session
            .submit_copy(
                &sources,
                &dir.path().join("dst"),
                ConflictPolicy::Ask,
                false,
            )
            .expect("the submission must be accepted");
        until("the job to park on its collision", || {
            state(&mut session, job) == JobState::AwaitingDecision
        });
        session.pause(job).expect("pause");
        session
            .resolve(job, ConflictDecision::Skip, false)
            .expect("resolve");
        until("the job to stop paused", || {
            state(&mut session, job) == JobState::Paused
        });
        job
    };
    assert!(
        !dir.path().join("dst/b.txt").exists(),
        "the paused job stopped before its second item"
    );

    let mut session = QueueSession::open(Some(&queue)).expect("the queue must reopen");
    let reported = session.recover(false).expect("recover must answer");
    assert!(
        reported.contains(&format!("job={}", job.get())),
        "recover must report the interrupted job, got: {reported}"
    );
    assert_eq!(
        state(&mut session, job),
        JobState::Queued,
        "recover must not restart the copy"
    );
    assert!(
        !dir.path().join("dst/b.txt").exists(),
        "and must leave the destination it never reached alone"
    );
    assert!(
        staging_artefacts(dir.path()).is_empty(),
        "opening the queue discards whatever was in flight"
    );

    // `--resume` is what actually restarts it, and it **waits** for what it
    // restarted (see `QueueSession::recover`: a `--resume` that returned early
    // let the process end, and `Engine::drop` then cancelled the very job
    // recovery had just put back). The Skip given before the restart still
    // answers the first file, so nothing is asked twice (F56).
    session.recover(true).expect("the resumed job must finish");
    assert_eq!(
        state(&mut session, job),
        JobState::CompletedWithErrors,
        "`--resume` returns only once the job is over; a skip is reported"
    );
    assert_eq!(
        read(&dir.path().join("dst/b.txt")),
        b"mine-b",
        "and it carries on to the work it had not done"
    );
    assert_eq!(
        read(&dir.path().join("dst/a.txt")),
        b"theirs-a",
        "while the collision it was told to skip is still untouched"
    );
}

/// FINDING-7: `queue recover --resume` must reach recovered work through
/// `Command::ResumeRecovered`, not `Engine::resume_recovered`.
///
/// Public CLI behaviour alone cannot tell the bulk engine call from the wire
/// command — both eventually start the same Queued jobs. This pin is the
/// same family as `layering.rs`: walk the production source with comments
/// stripped so prose about the hole cannot satisfy or defeat it, and require
/// the command path while forbidding the direct engine call.
#[test]
fn recover_resume_dispatches_resume_recovered_via_command() {
    let src = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"))
        .expect("quickthorn-cli src/lib.rs must be readable");
    let code: String = src
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        !code.contains("resume_recovered()"),
        "FINDING-7: `QueueSession::recover` must not call Engine::resume_recovered \
         — that is the CLI-only hole. Dispatch Command::ResumeRecovered for each \
         recovered Queued job instead. Found a direct resume_recovered() call in \
         src/lib.rs (comments stripped)."
    );
    assert!(
        code.contains("Command::ResumeRecovered"),
        "FINDING-7: `queue recover --resume` must send Command::ResumeRecovered \
         through the ordinary command path. No such dispatch in src/lib.rs \
         (comments stripped)."
    );
}

/// `--resume` waits for **every** job it restarted, not only up to the first
/// one that goes wrong.
///
/// The same bug as the one [`QueueSession::recover`] documents, one job over.
/// Returning at the first non-clean outcome leaves the jobs behind it running
/// in a process that is about to end — and `Engine::drop` asks every job to
/// stop, so the work recovery had just put back is journalled `Cancelled` and
/// can never be finished. A resume that reports one job's problem by making a
/// second job's work unrecoverable has not resumed anything.
///
/// The assertion is the contract itself: when `recover(true)` returns, no job
/// it restarted is still `Queued` or `Running`. Both jobs here park on a
/// collision, which is a stopping point the engine creates rather than one this
/// test races for — the wait is what makes reaching it certain.
#[test]
fn recover_resume_waits_for_every_job_it_restarted() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    for name in ["a", "b"] {
        put(&dir.path().join(format!("src/{name}.txt")), b"mine");
        put(&dir.path().join(format!("dst/{name}.txt")), b"theirs");
    }

    // Both jobs are interrupted before their first item or question, so both
    // genuinely need restarting before they can reach their collisions.
    let [first, second]: [JobId; 2] = queued_recovery::paused_copy_jobs(
        &queue,
        &["a", "b"].map(|name| dir.path().join(format!("src/{name}.txt"))),
        &dir.path().join("dst"),
    )
    .try_into()
    .expect("two interrupted jobs");

    let mut session = QueueSession::open(Some(&queue)).expect("the queue must reopen");
    assert_eq!(
        (state(&mut session, first), state(&mut session, second)),
        (JobState::Queued, JobState::Queued),
        "both jobs must have come back unfinished, or this test is about one job"
    );

    let refused = session
        .recover(true)
        .expect_err("both resumed jobs park again, which is not a clean outcome");
    assert!(
        refused.to_string().contains("queue resolve"),
        "the refusal must name what settles it, got: {refused}"
    );
    for (which, job) in [("first", first), ("second", second)] {
        assert_eq!(
            state(&mut session, job),
            JobState::AwaitingDecision,
            "the {which} resumed job must have been waited for: `--resume` \
             returning while it was still running would leave it to be cancelled \
             by the engine's drop, and its work could then never be finished"
        );
    }
    assert_eq!(
        read(&dir.path().join("dst/a.txt")),
        b"theirs",
        "and neither parked job wrote anything"
    );
    assert_eq!(read(&dir.path().join("dst/b.txt")), b"theirs");
}

// ------------------------------------------------------ fire-and-forget ---

/// A submission that does not wait leaves work the next invocation can still
/// do (FINDING-8, task 10.11).
///
/// The spec requires job-running subcommands to be usable **both** as
/// fire-and-forget submissions and as foreground runs. Without `--wait`,
/// `run_copy` submits, prints the id and returns — and the session it drops on
/// the way out used to take the job with it: `Engine::drop` cancelled every
/// job, the worker journalled `Cancelled`, and the caller was left holding a
/// job id for terminal work that had never happened. Exit 0, an id that can
/// never be redeemed, nothing copied.
///
/// # Why the source is megabytes rather than bytes
///
/// The claim is about what the shutdown does to a job that is **still
/// running**, so the job has to still be running when the session drops. A
/// four-byte copy is a coin flip — it may finish first, and then this test
/// would be asserting nothing about shutdown at all. Eight megabytes cannot be
/// copied in the handful of instructions between `run_copy` returning and the
/// session's `Drop`, on any machine: the same argument the crash test's own
/// threshold rests on, and the assertion below is exact rather than tolerant,
/// so a run where the copy did finish goes red rather than quietly passing.
#[test]
fn a_submission_that_does_not_wait_survives_the_invocation_that_made_it() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    let bytes: Vec<u8> = (0..8_000_003)
        .map(|i: usize| ((i * 31 + 11) % 251) as u8)
        .collect();
    put(&dir.path().join("src/blob.bin"), &bytes);
    fs::create_dir(dir.path().join("dst")).expect("destination");

    let printed = run_copy(
        &[dir.path().join("src/blob.bin")],
        &dir.path().join("dst"),
        ConflictPolicy::Fail,
        QueueOptions {
            location: Some(&queue),
            wait: false,
        },
    )
    .expect("a fire-and-forget submission is accepted");
    let id: u64 = printed
        .trim()
        .parse()
        .unwrap_or_else(|err| panic!("the id it printed must be one: {printed:?} ({err})"));

    // Everything the submitting invocation held is gone; only the journal
    // survives — which is exactly what a second `quickthorn-cli` process sees.
    let mut session = QueueSession::open(Some(&queue)).expect("the queue must reopen");
    assert_eq!(
        session.list_jobs().expect("list"),
        format!(
            concat!(
                "job={job} verb=copy state=Queued items=0/1 ",
                "bytes=0/{total} failures=0 skipped=0\n"
            ),
            job = id,
            total = bytes.len()
        ),
        "the job must come back runnable. `Cancelled` would be terminal — never \
         reported by `recover` again, never resumable — so the id the caller was \
         given would name work that can never be done"
    );

    // And the id really is redeemable: this is the sentence
    // `docs/running-quickthorn.md` writes for a caller who did not wait.
    session
        .recover(true)
        .expect("recover --resume must run what the earlier invocation left");
    assert_eq!(
        read(&dir.path().join("dst/blob.bin")),
        bytes,
        "and the work is finished, byte for byte"
    );
    assert!(staging_artefacts(dir.path()).is_empty());
}

// -------------------------------------------------------------- move ---

/// `move` is the same job surface with the source removed afterwards.
#[test]
fn a_foreground_move_removes_the_source() {
    let dir = workspace();
    let queue = queue_dir(&dir);
    put(&dir.path().join("src/b.txt"), b"beta");
    fs::create_dir(dir.path().join("dst")).expect("destination");

    run_move(
        &[dir.path().join("src/b.txt")],
        &dir.path().join("dst"),
        ConflictPolicy::Fail,
        QueueOptions {
            location: Some(&queue),
            wait: true,
        },
    )
    .expect("a clean move must succeed");

    assert!(!dir.path().join("src/b.txt").exists(), "the source is gone");
    assert_eq!(read(&dir.path().join("dst/b.txt")), b"beta");
    assert_eq!(real_names(&dir.path().join("src")), Vec::<String>::new());
}
