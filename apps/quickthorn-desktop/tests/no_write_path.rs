//! File and job commands reach the attached engine (task 3.3).
//!
//! Phase 3A-ii registered `file.*` and bound the Total Commander chords.
//! This file used to prove the desktop bridge *refused* them. With the
//! engine attached and `refuse_writes` gone, it now proves the positive
//! contract: a file command submits a real job through the shell's command
//! path.
//!
//! `F8` and `Delete` resolve to `file.trash` (recoverable OS trash). To a
//! TC user they mean *delete to the recycle bin* — never permanent delete,
//! which stays on `Shift+Delete` only.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::time::{Duration, Instant};

use quickthorn_api::{ChordResolution, Command, JobState, Query, QueryResult};
use quickthorn_desktop::ShellState;
use tempfile::TempDir;

use crate::support;

fn shell_with_queue() -> (support::IsolatedShell, TempDir, TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("subdir")).expect("mkdir");
    std::fs::write(dir.path().join("subdir").join("nested.txt"), b"nested").expect("write");
    std::fs::write(dir.path().join("a.txt"), b"alpha").expect("write");
    std::fs::write(dir.path().join("b.txt"), b"beta").expect("write");
    let queue = tempfile::tempdir().expect("queue");
    let state = support::open_isolated_with_queue(dir.path(), queue.path());
    (state, dir, queue)
}

fn resolve(state: &ShellState, chord: &str) -> ChordResolution {
    let result = state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(
            Some(ws),
            reg,
            km,
            Query::ResolveChord {
                sequence: vec![chord.to_owned()],
            },
        )
    });
    match result {
        Ok(QueryResult::ChordResolution(resolution)) => resolution,
        Err(_) => ChordResolution::Unbound,
        Ok(other) => panic!("expected a chord resolution, got {other:?}"),
    }
}

/// Drive one command the way `bridge::dispatch_command` drives it.
fn dispatch(
    state: &ShellState,
    command: Command,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    state.with_workspace_mut(command, |workspace, registry, command| {
        quickthorn_core::handle_command(workspace, registry, command)
    })
}

fn jobs(state: &ShellState) -> Vec<quickthorn_api::JobInfo> {
    match state.with_workspace(|ws, reg, km| {
        quickthorn_core::handle_query(Some(ws), reg, km, Query::Jobs).expect("Jobs")
    }) {
        QueryResult::Jobs(jobs) => jobs,
        other => panic!("expected Jobs, got {other:?}"),
    }
}

fn wait_job_terminal(state: &ShellState, id: quickthorn_api::JobId) -> quickthorn_api::JobInfo {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let info = match state.with_workspace(|ws, reg, km| {
            quickthorn_core::handle_query(Some(ws), reg, km, Query::Job { job: id }).expect("Job")
        }) {
            QueryResult::Job(Some(info)) => info,
            QueryResult::Job(None) => panic!("job {id} vanished"),
            other => panic!("expected Job, got {other:?}"),
        };
        if matches!(
            info.state,
            JobState::Completed
                | JobState::CompletedWithErrors
                | JobState::Failed
                | JobState::Cancelled
        ) {
            return info;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("job {id} never reached a terminal state");
}

/// Write chords resolve in core, including F8/Delete → `file.trash`.
#[test]
fn write_chords_including_trash_resolve() {
    let (state, _dir, _queue) = shell_with_queue();

    for chord in ["F8", "Delete"] {
        let ChordResolution::Command { id, .. } = resolve(&state, chord) else {
            panic!("{chord} must resolve to file.trash, got unbound/pending");
        };
        assert_eq!(
            id, "file.trash",
            "{chord} means *delete to the recycle bin* to a TC user — \
             recoverable trash, never permanent"
        );
    }

    for chord in ["F5", "F6", "Shift+F6", "F7", "Shift+F4", "Shift+Delete"] {
        assert!(
            matches!(resolve(&state, chord), ChordResolution::Command { .. }),
            "{chord} must resolve in core now that the engine exists"
        );
    }
}

/// Positive proof: `file.mkdir` through the shell path submits a job and
/// creates the directory when the engine is attached.
#[test]
fn file_mkdir_submits_a_job_when_the_engine_is_attached() {
    let (state, dir, _queue) = shell_with_queue();
    assert!(
        state.writes_available(),
        "fixture must open with an attached engine"
    );

    let before = jobs(&state).len();
    dispatch(
        &state,
        Command::Execute {
            binding_chord: None,
            id: "file.mkdir".to_owned(),
            args: serde_json::json!({ "name": "made-by-shell" }),
        },
    )
    .expect("file.mkdir must reach the engine");

    let after = jobs(&state);
    assert_eq!(
        after.len(),
        before + 1,
        "file.mkdir must submit exactly one job, got {after:?}"
    );
    let id = after.last().expect("new job").id;
    let info = wait_job_terminal(&state, id);
    assert_eq!(
        info.state,
        JobState::Completed,
        "mkdir must complete cleanly, got {info:?}"
    );

    let created = dir.path().join("made-by-shell");
    assert!(
        created.is_dir(),
        "the job must create {} on disk",
        created.display()
    );
}

/// Positive proof: `file.create` through the shell path submits a job and
/// publishes an empty file when the engine is attached.
#[test]
fn file_create_submits_a_job_when_the_engine_is_attached() {
    let (state, dir, _queue) = shell_with_queue();
    assert!(
        state.writes_available(),
        "fixture must open with an attached engine"
    );

    let before = jobs(&state).len();
    dispatch(
        &state,
        Command::Execute {
            binding_chord: None,
            id: "file.create".to_owned(),
            args: serde_json::json!({ "name": "made-by-shell.txt" }),
        },
    )
    .expect("file.create must reach the engine");

    let after = jobs(&state);
    assert_eq!(
        after.len(),
        before + 1,
        "file.create must submit exactly one job, got {after:?}"
    );
    let id = after.last().expect("new job").id;
    let info = wait_job_terminal(&state, id);
    assert_eq!(
        info.state,
        JobState::Completed,
        "create-file must complete cleanly, got {info:?}"
    );

    let created = dir.path().join("made-by-shell.txt");
    assert!(
        created.is_file(),
        "the job must create {} on disk",
        created.display()
    );
    assert_eq!(
        std::fs::read(&created).expect("read created file"),
        Vec::<u8>::new(),
        "create must publish zero bytes"
    );
}

/// `SubmitJob` is the engine's front door without a registry id — it must
/// also reach the attached engine (formerly refused only by the bridge).
#[test]
fn submit_job_queues_when_the_engine_is_attached() {
    let (state, dir, _queue) = shell_with_queue();

    let target = dir.path().join("from-submit-job");
    let vpath = quickthorn_vfs::VPath::from_os_path(&target).expect("vpath");
    let wire = serde_json::json!({
        "SubmitJob": {
            "submission": { "Mkdir": { "path": vpath.to_string() } },
            "conflict": "Fail"
        }
    });
    let command: Command = serde_json::from_value(wire).expect("SubmitJob wire must deserialise");

    let result = dispatch(&state, command).expect("SubmitJob must reach the engine");
    let Some(QueryResult::JobQueued(id)) = result else {
        panic!("SubmitJob must answer JobQueued, got {result:?}");
    };
    let info = wait_job_terminal(&state, id);
    assert_eq!(info.state, JobState::Completed);
    assert!(
        target.is_dir(),
        "SubmitJob mkdir must create {}",
        target.display()
    );
}

/// F7 resolves to `file.mkdir` and that path is live — not structurally refused.
#[test]
fn f7_chord_reaches_the_engine_via_resolved_command() {
    let (state, dir, _queue) = shell_with_queue();

    let ChordResolution::Command { id, .. } = resolve(&state, "F7") else {
        panic!("F7 must resolve to file.mkdir");
    };
    assert_eq!(id, "file.mkdir");

    dispatch(
        &state,
        Command::Execute {
            binding_chord: None,
            id,
            args: serde_json::json!({ "name": "from-f7" }),
        },
    )
    .expect("resolved F7 command must dispatch");

    let created = dir.path().join("from-f7");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if created.is_dir() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!(
        "{} was never created — F7 did not reach the engine",
        created.display()
    );
}

/// Shift+F4 resolves to `file.create` and that path is live — not structurally refused.
#[test]
fn shift_f4_chord_reaches_the_engine_via_resolved_command() {
    let (state, dir, _queue) = shell_with_queue();

    let ChordResolution::Command { id, .. } = resolve(&state, "Shift+F4") else {
        panic!("Shift+F4 must resolve to file.create");
    };
    assert_eq!(id, "file.create");

    dispatch(
        &state,
        Command::Execute {
            binding_chord: None,
            id,
            args: serde_json::json!({ "name": "from-shift-f4.txt" }),
        },
    )
    .expect("resolved Shift+F4 command must dispatch");

    let created = dir.path().join("from-shift-f4.txt");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if created.is_file() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!(
        "{} was never created — Shift+F4 did not reach the engine",
        created.display()
    );
}

/// Sanity: the shell still opens a real tree (fixture shape for the proofs above).
#[test]
fn fixture_tree_is_present_under_the_shell_root() {
    let (_state, dir, _queue) = shell_with_queue();
    assert!(Path::new(&dir.path().join("a.txt")).is_file());
    assert!(dir.path().join("subdir").join("nested.txt").is_file());
}
