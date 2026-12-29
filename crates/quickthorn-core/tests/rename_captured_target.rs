//! `file.rename` as a captured, validated edit intent.
//!
//! `file_commands.rs`'s `rename_uses_the_cursor_entry_not_the_selection`
//! already pins the *omitted-identity* meaning: a bare `{"name": …}` renames
//! the cursor entry however many other entries are marked. This file covers
//! the additive half — an explicit row identity (`index`/`generation`/
//! `source_id`/`pane`/`tab`, the same convention `file.activate` established)
//! captured when the editor opened, validated again at dispatch time.
//!
//! The fixtures always make the captured target differ from the cursor, so a
//! handler that quietly reached for `ws.cursor_path()` cannot pass by
//! accident: the renamed name and the untouched name are asserted as a set.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, JobInfo, JobState, PaneSide, Query, QueryResult, WindowResult,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{ListOptions, MountTable, VPath, VfsProvider};
use serde_json::{json, Value};

const LEFT: &str = "/left";
const RIGHT: &str = "/right";

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// Four rows so cursor and captured target can be made to disagree, and one of
/// them is a directory so the "unchanged name" case has a non-file arm too.
fn tree() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .dir(LEFT)
            .dir(RIGHT)
            .file_with_content("/left/alpha.txt", b"alpha".to_vec())
            .file_with_content("/left/beta.txt", b"beta".to_vec())
            .file_with_content("/left/gamma.log", b"gamma".to_vec())
            .dir("/left/nested")
            .build(),
    )
}

struct Panel {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    vfs: Arc<FakeVfs>,
}

impl Panel {
    fn open() -> Self {
        let vfs = tree();
        let provider = Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::clone(&provider));

        let mut ws = Workspace::new(table, vp(LEFT), vp(RIGHT)).expect("workspace must open");
        let engine = quickthorn_ops::Engine::new(provider, ws.job_event_sink());
        ws.attach_engine(Arc::new(engine));

        let mut panel = Self {
            ws,
            registry: build_registry().expect("registry must build"),
            keymap: default_keymap().expect("shipped default keymap must load"),
            vfs,
        };
        panel.wait_listed();
        panel
    }

    fn wait_listed(&mut self) {
        until("both panes to finish enumerating", || {
            self.window(PaneSide::Left).complete && self.window(PaneSide::Right).complete
        });
    }

    fn ask(&mut self, query: Query) -> QueryResult {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
            .expect("query must answer")
    }

    fn exec(&mut self, id: &str, args: Value) -> Result<(), ApiError> {
        self.exec_outcome(id, args).map(|_| ())
    }

    /// The same dispatch, answering what `Command::Execute` answered — the
    /// `Option<QueryResult>` a frontend reads to learn whether a job was
    /// queued and which one it was.
    fn exec_outcome(&mut self, id: &str, args: Value) -> Result<Option<QueryResult>, ApiError> {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args,
            },
        )
    }

    fn window(&mut self, pane: PaneSide) -> WindowResult {
        let tab = self.tab(pane);
        match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: u32::MAX,
        }) {
            QueryResult::Window(window) => window,
            other => panic!("expected QueryResult::Window, got {other:?}"),
        }
    }

    fn tab(&mut self, pane: PaneSide) -> quickthorn_api::TabId {
        match self.ask(Query::Workspace) {
            QueryResult::Workspace(snapshot) => match pane {
                PaneSide::Left => snapshot.left.active_tab,
                PaneSide::Right => snapshot.right.active_tab,
            },
            other => panic!("expected QueryResult::Workspace, got {other:?}"),
        }
    }

    fn index_of(&mut self, name: &str) -> u64 {
        self.window(PaneSide::Left)
            .rows
            .iter()
            .position(|row| row.name == name)
            .unwrap_or_else(|| panic!("`{name}` must be visible")) as u64
    }

    /// Cursor onto `name`, by the index the *view* reports.
    fn focus(&mut self, name: &str) {
        let index = self.index_of(name);
        self.exec("cursor.to", json!({ "index": index }))
            .expect("cursor.to must succeed");
    }

    fn jobs(&mut self) -> Vec<JobInfo> {
        match self.ask(Query::Jobs) {
            QueryResult::Jobs(jobs) => jobs,
            other => panic!("expected QueryResult::Jobs, got {other:?}"),
        }
    }

    fn settle(&mut self) -> Vec<JobInfo> {
        until("every queued job to stop moving on its own", || {
            self.jobs()
                .iter()
                .all(|info| info.state.is_terminal() || info.state == JobState::AwaitingDecision)
        });
        self.jobs()
    }

    /// Names directly under `dir`, as a sorted vector.
    fn names(&self, dir: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .vfs
            .list(&vp(dir), ListOptions::default())
            .expect("list")
            .map(|entry| entry.expect("entry").name.display())
            .collect();
        names.sort();
        names
    }

    fn read(&self, path: &str) -> Vec<u8> {
        self.vfs
            .read(&vp(path))
            .expect("read must open")
            .read_to_end()
            .expect("read must drain")
    }

    /// The row identity a frontend would capture when the editor opens.
    fn identity(&mut self, name: &str) -> Value {
        let window = self.window(PaneSide::Left);
        let index = window
            .rows
            .iter()
            .position(|row| row.name == name)
            .unwrap_or_else(|| panic!("`{name}` must be visible")) as u64;
        let tab = self.tab(PaneSide::Left);
        json!({
            "index": index,
            "generation": window.generation,
            "source_id": window.source_id,
            "pane": "left",
            "tab": tab,
        })
    }
}

fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A captured target beats the cursor — the bug this whole task exists to
/// prevent.
///
/// The fixture makes every candidate distinct: the cursor is on `alpha.txt`,
/// the captured row is `beta.txt`, and the marks deliberately sit on the two
/// rows the rename must NOT touch — a handler that used `ws.cursor_path()`
/// would rename `alpha.txt`, which the final directory listing catches.
#[test]
fn captured_target_wins_over_the_cursor_and_keeps_marks() {
    let mut panel = Panel::open();
    let alpha = panel.index_of("alpha.txt");
    let gamma = panel.index_of("gamma.log");
    let captured = panel.index_of("beta.txt");
    // Mark the two rows the rename must NOT touch, one at a time and by the
    // view's own index — the marks are entirely unrelated to the captured
    // target, so "the rename left them alone" is a real assertion (a mark on
    // the renamed entry is legitimately cleared when that entry leaves the
    // listing, which would have made the check vacuous).
    for index in [alpha, gamma] {
        panel
            .exec("select.toggle_at", json!({ "index": index }))
            .expect("mark an unrelated row");
    }
    panel.focus("alpha.txt");
    let before_cursor = panel.window(PaneSide::Left).cursor_index;
    let before_selected = panel
        .window(PaneSide::Left)
        .rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.name.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        before_selected,
        vec!["alpha.txt".to_owned(), "gamma.log".to_owned()],
        "fixture: the unrelated marks must be distinguishable from the captured row"
    );
    assert!(
        !panel.window(PaneSide::Left).rows[captured as usize].selected,
        "fixture: the captured row itself must not be marked"
    );

    let mut args = panel.identity("beta.txt");
    args["name"] = Value::from("beta.renamed");
    panel
        .exec("file.rename", args)
        .expect("file.rename must dispatch for a captured row");

    let jobs = panel.settle();
    assert_eq!(jobs.len(), 1, "exactly one rename job, got {jobs:?}");
    assert_eq!(jobs[0].state, JobState::Completed, "{jobs:?}");

    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.txt", "beta.renamed", "gamma.log", "nested"],
        "the CAPTURED row was renamed, not the cursor row"
    );
    assert_eq!(
        panel.read("/left/beta.renamed"),
        b"beta",
        "it is the same file under a new name"
    );
    assert_eq!(
        panel.read("/left/alpha.txt"),
        b"alpha",
        "the cursor row must be untouched"
    );

    let after = panel.window(PaneSide::Left);
    assert_eq!(
        after.cursor_index, before_cursor,
        "renaming a non-cursor row must not move the cursor"
    );
    assert_eq!(
        after
            .rows
            .iter()
            .filter(|row| row.selected)
            .map(|row| row.name.clone())
            .collect::<Vec<_>>(),
        before_selected,
        "marks are independent of the captured rename target"
    );
}

/// The compatibility guarantee: `file.rename {"name": …}` with no identity
/// still renames whatever the cursor is on — what CLI, TUI and the shipped
/// Shift+F6 chord send.
#[test]
fn omitted_identity_still_renames_the_cursor_row() {
    let mut panel = Panel::open();
    let alpha = panel.index_of("alpha.txt");
    panel
        .exec("select.toggle_at", json!({ "index": alpha }))
        .expect("mark an unrelated row");
    panel.focus("gamma.log");

    panel
        .exec("file.rename", json!({ "name": "gamma.renamed" }))
        .expect("file.rename must dispatch");

    let jobs = panel.settle();
    assert_eq!(jobs.len(), 1, "exactly one rename job, got {jobs:?}");
    assert_eq!(jobs[0].state, JobState::Completed, "{jobs:?}");
    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.txt", "beta.txt", "gamma.renamed", "nested"],
        "the cursor row was renamed; the marked unrelated row kept its name"
    );
}

/// A generation from a superseded listing refuses with a typed error and
/// writes nothing at all.
#[test]
fn stale_generation_refuses_without_writing() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");
    let stale = panel.identity("beta.txt");
    // Supersede the listing the identity was captured from.
    panel.exec("nav.refresh", Value::Null).expect("refresh");
    panel.wait_listed();

    let mut args = stale;
    args["name"] = Value::from("beta.stale");
    let err = panel
        .exec("file.rename", args)
        .expect_err("a stale generation must refuse");

    assert!(
        matches!(
            err.kind,
            ApiErrorKind::CursorGenerationMismatch { .. } | ApiErrorKind::ContextScopeStale
        ),
        "stale identity must be a typed refusal, got {:?}",
        err.kind
    );
    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.txt", "beta.txt", "gamma.log", "nested"],
        "a refused rename writes nothing"
    );
    assert!(panel.settle().is_empty(), "a refused rename queues no job");
}

/// `source_id` from another listing refuses the same way.
#[test]
fn foreign_source_id_refuses_without_writing() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");
    let mut args = panel.identity("beta.txt");
    let real = args["source_id"].as_u64().expect("source_id");
    args["source_id"] = Value::from(real + 1);
    args["name"] = Value::from("beta.foreign");

    let err = panel
        .exec("file.rename", args)
        .expect_err("a foreign source_id must refuse");

    assert_eq!(
        err.kind,
        ApiErrorKind::ContextScopeStale,
        "a foreign source_id is a stale context scope"
    );
    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.txt", "beta.txt", "gamma.log", "nested"],
        "a refused rename writes nothing"
    );
    assert!(panel.settle().is_empty(), "a refused rename queues no job");
}

/// A `pane` that is not the active pane refuses rather than mistaking the
/// other column's cursor for the captured row.
#[test]
fn foreign_pane_refuses_without_writing() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");
    let mut args = panel.identity("beta.txt");
    args["pane"] = Value::from("right");
    args["name"] = Value::from("beta.other_pane");

    let err = panel
        .exec("file.rename", args)
        .expect_err("a foreign pane must refuse");

    assert_eq!(err.kind, ApiErrorKind::ContextScopeStale);
    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.txt", "beta.txt", "gamma.log", "nested"],
        "a refused rename writes nothing"
    );
}

/// Renaming to the name it already has submits no job — there is nothing to
/// do, and a queued no-op job would be a visible lie in the queue.
#[test]
fn unchanged_name_queues_no_job() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");

    panel
        .exec("file.rename", json!({ "name": "alpha.txt" }))
        .expect("an unchanged name is not an error");

    assert!(
        panel.settle().is_empty(),
        "an unchanged name must queue no job"
    );
    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.txt", "beta.txt", "gamma.log", "nested"],
        "an unchanged name writes nothing"
    );
}

/// An unchanged name through the captured path too — the identity is
/// validated, then the content comparison closes the editor.
#[test]
fn unchanged_name_with_captured_identity_queues_no_job() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");
    let mut args = panel.identity("beta.txt");
    args["name"] = Value::from("beta.txt");

    panel
        .exec("file.rename", args)
        .expect("an unchanged captured name is not an error");

    assert!(
        panel.settle().is_empty(),
        "an unchanged name must queue no job"
    );
    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.txt", "beta.txt", "gamma.log", "nested"],
        "an unchanged name writes nothing"
    );
}

/// Every invalid basename refuses with a typed error, before any job exists.
///
/// `.` and `..` are not "a name with dots" — they are the directory itself
/// and its parent, and treating either as a rename target would move the
/// file out of its own listing.
#[test]
fn invalid_basenames_refuse_without_writing() {
    for bad in ["", "   ", "two/words.txt", "/", ".", "..", "./x", "a/../b"] {
        let mut panel = Panel::open();
        panel.focus("alpha.txt");
        let err = panel
            .exec("file.rename", json!({ "name": bad }))
            .expect_err(&format!("`{bad}` must refuse"));
        assert_eq!(
            err.kind,
            ApiErrorKind::InvalidPath,
            "`{bad}` must be a typed invalid-name refusal, got {:?}",
            err.kind
        );
        assert!(
            panel.settle().is_empty(),
            "`{bad}` must refuse before any job is created"
        );
        assert_eq!(
            panel.names(LEFT),
            vec!["alpha.txt", "beta.txt", "gamma.log", "nested"],
            "`{bad}` must write nothing"
        );
    }
}

/// An invalid captured basename refuses the same way.
#[test]
fn invalid_captured_basename_refuses_without_writing() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");
    let mut args = panel.identity("beta.txt");
    args["name"] = Value::from("..");

    let err = panel
        .exec("file.rename", args)
        .expect_err("`..` must refuse");

    assert_eq!(err.kind, ApiErrorKind::InvalidPath);
    assert!(panel.settle().is_empty());
    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.txt", "beta.txt", "gamma.log", "nested"]
    );
}

/// A name already present in the destination directory does not overwrite it.
///
/// The engine's Ask policy parks the job rather than deciding, which the
/// existing `quickthorn-ops/tests/conflicts.rs` sweep already proves for every
/// request shape; what this test adds is that `file.rename` still routes
/// through it instead of gaining a new mutation path.
#[test]
fn a_colliding_destination_never_overwrites() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");

    panel
        .exec("file.rename", json!({ "name": "beta.txt" }))
        .expect("a colliding rename dispatches");

    let jobs = panel.settle();
    assert_eq!(jobs.len(), 1, "one rename job, got {jobs:?}");
    assert_eq!(
        jobs[0].state,
        JobState::AwaitingDecision,
        "the existing Ask policy parks a collision; a Completed job here \
         would mean it silently overwrote"
    );
    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.txt", "beta.txt", "gamma.log", "nested"],
        "nothing was written"
    );
    assert_eq!(
        panel.read("/left/beta.txt"),
        b"beta",
        "the occupant is untouched"
    );
    assert_eq!(
        panel.read("/left/alpha.txt"),
        b"alpha",
        "the source is untouched"
    );
}

/// A malformed argument object still refuses through the registry's
/// deserialization, naming the command — the generic probe in
/// `file_commands.rs` relies on that shape for every probeable `file.*` id.
#[test]
fn malformed_args_refuse_as_invalid_arguments() {
    let mut panel = Panel::open();
    let err = panel
        .exec("file.rename", json!({ "name": 42 }))
        .expect_err("a non-string name must refuse");
    assert_eq!(err.kind, ApiErrorKind::InvalidArguments);
    assert_eq!(err.target.as_deref(), Some("file.rename"));
}

/// A missing `name` is an argument error, not an empty name — the shape
/// `quickthorn-core/tests/file_commands.rs`'s generic `file.*` probe depends on
/// (`dispatch_with_registered_args` probes with `null` first and only then
/// re-dispatches with `{"name": …}`). A *present but unusable* name is the
/// handler's typed refusal instead.
#[test]
fn missing_name_is_an_argument_error() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");

    for args in [Value::Null, json!({}), json!({ "index": 0 })] {
        let err = panel
            .exec("file.rename", args.clone())
            .expect_err("a missing name must refuse");
        assert_eq!(
            err.kind,
            ApiErrorKind::InvalidArguments,
            "{args} must be refused as a malformed argument, not absorbed"
        );
    }

    assert!(
        panel.settle().is_empty(),
        "no argument shape may queue a rename job"
    );
}

/// `Command::Execute "file.rename"` names the job it queued.
///
/// The shell's inline editor submits through this gateway and can only follow
/// its rename to a terminal outcome if core answers with the id — a frontend
/// that cannot learn the id would hold a draft in `submitting` with nothing to
/// wait for, which is exactly the invisible blocker this pins shut. The id is
/// checked against the queue rather than merely "some number", and the rename
/// itself is checked to have landed, so an `Ok(Some(_))` carrying the wrong
/// job or no work at all cannot pass.
#[test]
fn rename_names_the_job_it_queued() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");

    let outcome = panel
        .exec_outcome("file.rename", json!({ "name": "alpha.renamed" }))
        .expect("file.rename must dispatch");

    let Some(QueryResult::JobQueued(job)) = outcome else {
        panic!("file.rename must name the job it queued, got {outcome:?}");
    };

    let jobs = panel.settle();
    assert_eq!(jobs.len(), 1, "exactly one rename job, got {jobs:?}");
    assert_eq!(
        jobs[0].id, job,
        "the answered id must be the queued rename's own job, not another one"
    );
    assert_eq!(jobs[0].state, JobState::Completed, "{jobs:?}");
    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.renamed", "beta.txt", "gamma.log", "nested"],
        "the answered job really was the rename"
    );
}

/// `Command::Execute "file.rename"` answers `Ok(None)` for the one submission
/// that queues nothing: the destination name is the source's own name.
///
/// This is the other half of the frontend contract above. A shell reads
/// "no job" as a terminal outcome (the spec's "Unchanged names SHALL close
/// without a job"), so an unchanged name must not start answering with a job
/// id — and, just as importantly, a real rename must not start answering
/// `None` again.
#[test]
fn an_unchanged_name_answers_without_a_job() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");

    let outcome = panel
        .exec_outcome("file.rename", json!({ "name": "alpha.txt" }))
        .expect("an unchanged name is not an error");

    assert!(
        outcome.is_none(),
        "an unchanged name queues nothing, so there is no job to name; got {outcome:?}"
    );
    assert!(
        panel.settle().is_empty(),
        "an unchanged name must queue no job"
    );
    assert_eq!(
        panel.names(LEFT),
        vec!["alpha.txt", "beta.txt", "gamma.log", "nested"],
        "an unchanged name writes nothing"
    );
}

/// UX-08 regression: Shift+F4 creates a sibling, Shift+F6 opens the inline
/// rename on `beta.txt`, then the sibling's watch arrival lands. The arrival
/// sorts before `beta.txt`, so it shifts the captured index and bumps the
/// listing generation — but `beta.txt` itself is unchanged, so the captured
/// object token must still validate (at its new index) and the rename
/// submitted with the pre-arrival identity must rename `beta.txt`, not
/// refuse as stale or touch the row that slid into the old index.
#[test]
fn a_sibling_arrival_keeps_the_captured_rename_target_valid() {
    let mut panel = Panel::open();
    panel.focus("alpha.txt");
    let before = panel.window(PaneSide::Left);
    let index = panel.index_of("beta.txt");
    let token = before.rows[index as usize]
        .entry_token
        .clone()
        .expect("listing rows carry an object token");
    let tab = panel.tab(PaneSide::Left);
    let captured = json!({
        "index": index,
        "generation": before.generation,
        "source_id": before.source_id,
        "pane": "left",
        "tab": tab,
        "entry_token": token,
    });

    // The sibling arrives through the provider's watch, as a create does.
    let mut handle = panel
        .vfs
        .write(
            &vp("/left/aardvark.txt"),
            quickthorn_vfs::WriteOptions::default(),
        )
        .expect("create sibling");
    handle.write_all(b"new").expect("sibling bytes");
    handle.finish().expect("publish sibling");
    panel
        .vfs
        .watch_script(&vp(LEFT))
        .emit(quickthorn_vfs::WatchEvent {
            path: vp("/left/aardvark.txt"),
            kind: quickthorn_vfs::WatchEventKind::Created,
        });
    until("the sibling arrival to land in the left listing", || {
        panel
            .window(PaneSide::Left)
            .rows
            .iter()
            .any(|row| row.name == "aardvark.txt")
    });
    let moved_to = panel.index_of("beta.txt");
    assert_eq!(
        moved_to,
        index + 1,
        "the arrival shifted beta.txt down one row"
    );

    let answer = panel.ask(Query::RenameTargetValidate {
        tab,
        index,
        generation: before.generation,
        source_id: before.source_id,
        entry_token: token.clone(),
    });
    let QueryResult::RenameTarget(identity) = answer else {
        panic!("expected RenameTarget, got {answer:?}");
    };
    assert!(
        identity.same_object,
        "unchanged row must stay valid: {identity:?}"
    );
    assert_eq!(
        identity.index, moved_to,
        "the answer names the row's new index"
    );
    assert_eq!(identity.name, "beta.txt");
    assert_eq!(identity.entry_token, token);

    let mut args = captured;
    args["name"] = Value::from("beta.renamed");
    panel
        .exec("file.rename", args)
        .expect("the captured target is still the same object");
    panel.settle();
    assert_eq!(
        panel.names(LEFT),
        vec![
            "aardvark.txt",
            "alpha.txt",
            "beta.renamed",
            "gamma.log",
            "nested"
        ],
        "the captured row was renamed; the row that slid into its index was not"
    );
}
