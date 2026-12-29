//! Product-loop autorun for Phase 3B queue UI (`QUICKTHORN_UI_AUTORUN=queue` /
//! `queue-restart`).
//!
//! Drives the managed [`ShellState`] the same way the bridge does — through
//! `quickthorn_core::handle_command` / `handle_query` — and asserts domain side
//! effects on the filesystem and job states. Prints the tokens `forge e2e`
//! scrapes, then exits the process.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, ConflictDecision, ConflictPolicy, ErrorPolicy, JobId, JobState, JobSubmission, Query,
    QueryResult, VPathRepr,
};
use quickthorn_vfs::VPath;
use tauri::{AppHandle, Manager};

use crate::acceptance;
use crate::bridge;
use crate::ShellState;

const SETTLE_DEADLINE: Duration = Duration::from_secs(30);
const SHOW_AND_WAIT_WINDOW: Duration = Duration::from_millis(250);

/// Which product-loop scenario to run once the shell is managed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueueScenario {
    /// Copy settles + conflict park/resolve + leave unfinished handoff work.
    Full,
    /// Reopen: abandoned work visible, idle until ResumeRecovered.
    Restart,
}

/// Spawn the queue product loop on a background thread.
pub(crate) fn spawn(app: AppHandle, scenario: QueueScenario) {
    std::thread::Builder::new()
        .name("quickthorn-queue-autorun".to_owned())
        .spawn(move || {
            // Let Tauri finish wiring managed state before we touch it.
            std::thread::sleep(Duration::from_millis(50));
            let outcome = match scenario {
                QueueScenario::Full => run_full(&app),
                QueueScenario::Restart => run_restart(&app),
            };
            match outcome {
                Ok(token) => {
                    println!("{token}");
                    let _ = std::io::stdout().flush();
                    std::process::exit(0);
                }
                Err(err) => {
                    eprintln!("queue-autorun: FAIL — {err}");
                    let _ = std::io::stderr().flush();
                    std::process::exit(1);
                }
            }
        })
        .map(|_| ())
        .unwrap_or_else(|err| {
            eprintln!("queue-autorun: could not start thread: {err}");
            std::process::exit(1);
        });
}

fn run_full(app: &AppHandle) -> Result<&'static str, String> {
    let state = app.state::<ShellState>();
    if !state.writes_available() {
        return Err(format!(
            "writes unavailable (queue error: {:?})",
            state.queue_error()
        ));
    }
    let _queue_dir = state
        .queue_dir()
        .map(Path::to_path_buf)
        .ok_or_else(|| "no queue directory after open".to_owned())?;

    let root = workspace_root(app)?;
    let parent = root
        .parent()
        .ok_or_else(|| format!("{} has no parent for dst/", root.display()))?;
    let dst = parent.join("dst");
    std::fs::create_dir_all(&dst).map_err(|err| format!("mkdir {}: {err}", dst.display()))?;

    // --- 1. Copy settles -------------------------------------------------
    let src_file = root.join("a.txt");
    let dst_file = dst.join("a.txt");
    if !src_file.is_file() {
        return Err(format!("expected source file at {}", src_file.display()));
    }
    let expected =
        std::fs::read(&src_file).map_err(|err| format!("read {}: {err}", src_file.display()))?;

    let copy_id = submit_copy(&state, &src_file, &dst, ConflictPolicy::Ask)?;
    let info = wait_job(&state, copy_id, |s| s.is_terminal())?;
    if info.state != JobState::Completed {
        return Err(format!("copy did not complete cleanly: {info:?}"));
    }
    let landed = std::fs::read(&dst_file)
        .map_err(|err| format!("copy did not land at {}: {err}", dst_file.display()))?;
    if landed != expected {
        return Err(format!(
            "destination bytes mismatch at {}: got {:?}, want {:?}",
            dst_file.display(),
            landed,
            expected
        ));
    }

    // --- 2. Conflict parks; ResolveConflict unparks ----------------------
    let conflict_src = root.join("conflict.txt");
    let conflict_dst = dst.join("conflict.txt");
    std::fs::write(&conflict_src, b"mine")
        .map_err(|err| format!("write {}: {err}", conflict_src.display()))?;
    std::fs::write(&conflict_dst, b"theirs")
        .map_err(|err| format!("write {}: {err}", conflict_dst.display()))?;

    let conflict_id = submit_copy(&state, &conflict_src, &dst, ConflictPolicy::Ask)?;
    let parked = wait_job(&state, conflict_id, |s| s == JobState::AwaitingDecision)?;
    if parked.parked_on.is_none() {
        return Err(format!("parked job must expose parked_on, got {parked:?}"));
    }
    let still_theirs =
        std::fs::read(&conflict_dst).map_err(|err| format!("read parked dest: {err}"))?;
    if still_theirs != b"theirs" {
        return Err("a parked Ask copy must not overwrite before ResolveConflict".to_owned());
    }

    dispatch(
        &state,
        Command::ResolveConflict {
            job: conflict_id,
            decision: ConflictDecision::Overwrite,
            apply_to_all: false,
            expected_generation: None,
        },
    )?;
    let resolved = wait_job(&state, conflict_id, |s| s.is_terminal())?;
    if resolved.state != JobState::Completed {
        return Err(format!("resolved copy did not complete: {resolved:?}"));
    }
    let after = std::fs::read(&conflict_dst).map_err(|err| format!("read after resolve: {err}"))?;
    if after != b"mine" {
        return Err(format!(
            "Overwrite must leave source bytes at destination, got {after:?}"
        ));
    }

    // --- 3. Leave a parked job for restart show-and-wait -----------------
    let park_src = root.join("park.txt");
    let park_dst = dst.join("park.txt");
    std::fs::write(&park_src, b"mine")
        .map_err(|err| format!("write {}: {err}", park_src.display()))?;
    std::fs::write(&park_dst, b"theirs")
        .map_err(|err| format!("write {}: {err}", park_dst.display()))?;

    let park_id = submit_copy(&state, &park_src, &dst, ConflictPolicy::Ask)?;
    let left_parked = wait_job(&state, park_id, |s| s == JobState::AwaitingDecision)?;
    if left_parked.parked_on.is_none() {
        return Err(format!(
            "handoff park must expose parked_on, got {left_parked:?}"
        ));
    }
    Ok(acceptance::QUEUE_UI_OK)
}

fn run_restart(app: &AppHandle) -> Result<&'static str, String> {
    let state = app.state::<ShellState>();
    if !state.writes_available() {
        return Err(format!(
            "writes unavailable on restart (queue error: {:?})",
            state.queue_error()
        ));
    }

    let root = workspace_root(app)?;
    let parent = root
        .parent()
        .ok_or_else(|| format!("{} has no parent", root.display()))?;
    let park_dst = parent.join("dst").join("park.txt");

    let recovered = jobs(&state)?;
    let unfinished: Vec<_> = recovered
        .iter()
        .filter(|j| !j.state.is_terminal())
        .cloned()
        .collect();
    if unfinished.is_empty() {
        return Err(format!(
            "restart must surface abandoned work; jobs were {recovered:?}"
        ));
    }
    // Parked Ask work reopens as AwaitingDecision; abandoned Queued is the
    // other show-and-wait shape. Either must stay idle without user action.
    if !unfinished
        .iter()
        .any(|j| matches!(j.state, JobState::Queued | JobState::AwaitingDecision))
    {
        return Err(format!(
            "show-and-wait expects Queued or AwaitingDecision, got {unfinished:?}"
        ));
    }

    let before = if park_dst.is_file() {
        Some(
            std::fs::read(&park_dst)
                .map_err(|err| format!("read {}: {err}", park_dst.display()))?,
        )
    } else {
        None
    };

    let deadline = Instant::now() + SHOW_AND_WAIT_WINDOW;
    while Instant::now() < deadline {
        let still = jobs(&state)?;
        if still.iter().any(|j| {
            unfinished.iter().any(|u| u.id == j.id)
                && matches!(
                    j.state,
                    JobState::Running | JobState::Completed | JobState::CompletedWithErrors
                )
        }) {
            return Err(format!(
                "recovered job advanced without ResumeRecovered / ResolveConflict: {still:?}"
            ));
        }
        if let Some(ref expected) = before {
            let now = std::fs::read(&park_dst)
                .map_err(|err| format!("read {}: {err}", park_dst.display()))?;
            if &now != expected {
                return Err(format!(
                    "parked destination changed without a decision: before {expected:?}, now {now:?}"
                ));
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    Ok(acceptance::SHOW_AND_WAIT_OK)
}

fn workspace_root(app: &AppHandle) -> Result<PathBuf, String> {
    // The shell opened with both panes on the CLI root; read it from the
    // workspace snapshot rather than re-parsing argv.
    let state = app.state::<ShellState>();
    let snap = bridge::ask(&state, Query::Workspace).map_err(|err| format!("{err:?}"))?;
    match snap {
        QueryResult::Workspace(ws) => {
            let tab = ws
                .left
                .tabs
                .first()
                .ok_or_else(|| "left pane has no tabs".to_owned())?;
            let path = PathBuf::from(
                tab.path
                    .as_ref()
                    .ok_or_else(|| "queue fixture requires a file route".to_owned())?
                    .as_str(),
            );
            std::fs::canonicalize(&path)
                .map_err(|err| format!("canonicalize {}: {err}", path.display()))
        }
        other => Err(format!("expected Workspace snapshot, got {other:?}")),
    }
}

fn submit_copy(
    state: &ShellState,
    source: &Path,
    destination_dir: &Path,
    conflict: ConflictPolicy,
) -> Result<JobId, String> {
    let source = abs_vpath(source)?;
    let destination = abs_vpath(destination_dir)?;
    let result = bridge::dispatch(
        state,
        Command::SubmitJob {
            submission: JobSubmission::Copy {
                options: Default::default(),
                sources: vec![VPathRepr::from(source)],
                destination: VPathRepr::from(destination),
            },
            conflict,
            error: ErrorPolicy::Continue,
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    match result {
        Some(QueryResult::JobQueued(id)) => Ok(id),
        other => Err(format!(
            "SubmitJob copy must answer JobQueued, got {other:?}"
        )),
    }
}

fn abs_vpath(path: &Path) -> Result<String, String> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|err| format!("canonicalize {}: {err}", path.display()))?;
    let vpath =
        VPath::from_os_path(&canonical).map_err(|err| format!("{}: {err}", canonical.display()))?;
    Ok(vpath.to_string())
}

fn dispatch(state: &ShellState, command: Command) -> Result<Option<QueryResult>, String> {
    bridge::dispatch(state, command).map_err(|err| format!("{err:?}"))
}

fn jobs(state: &ShellState) -> Result<Vec<quickthorn_api::JobInfo>, String> {
    match bridge::ask(state, Query::Jobs).map_err(|err| format!("{err:?}"))? {
        QueryResult::Jobs(jobs) => Ok(jobs),
        other => Err(format!("expected Jobs, got {other:?}")),
    }
}

fn wait_job(
    state: &ShellState,
    id: JobId,
    mut pred: impl FnMut(JobState) -> bool,
) -> Result<quickthorn_api::JobInfo, String> {
    let deadline = Instant::now() + SETTLE_DEADLINE;
    while Instant::now() < deadline {
        let info =
            match bridge::ask(state, Query::Job { job: id }).map_err(|err| format!("{err:?}"))? {
                QueryResult::Job(Some(info)) => info,
                QueryResult::Job(None) => {
                    return Err(format!("job {id} vanished"));
                }
                other => return Err(format!("expected Job, got {other:?}")),
            };
        if pred(info.state) {
            return Ok(info);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(format!("job {id} never satisfied the wait predicate"))
}
