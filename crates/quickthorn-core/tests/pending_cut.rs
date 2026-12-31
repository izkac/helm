//! Pending cut: the Cut offer's own row state, separate from selection
//! (`file-interchange`'s "Pending cut is visible without becoming selection
//! state", change `pane-operation-reconciliation`, design decision 6 plus
//! trace correction 4).
//!
//! Driven the way a frontend drives it: rows are marked with
//! `select.toggle_at`, the Cut offer is staged with `file.clipboard_cut`, the
//! paste is `Command::ImportFiles` with `FileTransferIntent::Move`, and the
//! reconciled state is read back through `Query::ListWindow` — the panel poll
//! reconciliation hangs off.
//!
//! **Real files on a real directory.** The clipboard capture requires an exact
//! native OS path for every entry (`Query::ExportFiles`' `require_native`), so
//! these fixtures are a `tempfile::TempDir` behind `MountTable::platform_local`
//! rather than a `FakeVfs`. That also means every "did it move" assertion is a
//! read of the disk, not of core's own bookkeeping.
//!
//! Every expected value is derived from the fixture in code: names come from
//! the fixture list, view indices are looked up in the live window, and file
//! contents are compared against the bytes the fixture wrote.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, Command, ConflictPolicy, ErrorPolicy, FileTransferIntent, JobId, JobState,
    JobSubmission, PaneSide, Query, QueryResult, TabId, VPathRepr, WindowResult,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_vfs::{MountTable, VPath};

/// Distinct content per entry, so a file that lands the wrong bytes — or is
/// silently replaced by a same-named one — is visible rather than equal.
fn payload(n: usize) -> Vec<u8> {
    (0..(16 + n))
        .map(|i| ((i * 31 + n * 7) % 251) as u8)
        .collect()
}

/// Block until `predicate` holds, failing rather than hanging.
fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A real OS path as the wire spells a virtual one.
fn repr(path: &Path) -> VPathRepr {
    VPath::from_os_path(path)
        .expect("fixture paths are inside the local provider")
        .to_string()
        .into()
}

/// Sorted basenames of a real directory.
fn names_on_disk(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("the fixture directory must be readable")
        .map(|entry| {
            entry
                .expect("directory entry")
                .file_name()
                .to_str()
                .expect("fixture names are UTF-8")
                .to_owned()
        })
        .collect();
    names.sort();
    names
}

struct Fixture {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    root: tempfile::TempDir,
    names: Vec<String>,
}

impl Fixture {
    /// A source pane holding `names` (each with its own bytes) and an empty
    /// destination pane, both real directories.
    fn new(names: &[&str]) -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(root.path().join("src")).expect("src");
        std::fs::create_dir(root.path().join("dst")).expect("dst");
        for (n, name) in names.iter().enumerate() {
            std::fs::write(root.path().join("src").join(name), payload(n)).expect("fixture file");
        }
        let mut ws = Workspace::new(
            MountTable::platform_local(),
            VPath::from_os_path(&root.path().join("src")).expect("src path"),
            VPath::from_os_path(&root.path().join("dst")).expect("dst path"),
        )
        .expect("workspace must open");
        ws.attach_engine(Arc::new(quickthorn_ops::Engine::new(
            ws.vfs_provider(),
            ws.job_event_sink(),
        )));
        let fixture = Self {
            ws,
            registry: build_registry().expect("registry must build"),
            keymap: default_keymap().expect("shipped default keymap must load"),
            root,
            names: names.iter().map(|name| (*name).to_owned()).collect(),
        };
        let wanted = names.len();
        until("the source listing to settle", || {
            let window = fixture.peek();
            window.complete && window.total == wanted as u64
        });
        fixture
    }

    fn src(&self) -> PathBuf {
        self.root.path().join("src")
    }

    fn dst(&self) -> PathBuf {
        self.root.path().join("dst")
    }

    fn source_tab(&self) -> TabId {
        self.ws.column(PaneSide::Left).active().id()
    }

    fn send(&mut self, cmd: Command) -> Result<Option<QueryResult>, ApiError> {
        handle_command(&mut self.ws, &self.registry, cmd)
    }

    fn ask(&mut self, q: Query) -> Result<QueryResult, ApiError> {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, q)
    }

    fn execute(&mut self, id: &str, args: serde_json::Value) {
        self.send(Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        })
        .unwrap_or_else(|error| panic!("{id} must dispatch, got {error:?}"));
    }

    /// The source pane's window WITHOUT going through `Query::ListWindow`, so
    /// reading it never reconciles.
    fn peek(&self) -> WindowResult {
        self.ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .query_window(0, 256)
    }

    /// The source pane's window through the wire — the panel poll, which is
    /// what reconciliation hangs off.
    fn poll(&mut self) -> WindowResult {
        let tab = self.source_tab();
        match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: 256,
        }) {
            Ok(QueryResult::Window(window)) => window,
            other => panic!("Query::ListWindow must answer a window, got {other:?}"),
        }
    }

    fn index_of(&self, name: &str) -> u64 {
        let window = self.peek();
        window
            .rows
            .iter()
            .position(|row| row.name == name)
            .map(|at| at as u64)
            .unwrap_or_else(|| panic!("{name} must be in the source view"))
    }

    /// Mark `name` in the source pane, exactly as an Insert keystroke does.
    fn mark(&mut self, name: &str) {
        let index = self.index_of(name);
        self.execute("select.toggle_at", serde_json::json!({ "index": index }));
    }

    /// Put the cursor on `name`, exactly as a click on that rendered row does.
    fn cursor_to(&mut self, name: &str) {
        let index = self.index_of(name);
        self.execute("cursor.to", serde_json::json!({ "index": index }));
    }

    /// Marked names, read without polling so a test controls when — and
    /// whether — reconciliation runs.
    fn marked(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .peek()
            .rows
            .into_iter()
            .filter(|row| row.selected)
            .map(|row| row.name)
            .collect();
        names.sort();
        names
    }

    /// The names of the rows the current Cut offer still holds pending — the
    /// state under test, read the way a frontend will decorate its rows.
    fn pending(&self) -> Vec<String> {
        let tab = self.ws.column(PaneSide::Left).active();
        let mut names: Vec<String> = self
            .ws
            .pending_cut_entries(tab.id())
            .into_iter()
            .filter_map(|id| {
                tab.file()
                    .expect("file fixture")
                    .session()
                    .entry(id)
                    .map(|row| row.name)
            })
            .collect();
        names.sort();
        names
    }

    /// Pending-cut rows as the WIRE reports them: `Row::pending_cut` off the
    /// panel poll, which is the only thing a frontend can paint from.
    /// Deliberately separate from [`Self::pending`], which reads core's
    /// accessor — the two must agree, and a test that only read one could
    /// not tell an undecorated window from an empty offer.
    fn pending_on_the_wire(&mut self) -> Vec<String> {
        let mut names: Vec<String> = self
            .poll()
            .rows
            .into_iter()
            .filter(|row| row.pending_cut)
            .map(|row| row.name)
            .collect();
        names.sort();
        names
    }

    /// Marked rows as the wire reports them, from the same poll shape.
    fn selected_on_the_wire(&mut self) -> Vec<String> {
        let mut names: Vec<String> = self
            .poll()
            .rows
            .into_iter()
            .filter(|row| row.selected)
            .map(|row| row.name)
            .collect();
        names.sort();
        names
    }

    /// Stage a native Cut offer for the pane's chosen set (Ctrl+X).
    fn cut(&mut self) {
        self.execute("file.clipboard_cut", serde_json::Value::Null);
    }

    /// Stage a native Copy offer for the pane's chosen set (Ctrl+C), which
    /// replaces whatever offer the clipboard held.
    fn copy_offer(&mut self) {
        self.execute("file.clipboard_copy", serde_json::Value::Null);
    }

    /// Paste `names` into the destination pane as a Move — the shape the
    /// desktop's Cut paste and `quickthorn-cli`'s explicit import both submit.
    fn paste_move(&self, names: &[&str], conflict: ConflictPolicy) -> Command {
        let tab = self.ws.column(PaneSide::Right).active();
        let destination = quickthorn_api::FileDestination {
            pane: PaneSide::Right,
            tab: tab.id(),
            path: tab.file().expect("file fixture").path().to_string().into(),
            source_id: None,
            row: None,
        };
        Command::ImportFiles {
            options: Default::default(),
            destination,
            sources: names
                .iter()
                .map(|name| {
                    self.src()
                        .join(name)
                        .to_str()
                        .expect("fixture paths are UTF-8")
                        .to_owned()
                })
                .collect(),
            intent: FileTransferIntent::Move,
            conflict,
            error: ErrorPolicy::Continue,
        }
    }

    /// Copy `names` into the destination pane — the same capture seam a paste
    /// goes through, with the one difference that matters here: it removes
    /// nothing from the source directory.
    fn copy_out(&self, names: &[&str]) -> Command {
        Command::SubmitJob {
            submission: JobSubmission::Copy {
                options: Default::default(),
                sources: names
                    .iter()
                    .map(|name| repr(&self.src().join(name)))
                    .collect(),
                destination: repr(&self.dst()),
            },
            conflict: ConflictPolicy::Fail,
            error: ErrorPolicy::Continue,
        }
    }

    fn submit(&mut self, command: Command) -> JobId {
        match self.send(command) {
            Ok(Some(QueryResult::JobQueued(id))) => id,
            other => panic!("the command must answer with the queued job's id, got {other:?}"),
        }
    }

    fn job_state(&mut self, job: JobId) -> JobState {
        match self.ask(Query::Job { job }) {
            Ok(QueryResult::Job(Some(info))) => info.state,
            other => panic!("Query::Job must find {job}, got {other:?}"),
        }
    }

    /// Wait for `job` to reach a terminal state, reading only `Query::Job` so
    /// nothing reconciles while we wait.
    fn wait_terminal(&mut self, job: JobId) -> JobState {
        until("the job to reach a terminal state", || {
            self.job_state(job).is_terminal()
        });
        self.job_state(job)
    }

    /// Assert every fixture file is still where it started, byte for byte.
    fn assert_source_untouched(&self) {
        assert_eq!(
            names_on_disk(&self.src()),
            self.names,
            "no fixture file may leave the source directory"
        );
        for (n, name) in self.names.iter().enumerate() {
            assert_eq!(
                std::fs::read(self.src().join(name)).expect("fixture file must still be readable"),
                payload(n),
                "{name} must still hold its own bytes"
            );
        }
    }
}

// ------------------------------------------------------------------------ //
//                                 the tests                                 //
// ------------------------------------------------------------------------ //

/// Rule 1 and rule 2 in one shape: staging a Cut touches no file, keeps every
/// mark, and puts exactly the staged rows — and no others — into the pending
/// state.
#[test]
fn cutting_marked_files_keeps_them_on_disk_marked_and_pending() {
    let all = ["a.txt", "b.txt", "c.txt"];
    let cut = ["a.txt", "b.txt"];
    let mut fixture = Fixture::new(&all);
    for name in cut {
        fixture.mark(name);
    }
    let marked_before = fixture.marked();
    assert_eq!(
        marked_before,
        cut.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>(),
        "the fixture must start with exactly the cut set marked"
    );

    fixture.cut();

    fixture.assert_source_untouched();
    assert!(
        names_on_disk(&fixture.dst()).is_empty(),
        "a Cut that was never pasted must move nothing"
    );
    assert_eq!(
        fixture.marked(),
        marked_before,
        "Cut staging preserves marks — it must not clear or add one"
    );
    assert_eq!(
        fixture.pending(),
        cut.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>(),
        "exactly the staged rows are pending; the row that was not cut is not"
    );
}

/// Pending-cut is not a selection flag: over one fixture every combination
/// appears at once — a row that is only marked, one that is only pending, one
/// that is both, and one that is neither.
#[test]
fn pending_cut_and_selection_are_independently_observable() {
    let all = ["a.txt", "b.txt", "c.txt", "d.txt"];
    let mut fixture = Fixture::new(&all);

    // Nothing marked: the Cut stages the cursor's own row, so `b.txt` becomes
    // pending WITHOUT becoming selected.
    fixture.cursor_to("b.txt");
    fixture.cut();
    assert_eq!(fixture.pending(), vec!["b.txt".to_owned()]);
    assert!(
        fixture.marked().is_empty(),
        "staging a Cut must not mark the row it staged"
    );

    // A mark on a different row: marked-not-pending beside pending-not-marked.
    fixture.mark("a.txt");
    assert_eq!(fixture.marked(), vec!["a.txt".to_owned()]);
    assert_eq!(fixture.pending(), vec!["b.txt".to_owned()]);

    // And a row can be both.
    fixture.mark("b.txt");
    assert_eq!(
        fixture.marked(),
        vec!["a.txt".to_owned(), "b.txt".to_owned()]
    );
    assert_eq!(
        fixture.pending(),
        vec!["b.txt".to_owned()],
        "marking a pending row leaves it pending, and marks no other row pending"
    );

    // `c.txt` and `d.txt` are neither, which is what makes the three states
    // above distinguishable rather than a set that swallows the pane.
    let neither: Vec<String> = all
        .iter()
        .filter(|name| !fixture.marked().contains(&(*name).to_string()))
        .filter(|name| !fixture.pending().contains(&(*name).to_string()))
        .map(|name| (*name).to_owned())
        .collect();
    assert_eq!(neither, vec!["c.txt".to_owned(), "d.txt".to_owned()]);
}

/// Rule 3, the partial case: the sources the job PROVED it moved stop being
/// pending; an outstanding one stays pending and stays on disk.
#[test]
fn a_partial_cut_paste_leaves_only_the_outstanding_source_pending() {
    let all = ["a.txt", "b.txt", "c.txt"];
    let blocked = "b.txt";
    let mut fixture = Fixture::new(&all);
    // Already at the destination, with different bytes, so `Skip` leaves this
    // one alone and its source never moves.
    let squatter = payload(99);
    std::fs::write(fixture.dst().join(blocked), &squatter).expect("destination squatter");
    for name in all {
        fixture.mark(name);
    }
    fixture.cut();
    assert_eq!(
        fixture.pending(),
        all.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()
    );

    let paste = fixture.paste_move(&all, ConflictPolicy::Skip);
    let job = fixture.submit(paste);
    let state = fixture.wait_terminal(job);
    assert!(
        !state.is_clean_success(),
        "the fixture must leave one source unmoved; got {state:?}"
    );
    fixture.poll();

    assert_eq!(
        fixture.pending(),
        vec![blocked.to_owned()],
        "only the source that was not proven moved stays pending"
    );
    assert_eq!(
        names_on_disk(&fixture.src()),
        vec![blocked.to_owned()],
        "the moved sources really left the source directory, and the skipped one did not"
    );
    assert_eq!(
        std::fs::read(fixture.dst().join(blocked)).expect("destination file"),
        squatter,
        "a skipped move must not overwrite what was already there"
    );
    for (n, name) in all.iter().enumerate() {
        if *name == blocked {
            continue;
        }
        assert_eq!(
            std::fs::read(fixture.dst().join(name)).expect("moved file"),
            payload(n),
            "{name} must have arrived with its own bytes"
        );
    }
}

/// Rule 4: pasting the same accepted Cut again refers to the job that already
/// consumed it and submits no second destructive move — including after a
/// partial first paste, where the outstanding source is still sitting there.
#[test]
fn re_pasting_an_accepted_cut_refers_to_its_job_and_moves_nothing_else() {
    let all = ["a.txt", "b.txt"];
    let blocked = "b.txt";
    let mut fixture = Fixture::new(&all);
    let squatter = payload(99);
    std::fs::write(fixture.dst().join(blocked), &squatter).expect("destination squatter");
    for name in all {
        fixture.mark(name);
    }
    fixture.cut();

    let paste = fixture.paste_move(&all, ConflictPolicy::Skip);
    let job = fixture.submit(paste.clone());
    fixture.wait_terminal(job);
    fixture.poll();
    let src_after_first = names_on_disk(&fixture.src());
    let dst_after_first = names_on_disk(&fixture.dst());

    let refusal = fixture
        .send(paste)
        .expect_err("re-pasting an accepted Cut must be refused, not submitted again");

    assert!(
        refusal.reason.contains(&job.get().to_string()),
        "the refusal must name the job that already consumed this offer, got {:?}",
        refusal.reason
    );
    assert_eq!(
        names_on_disk(&fixture.src()),
        src_after_first,
        "a refused re-paste must move nothing that the first paste left behind"
    );
    assert_eq!(names_on_disk(&fixture.dst()), dst_after_first);
    assert_eq!(
        std::fs::read(fixture.dst().join(blocked)).expect("destination file"),
        squatter,
        "and it must not overwrite the destination either"
    );
    assert_eq!(
        fixture.pending(),
        vec![blocked.to_owned()],
        "the outstanding source stays pending after the refused re-paste"
    );
}

/// Rule 3's other half: the offer being replaced ends the pending state, and
/// ends it for the whole offer rather than one row at a time.
#[test]
fn replacing_the_offer_ends_the_pending_state_without_touching_the_files() {
    let all = ["a.txt", "b.txt", "c.txt"];
    let cut = ["a.txt", "b.txt"];
    let mut fixture = Fixture::new(&all);
    for name in cut {
        fixture.mark(name);
    }
    fixture.cut();
    assert_eq!(
        fixture.pending(),
        cut.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>(),
        "the fixture must start with a live Cut offer"
    );

    // Ctrl+C over the same rows: a new offer, and it is not a Cut.
    fixture.copy_offer();

    assert!(
        fixture.pending().is_empty(),
        "a replaced offer leaves nothing pending, got {:?}",
        fixture.pending()
    );
    assert_eq!(
        fixture.marked(),
        cut.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>(),
        "Copy staging preserves marks too"
    );
    fixture.assert_source_untouched();
}

/// Rule 5 in the shape core owns: a finished job never reaches past its own
/// offer. If a newer Cut was staged while the move was running, the
/// completion settles the offer it consumed and leaves the newer one exactly
/// as the user staged it.
#[test]
fn a_completed_move_never_disturbs_an_offer_staged_after_it() {
    let all = ["a.txt", "b.txt"];
    let first = "a.txt";
    let second = "b.txt";
    let mut fixture = Fixture::new(&all);

    fixture.cursor_to(first);
    fixture.cut();
    assert_eq!(fixture.pending(), vec![first.to_owned()]);
    let paste = fixture.paste_move(&[first], ConflictPolicy::Fail);
    let job = fixture.submit(paste);
    let state = fixture.wait_terminal(job);
    assert!(
        state.is_clean_success(),
        "the fixture's move must finish clean; got {state:?}"
    );

    // The job is terminal but nothing has polled yet: the user stages a new
    // Cut over a different row, which is the newer clipboard owner.
    fixture.cursor_to(second);
    fixture.cut();
    fixture.poll();

    assert_eq!(
        fixture.pending(),
        vec![second.to_owned()],
        "the newer offer survives the older job's completion intact"
    );
    assert_eq!(
        names_on_disk(&fixture.dst()),
        vec![first.to_owned()],
        "the completed move really moved its own source"
    );
    assert_eq!(
        names_on_disk(&fixture.src()),
        vec![second.to_owned()],
        "and left the newer offer's row alone"
    );
}

/// Rule 3 is about *moved* sources. A completed Copy proves its destination
/// was written, and proves nothing at all about the source — which is still
/// sitting there, still on the clipboard, still waiting to be moved.
#[test]
fn copying_a_pending_cut_source_leaves_it_pending() {
    let all = ["a.txt", "b.txt"];
    let copied = "a.txt";
    let mut fixture = Fixture::new(&all);
    fixture.cursor_to(copied);
    fixture.cut();
    assert_eq!(fixture.pending(), vec![copied.to_owned()]);

    let command = fixture.copy_out(&[copied]);
    let job = fixture.submit(command);
    let state = fixture.wait_terminal(job);
    assert!(
        state.is_clean_success(),
        "the fixture's copy must finish clean; got {state:?}"
    );
    fixture.poll();

    assert_eq!(
        fixture.pending(),
        vec![copied.to_owned()],
        "a copied source has not moved, so it is still pending its cut"
    );
    fixture.assert_source_untouched();
    assert_eq!(
        std::fs::read(fixture.dst().join(copied)).expect("the copy must exist"),
        payload(0),
        "the copy really landed, so the pending state above survived a proven job"
    );
}

// --------------------------------------------------------------- the wire ---
//
// Everything above reads core's own `Workspace::pending_cut_entries`. These
// read `Row::pending_cut` off `Query::ListWindow` instead — the field a
// frontend actually paints from, and the one thing that makes the state
// reachable from `quickthorn-cli`, `quickthorn-tui` and the webview at all.

/// The four states a row can be in, all present at once in one window, read
/// through the wire. Both flags are decorated independently, so a row may be
/// marked, pending-cut, both, or neither.
#[test]
fn the_wire_carries_pending_cut_independently_of_selection() {
    let all = ["a.txt", "b.txt", "c.txt", "d.txt"];
    // The fixture's own inputs — every expectation below is derived from
    // these three, not from a literal.
    let staged = ["a.txt", "b.txt"];
    let unmarked_after_staging = "b.txt";
    let marked_after_staging = "c.txt";
    let mut fixture = Fixture::new(&all);

    // Stage from the marks, then move the marks: `a.txt` stays both,
    // `b.txt` becomes pending-only, `c.txt` becomes marked-only, and
    // `d.txt` is neither. The two sets have to be able to drift apart, or
    // one is just a rename of the other.
    for name in staged {
        fixture.mark(name);
    }
    fixture.cut();
    fixture.mark(unmarked_after_staging);
    fixture.mark(marked_after_staging);
    let marked: Vec<&str> = all
        .iter()
        .copied()
        .filter(|name| {
            (staged.contains(name) || *name == marked_after_staging)
                && *name != unmarked_after_staging
        })
        .collect();

    let window = fixture.poll();
    let mut pending: Vec<&str> = window
        .rows
        .iter()
        .filter(|row| row.pending_cut)
        .map(|row| row.name.as_str())
        .collect();
    let mut selected: Vec<&str> = window
        .rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.name.as_str())
        .collect();
    pending.sort_unstable();
    selected.sort_unstable();
    let mut expected_pending = staged.to_vec();
    expected_pending.sort_unstable();
    let mut expected_marked = marked;
    expected_marked.sort_unstable();

    assert_eq!(
        pending, expected_pending,
        "exactly the staged rows are pending on the wire, whatever the marks did after"
    );
    assert_eq!(
        selected, expected_marked,
        "the marks are the user's own, and staging never changed them"
    );
    assert_eq!(
        pending,
        fixture.pending(),
        "the wire and core's own accessor must name the same rows"
    );

    // All four combinations, so neither flag can be a rename of the other.
    let combinations: Vec<(bool, bool)> = window
        .rows
        .iter()
        .map(|row| (row.selected, row.pending_cut))
        .collect();
    for wanted in [(true, false), (false, true), (true, true), (false, false)] {
        assert!(
            combinations.contains(&wanted),
            "the fixture must show (selected, pending_cut) = {wanted:?}; got {combinations:?}"
        );
    }
}

/// A tab showing find results is showing hits from anywhere under the search
/// root, whose ids are the find session's, not this listing's. Pending-cut is
/// never decorated there — even when the hits happen to be the very rows the
/// offer holds, which is the case this fixture deliberately builds.
#[test]
fn find_results_rows_never_carry_pending_cut() {
    let all = ["a.txt", "b.txt"];
    let mut fixture = Fixture::new(&all);
    for name in all {
        fixture.mark(name);
    }
    fixture.cut();
    let staged = fixture.pending_on_the_wire();
    assert_eq!(
        staged.len(),
        all.len(),
        "the directory branch must decorate every staged row first"
    );

    let root = VPath::from_os_path(&fixture.src())
        .expect("fixture root maps into VFS space")
        .display();
    fixture.execute(
        "find.start",
        serde_json::json!({ "name": "*.txt", "root": root }),
    );
    let wanted = all.len() as u64;
    until("the find walk to report its hits", || {
        match fixture.ask(Query::Find {
            offset: 0,
            len: 256,
        }) {
            Ok(QueryResult::Find(result)) => result.window.total >= wanted,
            other => panic!("Query::Find must answer, got {other:?}"),
        }
    });
    fixture.execute("find.feed_to_listbox", serde_json::Value::Null);

    let window = fixture.poll();
    assert_eq!(
        window.total, wanted,
        "the tab must now be showing the find hits"
    );
    assert!(
        window.rows.iter().all(|row| !row.pending_cut),
        "a find-results row is a hit, not one of this listing's rows: {:?}",
        window
            .rows
            .iter()
            .map(|row| (row.name.clone(), row.pending_cut))
            .collect::<Vec<_>>()
    );
}

/// `file.clipboard_offer_lost`: the frontend that owns the OS clipboard says
/// the offer never reached it, or no longer owns it. The pending state ends —
/// nothing else does. Marks stay, and no file is touched.
#[test]
fn a_lost_clipboard_offer_ends_the_pending_state_and_nothing_else() {
    let all = ["a.txt", "b.txt", "c.txt"];
    let cut = ["a.txt", "b.txt"];
    let mut fixture = Fixture::new(&all);
    for name in cut {
        fixture.mark(name);
    }
    fixture.cut();
    let marked_before = fixture.selected_on_the_wire();
    assert_eq!(
        fixture.pending_on_the_wire(),
        cut.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>(),
        "the fixture must start with the cut set pending"
    );

    fixture.execute("file.clipboard_offer_lost", serde_json::Value::Null);

    assert!(
        fixture.pending_on_the_wire().is_empty(),
        "an offer that no longer owns the clipboard holds no row pending"
    );
    assert_eq!(
        fixture.selected_on_the_wire(),
        marked_before,
        "losing the offer is not a selection change"
    );
    fixture.assert_source_untouched();
    assert!(
        names_on_disk(&fixture.dst()).is_empty(),
        "losing an offer moves nothing"
    );
}

/// `clipboard.clear`: the clipboard was emptied on purpose, so the Cut that was
/// on it is over. It is not a `file.` command, so it also works while a folder
/// tree has the keyboard.
#[test]
fn clearing_the_clipboard_ends_a_pending_cut_and_touches_no_file() {
    let mut fixture = Fixture::new(&["a.txt", "b.txt"]);
    fixture.mark("a.txt");
    fixture.cut();
    assert_eq!(fixture.pending_on_the_wire(), vec!["a.txt".to_owned()]);
    let marked_before = fixture.selected_on_the_wire();

    fixture.execute("clipboard.clear", serde_json::Value::Null);

    assert!(fixture.pending_on_the_wire().is_empty());
    assert_eq!(fixture.selected_on_the_wire(), marked_before);
    fixture.assert_source_untouched();
    // Nothing pending is not an error: the clipboard may hold anything.
    fixture.execute("clipboard.clear", serde_json::Value::Null);
}

/// Task 2.4b, gap 1: a context-menu Cut is aimed at the row the pointer opened
/// the menu over, which is not the cursor's row. So the four clipboard
/// commands take the same optional row address `Query::ExportFiles` already
/// carries — `fallback_index` — and a frontend stages THAT row's offer through
/// the command that owns the staging, instead of through the query, which
/// stages nothing at all.
///
/// Producer: the desktop clipboard controller and any `quickthorn-cli` script
/// (`exec file.clipboard_cut {"fallback_index": n}`). Consumer:
/// [`quickthorn_core::Workspace::capture_clipboard_files`], whose staged offer is
/// read back here through `Row::pending_cut`.
#[test]
fn a_clipboard_cut_addressed_at_a_row_stages_that_row_rather_than_the_cursor() {
    let all = ["a.txt", "b.txt", "c.txt"];
    let mut fixture = Fixture::new(&all);

    // The cursor is deliberately on a different row, so a command that ignored
    // the address would stage a named, visibly wrong row instead.
    let cursor_row = all[0].to_owned();
    let addressed_row = all[2].to_owned();
    assert_ne!(cursor_row, addressed_row);
    fixture.cursor_to(&cursor_row);
    let index = fixture.index_of(&addressed_row);

    fixture.execute(
        "file.clipboard_cut",
        serde_json::json!({ "fallback_index": index }),
    );

    assert_eq!(
        fixture.pending_on_the_wire(),
        vec![addressed_row.clone()],
        "the addressed row is the one the offer holds pending"
    );
    assert_eq!(
        fixture.pending(),
        vec![addressed_row],
        "core's own accessor must name the same row the wire painted"
    );
    assert!(
        fixture.selected_on_the_wire().is_empty(),
        "addressing a row is not marking it"
    );
    fixture.assert_source_untouched();
}

/// The address is optional and additive: a caller that omits it behaves
/// exactly as it does today. `null` (what a bare Ctrl+X chord dispatches) and
/// an empty object both stage the cursor's row, and a chosen set still wins
/// over an address — the same precedence `Workspace::export_files` applies to
/// `Query::ExportFiles`.
#[test]
fn the_clipboard_row_address_is_optional_and_never_beats_a_chosen_set() {
    let all = ["a.txt", "b.txt", "c.txt"];
    let mut fixture = Fixture::new(&all);
    let cursor_row = all[1].to_owned();
    fixture.cursor_to(&cursor_row);

    fixture.execute("file.clipboard_cut", serde_json::Value::Null);
    assert_eq!(
        fixture.pending_on_the_wire(),
        vec![cursor_row.clone()],
        "a bare chord dispatch (args: null) still stages the cursor's row"
    );

    fixture.execute("file.clipboard_offer_lost", serde_json::Value::Null);
    fixture.execute("file.clipboard_cut", serde_json::json!({}));
    assert_eq!(
        fixture.pending_on_the_wire(),
        vec![cursor_row.clone()],
        "an empty argument object is the same absent address"
    );

    // A mark on a row that is neither the cursor's nor the addressed one: the
    // chosen set is what a Cut stages, and the address is not consulted.
    fixture.execute("file.clipboard_offer_lost", serde_json::Value::Null);
    let marked_row = all[0].to_owned();
    let addressed_row = all[2].to_owned();
    fixture.mark(&marked_row);
    let index = fixture.index_of(&addressed_row);
    fixture.execute(
        "file.clipboard_cut",
        serde_json::json!({ "fallback_index": index }),
    );
    assert_eq!(
        fixture.pending_on_the_wire(),
        vec![marked_row],
        "the marked set wins over a row address, exactly as it does for Query::ExportFiles"
    );
    assert!(
        !fixture.pending_on_the_wire().contains(&addressed_row),
        "the addressed row must not join a chosen set it is not part of"
    );
    fixture.assert_source_untouched();
}
