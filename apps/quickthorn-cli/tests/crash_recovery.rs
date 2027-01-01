//! Task 10.9: a foreground job killed mid-copy, run again against the same
//! queue — through the **product entry point**, against a real binary and a
//! real disk.
//!
//! `crates/quickthorn-ops/tests/crash.rs` already proves kill-at-checkpoint *inside*
//! the engine, against a `FakeVfs` and a child process the parent `SIGKILL`s.
//! What that cannot see is the wiring: whether the CLI's foreground wait, its
//! journal location, its `queue recover` subcommand and the local provider
//! agree with each other when a real process dies mid-write. So this spawns the
//! real `quickthorn-cli` binary and asserts what is on the disk afterwards.
//!
//! # Why the kill is progress-driven, and why it is an abort
//!
//! The obvious shell spelling — `timeout -s KILL 2 quickthorn-cli copy …` — is a race
//! against an unknown disk, and it was measured **passing vacuously**: on a
//! machine where a 200 MB copy finishes inside two seconds the kill never
//! lands, nothing is interrupted, and "no partial destination, no orphan" is
//! trivially true of a *completed* copy. Bigger file, longer timeout: the coin
//! flip moves, it does not go away.
//!
//! So the kill is driven by the job's own **progress** instead of by the clock.
//! `QUICKTHORN_ABORT_AFTER_BYTES` (`dev-fixtures` only) makes the foreground wait
//! `std::process::abort()` as soon as the job it is waiting on reports at least
//! that many bytes done — see `QueueSession::wait_for_settled`. `quickthorn-ops`
//! announces within-item progress in whole `PROGRESS_STEP` units, so the same
//! byte count is reached on a fast machine and a slow one, and the kill lands
//! at the same place on both. The aborting copy also sets
//! `QUICKTHORN_COPY_FORCE_FALLBACK=1`: LocalProvider's fast path finishes a small
//! fixture in one segment and publishes before the abort can observe an
//! in-flight staging file — the orphan scenario needs the generic streaming
//! write that keeps a handle open across many progress ticks.
//!
//! `abort()`, not `panic!`: the crash-simulation spec requires a simulated
//! crash that does **not** unwind, because unwinding runs `WriteHandle::Drop`,
//! which abandons the staging artefact cleanly — a panicking test would
//! exercise the one path that already works and prove nothing about the case
//! that produces orphans. This is the CLI's analogue of `--fail-after-bytes`
//! on `write`, and gated the same way.
//!
//! # What "not vacuous" means here, concretely
//!
//! The first thing asserted after the process dies is that a staging artefact
//! **is present** — before recovery runs. That is the scenario's own
//! precondition, and it is exactly what a run where the kill never landed
//! silently skips. If the abort stops firing, or fires before a write is in
//! flight, this file goes red at that assertion instead of sailing on through
//! "no orphan" assertions that a completed copy also satisfies.
//!
//! Every test owns a `TempDir` and removes it (`AGENTS.md`).

#![cfg(feature = "dev-fixtures")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

/// The env var that turns the foreground wait into a crash.
const ABORT_AFTER_BYTES: &str = "QUICKTHORN_ABORT_AFTER_BYTES";

/// Where the abort lands: one `quickthorn_ops::PROGRESS_STEP`, which is the first
/// byte count a within-item copy announces at all. Everything after it — the
/// other 22-odd megabytes — is work the killed process provably had not done.
const ABORT_AT: u64 = 1024 * 1024;

/// The source's size.
///
/// Deliberately not a round number, and deliberately far larger than
/// [`ABORT_AT`]. Not round because the recovered queue's own line is compared
/// against `bytes=0/23000009` below, and a listing fabricated from a constant
/// would have to guess a number this test chose. Far larger because the abort
/// fires when the *observed* progress crosses one step, and what makes that
/// observation still true a microsecond later, when `abort()` executes, is that
/// twenty-two megabytes of copying stand between the job and its next
/// checkpoint.
const SOURCE_BYTES: usize = 23_000_009;

/// A payload with no runs in it, so a partially written destination could not
/// accidentally compare equal to the whole.
fn payload() -> Vec<u8> {
    (0..SOURCE_BYTES)
        .map(|i| ((i * 31 + 11) % 251) as u8)
        .collect()
}

/// `src/blob.bin`, an empty `dst`, and an empty queue directory.
fn fixture(root: &Path) -> Vec<u8> {
    std::fs::create_dir_all(root.join("src")).expect("src");
    std::fs::create_dir_all(root.join("dst")).expect("dst");
    std::fs::create_dir_all(root.join("queue")).expect("queue");
    let bytes = payload();
    std::fs::write(root.join("src/blob.bin"), &bytes).expect("the source file");
    bytes
}

/// The real binary, run in `root` so every path below is spelled the way a
/// shell would spell it.
///
/// # About the core dumps
///
/// Three of the runs below end in `abort()`, which raises `SIGABRT`, which on a
/// host with core dumps enabled writes a core — three per `cargo test -p
/// quickthorn-cli`. **A test cannot portably disarm that**, and an earlier version of
/// this function that wrapped the binary in `sh -c 'ulimit -c 0; exec …'`
/// claimed to and did not: where `/proc/sys/kernel/core_pattern` is a *pipe*
/// (`|/usr/lib/systemd/systemd-coredump …` on this project's usual Linux hosts,
/// and Apport's equivalent on GitHub runners) the kernel hands the dump to the
/// pipe regardless of `RLIMIT_CORE`, so the wrapper reported a limit of 0 while
/// `coredumpctl` still listed every abort. Measured, not assumed: ~190 KB each,
/// with the limit already 0.
///
/// So the wrapper is gone rather than left standing as a comment that says
/// something untrue. What is actually true: core-dump policy is a host setting,
/// the dumps are small, and where `core_pattern` *is* a plain relative path they
/// land in this process's working directory — which is the per-test `TempDir`
/// below, deleted with it. (`e2e.json`'s kill step keeps its `ulimit -c 0`
/// because that one runs with the repository root as its working directory,
/// where the same relative pattern would drop a `core` file into the tree.)
fn quickthorn_cli(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command.current_dir(root).args(args);
    command
}

fn run(command: &mut Command) -> Output {
    command
        .output()
        .expect("the quickthorn-cli binary must be runnable")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

/// Every staging artefact anywhere under `root`, read with `std::fs`.
///
/// Beneath the VFS on purpose: `LocalProvider` hides these from its own
/// listing (ADR-0014), so this is the only vantage point from which an orphan
/// is visible at all.
fn artefacts(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("readable directory") {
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
    found.sort();
    found
}

/// Run a foreground copy that kills itself once the job has moved [`ABORT_AT`]
/// bytes, and assert that it really died of the abort rather than finishing.
///
/// Returns the artefact the kill left standing, which is the precondition every
/// assertion afterwards rests on.
fn copy_until_killed(root: &Path) -> Vec<String> {
    // Force the generic streaming path: the local fast path finishes a
    // 23 MiB file in one segment and publishes before `QUICKTHORN_ABORT_AFTER_BYTES`
    // can observe an in-flight staging artefact. Crash recovery is about
    // orphans left by a kill mid-write; the generic path is the one that
    // keeps a write handle open across many progress ticks.
    let killed = run(quickthorn_cli(
        root,
        &["copy", "--queue", "queue", "--wait", "src/blob.bin", "dst"],
    )
    .env(ABORT_AFTER_BYTES, ABORT_AT.to_string())
    .env("QUICKTHORN_COPY_FORCE_FALLBACK", "1"));
    assert!(
        !killed.status.success(),
        "the copy must have been killed mid-item, not have completed: a run \
         where the kill never landed satisfies every assertion below without \
         proving any of them. stderr: {}",
        stderr(&killed)
    );
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        assert_eq!(
            killed.status.signal(),
            Some(6),
            "the process must have died of SIGABRT — an ordinary non-zero exit \
             would mean the CLI returned an error and ran its destructors, \
             which is the unwinding path the crash-simulation spec exists to \
             avoid. stderr: {}",
            stderr(&killed)
        );
    }

    let standing = artefacts(root);
    assert!(
        !standing.is_empty(),
        "the kill must leave a staging artefact standing: `abort()` runs no \
         destructors, so nothing cleaned up the write that was in flight. \
         Finding none means either the copy finished (the vacuous pass this \
         test exists to make impossible) or the crash unwound after all — and \
         every recovery assertion below would then be proving nothing"
    );
    assert!(
        !root.join("dst/blob.bin").exists(),
        "and nothing partial may wear the real name: the destination is \
         published atomically or not at all"
    );
    standing
}

/// The `job=<id> ` prefix stripped from a `queue list`/`queue recover` line,
/// after checking that it really is a number.
///
/// The id itself is the one field this test cannot pin: against a fresh queue
/// the first job is `1`, which a fabricated constant guesses. Everything after
/// it is compared exactly, including a byte total this test chose.
fn without_the_id(line: &str) -> String {
    let (id, rest) = line
        .split_once(' ')
        .unwrap_or_else(|| panic!("a job line starts with `job=<id> `, got: {line}"));
    let number = id
        .strip_prefix("job=")
        .unwrap_or_else(|| panic!("a job line starts with `job=`, got: {line}"));
    number
        .parse::<u64>()
        .unwrap_or_else(|err| panic!("`{number}` is not a job id: {err}"));
    rest.to_owned()
}

/// The line a queue holding exactly this test's interrupted copy must report.
fn interrupted_line() -> String {
    format!("verb=copy state=Queued items=0/1 bytes=0/{SOURCE_BYTES} failures=0 skipped=0")
}

fn one_line(what: &str, text: &str) -> String {
    let mut lines = text.lines();
    let line = lines
        .next()
        .unwrap_or_else(|| panic!("{what} reported nothing at all"))
        .to_owned();
    assert_eq!(
        lines.next(),
        None,
        "{what} must report exactly one job, got: {text}"
    );
    line
}

/// The spec's scenario, end to end: killed mid-copy, reported by the next
/// invocation, rolled back, not silently restarted, and still completable.
#[test]
fn a_killed_foreground_copy_is_reported_and_rolled_back_by_the_next_invocation() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let root = dir.path();
    let bytes = fixture(root);

    let standing = copy_until_killed(root);

    // The next invocation against the same queue. Opening it is the rollback,
    // and what it prints is what came back unfinished.
    let recovered = run(&mut quickthorn_cli(
        root,
        &["queue", "recover", "--queue", "queue"],
    ));
    assert!(
        recovered.status.success(),
        "queue recover must succeed, stderr: {}",
        stderr(&recovered)
    );
    let reported = stdout(&recovered);
    assert_eq!(
        without_the_id(&one_line("queue recover", &reported)),
        interrupted_line(),
        "recover must report the interrupted copy, with the progress the \
         journal actually recorded — no item finished, so none is claimed"
    );

    assert_eq!(
        artefacts(root),
        Vec::<String>::new(),
        "recovery — not unwinding — is what removes the artefact, and it left \
         {standing:?} standing until now"
    );
    assert!(
        !root.join("dst/blob.bin").exists(),
        "the rollback must not publish what the kill interrupted"
    );

    // And it did not restart the copy behind the caller's back: `recover`
    // without `--resume` starts nothing, so a later invocation still finds the
    // job exactly where recovery put it.
    let listed = run(&mut quickthorn_cli(
        root,
        &["queue", "list", "--queue", "queue"],
    ));
    assert_eq!(
        without_the_id(&one_line("queue list", &stdout(&listed))),
        interrupted_line(),
        "recover must leave the job queued rather than running it"
    );
    assert!(!root.join("dst/blob.bin").exists());

    // The medium stayed sound, which is the point of all of it: the same copy
    // run again — with nothing killing it this time — lands byte for byte.
    //
    // On a queue of its own, deliberately. Submitting into the *same* queue
    // would start the recovered job as well: `Engine::start_ready` runs the
    // oldest queued job first, so a new submission resumes what recovery put
    // back, and this step would then be asserting two jobs' work at once. What
    // it is for is narrower — that the kill left the source readable and the
    // destination writable — and a second queue is how it gets to say only
    // that.
    std::fs::create_dir_all(root.join("queue2")).expect("a second queue");
    let again = run(&mut quickthorn_cli(
        root,
        &["copy", "--queue", "queue2", "--wait", "src/blob.bin", "dst"],
    ));
    assert!(
        again.status.success(),
        "the work a kill interrupted must still be doable, stderr: {}",
        stderr(&again)
    );
    assert_eq!(
        std::fs::read(root.join("dst/blob.bin")).expect("the destination"),
        bytes,
        "and must land byte for byte"
    );
    assert_eq!(artefacts(root), Vec::<String>::new());
}

/// `queue recover --resume` finishes what the kill interrupted.
///
/// The regression test for a bug this task found: `recover --resume` started
/// the recovered job's worker and returned immediately, so the process exited
/// while the copy was still running — and `Engine::drop` asks every job to
/// stop, which journalled the recovered job as **`Cancelled`**. A subcommand
/// documented as "`--resume` is what restarts them" therefore left the queue
/// permanently unable to finish the work, and reported success while doing it.
#[test]
fn recover_resume_finishes_the_copy_the_kill_interrupted() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let root = dir.path();
    let bytes = fixture(root);

    copy_until_killed(root);

    let resumed = run(&mut quickthorn_cli(
        root,
        &["queue", "recover", "--resume", "--queue", "queue"],
    ));
    assert!(
        resumed.status.success(),
        "queue recover --resume must succeed, stderr: {}",
        stderr(&resumed)
    );
    assert_eq!(
        std::fs::read(root.join("dst/blob.bin")).expect("the destination must exist"),
        bytes,
        "the resumed job must finish the copy the kill interrupted, byte for \
         byte — a `--resume` that returns before the work is done reports a \
         success nobody got"
    );
    assert_eq!(artefacts(root), Vec::<String>::new());

    let listed = run(&mut quickthorn_cli(
        root,
        &["queue", "list", "--queue", "queue"],
    ));
    assert_eq!(
        without_the_id(&one_line("queue list", &stdout(&listed))),
        format!(
            "verb=copy state=Completed items=1/1 bytes={SOURCE_BYTES}/{SOURCE_BYTES} \
             failures=0 skipped=0"
        ),
        "and the queue must say so afterwards"
    );
}

/// A submission that does not wait leaves work the next invocation can finish
/// (task 10.11 / FINDING-8) — through the real binary, which is where the
/// defect was measured.
///
/// `quickthorn-cli copy --queue DIR` **without** `--wait` is the fire-and-forget half
/// of the spec's requirement that job-running subcommands be usable both ways.
/// It submits, prints the id, and returns — and the engine it drops on the way
/// out used to cancel the job it had just started, so the caller got exit 0 and
/// an id naming terminal work that had never happened, that `queue recover`
/// would never report again and nothing could ever resume.
///
/// The source is the same 23 MB blob the crash tests use, copied at a limited
/// speed: the claim is about a job that is **still running** when the process
/// ends, and a copy that finishes first would make this test say nothing about
/// shutdown.
/// The assertion is exact, so a run where the copy did somehow finish goes red
/// rather than passing on a technicality.
#[test]
fn a_submission_that_does_not_wait_leaves_work_the_next_invocation_can_finish() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let root = dir.path();
    let bytes = fixture(root);

    // A fast disk copies the blob before the command has ended. This limit is
    // for the submitting run alone: the blob would take it over five seconds.
    let settings = root.join("slow.toml");
    std::fs::write(
        &settings,
        "version = 1\n[transfer]\nspeed_limit = 4000000\n",
    )
    .expect("settings");
    let submitted = run(
        quickthorn_cli(root, &["copy", "--queue", "queue", "src/blob.bin", "dst"])
            .env("QUICKTHORN_SETTINGS_FILE", &settings),
    );
    assert!(
        submitted.status.success(),
        "a fire-and-forget submission is accepted, stderr: {}",
        stderr(&submitted)
    );
    let id = stdout(&submitted).trim().to_owned();
    id.parse::<u64>()
        .unwrap_or_else(|err| panic!("it must print the job's id, got {id:?}: {err}"));

    let listed = run(&mut quickthorn_cli(
        root,
        &["queue", "list", "--queue", "queue"],
    ));
    let line = one_line("queue list", &stdout(&listed));
    assert_eq!(
        line,
        format!("job={id} {}", interrupted_line()),
        "the job must come back runnable, under the id the caller was given. \
         `Cancelled` here is terminal: the id would name work nothing could \
         ever report or resume, and the copy would never happen"
    );
    assert!(
        !root.join("dst/blob.bin").exists(),
        "and nothing was published by an invocation that did not wait"
    );

    // The sentence `docs/running-quickthorn.md` writes for a caller who did not wait,
    // executed.
    let resumed = run(&mut quickthorn_cli(
        root,
        &["queue", "recover", "--resume", "--queue", "queue"],
    ));
    assert!(
        resumed.status.success(),
        "queue recover --resume must run it, stderr: {}",
        stderr(&resumed)
    );
    assert_eq!(
        std::fs::read(root.join("dst/blob.bin")).expect("the destination must exist"),
        bytes,
        "and the work the caller submitted is done, byte for byte"
    );
    assert_eq!(artefacts(root), Vec::<String>::new());
}

/// Nothing above is worth anything if the binary cannot be driven at all, so
/// the same copy without the abort is asserted to be an ordinary success.
///
/// It is the control for [`copy_until_killed`]'s central assertion: the kill
/// tests claim the process died *because of the abort*, and this is what says
/// the command is otherwise fine — a binary broken in some unrelated way would
/// make every "it did not finish" assertion pass for the wrong reason.
#[test]
fn the_same_copy_without_the_abort_completes() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let root = dir.path();
    let bytes = fixture(root);

    let copied = run(&mut quickthorn_cli(
        root,
        &["copy", "--queue", "queue", "--wait", "src/blob.bin", "dst"],
    ));
    assert!(
        copied.status.success(),
        "an unkilled copy must succeed, stderr: {}",
        stderr(&copied)
    );
    assert_eq!(
        std::fs::read(root.join("dst/blob.bin")).expect("the destination"),
        bytes
    );
    assert_eq!(artefacts(root), Vec::<String>::new());
}

/// The affordance is `dev-fixtures`-only, and a build without it must say so
/// rather than quietly copying while a caller believes it is simulating a
/// crash.
#[test]
fn the_abort_threshold_must_be_a_positive_number() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let root = dir.path();
    fixture(root);

    for bad in ["0", "not-a-number", ""] {
        let refused = run(quickthorn_cli(
            root,
            &["copy", "--queue", "queue", "--wait", "src/blob.bin", "dst"],
        )
        .env(ABORT_AFTER_BYTES, bad));
        assert!(
            !refused.status.success(),
            "`{ABORT_AFTER_BYTES}={bad}` must be refused rather than ignored: a \
             caller who mistyped the threshold is asking for a crash that will \
             never come, and would read the clean exit as proof of an invariant"
        );
        assert!(
            stderr(&refused).contains(ABORT_AFTER_BYTES),
            "the refusal must name the variable, got: {}",
            stderr(&refused)
        );
        assert!(
            !root.join("dst/blob.bin").exists(),
            "and must refuse before doing any of the work"
        );
    }
}
