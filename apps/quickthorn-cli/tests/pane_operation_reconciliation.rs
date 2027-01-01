//! Product-loop coverage for the pane state this change adds: pending-cut
//! rows, Restore-previous-selection availability, and the bounded outcome a
//! completed operation reports (`pane-operation-reconciliation`, tasks 2.4
//! and 3.1).
//!
//! `AGENTS.md` P2 — "if it can't be driven via `quickthorn-cli`, it isn't finished".
//! Everything here goes through the real CLI binary over stdin directives, so
//! each new field has a frontend that reads it, not just a producer.
//!
//! Every expected value is derived from the fixture in code: names come from
//! the files this test writes, and the copied set is the same list the copy
//! directive was built from.
//!
//! # Task 3.1: the whole capability against a real filesystem
//!
//! The second half of this file drives Copy, Move, Delete, Rename and Restore
//! through the same binary against a **real temporary directory with a real
//! `notify` watch**, and asserts what is on disk afterwards — a settled job
//! and a success message are equally true of a copy that landed in the wrong
//! folder. Two things only the real product can show up, and both did:
//!
//! - The rename regression proves the cursor follows the renamed object
//!   without a rescan losing unrelated marks.
//! - Its retained reconciliation report advances from `Waiting` to the rule
//!   that actually settled the cursor landing.
//!
//! Two shapes of harness, because they answer different questions:
//!
//! - [`run`] — one shot, whole script down stdin, assert the transcript. Right
//!   for everything whose evidence is complete the moment the job settles.
//! - [`Session`] — a live process driven directive by directive, so a test can
//!   **poll the panel until the real watch has caught up** before asking the
//!   next question. A job finishes before the watch event carrying its own
//!   removal arrives (`workspace::reconcile`'s "Cursor continuity"), so the
//!   cursor's landing genuinely is not observable at the moment the job ends.
//!   Polling `query window` retries reconciliation while the real watch catches
//!   up; a fixed sleep would race with that observation.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// A root holding `names` plus an empty `dst/` directory to copy into.
fn fixture(names: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (n, name) in names.iter().enumerate() {
        fs::write(dir.path().join(name), vec![b'x'; 16 + n]).expect("fixture file");
    }
    fs::create_dir(dir.path().join("dst")).expect("destination directory");
    crate::folder_news::let_folder_news_pass();
    dir
}

fn run(root: &Path, script: &str) -> Output {
    // Every ambient store pinned inside the fixture: a developer's real
    // saved connections would otherwise be dialled during startup.
    let stores = tempfile::tempdir().expect("store dir");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(stores.path().join("session.toml"))
        .arg("--connections-store")
        .arg(stores.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(stores.path().join("settings.toml"))
        .arg("--hotlist-store")
        .arg(stores.path().join("hotlist.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin must be piped")
        .write_all(script.as_bytes())
        .expect("write script to stdin");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion")
}

/// The VPath the engine takes for a local OS path (`/C/…` on Windows),
/// canonical like the workspace root (`/private/var/…` on macOS).
fn vfs(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(
        &fs::canonicalize(path).expect("fixture path canonicalizes"),
    )
    .expect("fixture path maps into VFS space")
    .display()
}

fn stdout_of(output: &Output) -> String {
    assert!(
        output.status.success(),
        "quickthorn-cli failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

/// Every `<prefix>: …` line in directive order, prefix stripped.
fn records<'a>(stdout: &'a str, prefix: &str) -> Vec<&'a str> {
    let tag = format!("{prefix}: ");
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix(tag.as_str()))
        .collect()
}

fn json(line: &str) -> serde_json::Value {
    serde_json::from_str(line).unwrap_or_else(|e| panic!("{line:?} must be JSON: {e}"))
}

/// Pending-cut is observable from `quickthorn-cli`, is not the selection, and ends
/// when the frontend that owns the OS clipboard reports the offer lost.
#[test]
fn pending_cut_is_observable_and_ends_when_the_offer_is_lost() {
    let names = ["alpha.txt", "beta.txt"];
    let dir = fixture(&names);

    let output = run(
        dir.path(),
        "exec select.pattern {\"pattern\":\"*.txt\"}\n\
         exec file.clipboard_cut\n\
         query pending-cut left\n\
         query selection left\n\
         exec file.clipboard_offer_lost\n\
         query pending-cut left\n\
         query selection left\n",
    );
    let stdout = stdout_of(&output);

    let pending = records(&stdout, "pending-cut");
    let selection = records(&stdout, "selection");
    let expected = names.join(" ");
    assert_eq!(
        pending,
        vec![expected.as_str(), "(none)"],
        "the staged rows are pending until the offer is lost\n{stdout}"
    );
    assert_eq!(
        selection,
        vec![expected.as_str(), expected.as_str()],
        "neither staging nor losing the offer is a selection change\n{stdout}"
    );
    for name in names {
        assert!(
            dir.path().join(name).exists(),
            "a staged Cut moves nothing; {name} must still be here"
        );
    }
}

/// A completed copy clears its source marks, makes Restore previous selection
/// available, and reports a bounded outcome naming the job — all three
/// readable from `quickthorn-cli`, which is what makes them testable at all.
#[test]
fn a_completed_copy_reports_its_outcome_and_offers_a_restore() {
    let names = ["alpha.txt", "beta.txt"];
    let dir = fixture(&names);
    let sources: Vec<String> = names
        .iter()
        .map(|name| vfs(&dir.path().join(name)))
        .collect();
    let destination = vfs(&dir.path().join("dst"));
    let submit = serde_json::json!({
        "SubmitJob": {
            "submission": { "Copy": { "sources": sources, "destination": destination } },
            "conflict": "Fail",
            "error": "Continue",
        }
    });

    let script = format!(
        "exec select.pattern {{\"pattern\":\"*.txt\"}}\n\
         query restore-previous left\n\
         query reconciliation left\n\
         command {submit}\n\
         query window left\n\
         query selection left\n\
         query restore-previous left\n\
         query reconciliation left\n\
         exec select.restore_previous\n\
         query selection left\n"
    );
    let output = run(dir.path(), &script);
    let stdout = stdout_of(&output);

    assert_eq!(
        records(&stdout, "restore-previous"),
        vec!["unavailable", "available"],
        "nothing has been copied yet, and then a completed copy leaves a \
         restorable selection\n{stdout}"
    );

    let reconciliations = records(&stdout, "reconciliation");
    assert_eq!(reconciliations.len(), 2);
    assert_eq!(
        reconciliations[0], "(none)",
        "no operation has completed yet\n{stdout}"
    );
    let report = json(reconciliations[1]);
    assert_eq!(report["outcome"], serde_json::Value::from("Applied"));
    assert_eq!(
        report["succeeded"],
        serde_json::Value::from(names.len() as u64),
        "every copied source is proven succeeded\n{stdout}"
    );
    assert_eq!(report["retained"], serde_json::Value::from(0u64));
    assert_eq!(
        report["cleared"],
        serde_json::Value::from(names.len() as u64)
    );
    assert_eq!(
        report["cursor_outcome"],
        serde_json::Value::from("Unaffected"),
        "a copy leaves its sources where they are, so it owes the cursor no \
         landing — anything else tells the reader a clean copy is unsettled\n{stdout}"
    );
    assert!(
        report["job"].as_u64().is_some_and(|job| job > 0),
        "the report names the job whose outcomes stay discoverable\n{stdout}"
    );

    let selection = records(&stdout, "selection");
    let expected = names.join(" ");
    assert_eq!(
        selection,
        vec!["(none)", expected.as_str()],
        "the copy cleared the marks, and restore put exactly them back\n{stdout}"
    );

    for name in names {
        assert!(
            dir.path().join("dst").join(name).exists(),
            "{name} must really have been copied"
        );
    }
}

/// Task 2.4b, gap 1, from the product loop: a Cut addressed at a row stages
/// THAT row's offer, even though the cursor is on another one — the headless
/// twin of a desktop context-menu Cut on a non-cursor row.
///
/// The row index is read out of the pane's own window first, so nothing here
/// assumes how the fixture happens to sort.
#[test]
fn a_clipboard_cut_addressed_at_a_row_stages_that_row_not_the_cursor() {
    let names = ["alpha.txt", "beta.txt"];
    let dir = fixture(&names);

    // Pass one: learn the view order from the pane itself.
    let listing = stdout_of(&run(dir.path(), "query window left\n"));
    let rows: Vec<&str> = listing
        .lines()
        .filter_map(|line| line.split('\t').next())
        .filter(|name| names.contains(name))
        .collect();
    assert_eq!(
        rows.len(),
        names.len(),
        "the fixture files must all be in view\n{listing}"
    );
    let index_of = |wanted: &str| {
        listing
            .lines()
            .filter_map(|line| line.split('\t').next())
            .position(|name| name == wanted)
            .unwrap_or_else(|| panic!("{wanted} must be in view\n{listing}"))
    };
    let cursor_row = rows[0].to_owned();
    let addressed_row = rows[1].to_owned();
    assert_ne!(cursor_row, addressed_row);
    let cursor_index = index_of(&cursor_row);
    let addressed_index = index_of(&addressed_row);

    // Pass two: the cursor on one row, the Cut addressed at the other.
    let script = format!(
        "exec cursor.to {{\"index\":{cursor_index}}}\n\
         query cursor left\n\
         exec file.clipboard_cut {{\"fallback_index\":{addressed_index}}}\n\
         query pending-cut left\n\
         query selection left\n\
         query cursor left\n"
    );
    let output = run(dir.path(), &script);
    let stdout = stdout_of(&output);

    assert_eq!(
        records(&stdout, "cursor"),
        vec![cursor_row.as_str(), cursor_row.as_str()],
        "the cursor stays where it was; the address is not a cursor move\n{stdout}"
    );
    assert_eq!(
        records(&stdout, "pending-cut"),
        vec![addressed_row.as_str()],
        "the addressed row is the one the offer holds pending\n{stdout}"
    );
    assert_eq!(
        records(&stdout, "selection"),
        vec!["(none)"],
        "addressing a row is not marking it\n{stdout}"
    );
    for name in names {
        assert!(
            dir.path().join(name).exists(),
            "a staged Cut moves nothing; {name} must still be here"
        );
    }
}

// ---------------------------------------------------------------------------
// Task 3.1 — the whole capability, through the binary, against a real disk.
// ---------------------------------------------------------------------------

/// How long a test waits for the real `notify` watch to reach the pane before
/// declaring the product broken rather than slow. Generous on purpose: the
/// watch is debounced and a loaded machine stretches it, and the failure this
/// bounds ("the removal never arrived") is not a timing judgement.
const WATCH_DEADLINE: Duration = Duration::from_secs(30);

/// One live `quickthorn-cli workspace` process, driven directive by directive.
///
/// The one-shot [`run`] harness writes the whole script before reading any of
/// it, which cannot express "keep polling until the watch lands". This can:
/// every method writes exactly the directives it needs and reads exactly the
/// lines they answer with.
struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    /// Held, not read: dropping it deletes the stores this session is pinned
    /// to. Same isolation `run` takes, and for the same reason — a developer's
    /// real `connections.toml` is otherwise dialled during startup.
    _stores: tempfile::TempDir,
}

impl Session {
    fn open(root: &Path) -> Self {
        let stores = tempfile::tempdir().expect("store dir");
        let mut child = quickthorn_cli()
            .arg("workspace")
            .arg("--root")
            .arg(root)
            .arg("--session-store")
            .arg(stores.path().join("session.toml"))
            .arg("--connections-store")
            .arg(stores.path().join("connections.toml"))
            .arg("--settings-store")
            .arg(stores.path().join("settings.toml"))
            .arg("--hotlist-store")
            .arg(stores.path().join("hotlist.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("quickthorn-cli workspace must spawn");
        let stdin = child.stdin.take().expect("stdin must be piped");
        let stdout = BufReader::new(child.stdout.take().expect("stdout must be piped"));
        Self {
            child,
            stdin,
            stdout,
            _stores: stores,
        }
    }

    /// Directives that answer nothing (`exec`, `exec-nowait`).
    fn send(&mut self, script: &str) {
        self.stdin
            .write_all(script.as_bytes())
            .expect("write directives");
        self.stdin.flush().expect("flush directives");
    }

    /// One answer line. On EOF the child has already died, so its stderr is
    /// the only useful thing left to say.
    fn read_line(&mut self) -> String {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).expect("read an answer");
        if read == 0 {
            let mut stderr = String::new();
            if let Some(mut handle) = self.child.stderr.take() {
                let _ = handle.read_to_string(&mut stderr);
            }
            panic!("quickthorn-cli ended the session early; stderr:\n{stderr}");
        }
        line.trim_end().to_owned()
    }

    /// `query <what> left`, with the `<what>: ` tag stripped off the answer.
    fn ask(&mut self, what: &str) -> String {
        self.send(&format!("query {what} left\n"));
        let line = self.read_line();
        let tag = format!("{what}: ");
        line.strip_prefix(tag.as_str())
            .unwrap_or_else(|| panic!("{line:?} must be a `{tag}` answer"))
            .to_owned()
    }

    fn reconciliation(&mut self) -> serde_json::Value {
        let answer = self.ask("reconciliation");
        json(&answer)
    }

    /// One exact addressed API query, answered on one `result: …` line.
    fn query_api(&mut self, query: &str) -> serde_json::Value {
        self.send(&format!("query-api {query}\n"));
        let line = self.read_line();
        json(
            line.strip_prefix("result: ")
                .unwrap_or_else(|| panic!("{line:?} must be a `result: ` answer")),
        )
    }

    /// `command <JSON Command>`, which settles the queue before returning.
    /// The `result: …` line a submission answers with is read back so the
    /// caller can name the job it queued.
    fn command(&mut self, command: &str) -> serde_json::Value {
        self.send(&format!("command {command}\n"));
        let line = self.read_line();
        json(
            line.strip_prefix("result: ")
                .unwrap_or_else(|| panic!("{line:?} must be a `result: ` answer")),
        )
    }

    /// The pane's row names in view order, from ONE real panel poll — which is
    /// also the poll core reconciles completed operations on, so every call
    /// here is a chance for a waiting cursor landing to settle.
    fn rows(&mut self) -> Vec<String> {
        self.send("query window left\n");
        let mut names = Vec::new();
        loop {
            let line = self.read_line();
            if line.starts_with("window: ") {
                return names;
            }
            names.push(line.split('\t').next().unwrap_or(&line).to_owned());
        }
    }

    /// Poll the panel until `settled` accepts the listing.
    fn rows_when(&mut self, settled: impl Fn(&[String]) -> bool) -> Vec<String> {
        let deadline = Instant::now() + WATCH_DEADLINE;
        loop {
            let rows = self.rows();
            if settled(&rows) {
                return rows;
            }
            assert!(
                Instant::now() < deadline,
                "the filesystem watch never reached the pane; last listing: {rows:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Close stdin and require a clean exit — the same status assertion the
    /// one-shot harness makes, paid at the end of the conversation instead.
    fn finish(self) {
        let Session {
            mut child,
            stdin,
            mut stdout,
            _stores,
        } = self;
        drop(stdin);
        let mut trailing = String::new();
        stdout
            .read_to_string(&mut trailing)
            .expect("drain the session's stdout");
        let status = child.wait().expect("quickthorn-cli must exit");
        let mut stderr = String::new();
        if let Some(mut handle) = child.stderr.take() {
            let _ = handle.read_to_string(&mut stderr);
        }
        assert!(
            status.success(),
            "quickthorn-cli failed: {stderr}\ntrailing stdout: {trailing}"
        );
    }
}

#[test]
fn conflict_dialog_live_cli_fences_stale_choice_and_executes_fresh_rename() {
    for stale in [true, false] {
        let names = ["first.txt", "second.txt"];
        let root = fixture(&[]);
        for name in names {
            fs::write(root.path().join(name), format!("new-{name}")).expect("source");
            fs::write(root.path().join("dst").join(name), format!("old-{name}")).expect("target");
        }
        let mut session = Session::open(root.path());
        let submit = serde_json::json!({"SubmitJob": {
            "submission": {"Copy":{"sources":names.iter().map(|n|vfs(&root.path().join(n))).collect::<Vec<_>>(),
                "destination":vfs(&root.path().join("dst"))}}, "conflict":"Ask", "error":"Continue"
        }});
        session.send(&format!("command-nowait {submit}\n"));
        let queued = json(
            session
                .read_line()
                .strip_prefix("result: ")
                .expect("queued result"),
        );
        let id = queued["JobQueued"].as_u64().expect("job id");
        let query = format!("{{\"Job\":{{\"job\":{id}}}}}");
        let deadline = Instant::now() + WATCH_DEADLINE;
        let first = loop {
            let job = session.query_api(&query)["Job"].clone();
            if job["state"] == "AwaitingDecision" {
                break job;
            }
            assert!(Instant::now() < deadline, "first park: {job}");
            std::thread::yield_now();
        };
        let generation = first["generation"].as_u64().expect("observed generation");
        assert_eq!(first["id"], id);
        if stale {
            let legacy = serde_json::json!({"ResolveConflict":{"job":id,"decision":"Skip"}});
            session.send(&format!("command-nowait {legacy}\n"));
            let second = loop {
                let job = session.query_api(&query)["Job"].clone();
                if job["state"] == "AwaitingDecision" && job["parked_on"] != first["parked_on"] {
                    break job;
                }
                assert!(Instant::now() < deadline, "next park: {job}");
                std::thread::yield_now();
            };
            assert_ne!(second["generation"], generation);
            let guarded = serde_json::json!({"ResolveConflict":{"job":id,"decision":"Overwrite",
                "apply_to_all":true,"expected_generation":generation}});
            session.send(&format!("command-nowait {guarded}\n"));
            drop(session.stdin);
            let output = session.child.wait_with_output().expect("refused process");
            assert!(!output.status.success(), "stale decision must refuse");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("conflict changed"),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            for name in names {
                assert_eq!(
                    fs::read(root.path().join("dst").join(name)).expect("retained"),
                    format!("old-{name}").as_bytes()
                );
            }
        } else {
            let guarded = serde_json::json!({"ResolveConflict":{"job":id,"decision":"Rename",
                "apply_to_all":true,"expected_generation":generation}});
            session.send(&format!("command-nowait {guarded}\n"));
            let done = loop {
                let job = session.query_api(&query)["Job"].clone();
                if job["state"] == "Completed" {
                    break job;
                }
                assert!(Instant::now() < deadline, "completed guarded rename: {job}");
                std::thread::yield_now();
            };
            assert_eq!(done["id"], id);
            for name in names {
                assert_eq!(
                    fs::read(root.path().join("dst").join(name)).expect("existing"),
                    format!("old-{name}").as_bytes()
                );
                let renamed = name.replace(".txt", " (2).txt");
                assert_eq!(
                    fs::read(root.path().join("dst").join(renamed)).expect("renamed bytes"),
                    format!("new-{name}").as_bytes()
                );
            }
            session.finish();
        }
        for name in names {
            assert_eq!(
                fs::read(root.path().join(name)).expect("source kept"),
                format!("new-{name}").as_bytes()
            );
        }
    }
}

/// `name`'s position in the pane's own view order — never assumed from how the
/// fixture happens to sort.
fn index_of(rows: &[String], name: &str) -> usize {
    rows.iter()
        .position(|row| row == name)
        .unwrap_or_else(|| panic!("{name} must be in view\n{rows:?}"))
}

/// Point the RIGHT pane at `dst/` and leave the LEFT pane active at the root.
///
/// `file.copy` / `file.move` take their destination from *the other pane*, so
/// this is what makes a keystroke-path assertion mean anything: a handler that
/// reached for the active pane instead would copy a file onto itself.
fn panes_apart(session: &mut Session, rows: &[String]) {
    let dst = index_of(rows, "dst");
    session.send(&format!(
        "exec panel.switch\n\
         exec cursor.to {{\"index\":{dst}}}\n\
         exec nav.enter\n\
         exec panel.switch\n"
    ));
}

/// Every entry name directly under `dir`, sorted — read from the filesystem,
/// never from the pane that claims to have changed it.
fn on_disk(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn sorted(names: &[&str]) -> Vec<String> {
    let mut owned: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    owned.sort();
    owned
}

/// The four fixture files this half of the file works with. Distinct sizes
/// (16 + n bytes) so a size re-sort really reorders the view.
const FILES: [&str; 4] = ["alpha.txt", "beta.txt", "delta.txt", "gamma.txt"];

/// The actual generic wire query and registered arguments keep a held prompt
/// from acting on a later cursor. Legacy confirmed-only calls remain current.
#[test]
fn safety_dialog_public_capture_refuses_stale_then_legacy_deletes_current() {
    let dir = fixture(&["alpha.txt", "beta.txt"]);
    let alpha = fs::read(dir.path().join("alpha.txt")).expect("alpha bytes");
    let beta = fs::read(dir.path().join("beta.txt")).expect("beta bytes");
    let mut session = Session::open(dir.path());
    let rows = session.rows();
    let alpha_index = index_of(&rows, "alpha.txt");
    let beta_index = index_of(&rows, "beta.txt");
    session.send(&format!("exec cursor.to {{\"index\":{alpha_index}}}\n"));
    let result = session.query_api("\"ChosenScope\"");
    let capture = result["ChosenScope"].clone();
    assert_eq!(capture["source"]["kind"], "directory");
    let args = serde_json::json!({"capture":capture});
    for old in ["null", "{}"] {
        session.send(&format!("exec-refused file.delete_permanent {old}\n"));
        let refusal = json(
            session
                .read_line()
                .strip_prefix("refused: ")
                .expect("refused"),
        );
        assert!(
            refusal["error"]
                .as_str()
                .expect("error")
                .contains("ConfirmationRequired"),
            "{refusal}"
        );
    }
    session.send(&format!("exec-refused file.delete_permanent {args}\n"));
    let refusal = json(
        session
            .read_line()
            .strip_prefix("refused: ")
            .expect("refused"),
    );
    assert!(
        refusal["error"]
            .as_str()
            .expect("error")
            .contains("alpha.txt"),
        "{refusal}"
    );
    session.send(&format!("exec cursor.to {{\"index\":{beta_index}}}\n"));
    let args = serde_json::json!({"confirmed":true,"capture":capture});
    for command in ["file.delete_permanent", "file.trash"] {
        session.send(&format!("exec-refused {command} {args}\n"));
        let refusal = json(
            session
                .read_line()
                .strip_prefix("refused: ")
                .expect("refused"),
        );
        assert!(
            refusal["error"]
                .as_str()
                .expect("typed refusal")
                .contains("ContextScopeStale"),
            "{refusal}"
        );
    }
    assert_eq!(
        session.query_api("\"Jobs\""),
        serde_json::json!({"Jobs":[]})
    );
    assert_eq!(
        fs::read(dir.path().join("alpha.txt")).expect("alpha survives"),
        alpha
    );
    assert_eq!(
        fs::read(dir.path().join("beta.txt")).expect("beta survives"),
        beta
    );
    let current = session.query_api("\"ChosenScope\"")["ChosenScope"].clone();
    session.send(&format!(
        "exec file.delete_permanent {}\n",
        serde_json::json!({"confirmed":true,"capture":current})
    ));
    session.rows_when(|rows| !rows.iter().any(|row| row == "beta.txt"));
    assert!(
        !dir.path().join("beta.txt").exists(),
        "captured current command executes real delete"
    );
    assert_eq!(
        fs::read(dir.path().join("alpha.txt")).expect("alpha preserved"),
        alpha
    );
    let alpha_index = index_of(&session.rows(), "alpha.txt");
    session.send(&format!("exec cursor.to {{\"index\":{alpha_index}}}\n"));
    session.send("exec file.delete_permanent {\"confirmed\":true}\n");
    session.rows_when(|rows| !rows.iter().any(|row| row == "alpha.txt"));
    session.finish();
    assert!(
        !dir.path().join("alpha.txt").exists(),
        "legacy confirmed-only remains current-selection"
    );
}

#[test]
fn name_dialog_find_capture_rename_proves_same_parent_and_legacy_destination() {
    for captured in [true, false] {
        let dir = fixture(&["alpha.txt", "beta.txt"]);
        let hits = dir.path().join("hits");
        fs::create_dir(&hits).expect("hits");
        fs::write(hits.join("one.hit"), b"one payload").expect("one");
        fs::write(hits.join("two.hit"), b"two payload").expect("two");
        let alpha = fs::read(dir.path().join("alpha.txt")).expect("alpha");
        let beta = fs::read(dir.path().join("beta.txt")).expect("beta");
        let mut session = Session::open(dir.path());
        session.send("exec select.pattern {\"pattern\":\"alpha.txt\"}\nexec find.start {\"name\":\"*.hit\"}\nexec find.feed_to_listbox\n");
        let capture = session.query_api("\"ChosenScope\"")["ChosenScope"].clone();
        assert_eq!(capture["source"]["kind"], "find");
        let first = session.query_api("\"CursorPath\"")["CursorPath"]
            .as_str()
            .expect("first")
            .to_owned();
        if captured {
            session.send("exec find.start {\"name\":\"*.hit\"}\nexec find.feed_to_listbox\n");
            session.send(&format!(
                "exec-refused file.rename {}\n",
                serde_json::json!({"name":"stale.hit","find_capture":capture})
            ));
            let refusal = json(
                session
                    .read_line()
                    .strip_prefix("refused: ")
                    .expect("refused"),
            );
            assert!(refusal["error"]
                .as_str()
                .expect("typed")
                .contains("ContextScopeStale"));
            assert_eq!(
                session.query_api("\"Jobs\""),
                serde_json::json!({"Jobs":[]})
            );
            assert!(hits.join("one.hit").exists() && hits.join("two.hit").exists());
        }
        let current = session.query_api("\"CursorPath\"")["CursorPath"]
            .as_str()
            .expect("hit")
            .to_owned();
        assert!(first == vfs(&hits.join("one.hit")) || first == vfs(&hits.join("two.hit")));
        let removed = if current == vfs(&hits.join("one.hit")) {
            "one.hit"
        } else {
            "two.hit"
        };
        let survivor = if removed == "one.hit" {
            "two.hit"
        } else {
            "one.hit"
        };
        let bytes = fs::read(hits.join(removed)).expect("source bytes");
        let survivor_bytes = fs::read(hits.join(survivor)).expect("sibling bytes");
        let mut args = serde_json::json!({"name":"renamed.hit"});
        if captured {
            args["find_capture"] = session.query_api("\"ChosenScope\"")["ChosenScope"].clone();
            session.send("exec cursor.down\n");
            assert_ne!(
                session.query_api("\"CursorPath\"")["CursorPath"]
                    .as_str()
                    .expect("moved hit"),
                current,
                "fixture must move to a distinct hit after capture"
            );
        }
        session.send(&format!(
            "exec file.rename {args}\nexec find.close_results\n"
        ));
        assert_eq!(session.ask("selection"), "alpha.txt");
        session.finish();
        assert!(
            !hits.join(removed).exists(),
            "exact full-path source removed"
        );
        let destination = if captured {
            hits.join("renamed.hit")
        } else {
            dir.path().join("renamed.hit")
        };
        assert_eq!(fs::read(destination).expect("actual renamed bytes"), bytes);
        assert_eq!(
            fs::read(hits.join(survivor)).expect("sibling"),
            survivor_bytes
        );
        assert_eq!(
            fs::read(dir.path().join("alpha.txt")).expect("alpha"),
            alpha
        );
        assert_eq!(fs::read(dir.path().join("beta.txt")).expect("beta"), beta);
    }
}

#[test]
fn safety_dialog_fed_find_capture_is_typed_and_preserves_underlying_marks() {
    let dir = fixture(&["alpha.txt", "beta.txt"]);
    let hits = dir.path().join("hits");
    fs::create_dir(&hits).expect("hits");
    fs::write(hits.join("one.hit"), b"one").expect("one");
    fs::write(hits.join("two.hit"), b"two").expect("two");
    let alpha = fs::read(dir.path().join("alpha.txt")).expect("alpha");
    let mut session = Session::open(dir.path());
    session.send("exec select.pattern {\"pattern\":\"alpha.txt\"}\nexec find.start {\"name\":\"*.hit\"}\nexec find.feed_to_listbox\n");
    let capture = session.query_api("\"ChosenScope\"")["ChosenScope"].clone();
    assert_eq!(capture["source"]["kind"], "find");
    let original = session.query_api("\"CursorPath\"")["CursorPath"]
        .as_str()
        .expect("full hit path")
        .to_owned();
    assert!(original == vfs(&hits.join("one.hit")) || original == vfs(&hits.join("two.hit")));
    session.send("exec cursor.down\n");
    let args = serde_json::json!({"capture":capture,"confirmed":true});
    for command in ["file.trash", "file.delete_permanent"] {
        session.send(&format!("exec-refused {command} {args}\n"));
        let refusal = json(
            session
                .read_line()
                .strip_prefix("refused: ")
                .expect("refused"),
        );
        assert!(
            refusal["error"]
                .as_str()
                .expect("typed error")
                .contains("ContextScopeStale"),
            "{refusal}"
        );
    }
    assert_eq!(
        session.query_api("\"Jobs\""),
        serde_json::json!({"Jobs":[]})
    );
    assert_eq!(
        fs::read(hits.join("one.hit")).expect("one survives"),
        b"one"
    );
    assert_eq!(
        fs::read(hits.join("two.hit")).expect("two survives"),
        b"two"
    );
    let capture = session.query_api("\"ChosenScope\"")["ChosenScope"].clone();
    let current = session.query_api("\"CursorPath\"")["CursorPath"]
        .as_str()
        .expect("hit")
        .to_owned();
    let removed = if current == vfs(&hits.join("one.hit")) {
        "one.hit"
    } else {
        "two.hit"
    };
    let survivor = if removed == "one.hit" {
        "two.hit"
    } else {
        "one.hit"
    };
    let expected = fs::read(hits.join(survivor)).expect("survivor bytes");
    session.send(&format!(
        "exec file.delete_permanent {}\nexec find.close_results\n",
        serde_json::json!({"capture":capture,"confirmed":true})
    ));
    assert_eq!(
        session.ask("selection"),
        "alpha.txt",
        "underlying mark survives the exact hit operation"
    );
    session.finish();
    assert!(!hits.join(removed).exists());
    assert_eq!(
        fs::read(hits.join(survivor)).expect("other hit survives"),
        expected
    );
    assert_eq!(
        fs::read(dir.path().join("alpha.txt")).expect("underlying bytes"),
        alpha
    );
}

/// MOVE. The bytes really move, the mark of the source it proved really goes,
/// and — the rule the audit was actually about — the cursor lands on the
/// nearest survivor, so the next Down continues from there instead of
/// restarting at the top of the folder.
#[test]
fn a_completed_move_clears_its_mark_and_the_next_down_continues_from_the_survivor() {
    let dir = fixture(&FILES);
    let moved = "beta.txt";
    let payload = fs::read(dir.path().join(moved)).expect("fixture bytes");

    let mut session = Session::open(dir.path());
    let before = session.rows();
    panes_apart(&mut session, &before);

    let cursor_index = index_of(&before, moved);
    session.send(&format!(
        "exec select.pattern {{\"pattern\":\"{moved}\"}}\n\
         exec cursor.to {{\"index\":{cursor_index}}}\n"
    ));
    assert_eq!(
        session.ask("cursor"),
        moved,
        "the cursor is on the row that is about to leave"
    );

    session.send("exec file.move\n");

    let report = session.reconciliation();
    assert_eq!(report["outcome"], serde_json::Value::from("Applied"));
    assert_eq!(report["succeeded"], serde_json::Value::from(1u64));
    assert_eq!(report["retained"], serde_json::Value::from(0u64));
    assert_eq!(report["cleared"], serde_json::Value::from(1u64));
    assert_eq!(
        report["captured_cursor_index"],
        serde_json::Value::from(cursor_index as u64),
        "the capture recorded the view position the move was submitted from"
    );
    // Either the removal has already reached the listing (`NearestSurvivor`)
    // or it has not and the landing is owed (`Waiting`). Which one is a race
    // with a debounced OS watch — that this machine always sees `Waiting` is
    // an observation, not a contract. What the landing IS gets asserted below,
    // on the pane, where it is not a race.
    let cursor_rule = report["cursor_outcome"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        matches!(cursor_rule.as_str(), "Waiting" | "NearestSurvivor"),
        "a move that took the current row away owes it a landing, got {cursor_rule:?}"
    );

    let after = session.rows_when(|rows| !rows.iter().any(|row| row == moved));

    // Nothing was ordered before the cursor and also removed, so the former
    // ordered position is the captured index itself.
    let survivor = after[cursor_index].clone();
    assert_eq!(
        session.ask("cursor"),
        survivor,
        "the row now at the removed row's former ordered position takes the cursor\n{after:?}"
    );
    session.send("exec cursor.down\n");
    assert_eq!(
        session.ask("cursor"),
        after[cursor_index + 1],
        "the next Down continues from the survivor — restarting at {:?} is the \
         regression this whole change exists to prevent\n{after:?}",
        after[0]
    );

    assert_eq!(
        session.ask("selection"),
        "(none)",
        "the move proved its source, so that source's mark is gone"
    );
    assert_eq!(
        session.ask("restore-previous"),
        "unavailable",
        "a completed Move leaves nothing to restore — its sources are not there          to re-mark. (That Restore remembers one completed COPY *and nothing          else* is a core-level rule; `crates/quickthorn-core/tests/         restore_previous_selection.rs` is where the shapes are told apart.)"
    );
    session.finish();

    let mut kept: Vec<&str> = FILES
        .iter()
        .copied()
        .filter(|name| *name != moved)
        .collect();
    kept.push("dst");
    assert_eq!(
        on_disk(dir.path()),
        sorted(&kept),
        "the source is really gone"
    );
    assert_eq!(on_disk(&dir.path().join("dst")), sorted(&[moved]));
    assert_eq!(
        fs::read(dir.path().join("dst").join(moved)).expect("moved bytes"),
        payload,
        "the same bytes arrived, not a new empty file"
    );
}

/// DELETE. A marked block that includes the current row: the cursor lands on
/// the first survivor AFTER the block, not on whatever slid into the raw index
/// the cursor used to hold.
///
/// The fixture discriminates the two: the raw former index and the corrected
/// one name different rows, and the test asserts it is not the raw one.
#[test]
fn a_permanent_delete_of_a_marked_block_lands_on_the_first_survivor_after_it() {
    let dir = fixture(&FILES);
    let removed = ["alpha.txt", "beta.txt"];

    let mut session = Session::open(dir.path());
    let before = session.rows();
    let cursor_index = index_of(&before, removed[1]);
    session.send(&format!(
        "exec select.pattern {{\"pattern\":\"{}\"}}\n\
         exec select.pattern {{\"pattern\":\"{}\"}}\n\
         exec cursor.to {{\"index\":{cursor_index}}}\n",
        removed[0], removed[1]
    ));
    assert_eq!(session.ask("selection"), removed.join(" "));
    assert_eq!(session.ask("cursor"), removed[1]);

    session.send("exec file.delete_permanent {\"confirmed\":true}\n");

    let report = session.reconciliation();
    assert_eq!(report["outcome"], serde_json::Value::from("Applied"));
    assert_eq!(
        report["succeeded"],
        serde_json::Value::from(removed.len() as u64)
    );
    assert_eq!(report["retained"], serde_json::Value::from(0u64));
    assert_eq!(
        report["cleared"],
        serde_json::Value::from(removed.len() as u64)
    );
    assert_eq!(
        report["captured_cursor_index"],
        serde_json::Value::from(cursor_index as u64)
    );

    let after = session.rows_when(|rows| !rows.iter().any(|row| removed.contains(&row.as_str())));

    // One captured row (`alpha.txt`) was ordered before the cursor and left,
    // so the former ordered position slid up by exactly one.
    let removed_before = before[..cursor_index]
        .iter()
        .filter(|row| removed.contains(&row.as_str()))
        .count();
    assert_eq!(
        removed_before, 1,
        "the fixture must remove a row before the cursor"
    );
    let landing = after[cursor_index - removed_before].clone();
    let raw_index_landing = after[cursor_index].clone();
    assert_ne!(
        landing, raw_index_landing,
        "the fixture must tell the corrected position from the raw one"
    );
    assert_eq!(
        session.ask("cursor"),
        landing,
        "the first survivor after the removed block takes the cursor, not the \
         row that slid into the raw former index ({raw_index_landing})\n{after:?}"
    );
    session.send("exec cursor.down\n");
    assert_eq!(
        session.ask("cursor"),
        after[cursor_index - removed_before + 1],
        "the next Down continues from the survivor\n{after:?}"
    );
    assert_eq!(session.ask("selection"), "(none)");
    session.finish();

    let mut kept: Vec<&str> = FILES
        .iter()
        .copied()
        .filter(|name| !removed.contains(name))
        .collect();
    kept.push("dst");
    assert_eq!(
        on_disk(dir.path()),
        sorted(&kept),
        "exactly the chosen entries are gone from the real filesystem"
    );
}

/// RENAME. The cursor follows its renamed row into the row's new sort
/// position, against the REAL local provider and the REAL `notify` watch —
/// `workspace-session`'s "Successful rename SHALL follow its validated
/// destination identity into the new sort position", which the core suite
/// only ever proved against `FakeVfs`.
///
/// This test used to pin the exact opposite, because the product really did
/// the opposite. `notify`'s inotify backend reports one in-directory rename
/// three times — `Modify(Name(From))`, `Modify(Name(To))` and a paired
/// `Modify(Name(Both))` — and `quickthorn_vfs::local`'s watch mapping escalated
/// that third one to a `Rescan`. A `Rescan` anywhere in a debounce batch
/// supersedes every other event in it (`quickthorn_core::session`'s
/// `apply_watch_batch`), so the correct Deleted/Created pair the first two
/// produced was thrown away, the enumeration epoch moved, and the ordinary
/// epoch adoption rebound the cursor by its OLD basename — which no longer
/// existed. `RenameMode::Both` carries its two paths in the order `notify`
/// documents (from, then to), so it now maps to exactly the Deleted/Created
/// pair its own halves already produce.
///
/// The bystander mark is what makes "no rescan happened" observable rather
/// than assumed: reconciliation reports `cleared: 0`, so a mark on an
/// unrelated row could only be lost to an epoch adoption.
#[test]
fn a_rename_moves_the_cursor_with_the_row_into_its_new_sort_position() {
    let dir = fixture(&FILES);
    let renamed = "alpha.txt";
    let bystander = "gamma.txt";
    // Sorts after every fixture file, so a cursor that followed the rename
    // is at the very END of the view — as far as it can be from both the row
    // it started on and the top of the folder.
    let new_name = "zulu.txt";
    let payload = fs::read(dir.path().join(renamed)).expect("fixture bytes");
    let provider = quickthorn_vfs::LocalProvider::new(dir.path().to_path_buf());
    let source_path = quickthorn_vfs::VPath::parse(&format!("/{renamed}")).expect("source path");
    let identity_available = quickthorn_vfs::VfsProvider::observe_identity(&provider, &source_path)
        .is_ok_and(|identity| identity.is_some());

    let mut session = Session::open(dir.path());
    let before = session.rows();
    let cursor_index = index_of(&before, renamed);
    session.send(&format!(
        "exec select.pattern {{\"pattern\":\"{bystander}\"}}\n\
         exec cursor.to {{\"index\":{cursor_index}}}\n"
    ));
    assert_eq!(session.ask("selection"), bystander);
    assert_eq!(session.ask("cursor"), renamed);

    session.send(&format!("exec file.rename {{\"name\":\"{new_name}\"}}\n"));

    let report = session.reconciliation();
    assert_eq!(report["outcome"], serde_json::Value::from("Applied"));
    assert_eq!(
        report["cleared"],
        serde_json::Value::from(0u64),
        "a rename carries no marks, so reconciliation cleared none"
    );
    assert_eq!(
        report["captured_cursor_index"],
        serde_json::Value::from(cursor_index as u64),
        "the cursor-only capture still recorded the position it was driven from"
    );
    // The 50 ms watch debounce means the job all but always beats its own
    // watch event, so this is `Waiting`; `FollowedRename` is the same race
    // won the other way and is equally correct. `Superseded` is not — that
    // is the rescan talking, and there is no longer a rescan to talk.
    let cursor_rule = report["cursor_outcome"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        if identity_available {
            matches!(cursor_rule.as_str(), "Waiting" | "FollowedRename")
        } else {
            matches!(cursor_rule.as_str(), "Waiting" | "Superseded")
        },
        "a rename that took the current row away owes it a landing, got {cursor_rule:?}"
    );

    let after = session.rows_when(|rows| rows.iter().any(|row| row == new_name));
    assert_eq!(
        after.last().map(String::as_str),
        Some(new_name),
        "the renamed row really did move to the end of the sort order\n{after:?}"
    );

    assert_eq!(
        session.ask("selection"),
        bystander,
        "a rename patches the listing in place, so a mark on a row it never \
         touched survives — the evidence that the epoch did NOT move"
    );
    if identity_available {
        assert_eq!(
            session.ask("cursor"),
            new_name,
            "the cursor followed the renamed row into its new sort position"
        );
        let above = after[after.len() - 2].as_str();
        assert_ne!(
            above, after[0],
            "the fixture must put a row between the top of the folder and the \
             renamed one, or `cursor.up` could not tell the two apart\n{after:?}"
        );
        session.send("exec cursor.up\n");
        assert_eq!(
            session.ask("cursor"),
            above,
            "the next arrow key continues from the followed row, not from the \
             top of the folder"
        );
    } else {
        assert_eq!(
            session.ask("cursor"),
            "(none)",
            "without object identity the product must not claim to follow a basename"
        );
    }

    // The retained report is revised once the owed landing settles: a pane
    // that reads `Waiting` as "the landing is not settled, present nothing as
    // done" gets the rule that actually fired on its next poll. Everything
    // else about the report is the same job's, byte for byte.
    let mut settled = report.clone();
    settled["cursor_outcome"] = serde_json::Value::from(if identity_available {
        "FollowedRename"
    } else {
        "Superseded"
    });
    assert_eq!(
        session.reconciliation(),
        settled,
        "the completion's report must be revised with the cursor rule that \
         actually fired, and revised in nothing else"
    );
    session.finish();

    let mut expected: Vec<&str> = FILES.iter().copied().filter(|n| *n != renamed).collect();
    expected.extend_from_slice(&[new_name, "dst"]);
    assert_eq!(
        on_disk(dir.path()),
        sorted(&expected),
        "the rename itself is correct on disk"
    );
    assert_eq!(
        fs::read(dir.path().join(new_name)).expect("renamed bytes"),
        payload,
        "the same file under a new name, not a new empty one"
    );
}

/// PARTIAL COPY. Some sources succeed, one is skipped. Only the proven ones
/// lose their marks; the rest stay marked, and stay retryable on the job the
/// report names — proven by reading that job's own outcome rows back, in the
/// same session, for the job id the report itself gave.
///
/// A skip rather than a failure on purpose: `quickthorn-cli`'s scripted session
/// aborts the whole run on a job that recorded a *failure*, so a partially
/// failed job's reconciliation cannot be interrogated from a script at all.
/// See this task's report; the failure shape is covered in
/// `crates/quickthorn-core/tests/operation_reconciliation.rs`.
#[test]
fn a_partial_copy_clears_only_the_proven_sources_and_leaves_the_rest_retryable() {
    let names = ["alpha.txt", "beta.txt", "gamma.txt"];
    let dir = fixture(&names);
    let skipped = "beta.txt";
    // Already at the destination, so `ConflictPolicy::Skip` refuses it. Its
    // bytes differ from the source's, which is what makes "still here" mean
    // "not overwritten" rather than "overwritten with the same thing".
    let kept_bytes = b"a different file that must survive the copy".to_vec();
    fs::write(dir.path().join("dst").join(skipped), &kept_bytes).expect("pre-existing destination");
    let copied: Vec<&str> = names.iter().copied().filter(|n| *n != skipped).collect();

    let sources: Vec<String> = names
        .iter()
        .map(|name| vfs(&dir.path().join(name)))
        .collect();
    let submit = serde_json::json!({
        "SubmitJob": {
            "submission": { "Copy": {
                "sources": sources,
                "destination": vfs(&dir.path().join("dst")),
            }},
            "conflict": "Skip",
            "error": "Continue",
        }
    });

    let mut session = Session::open(dir.path());
    session.send("exec select.pattern {\"pattern\":\"*.txt\"}\n");
    assert_eq!(session.ask("selection"), names.join(" "));
    let queued = session.command(&submit.to_string());
    let _ = session.rows(); // the panel poll reconciliation is pulled by

    let report = session.reconciliation();
    assert_eq!(report["outcome"], serde_json::Value::from("Applied"));
    assert_eq!(
        report["succeeded"],
        serde_json::Value::from(copied.len() as u64)
    );
    assert_eq!(
        report["retained"],
        serde_json::Value::from(1u64),
        "the skipped source was never proven, so it was never cleared"
    );
    assert_eq!(
        report["cleared"],
        serde_json::Value::from(copied.len() as u64)
    );
    assert_eq!(
        report["cursor_outcome"],
        serde_json::Value::from("Unaffected"),
        "a copy takes no row away, so it owes the cursor nothing"
    );
    assert_eq!(
        report["job"], queued["JobQueued"],
        "the report names the job that was queued"
    );

    assert_eq!(
        session.ask("selection"),
        skipped,
        "only the proven sources lost their marks"
    );
    assert_eq!(session.ask("restore-previous"), "available");
    session.send("exec select.restore_previous\n");
    assert_eq!(
        session.ask("selection"),
        copied.join(" "),
        "Restore put back exactly what the copy cleared — not the skipped row"
    );

    // Retryable, not merely retained: the job the report names still carries
    // the unproven row, which is where a pane sends the user to try again.
    let job = report["job"].as_u64().expect("the report names its job");
    let window = session.query_api(&format!(
        "{{\"FileOutcomeWindow\":{{\"job\":{job},\"offset\":0,\"len\":64}}}}"
    ));
    let rows = window["FileOutcomeWindow"]["rows"]
        .as_array()
        .expect("outcome rows")
        .clone();
    let unproven: Vec<&str> = rows
        .iter()
        .filter(|row| row["Settled"]["result"] != "Succeeded")
        .filter_map(|row| row["Settled"]["path"].as_str())
        .collect();
    assert_eq!(
        unproven.len(),
        1,
        "exactly the retained source is still unproven on the job\n{rows:?}"
    );
    assert!(
        unproven[0].ends_with(skipped),
        "the unproven row is the source that stayed marked, got {unproven:?}"
    );
    session.finish();

    assert_eq!(
        on_disk(&dir.path().join("dst")),
        sorted(&names),
        "the two proven sources really landed beside the one that was skipped"
    );
    assert_eq!(
        fs::read(dir.path().join("dst").join(skipped)).expect("skipped destination"),
        kept_bytes,
        "the skipped destination was not overwritten"
    );
    for name in copied {
        assert_eq!(
            fs::read(dir.path().join("dst").join(name)).expect("copied bytes"),
            fs::read(dir.path().join(name)).expect("source bytes"),
            "{name} arrived byte for byte"
        );
    }
    assert_eq!(
        on_disk(dir.path()),
        sorted(&["alpha.txt", "beta.txt", "gamma.txt", "dst"]),
        "a copy leaves every source where it was, and Restore touches no file"
    );
}

/// PARTIAL MOVE of a staged Cut. Both staged rows go into one job and one of
/// them is skipped: only the row the job *proved* it moved loses its pending
/// state and its mark. The outstanding one stays both — still on the
/// clipboard, still marked, still there to retry.
///
/// Both rows are in the job on purpose. A job that simply never named the
/// second row would leave it pending for a much weaker reason, and the test
/// would pass against a build that settled the whole offer on any completion.
#[test]
fn a_partial_move_of_a_cut_offer_leaves_the_outstanding_row_pending() {
    let names = ["alpha.txt", "beta.txt"];
    let dir = fixture(&names);
    let outstanding = names[1];
    // In the way at the destination, so `ConflictPolicy::Skip` refuses this
    // one source and the job settles without proving it.
    let blocker = b"already at the destination".to_vec();
    fs::write(dir.path().join("dst").join(outstanding), &blocker).expect("blocking destination");

    let submit = serde_json::json!({
        "SubmitJob": {
            "submission": { "Move": {
                "sources": names
                    .iter()
                    .map(|name| vfs(&dir.path().join(name)))
                    .collect::<Vec<String>>(),
                "destination": vfs(&dir.path().join("dst")),
            }},
            "conflict": "Skip",
            "error": "Continue",
        }
    });
    let stdout = stdout_of(&run(
        dir.path(),
        &format!(
            "exec select.pattern {{\"pattern\":\"*.txt\"}}\n\
             exec file.clipboard_cut\n\
             query pending-cut left\n\
             command {submit}\n\
             query window left\n\
             query pending-cut left\n\
             query selection left\n\
             query reconciliation left\n"
        ),
    ));

    let report = json(records(&stdout, "reconciliation")[0]);
    assert_eq!(report["succeeded"], serde_json::Value::from(1u64));
    assert_eq!(
        report["retained"],
        serde_json::Value::from(1u64),
        "the skipped source was never proven\n{stdout}"
    );
    assert_eq!(
        records(&stdout, "pending-cut"),
        vec![names.join(" ").as_str(), outstanding],
        "the moved row lost its pending state; the one still waiting kept it\n{stdout}"
    );
    assert_eq!(
        records(&stdout, "selection"),
        vec![outstanding],
        "and the same proof cleared the same row's mark\n{stdout}"
    );
    assert_eq!(
        on_disk(dir.path()),
        sorted(&[outstanding, "dst"]),
        "exactly the proven row left the source directory"
    );
    assert_eq!(on_disk(&dir.path().join("dst")), sorted(&names));
    assert_eq!(
        fs::read(dir.path().join("dst").join(names[0])).expect("moved bytes"),
        vec![b'x'; 16],
        "the proven row arrived with the bytes the fixture wrote for it"
    );
    assert_eq!(
        fs::read(dir.path().join("dst").join(outstanding)).expect("blocked destination"),
        blocker,
        "the skipped destination was not overwritten"
    );
}

/// RACES. The user changes marks, moves the cursor, re-sorts or navigates
/// **while the job runs**. Newer input wins every time: the completion clears
/// nothing, and what the user did last is still what the pane shows.
///
/// `exec-nowait` is what makes this a real race rather than a simulated one —
/// it returns as soon as the job is queued, so the user's directive really is
/// dispatched against a workspace with an operation in flight. It is also what
/// makes the test deterministic without a sleep: reconciliation is pulled by
/// workspace or panel queries, and `exec-nowait` performs neither, so the guards are compared
/// against revisions the user's input has already moved whether the job took a
/// microsecond or a minute.
#[test]
fn newer_user_input_while_a_job_runs_always_beats_its_completion() {
    let probe = fixture(&FILES);
    let order = {
        let listing = stdout_of(&run(probe.path(), "query window left\n"));
        listing
            .lines()
            .take_while(|line| !line.starts_with("window: "))
            .map(|line| line.split('\t').next().unwrap_or(line).to_owned())
            .collect::<Vec<String>>()
    };
    let marked = ["alpha.txt", "beta.txt"];
    let dst = index_of(&order, "dst");
    let elsewhere = index_of(&order, "gamma.txt");
    let start = index_of(&order, marked[0]);

    // (what the user did, where the cursor starts, the guard that must fire,
    //  what the marks must still be afterwards)
    let cases: [(&str, usize, &str, String); 4] = [
        (
            "exec-nowait select.pattern {\"pattern\":\"gamma.txt\"}",
            start,
            "SupersededBySelection",
            "alpha.txt beta.txt gamma.txt".to_owned(),
        ),
        (
            &format!("exec-nowait cursor.to {{\"index\":{elsewhere}}}"),
            start,
            "SupersededByContext",
            marked.join(" "),
        ),
        (
            "exec-nowait view.sort {\"key\":\"Size\",\"direction\":\"Desc\"}",
            start,
            "SupersededByContext",
            marked.join(" "),
        ),
        // Navigating away takes the marks with it the ordinary way, so the
        // only thing left to prove is that the completion did not reach into
        // the tab it landed in. Which guard refuses it depends on whether the
        // new enumeration has been adopted yet, so the assertion is on the
        // family, not the member.
        (
            "exec-nowait nav.enter",
            dst,
            "Superseded",
            "(none)".to_owned(),
        ),
    ];

    for (race, cursor_index, guard, expected_marks) in cases {
        let dir = fixture(&FILES);
        let script = format!(
            "exec panel.switch\n\
             exec cursor.to {{\"index\":{dst}}}\n\
             exec nav.enter\n\
             exec panel.switch\n\
             exec select.pattern {{\"pattern\":\"{}\"}}\n\
             exec select.pattern {{\"pattern\":\"{}\"}}\n\
             exec cursor.to {{\"index\":{cursor_index}}}\n\
             query selection left\n\
             exec-nowait file.copy\n\
             {race}\n\
             exec queue.panel_open\n\
             query selection left\n\
             query reconciliation left\n",
            marked[0], marked[1]
        );
        let stdout = stdout_of(&run(dir.path(), &script));
        let report = json(records(&stdout, "reconciliation")[0]);

        assert!(
            report["outcome"]
                .as_str()
                .is_some_and(|outcome| outcome.starts_with(guard)),
            "`{race}` must refuse the completion with {guard}, got {}\n{stdout}",
            report["outcome"]
        );
        assert_eq!(
            report["cleared"],
            serde_json::Value::from(0u64),
            "`{race}`: a refused reconciliation clears no mark\n{stdout}"
        );
        assert_eq!(
            report["succeeded"],
            serde_json::Value::from(marked.len() as u64),
            "`{race}`: the job still proved its sources — the marks stayed \
             because of the guard, not because the copy failed\n{stdout}"
        );
        assert_eq!(
            records(&stdout, "selection"),
            vec![marked.join(" ").as_str(), expected_marks.as_str()],
            "`{race}`: the pane shows what the user did last\n{stdout}"
        );
        assert_eq!(
            on_disk(&dir.path().join("dst")),
            sorted(&marked),
            "`{race}`: the copy itself really happened on disk"
        );
    }
}
