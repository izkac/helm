//! copy-engine-throughput task 8.1: the engine every app builds runs
//! local-to-local copies in parallel batches.
//!
//! `quickthorn-cli`'s `open_engine`, `quickthorn-tui`'s and `quickthorn-desktop`'s
//! `attach_queue_engine` all build the engine the same way: a durable
//! [`quickthorn_ops::Journal`], the provider [`Workspace::vfs_provider`] hands out
//! (the `MountedProvider` over the workspace's mount table), and the
//! provider's undo identity when it has one. This test assembles exactly that
//! over [`MountTable::platform_local`] — the table the apps mount — and drives
//! a `file.copy` of a real temp tree through `handle_command`. If any link in
//! that chain resolved the width to one, the engine would run every item
//! serially and never journal a `StartedBatch`.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Command, JobInfo, JobState, PaneSide, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};

/// Comfortably more than one batch's worth of eligible items at any width
/// the local provider reports, so batching has room to show.
const FILES: usize = 72;

fn vpath(path: &Path) -> VPath {
    VPath::from_os_path(path).expect("a temp path must map to a VPath")
}

fn content(index: usize) -> Vec<u8> {
    // Distinct content and sizes per file, so a misplaced or truncated copy
    // cannot pass the byte comparison.
    format!("file {index}\n")
        .repeat(1 + index % 17)
        .into_bytes()
}

/// The engine exactly as the apps build it (see `open_engine` in
/// `apps/quickthorn-cli/src/lib.rs`).
fn attach_engine_like_the_apps(workspace: &mut Workspace, queue: &Path) {
    let journal =
        quickthorn_ops::Journal::open(queue.join("queue.jsonl")).expect("the journal must open");
    let provider = workspace.vfs_provider();
    let identity = provider.stable_undo_identity();
    let sink = workspace.job_event_sink();
    let engine = match identity {
        Some(identity) => quickthorn_ops::Engine::open_with_provider_identity(
            provider,
            quickthorn_ops::ProviderIdentity::new(identity),
            journal,
            sink,
        ),
        None => quickthorn_ops::Engine::open(provider, journal, sink),
    }
    .expect("the engine must open");
    workspace.attach_engine(Arc::new(engine));
}

struct Panel {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
}

impl Panel {
    fn ask(&mut self, query: Query) -> QueryResult {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
            .expect("query must answer")
    }

    fn exec(&mut self, id: &str, args: Value) {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args,
            },
        )
        .unwrap_or_else(|err| panic!("`{id}` must dispatch: {err:?}"));
    }

    fn rows(&mut self, pane: PaneSide) -> (Vec<String>, bool) {
        let tab = match self.ask(Query::Workspace) {
            QueryResult::Workspace(snapshot) => match pane {
                PaneSide::Left => snapshot.left.active_tab,
                PaneSide::Right => snapshot.right.active_tab,
            },
            other => panic!("expected QueryResult::Workspace, got {other:?}"),
        };
        match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: u32::MAX,
        }) {
            QueryResult::Window(window) => (
                window.rows.into_iter().map(|row| row.name).collect(),
                window.complete,
            ),
            other => panic!("expected QueryResult::Window, got {other:?}"),
        }
    }

    fn jobs(&mut self) -> Vec<JobInfo> {
        match self.ask(Query::Jobs) {
            QueryResult::Jobs(jobs) => jobs,
            other => panic!("expected QueryResult::Jobs, got {other:?}"),
        }
    }
}

fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn file_copy_between_local_dirs_runs_batches_on_the_engine_the_apps_build() {
    let dir = tempfile::tempdir().expect("tempdir");
    let left = dir.path().join("left");
    let tree = left.join("tree");
    let right = dir.path().join("right");
    let queue = dir.path().join("queue");
    for path in [&tree, &right, &queue] {
        std::fs::create_dir_all(path).expect("fixture dir");
    }
    for index in 0..FILES {
        std::fs::write(tree.join(format!("f{index:03}.bin")), content(index)).expect("seed file");
    }

    let mut ws = Workspace::new(MountTable::platform_local(), vpath(&left), vpath(&right))
        .expect("workspace must open over the platform mounts");
    attach_engine_like_the_apps(&mut ws, &queue);
    let mut panel = Panel {
        ws,
        registry: build_registry().expect("registry must build"),
        keymap: default_keymap().expect("shipped default keymap must load"),
    };
    until("both panes to finish enumerating", || {
        panel.rows(PaneSide::Left).1 && panel.rows(PaneSide::Right).1
    });
    let (names, _) = panel.rows(PaneSide::Left);
    let index = names
        .iter()
        .position(|name| name == "tree")
        .expect("`tree` must be listed in the left pane");
    panel.exec("cursor.to", json!({ "index": index }));
    panel.exec("file.copy", Value::Null);

    until("the copy job to settle", || {
        let jobs = panel.jobs();
        !jobs.is_empty()
            && jobs.iter().all(|job| {
                job.state.is_terminal()
                    || job.state == JobState::Paused
                    || job.state == JobState::AwaitingDecision
            })
    });
    let jobs = panel.jobs();
    assert_eq!(
        jobs.len(),
        1,
        "file.copy must queue exactly one job: {jobs:?}"
    );
    assert_eq!(
        jobs[0].state,
        JobState::Completed,
        "the copy must complete: {jobs:?}"
    );

    let copied = right.join("tree");
    for index in 0..FILES {
        let path = copied.join(format!("f{index:03}.bin"));
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|err| panic!("{} must exist after the copy: {err}", path.display()));
        assert_eq!(bytes, content(index), "{} content differs", path.display());
    }
    let landed = std::fs::read_dir(&copied).expect("copied dir").count();
    assert_eq!(landed, FILES, "exactly the source files must land");

    let journal = std::fs::read_to_string(queue.join("queue.jsonl")).expect("journal text");
    assert!(
        journal.contains("\"StartedBatch\""),
        "a local-to-local copy of {FILES} small files through the apps' engine \
         must run at least one parallel batch; the journal has no StartedBatch, \
         so the width resolved to one somewhere between the mount table and the \
         engine"
    );
}
