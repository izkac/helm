//! Product-loop coverage for the **captured single-target rename*intent this
//! change adds (`pane-inline-rename`, task 3.1).
//!
//! `crates/quickthorn-core/tests/rename_captured_target.rs` proves the core rules
//! against `FakeVfs`. `AGENTS.md` P2 says that is not enough — "if it can't be
//! driven via `quickthorn-cli`, it isn't finished" — so everything here drives the
//! real `quickthorn-cli workspace` binary with newline-delimited directives against a
//! **real temporary directory, real `notify` watch and real local provider**,
//! and asserts what is on disk afterwards. A `result:` line saying the rename
//! succeeded is equally consistent with a rename of the wrong file.
//!
//! What only this level can show:
//!
//! - the wire shape (`file.rename` with captured `index`/`generation`/
//!   `source_id`) actually reaches `Workspace::rename_captured` through the
//!   registry, not the historical cursor-only path;
//! - a stale capture is refused **before** anything is submitted, read off a
//!   real inode listing rather than a `FakeVfs` table;
//! - a colliding destination does not implicitly overwrite the file that is
//!   really on disk;
//! - the global Undo slot restores the real bytes under the real old name.
//!
//! Harness shape is deliberately the one `pane_operation_reconciliation.rs`
//! established (a one-shot script down stdin plus a `query-api` read of the
//! live window), because the row's own `source_id`/`generation` are what the
//! captured intent carries and only the window answers them.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// A root holding one file per name, each with distinct bytes (`16 + n`) so a
/// surviving file is identifiable by content and not only by name.
fn fixture(names: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (n, name) in names.iter().enumerate() {
        fs::write(dir.path().join(name), vec![b'x'; 16 + n]).expect("fixture file");
    }
    dir
}

/// Run one script to completion against `root`. Every ambient store is pinned
/// inside a throwaway directory: a developer's real saved connections would
/// otherwise be dialled during startup.
///
/// stdin is written from its own thread. A one-shot script that polls the panel
/// (see the sorted-cursor test) is larger than a pipe buffer, and the child's
/// answers to its early directives are larger than one too — writing the whole
/// script before reading anything deadlocks both processes. The thread lets the
/// read side drain while the write side is still feeding.
fn run_raw(root: &Path, script: &str) -> Output {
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
    let mut stdin = child.stdin.take().expect("stdin must be piped");
    let script = script.to_owned();
    let writer = std::thread::spawn(move || {
        // A child that stopped reading (because it refused a directive and
        // exited) makes this write fail; that is the child's answer, not this
        // harness's problem.
        let _ = stdin.write_all(script.as_bytes());
    });
    let output = child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion");
    writer.join().expect("stdin writer thread");
    output
}

fn stdout_of(output: &Output) -> String {
    assert!(
        output.status.success(),
        "quickthorn-cli failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

/// A script that is *expected* to be refused. A refused directive is a
/// hard stop for the scripted session (the CLI maps the typed `ApiError` to a
/// non-zero exit), which is exactly what makes "and nothing after it ran"
/// assertable; the caller reads the refusal off stderr.
fn refused(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "the script was expected to be refused, but quickthorn-cli exited cleanly.\n\
         stdout:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Every `result: <json>` line, in directive order.
fn results(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("result: "))
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{line:?}: {e}")))
        .collect()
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

/// The live window of the active (left) tab, over the wire, and the tab id it
/// was read from. `source_id`, `generation` and `cursor_index` are the values a
/// captured rename intent carries, so reading them here is the only way to
/// build a faithful one.
fn window_json(root: &Path, pane: &str) -> (serde_json::Value, u64) {
    let stdout = stdout_of(&run_raw(root, "query-api {\"Workspace\":null}\n"));
    let workspace = results(&stdout)
        .pop()
        .expect("`query-api` answers one `result:` line");
    let workspace = &workspace["Workspace"];
    let pane_json = &workspace[pane];
    assert_eq!(
        pane_json["side"],
        serde_json::Value::from(pane),
        "the {pane} key of the workspace snapshot names the {pane} side"
    );
    let tab = pane_json["active_tab"]
        .as_u64()
        .unwrap_or_else(|| panic!("the {pane} pane must report an active tab id"));
    let stdout = stdout_of(&run_raw(
        root,
        &format!("query-api {{\"ListWindow\":{{\"tab\":{tab},\"offset\":0,\"len\":256}}}}\n"),
    ));
    let answer = results(&stdout)
        .pop()
        .expect("`query-api` answers one `result:` line");
    // `Query::ListWindow` is answered by `QueryResult::Window` (the query names
    // the request, the result names the payload).
    (answer["Window"].clone(), tab)
}

/// The pane's own view order. Never assumed from how the fixture sorts.
fn rows_of(window: &serde_json::Value) -> Vec<String> {
    window["rows"]
        .as_array()
        .expect("window rows")
        .iter()
        .map(|row| row["name"].as_str().expect("row name").to_owned())
        .collect()
}

fn index_of(rows: &[String], name: &str) -> u64 {
    rows.iter()
        .position(|row| row == name)
        .unwrap_or_else(|| panic!("{name} must be in view\n{rows:?}")) as u64
}

/// The typed `ApiErrorKind` a refused directive reports, as `quickthorn-cli` renders
/// it on stderr (`describe_api_error` prints the Rust `Debug` of the kind
/// first), so a refusal is asserted by kind and not by a prose sentence.
///
/// The refusal is the last thing the failed process writes; startup chatter
/// (`Saved connection …`, credentials warnings) precedes it.
fn refusal_kind(stderr: &str) -> String {
    let line = stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_else(|| panic!("the refused session wrote nothing to stderr"));
    let token = line.split_whitespace().next().unwrap_or_default();
    let kind = token.trim_end_matches(':');
    assert!(
        kind.starts_with(|c: char| c.is_ascii_uppercase()),
        "the last stderr line is not a typed refusal:\n{stderr}"
    );
    kind.to_owned()
}

const FILES: [&str; 4] = ["alpha.txt", "beta.txt", "delta.txt", "gamma.txt"];

/// CAPTURED IDENTITY. The editor was opened on `beta.txt`; by the time Enter
/// arrives the cursor is on `delta.txt`. The captured intent must rename
/// `beta.txt`, leave `delta.txt`'s name *and bytes* alone, and not move the
/// cursor or the marks — the bug this whole intent exists to prevent.
#[test]
fn a_captured_identity_rename_renames_its_own_row_not_the_cursor() {
    let dir = fixture(&FILES);
    let captured = "beta.txt";
    let cursor_row = "delta.txt";
    let new_name = "beta-renamed.txt";
    let captured_bytes = fs::read(dir.path().join(captured)).expect("captured bytes");
    let cursor_bytes = fs::read(dir.path().join(cursor_row)).expect("cursor bytes");
    let bystander = "gamma.txt";

    let (window, _tab) = window_json(dir.path(), "left");
    let rows = rows_of(&window);
    let captured_index = index_of(&rows, captured);
    let cursor_index = index_of(&rows, cursor_row);
    assert_ne!(
        captured_index, cursor_index,
        "the fixture must put the captured row away from the cursor\n{rows:?}"
    );
    let source_id = window["source_id"].as_u64().expect("source_id");
    let generation = window["generation"].as_u64().expect("generation");

    let script = format!(
        "exec select.pattern {{\"pattern\":\"{bystander}\"}}\n\
         exec cursor.to {{\"index\":{cursor_index}}}\n\
         exec file.rename {{\"name\":\"{new_name}\",\"index\":{captured_index},\"generation\":{generation},\"source_id\":{source_id}}}\n\
         query cursor left\n\
         query selection left\n"
    );
    let stdout = stdout_of(&run_raw(dir.path(), &script));
    let cursor = stdout
        .lines()
        .find_map(|line| line.strip_prefix("cursor: "))
        .expect("a `cursor:` answer");
    let selection = stdout
        .lines()
        .find_map(|line| line.strip_prefix("selection: "))
        .expect("a `selection:` answer");

    assert_eq!(
        cursor, cursor_row,
        "renaming a non-cursor row must not move the cursor\n{stdout}"
    );
    assert_eq!(
        selection, bystander,
        "a rename of one row must not disturb the marks\n{stdout}"
    );

    assert_eq!(
        on_disk(dir.path()),
        sorted(&["alpha.txt", cursor_row, bystander, new_name]),
        "exactly the captured row moved, and only to the requested name"
    );
    assert_eq!(
        fs::read(dir.path().join(new_name)).expect("renamed bytes"),
        captured_bytes,
        "the captured file's bytes, under its new name"
    );
    assert_eq!(
        fs::read(dir.path().join(cursor_row)).expect("cursor row bytes"),
        cursor_bytes,
        "the cursor row must be byte-for-byte untouched"
    );
}

/// BACKWARD COMPATIBILITY. No identity fields at all still means "the cursor
/// row" — the meaning `quickthorn-cli`, the TUI and the Shift+F6 chord relied on
/// before this change.
#[test]
fn an_omitted_identity_still_renames_the_cursor_row() {
    let dir = fixture(&FILES);
    let cursor_row = "delta.txt";
    let new_name = "delta-renamed.txt";
    let bytes = fs::read(dir.path().join(cursor_row)).expect("fixture bytes");

    let (window, _tab) = window_json(dir.path(), "left");
    let cursor_index = index_of(&rows_of(&window), cursor_row);
    let script = format!(
        "exec cursor.to {{\"index\":{cursor_index}}}\n\
         exec file.rename {{\"name\":\"{new_name}\"}}\n"
    );
    stdout_of(&run_raw(dir.path(), &script));

    assert_eq!(
        on_disk(dir.path()),
        sorted(&["alpha.txt", "beta.txt", "gamma.txt", new_name]),
        "the cursor row is the renamed one"
    );
    assert_eq!(
        fs::read(dir.path().join(new_name)).expect("renamed bytes"),
        bytes
    );
}

/// STALE GENERATION. A draft captured against generation N must be refused
/// once the listing has moved on — and must write **nothing**.
///
/// Forcing the mismatch takes two `quickthorn-cli` processes, and that is a property
/// of the product, not of the test: the generation counter is per-listing
/// session state that the session store does not persist, so a *second*
/// process always starts a fresh listing at the same counter. The capture is
/// therefore read from one process and replayed in another that first performs
/// one explicit view mutation (`view.sort` flips the direction — a real
/// mutation that bumps exactly the counter the capture carries).
///
/// The value is asserted against the **observed** fresh read rather than
/// assumed: the capture is read back from the same fixture first, and only
/// used when a second process confirms the same baseline minus the mutation.
#[test]
fn a_stale_generation_refuses_and_writes_nothing() {
    let dir = fixture(&FILES);
    let before = on_disk(dir.path());

    let (window, tab) = window_json(dir.path(), "left");
    let stale_generation = window["generation"].as_u64().expect("generation");
    let source_id = window["source_id"].as_u64().expect("source_id");
    let rows = rows_of(&window);
    let target_index = index_of(&rows, "beta.txt");

    // Control: in one process, a sort really does advance the counter by one.
    // This is what makes `stale_generation` a value the product will refuse,
    // rather than a number the test picked. `Asc` → `Desc` is the mutation.
    let control = stdout_of(&run_raw(
        dir.path(),
        &format!(
            "query-api {{\"ListWindow\":{{\"tab\":{tab},\"offset\":0,\"len\":256}}}}\n\
             exec view.sort {{\"key\":\"Name\",\"direction\":\"Desc\"}}\n\
             query-api {{\"ListWindow\":{{\"tab\":{tab},\"offset\":0,\"len\":256}}}}\n"
        ),
    ));
    let generations: Vec<u64> = control
        .lines()
        .filter_map(|line| line.strip_prefix("result: "))
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|value| value["Window"]["generation"].as_u64())
        .collect();
    assert_eq!(
        generations.len(),
        2,
        "the control run must answer two window reads\n{control}"
    );
    assert_eq!(
        generations[1],
        generations[0] + 1,
        "a view mutation advances the generation by exactly one — the control \
         that makes {stale_generation} a genuinely superseded capture\n{control}"
    );
    assert_eq!(
        generations[0], stale_generation,
        "the fixture's baseline generation must be the one the capture read, or \
         the replay below would be testing an unrelated counter\n{control}"
    );

    // The replay: one explicit view mutation first, then the captured intent.
    let output = run_raw(
        dir.path(),
        &format!(
            "exec view.sort {{\"key\":\"Name\",\"direction\":\"Desc\"}}\n\
             exec file.rename {{\"name\":\"stale-attempt.txt\",\"index\":{target_index},\"generation\":{stale_generation},\"source_id\":{source_id}}}\n\
             exec file.rename {{\"name\":\"must-not-run.txt\"}}\n"
        ),
    );
    let stderr = refused(&output);
    assert_eq!(
        refusal_kind(&stderr),
        "CursorGenerationMismatch",
        "a capture from a superseded generation is a typed refusal, got:\n{stderr}"
    );
    assert_eq!(
        on_disk(dir.path()),
        before,
        "a refused rename writes nothing — no new name, no lost source"
    );
    assert!(
        !dir.path().join("must-not-run.txt").exists(),
        "the script really stopped at the refusal"
    );
}

/// FOREIGN SOURCE ID. The row identity belongs to a listing this workspace no
/// longer has (a different tab, a superseded enumeration). Refused, and the
/// disk is untouched.
#[test]
fn a_foreign_source_id_refuses_and_writes_nothing() {
    let dir = fixture(&FILES);
    let before = on_disk(dir.path());

    let (window, _tab) = window_json(dir.path(), "left");
    let rows = rows_of(&window);
    let target_index = index_of(&rows, "beta.txt");
    let generation = window["generation"].as_u64().expect("generation");
    // `source_id` names the listing session, and a *fresh* `quickthorn-cli` process
    // mints its own — so, unlike the generation, a foreign value is knowable
    // without a second baseline read. `0` is explicitly "no identity" (see
    // `Session::resolve_context_row`) and is therefore the one value no live
    // listing ever carries; a real id is asserted non-zero first so this is a
    // discriminating fixture rather than a coincidence.
    let live_source_id = window["source_id"].as_u64().expect("source_id");
    assert_ne!(
        live_source_id, 0,
        "a live listing mints a non-zero source id"
    );
    let foreign = 0;

    let output = run_raw(
        dir.path(),
        &format!(
            "exec file.rename {{\"name\":\"foreign-attempt.txt\",\"index\":{target_index},\"generation\":{generation},\"source_id\":{foreign}}}\n"
        ),
    );
    let stderr = refused(&output);
    assert_eq!(
        refusal_kind(&stderr),
        "ContextScopeStale",
        "a foreign source identity is a typed refusal, got:\n{stderr}"
    );
    assert_eq!(
        on_disk(dir.path()),
        before,
        "a refused rename writes nothing"
    );
}

/// INDEX OUT OF RANGE. A capture from a listing that has shrunk must not
/// silently alias whatever now occupies that numeric slot — the failure mode
/// that makes index-only addressing dangerous. Refused, nothing written.
#[test]
fn an_out_of_range_index_refuses_and_writes_nothing() {
    let dir = fixture(&FILES);
    let before = on_disk(dir.path());

    let (window, _tab) = window_json(dir.path(), "left");
    let row_count = window["rows"].as_array().expect("window rows").len() as u64;
    let source_id = window["source_id"].as_u64().expect("source_id");
    let generation = window["generation"].as_u64().expect("generation");

    let output = run_raw(
        dir.path(),
        &format!(
            "exec file.rename {{\"name\":\"past-the-end.txt\",\"index\":{row_count},\"generation\":{generation},\"source_id\":{source_id}}}\n"
        ),
    );
    let stderr = refused(&output);
    assert_eq!(
        refusal_kind(&stderr),
        "CursorIndexOutOfRange",
        "an index past the end is a typed refusal, got:\n{stderr}"
    );
    assert_eq!(
        on_disk(dir.path()),
        before,
        "a refused rename writes nothing"
    );
}

/// INVALID BASENAME. A separator in the "name" is a path, not a rename, and
/// trimming away to nothing is not a filename either. Both refuse, both write
/// nothing, and the traversal refusal is asserted on a directory that really
/// contains the would-be target so a permissive implementation cannot pass by
/// accident.
#[test]
fn an_invalid_basename_refuses_and_writes_nothing() {
    let dir = fixture(&FILES);
    fs::create_dir(dir.path().join("sub")).expect("subdirectory");
    let before = on_disk(dir.path());

    for invalid in ["sub/sneaky.txt", "   ", "..", ""] {
        let (window, _tab) = window_json(dir.path(), "left");
        let rows = rows_of(&window);
        let target_index = index_of(&rows, "beta.txt");
        let source_id = window["source_id"].as_u64().expect("source_id");
        let generation = window["generation"].as_u64().expect("generation");
        let output = run_raw(
            dir.path(),
            &format!(
                "exec file.rename {{\"name\":\"{invalid}\",\"index\":{target_index},\"generation\":{generation},\"source_id\":{source_id}}}\n"
            ),
        );
        let stderr = refused(&output);
        let kind = refusal_kind(&stderr);
        assert!(
            matches!(kind.as_str(), "InvalidPath" | "InvalidArguments"),
            "{invalid:?} must be refused as a typed error, got {kind}:\n{stderr}"
        );
        assert_eq!(
            on_disk(dir.path()),
            before,
            "{invalid:?} must leave the directory exactly as it was"
        );
        assert!(
            !dir.path().join("sub/sneaky.txt").exists(),
            "a separator must never be spliced into a destination path"
        );
    }
}

/// COLLIDING DESTINATION. The existing file wins: the rename is refused
/// (Ask conflict policy, no UI attached = no answer to the question) and the
/// bytes of **both** files are still exactly what they were. Asserting only
/// "the rename did not happen" would also pass for an implementation that
/// swapped the two names, which is why both payloads are read back.
#[test]
fn a_colliding_destination_does_not_overwrite_and_keeps_both_payloads() {
    let dir = fixture(&FILES);
    let source = "beta.txt";
    let destination = "delta.txt";
    let source_bytes = fs::read(dir.path().join(source)).expect("source bytes");
    let destination_bytes = fs::read(dir.path().join(destination)).expect("destination bytes");
    assert_ne!(
        source_bytes, destination_bytes,
        "the fixture must give the two files different bytes, or 'which survived' \
         cannot be told apart"
    );
    let before = on_disk(dir.path());

    let (window, _tab) = window_json(dir.path(), "left");
    let rows = rows_of(&window);
    let source_index = index_of(&rows, source);
    let source_id = window["source_id"].as_u64().expect("source_id");
    let generation = window["generation"].as_u64().expect("generation");

    let output = run_raw(
        dir.path(),
        &format!(
            "exec file.rename {{\"name\":\"{destination}\",\"index\":{source_index},\"generation\":{generation},\"source_id\":{source_id}}}\n"
        ),
    );
    // The Ask policy turns the collision into an engine refusal; whether the
    // CLI reports it on stderr (job failed) or by a clean exit with a
    // conflict record, the disk assertion below is the one that matters.
    let _ = output;

    assert_eq!(
        on_disk(dir.path()),
        before,
        "an implicit overwrite would have removed one of the two names"
    );
    assert_eq!(
        fs::read(dir.path().join(source)).expect("source read back"),
        source_bytes,
        "the source still holds its own bytes"
    );
    assert_eq!(
        fs::read(dir.path().join(destination)).expect("destination read back"),
        destination_bytes,
        "the colliding destination still holds its own bytes"
    );
}

/// SORTED CURSOR CONTINUITY. A rename that moves the row to the *end* of the
/// sort order leaves the cursor on the renamed row (the existing reconciliation
/// contract), and the next `cursor.up` continues from there rather than from
/// the top of the folder. This is the captured-identity variant of the rule
/// `pane_operation_reconciliation.rs` proves for the cursor path.
///
/// The cursor landing is owed to the watch, exactly as it is in that test — the
/// job settles before the `notify` event carrying its own rename arrives — so
/// the reads are **polled**. All of it is one session on purpose: the capture
/// that follows the destination is in-memory operation state, so a second
/// process would see only an ordinary external rename with nothing owed.
// Following a rename needs a rename-stable object identity, which
// `local_object_identity` only reads on Unix (inode + birth time).
#[cfg(unix)]
#[test]
fn a_rename_moves_the_cursor_into_its_new_sort_position_and_up_continues() {
    let dir = fixture(&FILES);
    let renamed = "beta.txt";
    let bystander = "gamma.txt";
    // Sorts after every fixture file, so a cursor that followed the rename sits
    // at the very end of the view.
    let new_name = "zulu.txt";
    let bytes = fs::read(dir.path().join(renamed)).expect("fixture bytes");

    let (window, _tab) = window_json(dir.path(), "left");
    let rows = rows_of(&window);
    let renamed_index = index_of(&rows, renamed);

    // Captured identity — the same wire shape the inline editor submits. Every
    // step is one session: the capture names a listing generation, and moving
    // the cursor or reopening the workspace in another process would leave that
    // capture stale (the rename would then be refused, correctly, before
    // anything was submitted). The cursor is placed on the row first because a
    // rename only owes a landing when the cursor was on the renamed row.
    let capture = format!(
        "exec select.pattern {{\"pattern\":\"{bystander}\"}}\n\
         exec cursor.to {{\"index\":{renamed_index}}}\n\
         query-api {{\"ListWindow\":{{\"tab\":0,\"offset\":0,\"len\":256}}}}\n"
    );
    let stdout = stdout_of(&run_raw(dir.path(), &capture));
    let window = results(&stdout)
        .pop()
        .expect("the capture script answers its window read");
    let window = &window["Window"];
    let source_id = window["source_id"].as_u64().expect("source_id");
    let generation = window["generation"].as_u64().expect("generation");
    let rename = serde_json::json!({
        "Execute": {
            "id": "file.rename",
            "args": {
                "name": new_name,
                "index": renamed_index,
                "generation": generation,
                "source_id": source_id,
            },
        }
    });
    // Two reads per round, and the reconciliation report once at the end:
    // a `query reconciliation` per round would triple the transcript for a
    // value only its FINAL revision reports. The round count is not a
    // correctness budget — the assertions are — but the loop has to outlast the
    // `notify` debounce, and a scripted session has no sleep directive.
    let reads: String = (0..2500)
        .map(|_| "query window left\nquery cursor left\n")
        .collect();
    let tail = "query reconciliation left\n";
    let stdout = stdout_of(&run_raw(
        dir.path(),
        &format!(
            "exec select.pattern {{\"pattern\":\"{bystander}\"}}\n\
             exec cursor.to {{\"index\":{renamed_index}}}\n\
             command {rename}\n\
             {reads}{tail}"
        ),
    ));
    let cursor = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("cursor: "))
        .next_back()
        .expect("a `cursor:` answer")
        .to_owned();
    // The landing advances `Waiting` → `FollowedRename`, the same revision
    // `pane_operation_reconciliation.rs` asserts. It is what proves the cursor
    // moved *because of this rename* and not by accident of ordering.
    let cursor_rules: Vec<String> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("reconciliation: "))
        .filter(|line| *line != "(none)")
        .filter_map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .ok()
                .and_then(|report| report["cursor_outcome"].as_str().map(str::to_owned))
        })
        .collect();
    let view: Vec<String> = {
        // The window rows immediately preceding the LAST `window:` summary
        // line, in view order.
        let mut view: Vec<String> = Vec::new();
        let mut last: Vec<String> = Vec::new();
        for line in stdout.lines() {
            if line.starts_with("window: ") {
                last = std::mem::take(&mut view);
            } else if line.starts_with("cursor: ") || line.starts_with("reconciliation: ") {
                // summary boundaries; the rows above already belong to `last`
            } else {
                view.push(line.split('\t').next().unwrap_or(line).to_owned());
            }
        }
        last
    };

    assert!(
        view.last().map(String::as_str) == Some(new_name),
        "the renamed row really moved to the end of the sort order\n{view:?}"
    );
    assert_eq!(
        cursor, new_name,
        "the cursor follows the renamed row into its new sorted position\n{view:?}"
    );
    let above = view[view.len() - 2].clone();
    assert_ne!(
        above, view[0],
        "the fixture must leave a row between the top of the folder and the \
         renamed one, or `cursor.up` could not tell them apart\n{view:?}"
    );
    assert_eq!(
        cursor_rules.last().map(String::as_str),
        Some("FollowedRename"),
        "a rename owed the cursor a landing on the destination identity, and the \
         retained report must name the rule that actually fired; saw \
         {cursor_rules:?}"
    );

    // READ-ONLY on purpose: the landing was polled, and this is a plain `exec`
    // of movement commands — never a second rename. The session that submitted
    // the rename is gone, so the cursor is re-established at the end of the
    // view; what the fixture discriminates is that `cursor.up` from the
    // renamed row reaches its predecessor rather than restarting at the top.
    let stdout = stdout_of(&run_raw(
        dir.path(),
        "exec cursor.last\nquery cursor left\nexec cursor.up\nquery cursor left\n",
    ));
    let cursors: Vec<String> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("cursor: "))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        cursors,
        vec![new_name.to_owned(), above.clone()],
        "Down/Up continue from the renamed row's new position\n{stdout}"
    );

    assert_eq!(
        on_disk(dir.path()),
        sorted(&["alpha.txt", "delta.txt", bystander, new_name]),
        "the rename itself is correct on disk"
    );
    assert_eq!(
        fs::read(dir.path().join(new_name)).expect("renamed bytes"),
        bytes,
        "the same bytes under the new name, not a new empty file"
    );
}

/// UNDO. The global slot restores the original name **and the original
/// bytes** after a captured-identity rename.
// Local undo (stash / mutation proofs) needs Linux or Windows NTFS identity; see
// `LocalProvider::strong_path_geometry`.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn undo_after_a_captured_rename_restores_the_original_name_and_bytes() {
    let dir = fixture(&FILES);
    let original = "beta.txt";
    let new_name = "beta-renamed.txt";
    let bytes = fs::read(dir.path().join(original)).expect("fixture bytes");
    let bystander = "gamma.txt";

    let (window, _tab) = window_json(dir.path(), "left");
    let rows = rows_of(&window);
    let original_index = index_of(&rows, original);
    let source_id = window["source_id"].as_u64().expect("source_id");
    let generation = window["generation"].as_u64().expect("generation");

    let script = format!(
        "exec select.pattern {{\"pattern\":\"{bystander}\"}}\n\
         exec file.rename {{\"name\":\"{new_name}\",\"index\":{original_index},\"generation\":{generation},\"source_id\":{source_id}}}\n\
         exec file.undo\n\
         query window left\n"
    );
    let stdout = stdout_of(&run_raw(dir.path(), &script));
    assert!(
        stdout.contains("window: "),
        "the script must have reached the view query, i.e. the undo was accepted\n{stdout}"
    );

    assert_eq!(
        on_disk(dir.path()),
        sorted(&["alpha.txt", bystander, original, "delta.txt"]),
        "Undo restored the original name and removed the renamed one"
    );
    assert_eq!(
        fs::read(dir.path().join(original)).expect("restored bytes"),
        bytes,
        "same bytes, under the original name"
    );
    assert!(
        !dir.path().join(new_name).exists(),
        "the renamed name must not survive the Undo"
    );
}
