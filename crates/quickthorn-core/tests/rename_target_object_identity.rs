//! Review-fix round 1 (`pane-inline-rename`, finding 4/5): the **read-only**
//! object-identity evidence an inline rename draft needs.
//!
//! `FilePanel` holds a rename draft across a listing refresh, and until this
//! exists the only core answer available to it was `select.context_prepare` —
//! which places the cursor and **replaces the whole selection, hidden marks
//! included** (`crates/quickthorn-core/src/workspace/selection.rs`). A watch-driven
//! listing batch landing under an open editor therefore destroyed unrelated
//! marks, contradicting the capability's "regardless of unrelated marks" and
//! the contract pinned by
//! `crates/quickthorn-core/tests/rename_captured_target.rs::captured_target_wins_over_the_cursor_and_keeps_marks`
//! ("marks are independent of the captured rename target").
//!
//! The queries this file pins are the replacement:
//!
//! - Core mints the per-object token onto the listing row itself
//!   (`Row::entry_token`), so a frontend captures it together with the row it
//!   opened the editor on; no separate query mints it.
//! - `Query::RenameTargetValidate` re-derives the token for the row at a
//!   captured index under the claimed listing generation and answers whether
//!   it is still the **same object**. It is a `&self` read: no cursor write,
//!   no selection write, no keyboard-range reset.
//!
//! Every fixture below discriminates: the replacement object is put at the
//! **same index with the same basename** as the captured one, so a check that
//! keyed on position or name alone would accept it and fail this file.
//! `FakeVfs` gives a fresh `object_identity` to a replacement object
//! (`crates/quickthorn-testkit/tests/object_identity.rs`), which is what makes the
//! two distinguishable at all.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{PaneSide, Query, QueryResult, WindowResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_testkit::{FakeVfs, WatchScript};
use quickthorn_vfs::{DeleteMode, MountTable, RenameOptions, VPath, VfsProvider};
use serde_json::{json, Value};

const LEFT: &str = "/left";
const RIGHT: &str = "/right";
/// The object the draft is captured on, whose index stays index 1 throughout.
const CAPTURED: &str = "beta.txt";

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// `alpha.txt`, `beta.txt`, `gamma.log`, `nested` — four rows so a replacement
/// can be swapped in at the captured index rather than at the end.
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
            .expect("query must succeed")
    }

    fn exec(&mut self, id: &str, args: Value) -> Result<(), quickthorn_api::ApiError> {
        handle_command(
            &mut self.ws,
            &self.registry,
            quickthorn_api::Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args,
            },
        )
        .map(|_| ())
    }

    fn window(&mut self, pane: PaneSide) -> WindowResult {
        let tab = self.tab(pane);
        match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: 64,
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

    fn focus(&mut self, name: &str) {
        let index = self.index_of(name);
        self.exec("cursor.to", json!({ "index": index }))
            .expect("cursor.to must succeed");
    }

    fn mark(&mut self, name: &str) {
        let index = self.index_of(name);
        self.exec("select.toggle_at", json!({ "index": index }))
            .expect("select.toggle_at must succeed");
    }

    /// The rows currently marked, by name — what `select.context_prepare`'s
    /// selection replacement would silently destroy.
    fn marks(&mut self) -> Vec<String> {
        self.window(PaneSide::Left)
            .rows
            .iter()
            .filter(|row| row.selected)
            .map(|row| row.name.clone())
            .collect()
    }

    fn cursor_index(&mut self) -> Option<u64> {
        self.window(PaneSide::Left).cursor_index
    }

    /// The token an editor captures for the row at `index` — read from the
    /// window exactly the way `FilePanel` reads it (`Row::entry_token`), so
    /// these tests drive the production capture path rather than a bespoke
    /// one.
    fn target_token(&mut self, index: u64) -> (String, u64, u64) {
        let window = self.window(PaneSide::Left);
        let row = window
            .rows
            .get(index as usize)
            .unwrap_or_else(|| panic!("row {index} must be rendered"));
        (
            row.entry_token
                .clone()
                .expect("the session must mint a token"),
            window.generation,
            window.source_id,
        )
    }

    /// Ask whether the row at `index` under `generation`/`source_id` is still
    /// the object `token` was minted for.
    fn validate(&mut self, index: u64, generation: u64, source_id: u64, token: &str) -> bool {
        let tab = self.tab(PaneSide::Left);
        match self.ask(Query::RenameTargetValidate {
            tab,
            index,
            generation,
            source_id,
            entry_token: token.to_owned(),
        }) {
            QueryResult::RenameTarget(target) => target.same_object,
            other => panic!("expected QueryResult::RenameTarget, got {other:?}"),
        }
    }

    /// Current names in the left pane, via the provider (not the window).
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .vfs
            .list(&vp(LEFT), quickthorn_vfs::ListOptions::default())
            .expect("list")
            .map(|entry| entry.expect("entry").name.display())
            .collect();
        names.sort();
        names
    }

    /// Wait for every queued job to stop moving on its own.
    fn settle(&mut self) {
        until("every queued job to settle", || {
            match self.ask(Query::Jobs) {
                QueryResult::Jobs(jobs) => jobs.iter().all(|job| {
                    job.state.is_terminal()
                        || job.state == quickthorn_api::JobState::AwaitingDecision
                }),
                other => panic!("expected QueryResult::Jobs, got {other:?}"),
            }
        });
    }

    fn watch_script(&self) -> WatchScript {
        self.vfs.watch_script(&vp(LEFT))
    }

    /// Re-enumerate the way a watcher does when incremental tracking is not
    /// enough, then wait for the epoch to move (work, not wall-clock).
    fn refresh(&mut self) {
        let before = self
            .ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .generation();
        self.watch_script().emit(quickthorn_vfs::WatchEvent {
            path: vp(LEFT),
            kind: quickthorn_vfs::WatchEventKind::Rescan,
        });
        until("the refresh to re-enumerate the left pane", || {
            self.ws
                .column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .generation()
                != before
        });
    }
}

fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Finding 4's contract: asking about the captured target must not place the
/// cursor and must not replace the selection. `select.context_prepare` — the
/// call this replaces — does both, so this fixture marks a row that is NOT the
/// captured one and then asserts it survives the query untouched.
#[test]
fn validating_a_captured_target_is_read_only_for_cursor_and_marks() {
    let mut panel = Panel::open();
    let captured = panel.index_of(CAPTURED);
    let (token, generation, source_id) = panel.target_token(captured);

    // One unrelated mark and a cursor deliberately somewhere else. The marked
    // row differs from the captured one so a selection replacement is visible.
    panel.mark("alpha.txt");
    panel.focus("gamma.log");
    let marks_before = panel.marks();
    let cursor_before = panel.cursor_index();
    assert_eq!(
        marks_before,
        vec!["alpha.txt".to_owned()],
        "fixture: one mark"
    );
    assert_ne!(
        cursor_before,
        Some(captured),
        "fixture: the cursor must NOT be on the captured row"
    );

    let same = panel.validate(captured, generation, source_id, &token);
    assert!(
        same,
        "the same object under the same generation must validate"
    );

    assert_eq!(
        panel.marks(),
        marks_before,
        "validating a capture must not replace the selection (this is the \
         mark-destroying `select.context_prepare` defect)"
    );
    assert_eq!(
        panel.cursor_index(),
        cursor_before,
        "validating a capture must not place the cursor on the target"
    );
}

/// The token follows the object across a refresh: the listing re-enumerated,
/// the generation moved, and the same file is still the row at the captured
/// index — so the fresh token is the SAME token and validation reattaches with
/// the fresh generation.
#[test]
fn the_token_survives_a_refresh_that_keeps_the_same_object() {
    let mut panel = Panel::open();
    let captured = panel.index_of(CAPTURED);
    let (token, generation, source_id) = panel.target_token(captured);

    panel.refresh();
    let (fresh_token, fresh_generation, fresh_source) = panel.target_token(captured);
    assert_ne!(
        fresh_generation, generation,
        "fixture: the refresh must actually supersede the captured generation"
    );
    assert_eq!(fresh_source, source_id, "fixture: same listing source");
    assert_eq!(
        fresh_token, token,
        "the same object re-listed must keep its identity token"
    );
    assert!(
        panel.validate(captured, fresh_generation, fresh_source, &token),
        "the captured token must still validate on the fresh generation"
    );
}

/// Finding 5: a replacement object at the **same index with the same
/// basename** must not be adopted. The captured token must stop validating, so
/// a check that compared `name` alone would accept the impostor and fail here.
#[test]
fn a_same_index_same_basename_replacement_is_not_the_same_object() {
    let mut panel = Panel::open();
    let captured = panel.index_of(CAPTURED);
    let (token, generation, source_id) = panel.target_token(captured);

    // Remove the captured object and put a DIFFERENT object at the same path.
    // `FakeVfs`'s replacement gets a fresh `object_identity` (see
    // `crates/quickthorn-testkit/tests/object_identity.rs`), which is what makes the
    // impostor distinguishable at all.
    let victim = vp("/left/beta.txt");
    let impostor_source = vp("/left/gamma.log");
    panel
        .vfs
        .delete(&victim, DeleteMode::Single)
        .expect("delete");
    panel
        .vfs
        .rename(&impostor_source, &victim, RenameOptions::default())
        .expect("the impostor must take the captured path");
    panel.refresh();

    let row = &panel.window(PaneSide::Left).rows[panel.index_of(CAPTURED) as usize];
    assert_eq!(
        row.name, CAPTURED,
        "fixture: the impostor must wear the captured basename"
    );
    let (impostor_token, fresh_generation, fresh_source) = panel.target_token(captured);
    assert_eq!(
        fresh_source, source_id,
        "fixture: the refresh keeps the same listing source"
    );
    assert_ne!(
        fresh_generation, generation,
        "fixture: the refresh must supersede the captured generation"
    );
    assert_ne!(
        impostor_token, token,
        "a different object at the same index and basename must mint a \
         different token — identity, never position or name"
    );
    assert!(
        !panel.validate(captured, fresh_generation, fresh_source, &token),
        "the superseded token must not validate against the impostor"
    );
    // The direction that matters for the shell: the impostor's own token is
    // valid, so a reattached draft would rename the replacement.
    assert!(
        panel.validate(captured, fresh_generation, fresh_source, &impostor_token),
        "fixture: the impostor is a real, resolvable row"
    );
}

/// The identity ingredient must actually decide: a replacement that reuses the
/// **same slot stamp** as the captured object, at the same index and basename,
/// with the same generation movement — only the provider's `ObjectIdentity`
/// separates them.
///
/// This is the case a slot-stamp-only token cannot see. The object is removed
/// by a watch patch (freeing its slot for reuse) and a NEW object is written
/// at the same path before the next watch event lands, so the insert recycles
/// the very slot the removal freed and takes the same stamp while carrying a
/// fresh identity.
#[test]
fn a_replacement_that_reuses_the_slot_stamp_is_still_a_different_object() {
    let mut panel = Panel::open();
    let captured = panel.index_of(CAPTURED);
    let (token, generation, source_id) = panel.target_token(captured);

    // Watch-driven removal first, so the slot is genuinely freed and its
    // generation is observable; then a new object lands at the same path.
    // The events name the member itself, so the listing really drops the old
    // object and really adds the replacement (UX-08: the captured token is
    // followed across generations, so a fixture whose listing still held the
    // old object would - correctly - validate it).
    let victim = vp("/left/beta.txt");
    let script = panel.watch_script();
    panel
        .vfs
        .delete(&victim, DeleteMode::Single)
        .expect("delete");
    script.emit(quickthorn_vfs::WatchEvent {
        path: victim.clone(),
        kind: quickthorn_vfs::WatchEventKind::Deleted,
    });
    until("the removal to land as an ordinary watch batch", || {
        panel.window(PaneSide::Left).generation != generation
    });

    let mut handle = panel
        .vfs
        .write(&victim, quickthorn_vfs::WriteOptions::default())
        .expect("write must open");
    handle
        .write_all(b"a replacement object")
        .expect("write must land");
    handle.finish().expect("write must publish");

    let removed_generation = panel.window(PaneSide::Left).generation;
    script.emit(quickthorn_vfs::WatchEvent {
        path: victim.clone(),
        kind: quickthorn_vfs::WatchEventKind::Created,
    });
    until("the replacement to land as an ordinary watch batch", || {
        panel.window(PaneSide::Left).generation != removed_generation
    });

    let row = &panel.window(PaneSide::Left).rows[panel.index_of(CAPTURED) as usize];
    assert_eq!(
        row.name, CAPTURED,
        "fixture: same basename at the captured index"
    );
    let (fresh_token, fresh_generation, fresh_source) = panel.target_token(captured);
    assert_eq!(fresh_source, source_id, "fixture: same listing source");
    assert_ne!(
        fresh_generation, generation,
        "fixture: the watch batches must supersede the captured generation"
    );
    assert_ne!(
        fresh_token, token,
        "a replacement with a fresh object identity must mint a different token"
    );
    assert!(
        !panel.validate(captured, fresh_generation, fresh_source, &token),
        "the captured token must not validate against the replacement, even \
         though position, basename and slot stamp all agree"
    );
    assert!(
        panel.validate(captured, fresh_generation, fresh_source, &fresh_token),
        "fixture: the replacement is a real, resolvable row"
    );
}

/// A token from a superseded listing (stale generation) is never resolved
/// against a slot that generation no longer describes: it is followed to the
/// object it names (UX-08). The same object re-listed still validates; a
/// token no row carries, or no token at all, does not.
#[test]
fn a_stale_generation_validates_only_by_object_token() {
    let mut panel = Panel::open();
    let captured = panel.index_of(CAPTURED);
    let (token, generation, source_id) = panel.target_token(captured);

    panel.refresh();

    assert!(
        panel.validate(captured, generation, source_id, &token),
        "the same object re-listed under a newer generation is still the \
         captured object"
    );
    assert!(
        !panel.validate(captured, generation, source_id, "oid:ffffffffffffffff"),
        "a token minted for generation {generation} that no row carries must \
         not validate"
    );
    assert!(
        !panel.validate(captured, generation, source_id, ""),
        "without a token a stale generation proves nothing"
    );
}

/// An out-of-range index answers the honest "not the same object" instead of
/// an error or a panic, so the shell can suspend the draft on a missing row.
#[test]
fn a_missing_row_answers_not_the_same_object() {
    let mut panel = Panel::open();
    let first_content = panel
        .window(PaneSide::Left)
        .rows
        .iter()
        .position(|row| !row.is_parent)
        .expect("a content row") as u64;
    let (token, generation, source_id) = panel.target_token(first_content);

    let beyond = 99;
    assert!(
        !panel.validate(beyond, generation, source_id, "oid:ffffffffffffffff"),
        "an index past the end of the listing with a token no row carries is \
         not the captured object"
    );
    // UX-08: a real token is followed to its object even when the captured
    // index no longer addresses it.
    assert!(
        panel.validate(beyond, generation, source_id, &token),
        "the captured object is found by its token wherever it sits now"
    );
}

/// The captured token is enforced at the MUTATION boundary too, not only by the
/// read-only validation query: core checks it under the same lock hold that
/// resolves the row, so a slot recycled between the frontend's revalidation and
/// the dispatch cannot be renamed in the captured object's place.
#[test]
fn file_rename_refuses_a_superseded_object_token() {
    let mut panel = Panel::open();
    let captured = panel.index_of(CAPTURED);
    let (token, generation, source_id) = panel.target_token(captured);

    // Put a different object at the same index and basename.
    let victim = vp("/left/beta.txt");
    panel
        .vfs
        .delete(&victim, DeleteMode::Single)
        .expect("delete");
    panel
        .vfs
        .rename(&vp("/left/gamma.log"), &victim, RenameOptions::default())
        .expect("the impostor must take the captured path");
    panel.refresh();

    let (_, fresh_generation, fresh_source) = panel.target_token(captured);
    assert_ne!(
        fresh_generation, generation,
        "fixture: the generation moved on"
    );
    assert_eq!(fresh_source, source_id, "fixture: the source did not");

    let tab = panel.tab(PaneSide::Left).get();
    let refused = panel.exec(
        "file.rename",
        json!({
            "name": "impostor-renamed.txt",
            "index": captured,
            "generation": fresh_generation,
            "source_id": fresh_source,
            "pane": "left",
            "tab": tab,
            "entry_token": token,
        }),
    );
    assert_eq!(
        refused
            .expect_err("the superseded token must be refused")
            .kind,
        quickthorn_api::ApiErrorKind::ContextScopeStale,
        "a recycled slot must refuse with the existing stale-scope error"
    );
    panel.settle();
    assert!(
        !panel.names().contains(&"impostor-renamed.txt".to_owned()),
        "a refused rename writes nothing"
    );
    assert!(panel.names().contains(&CAPTURED.to_owned()));
}

/// The same dispatch succeeds while the token still identifies the row, so the
/// check refuses the impostor without refusing the honest capture.
#[test]
fn file_rename_accepts_the_captured_object_token() {
    let mut panel = Panel::open();
    let captured = panel.index_of(CAPTURED);
    let (token, generation, source_id) = panel.target_token(captured);

    let tab = panel.tab(PaneSide::Left).get();
    panel
        .exec(
            "file.rename",
            json!({
                "name": "beta-renamed.txt",
                "index": captured,
                "generation": generation,
                "source_id": source_id,
                "pane": "left",
                "tab": tab,
                "entry_token": token,
            }),
        )
        .expect("the captured object's own token must dispatch");
    panel.settle();
    assert!(
        panel.names().contains(&"beta-renamed.txt".to_owned()),
        "the rename landed, got {:?}",
        panel.names()
    );
}

/// The rename name grammar at its boundaries: every refusal here is a
/// deliberate cross-platform decision, documented in `docs/running-quickthorn.md`,
/// not an accident of the string checks.
///
/// `\` is the interesting one: it is a LEGAL Linux filename character and Quickthorn
/// still refuses it, because the same name is a path separator on Windows and
/// one product needs one name grammar. The refusals are asserted through a real
/// dispatch (no job is queued, nothing is written), and the accepted cases are
/// asserted to really land — so a guard that refused too much would fail here
/// just as loudly as one that refused too little.
#[test]
fn the_rename_name_grammar_is_deliberate_at_its_boundaries() {
    // Refused: a legal Linux basename carrying a Windows separator.
    let mut panel = Panel::open();
    let captured = panel.index_of(CAPTURED);
    let (token, generation, source_id) = panel.target_token(captured);
    let tab = panel.tab(PaneSide::Left).get();
    let rename = |panel: &mut Panel, name: &str| {
        panel.exec(
            "file.rename",
            json!({
                "name": name,
                "index": captured,
                "generation": generation,
                "source_id": source_id,
                "pane": "left",
                "tab": tab,
                "entry_token": token,
            }),
        )
    };

    for refused in ["report\\final.txt", "  ", "/absolute.txt", "..", "."] {
        let outcome = rename(&mut panel, refused);
        assert_eq!(
            outcome.expect_err("`{refused}` must be refused").kind,
            quickthorn_api::ApiErrorKind::InvalidPath,
            "`{refused}` must refuse as an invalid name"
        );
    }
    assert!(
        panel.names().contains(&CAPTURED.to_owned()),
        "a refused name writes nothing"
    );

    // Accepted, deliberately: surrounding whitespace is a real filename.
    rename(&mut panel, " x ").expect("a padded name is legal");
    panel.settle();
    assert!(
        panel.names().contains(&" x ".to_owned()),
        "` x ` is a legal basename and must land, got {:?}",
        panel.names()
    );
}
