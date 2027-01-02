//! Captured operation intent, and terminal-outcome reconciliation of the
//! marks it was submitted with (`selection-model` / `workspace-session`).
//!
//! # Why a capture is needed at all
//! A per-file outcome row (`quickthorn_ops::FileOutcomeRow::Settled`) names the
//! item's **destination** — `PlanItem::target()`, the path that was created
//! or written — and nothing else. It carries neither the source path nor an
//! [`EntryId`]. So once a source and its destination are spelled differently
//! (a rename, a rename-on-collision, a cross-provider naming difference)
//! nothing in the outcome can answer "which marked source is this row
//! about". The pairing has to be recorded at submission, where both halves
//! are still known, which is what [`Workspace::plan_operation_capture`] does.
//!
//! # What reconciliation is allowed to do
//! Exactly one thing: remove the mark of a captured source the job's outcome
//! *proves* succeeded, and only while the tab's enumeration epoch, selection
//! revision and context revision are still the ones the capture recorded.
//! "Not proven succeeded" always means "leave it marked".
//!
//! Proof comes in two shapes — see [`Proof`]:
//!
//! - **The whole job.** The job reached a clean terminal state, which the
//!   engine grants only when it recorded no failure and skipped nothing, so
//!   every captured source succeeded.
//! - **One row at a time.** Otherwise, only a captured destination carrying
//!   an explicit [`FileOutcomeResult::Succeeded`] row is proven. A `Failed`
//!   row, a `Skipped` row, a `Pending` row, an `Expired` row (the retention
//!   limit talking, not an outcome) and a source with no row at all (what a
//!   cancelled job leaves behind) all keep their marks.
//!
//! ## Directory sources, and what "unprovable" costs
//! The engine emits **no** per-file outcome row for a directory-shaped plan
//! item — a copy's `ensure_dir`, a directory move/rename, a directory remove
//! (`quickthorn_ops`' `is_file_item`). So per-row proof can never reach a marked
//! *directory*, which is one of the most ordinary things a user marks. The
//! whole-job path is what covers it: a clean copy of `photos/` clears its
//! mark. A job that did **not** finish clean falls back to per-row proof, and
//! there a directory source genuinely cannot be proven — its mark stays,
//! alongside whatever else that job failed or skipped.
//!
//! The same split explains the retention residue. The engine keeps at most
//! `quickthorn_ops::MAX_FILE_OUTCOMES_PER_JOB` rows per job (and
//! `MAX_FILE_OUTCOMES_PER_ENGINE` across all jobs), evicting oldest-first into
//! `FileOutcomeRow::Expired`. A **clean** job is unaffected — it is proven in
//! aggregate, whatever became of its rows. A job larger than that cap that did
//! not finish clean reconciles only the sources whose rows survived eviction;
//! the rest keep their marks, because nothing proves them. That is why
//! [`MAX_CAPTURED_SOURCES`] may exceed the engine's row retention: the bound
//! is on what may be *captured*, not on what any single evidence path can
//! prove.
//!
//! Reconciliation never *adds* a mark, so a rescan that cleared the tab's
//! marks the ordinary way ([`super::Tab::adopt_epoch_of`]) stays cleared: a
//! same-name replacement is never silently re-selected.
//!
//! # Cursor continuity
//! The one thing it does move is the cursor, and only when the operation
//! removed the row the cursor was on (`workspace-session`'s "Operation intent
//! preserves useful cursor continuity"). Without it, a Move or Delete leaves
//! `Tab::cursor` holding an id that no longer resolves — a watch-driven
//! removal does not bump the enumeration epoch, so nothing clears it — and
//! `workspace::cursor`'s documented rule for an absent cursor plus a relative
//! movement is "land on the first row of the view". Delete the current file,
//! press Down, and you are back at the top of the folder.
//!
//! The rules, in the order they are applied ([`Workspace::apply_cursor_continuity`]):
//!
//! 1. **A row still there keeps the cursor.** "Still there" means the captured
//!    row AND the captured slot stamp still match — a resolvable id is not
//!    proof, since a freed slot is recycled by the next insert.
//! 2. **A confirmed rename is followed** into its new sort position, by the
//!    destination the capture recorded and the job proved — never by a name
//!    this module matched for itself.
//! 3. **Otherwise the nearest survivor takes it**: the row now at the cursor's
//!    former ordered position, or the preceding survivor when the cursor was
//!    in the removed tail. "Former ordered position" counts the captured rows
//!    that were ordered *before* the cursor and have since left, so removing a
//!    marked block lands on the first survivor after it rather than on
//!    whatever slid into the raw former index.
//! 4. **A truly empty listing gets no cursor at all** — not an invented one,
//!    and not the dangling id either. The synthetic parent row is not empty:
//!    it is a legitimate last resort, reached by rule 3's own clamp.
//!
//! Every one of them is subject to the same guards the marks are, plus one
//! more: a job may finish *before* the watch event carrying its own removal
//! arrives (the audit flagged that race explicitly). Landing a cursor
//! elsewhere while the row is still listed would move the cursor off a row the
//! user can still see, so that case files a [`PendingCursorContinuity`] and
//! settles on a later panel poll — or never, if the user moves first.
//!
//! # Where it runs
//! [`Workspace::reconcile_completed_operations`] is pulled, not pushed. The
//! engine reports a finished job as a bare invalidation
//! (`TaggedEvent::Job`) on a sink that holds no `&mut Workspace`, so this
//! runs when a frontend requests `Query::Workspace` or a panel window
//! (`Workspace::query_list_window`). The desktop requests a fresh workspace
//! after an authoritative terminal job update, then invalidates the visible
//! windows so marks and Restore availability share reconciled core state.
//! This does not depend on a source directory watch event: Copy changes no
//! source files and therefore need not invalidate its listing.
//!
//! A caller reading selection state directly, without either query, calls
//! [`Workspace::reconcile_completed_operations`] itself.
//!
//! # Bounds
//! The captured source membership lives here, beside the job, and never
//! crosses the frontend API: the report a caller gets back carries counts,
//! not paths (repo rule P1 — frontends hold windows, not full sets).
//! [`MAX_CAPTURED_OPERATIONS`] captures are retained, each holding at most
//! [`MAX_CAPTURED_SOURCES`] pairings, and a capture is dropped as soon as its
//! job record is gone or it has reconciled once.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use quickthorn_api::{JobId, Row, TabId};
use quickthorn_ops::{FileOutcomeResult, FileOutcomeRow, MAX_FILE_OUTCOME_WINDOW};
use quickthorn_vfs::{VPath, VfsName};

use crate::command::PaneSide;
use crate::error::{CoreError, Result};
use crate::listing::EntryId;

use super::tab::Tab;
use super::Workspace;

/// Largest number of source→destination pairings one captured operation
/// keeps. A job carrying more than this reconciles the pairings it kept; the
/// rest simply stay marked, which is the same safe direction every other
/// "not proven" case takes.
///
/// Deliberately larger than `quickthorn_ops::MAX_FILE_OUTCOMES_PER_JOB`: a clean
/// job is proven in aggregate, so its whole captured set reconciles however
/// many rows the engine retained. Only an unclean job of this size is limited
/// by row retention — see the module docs' retention-residue paragraph.
pub const MAX_CAPTURED_SOURCES: usize = 4096;

/// Largest number of captured operations one workspace holds at once, oldest
/// dropped first. A dropped capture reconciles nothing — its marks stay.
pub const MAX_CAPTURED_OPERATIONS: usize = 16;

/// Largest number of outcome rows one reconciliation pages through. A job
/// with more file-shaped items than this reconciles what it found; anything
/// beyond stays marked rather than turning the panel poll into an unbounded
/// scan.
const MAX_RECONCILED_ROWS: u64 = 8192;

/// One marked source and where the accepted operation was going to put it.
///
/// The destination is kept as the string an outcome row spells it with
/// (`PlanItem::target().display()`), because that is what the comparison is
/// actually against — storing a `VPath` would mean re-rendering it on every
/// row of every page.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CapturedSource {
    entry: EntryId,
    row: Row,
    stamp: u64,
    destination: String,
}

/// Everything an accepted operation knew about the marks it carried, minus
/// the job id the engine has not handed back yet.
///
/// Built before `Engine::submit`, filed after it — the two-step exists so a
/// capture is never built from a workspace that has already moved on, and so
/// a refused submission leaves nothing behind.
pub(crate) struct PendingCapture {
    tab: TabId,
    epoch: u64,
    selection_revision: u64,
    context_revision: u64,
    cursor_index: Option<u64>,
    /// Whether `request` was a `Copy` — the only shape whose successful
    /// reconciliation may also write a [`PreviousSelection`] snapshot (design
    /// decision 3: "one previous **completed-copy** selection", not Move/
    /// Delete/Rename).
    is_copy: bool,
    whole_selection: Option<Arc<crate::session::SelectionProof>>,
    sources: Vec<CapturedSource>,
    cursor: Option<CapturedCursor>,
    created: Option<VPath>,
    /// The owned Cut offer this request carries rows of, if any, and those
    /// rows paired with their destinations — see [`CapturedOperation`] for
    /// why they are kept apart from [`Self::sources`].
    cut_offer: Option<u64>,
    cut_sources: Vec<CapturedSource>,
}

impl PendingCapture {
    /// The caller owns a validated whole-selection transfer capture. Its
    /// epoch/revision fences and exact shared request names establish membership.
    pub(super) fn with_whole_selection(
        mut self,
        tab: TabId,
        epoch: u64,
        revision: u64,
        proof: crate::session::SelectionProof,
    ) -> Self {
        if self.tab == tab && self.epoch == epoch && self.selection_revision == revision {
            self.whole_selection = Some(Arc::new(proof));
        }
        self
    }
}

/// The row the cursor was on when the operation was accepted, for the one
/// case where the operation is about to take it away — see the module docs'
/// "Cursor continuity".
///
/// Recorded only when the request actually names the cursor's own path.
/// Anything else leaves that row where it is, and a row that stays needs no
/// reconciliation. Deliberately independent of [`CapturedSource`]: a rename is
/// driven from the cursor with nothing marked at all, so the cursor's
/// source→destination pairing cannot be looked up in the captured *marks*.
#[derive(Clone)]
struct CapturedCursor {
    object_identity: Option<quickthorn_vfs::ObjectIdentity>,
    entry: EntryId,
    /// The identity evidence, re-checked at reconciliation — see
    /// [`crate::session::CursorCapture`] for why a row alone is not enough.
    row: Row,
    stamp: u64,
    index: u64,
    /// The captured sources ordered before the cursor, each with its slot
    /// stamp — see [`crate::session::CursorCapture::ordered_before`], whose
    /// docs also record what this deliberately does not see.
    ordered_before: Vec<(EntryId, u64)>,
    /// Where the operation was going to put this row, spelled the way an
    /// outcome row spells it, so [`Proof`] can be asked about it.
    destination: String,
    /// The destination's basename when the operation renames the row **in
    /// place** — the one shape whose cursor can follow the operation instead
    /// of losing its row. `None` for a removal, including a delete (whose
    /// "destination" is the path it removes).
    renamed_to: Option<String>,
}

/// The cursor landing a tab still owes an operation whose removal has not
/// reached the listing yet. At most one per tab — a newer operation's intent
/// replaces an older one's, the same way its marks do.
pub(super) struct PendingCursorContinuity {
    /// The completion that filed this intent, so the report it filed — and
    /// only that one — is the report the settled rule is written back to.
    job: JobId,
    epoch: u64,
    context_revision: u64,
    cursor: Option<CapturedCursor>,
    created: Option<(VPath, quickthorn_vfs::ObjectIdentity)>,
}

/// Which cursor rule a completed operation's reconciliation applied — the
/// bounded half of [`OperationReconciliation`] that is about the current row
/// rather than the marks.
///
/// A small enum on purpose (repo rule P1): it says which rule fired, never
/// which row, which id, or what the captured set held. A pane uses it to
/// decide whether the current item moved and therefore needs revealing —
/// and, for [`Self::Waiting`], to know that the operation is finished but its
/// landing is not, so nothing may yet be presented as settled.
///
/// This is also the return type of one attempt at the rules
/// ([`Workspace::apply_cursor_continuity`]); [`Self::Waiting`] is the one
/// variant that asks to be retried on a later panel poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorReconciliation {
    /// Nothing to reconcile: the operation never named the row the cursor was
    /// on, there was no cursor, or the job did not prove it took that row
    /// away. The cursor is exactly where the user left it.
    Unaffected,
    /// The cursor followed a confirmed rename into the destination the
    /// capture recorded — never a name this module matched for itself.
    FollowedRename,
    /// The originating tab followed its newly created, verified folder.
    CreatedEntry,
    /// The removed row's nearest survivor took the cursor: the row now at its
    /// former ordered position, or the preceding survivor when the cursor was
    /// in a removed tail (which includes the synthetic parent row).
    NearestSurvivor,
    /// The listing has nothing left to land on, so the tab holds no cursor at
    /// all — not an invented one, and not the dangling id either.
    EmptyListing,
    /// The job is finished but the watch event carrying its removal (or its
    /// rename's destination) has not reached the listing yet. The landing is
    /// filed and retried on a later panel poll — or dropped, if the user
    /// moves first.
    Waiting,
    /// A guard refused the landing: a rescan, newer user input, a cursor
    /// something else has since placed, or a closed tab.
    Superseded,
}

impl CursorReconciliation {
    /// Whether this attempt still owes the tab a landing.
    fn waiting(self) -> bool {
        self == Self::Waiting
    }
}

/// A [`PendingCapture`] with the id the engine answered with.
pub(super) struct CapturedOperation {
    job: JobId,
    tab: TabId,
    epoch: u64,
    selection_revision: u64,
    context_revision: u64,
    cursor_index: Option<u64>,
    is_copy: bool,
    whole_selection: Option<Arc<crate::session::SelectionProof>>,
    sources: Vec<CapturedSource>,
    cursor: Option<CapturedCursor>,
    created: Option<VPath>,
    /// The [`super::interchange::PendingCut`] offer whose rows this request
    /// carries, and those rows paired with their destinations.
    ///
    /// Deliberately a second list rather than more [`Self::sources`]: those
    /// are the operation's MARKS, and the report counts them
    /// ([`OperationReconciliation::succeeded`]/`retained`/`cleared`). A
    /// pending-cut row need not be marked at all — a Cut with nothing marked
    /// stages the cursor's own row — so folding the two together would report
    /// clearing marks that were never set.
    ///
    /// `cut_offer` is what stops an older job from settling a NEWER offer:
    /// the clipboard may have been replaced while this one ran, and design
    /// decision 6's "never clear a newer clipboard owner" is exactly that
    /// case in the shape core owns.
    cut_offer: Option<u64>,
    cut_sources: Vec<CapturedSource>,
}

/// What one captured operation's terminal reconciliation did — and, when it
/// did nothing, which guard refused it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconciliationOutcome {
    /// The capture still described the tab, so proven-succeeded marks were
    /// cleared. `cleared` may still be `0` when nothing was proven.
    Applied,
    /// The user's marks moved on while the job ran. Newer input wins.
    SupersededBySelection,
    /// The user moved the cursor, re-sorted, filtered or navigated. Newer
    /// input wins.
    SupersededByContext,
    /// A rescan re-enumerated the tab, so every captured [`EntryId`] is dead.
    /// Never resolved by basename instead — see the module docs.
    SupersededByEpoch,
    /// The originating tab was closed.
    TabGone,
}

/// The bounded answer to "what did this job's completion do to the marks".
///
/// Counts, never paths: the captured source set stays in core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationReconciliation {
    pub job: JobId,
    pub tab: TabId,
    pub outcome: ReconciliationOutcome,
    /// Captured sources whose destination has an explicit `Succeeded` row.
    pub succeeded: u64,
    /// Captured sources that were not proven successful — failed, skipped,
    /// still pending, expired, or never reached.
    pub retained: u64,
    /// Marks actually removed. Always `0` unless `outcome` is
    /// [`ReconciliationOutcome::Applied`].
    pub cleared: u64,
    /// The cursor's view position when the operation was accepted — the
    /// "cursor/order position" half of the captured intent.
    pub captured_cursor_index: Option<u64>,
    /// Which cursor rule this reconciliation applied — see
    /// [`CursorReconciliation`]. Bounded: a rule name, never a row.
    pub cursor_outcome: CursorReconciliation,
}

/// What a terminal job proves about the sources captured for it.
///
/// Two proof paths, because the engine has two kinds of evidence and only one
/// of them can reach a directory:
///
/// - [`Self::WholeJob`] — the job reached a *clean* terminal state, which the
///   engine grants only when it recorded no failure and skipped nothing (see
///   [`whole_job_proven`]). Nothing was left undone, so every captured source
///   succeeded — files and directories alike, and whether or not its
///   individual row survived retention.
/// - [`Self::Rows`] — anything else. Only a captured destination with an
///   explicit `Succeeded` row is proven, which is exactly as far as per-row
///   evidence can go.
enum Proof {
    WholeJob,
    Rows(HashSet<String>),
}

impl Proof {
    fn covers(&self, source: &CapturedSource) -> bool {
        self.proves(&source.destination)
    }

    /// The same question for a destination that is not a captured *mark* —
    /// the cursor's own row, which a rename carries without marking anything.
    fn proves(&self, destination: &str) -> bool {
        match self {
            Self::WholeJob => true,
            Self::Rows(found) => found.contains(destination),
        }
    }
}

/// A clean terminal state proves every planned step ran without skips or
/// failures. The scan counts rule out entries and folders omitted by the
/// filter. The cleanup count rules out source folders kept by a Move.
fn whole_job_proven(summary: &quickthorn_ops::JobSummary) -> bool {
    summary.state.is_clean_success()
        && summary.source_folders_kept == 0
        && summary.filter_counts.map_or_else(
            || !has_active_filter(summary),
            |counts| !crate::dispatch::to_api_filter_counts(counts).has_omissions(),
        )
}

fn has_active_filter(summary: &quickthorn_ops::JobSummary) -> bool {
    summary
        .transfer_options
        .filter
        .as_ref()
        .is_some_and(quickthorn_ops::TransferFilter::is_active)
}

/// Add every destination in `wanted` that `rows` prove succeeded to `found`.
///
/// Restricted to `wanted` on purpose: paging a large job's outcomes must not
/// grow this set past the capture that asked for it.
fn collect_proven(rows: &[FileOutcomeRow], wanted: &HashSet<String>, found: &mut HashSet<String>) {
    for row in rows {
        if let FileOutcomeRow::Settled {
            path,
            result: FileOutcomeResult::Succeeded | FileOutcomeResult::Verified,
            ..
        } = row
        {
            if wanted.contains(path.as_str()) {
                found.insert(path.clone());
            }
        }
    }
}

/// The captured sources `proof` covers.
fn proven_entries(sources: &[CapturedSource], proof: &Proof) -> Vec<EntryId> {
    sources
        .iter()
        .filter(|source| proof.covers(source))
        .map(|source| source.entry)
        .collect()
}

/// The source→destination pairing a request implies, computed the same way
/// `quickthorn_ops::plan` computes an item's target: a copy/move lands each source
/// under the destination directory by its own basename, a rename lands at the
/// path it names, and a delete "lands" at the path it removes.
///
/// A trash "lands" at the path it removes, exactly as a delete does — it is
/// the ordinary recoverable delete in this product, and the engine emits the
/// same destination-shaped outcome row for it. A multi-rename is a list of
/// renames and pairs like one.
///
/// Everything else pairs nothing, and therefore captures nothing — the marks
/// simply stay where the user put them, which is the same safe direction every
/// other "not proven" case takes. That covers requests with no per-source
/// destination at all (`Mkdir`, `CreateFile`, `Pack`), and undo and redo,
/// whose pairs the engine gives ([`Workspace::plan_reversal_capture`]).
///
/// Borrowed, with each destination resolved only for a source a capture
/// keeps: cloning two paths per source cost a 135k-file move ~0.3 s on the
/// path that blocks the shell, for at most [`MAX_CAPTURED_SOURCES`] kept.
fn source_destination_pairs(request: &quickthorn_ops::JobRequest) -> Vec<(&VPath, Landing<'_>)> {
    match request {
        quickthorn_ops::JobRequest::Copy {
            sources,
            destination,
        }
        | quickthorn_ops::JobRequest::Move {
            sources,
            destination,
        } => sources
            .iter()
            .map(|source| (source, Landing::Into(destination)))
            .collect(),
        quickthorn_ops::JobRequest::Delete { targets, .. }
        | quickthorn_ops::JobRequest::Trash { targets } => targets
            .iter()
            .map(|target| (target, Landing::At(target)))
            .collect(),
        quickthorn_ops::JobRequest::Rename { from, to }
        | quickthorn_ops::JobRequest::CopyTo {
            source: from,
            target: to,
        }
        | quickthorn_ops::JobRequest::MoveTo {
            source: from,
            target: to,
        } => vec![(from, Landing::At(to))],
        // A multi-rename already IS the pairing, so it is taken verbatim.
        // Planning may park a source under a sibling temp when its
        // destination is still occupied, but the item that finally lands is
        // the one targeting `to` — which is what the outcome row names and
        // therefore what proof is asked about.
        quickthorn_ops::JobRequest::MultiRename { pairs }
        | quickthorn_ops::JobRequest::TransferPairs { pairs, .. } => pairs
            .iter()
            .map(|(from, to)| (from, Landing::At(to)))
            .collect(),
        _ => Vec::new(),
    }
}

/// Where one source of a request lands (see [`source_destination_pairs`]).
#[derive(Clone, Copy)]
enum Landing<'a> {
    /// Under this directory, by the source's own name.
    Into(&'a VPath),
    /// At exactly this path.
    At(&'a VPath),
}

impl Landing<'_> {
    fn resolve(self, source: &VPath) -> Option<VPath> {
        match self {
            Self::Into(directory) => {
                let mut target = directory.clone();
                target.push(source.segments().last()?.clone());
                Some(target)
            }
            Self::At(path) => Some(path.clone()),
        }
    }
}

/// Rows of one tab, found by the request paths that name them: a path names a
/// row only when it sits directly in the tab's folder under the row's name.
/// Keyed by name, not by a formatted path per row, which cost a 135k-mark
/// selection ~0.4 s.
struct RowsByName<'a> {
    folder: &'a VPath,
    rows: HashMap<&'a str, &'a (EntryId, Row, u64)>,
}

impl<'a> RowsByName<'a> {
    fn new(folder: &'a VPath, rows: &'a [(EntryId, Row, u64)]) -> Self {
        Self {
            folder,
            rows: rows.iter().map(|row| (row.1.name.as_str(), row)).collect(),
        }
    }

    fn get(&self, path: &VPath) -> Option<&'a (EntryId, Row, u64)> {
        let (name, parent) = path.segments().split_last()?;
        if parent != self.folder.segments() {
            return None;
        }
        self.rows
            .get(name.as_os_str().to_string_lossy().as_ref())
            .copied()
    }

    /// The first [`MAX_CAPTURED_SOURCES`] rows `pairs` names, each once, with
    /// where it lands; `seen` collects their ids.
    fn capture(
        &self,
        pairs: &[(&VPath, Landing<'_>)],
        seen: &mut HashSet<EntryId>,
    ) -> Vec<CapturedSource> {
        let mut sources = Vec::new();
        for (source, landing) in pairs {
            if sources.len() >= MAX_CAPTURED_SOURCES {
                break;
            }
            let Some((entry, row, stamp)) = self.get(source) else {
                continue;
            };
            let Some(destination) = landing.resolve(source) else {
                continue;
            };
            if !seen.insert(*entry) {
                continue;
            }
            sources.push(CapturedSource {
                entry: *entry,
                row: row.clone(),
                stamp: *stamp,
                destination: destination.display(),
            });
        }
        sources
    }
}

/// The directory `path` sits in, or `None` for a provider root.
fn parent_of(path: &VPath) -> Option<VPath> {
    let segments = path.segments();
    let (_, parent) = segments.split_last()?;
    Some(VPath::from_segments(parent.to_vec()))
}

/// What `tab`'s cursor must record for a request pairing `pairs`, or `None`
/// when there is nothing to reconcile later.
///
/// `None` covers the ordinary majority: no cursor, a cursor that is not in the
/// active view (filtered out, or already gone — neither leaves a former
/// ordered position), and — most often — a request that does not name the
/// cursor's own row at all, in which case that row simply stays where it is.
///
/// `captured` is the operation's captured mark set, and is what the recorded
/// [`CapturedCursor::ordered_before`] is drawn from.
///
/// **A copy is never captured here**, for the same reason
/// [`Workspace::capture_pending_cut`] refuses one: [`Proof`] proves the
/// operation's DESTINATION was written, and for a copy that leaves the source
/// row exactly where it is. Move, Delete and Rename all remove the source they
/// name; Copy is the one shape here that does not, so it has no landing to owe
/// and nothing to reconcile. Capturing it anyway would prove the destination,
/// find the source still listed, and file an owed landing that can never
/// settle — reporting [`CursorReconciliation::Waiting`] for the commonest
/// operation there is. That also covers "copy as", whose destination lands in
/// this same directory under a different name: the source stays, so the
/// rename-follow below must never see it.
fn capture_cursor(
    tab: &super::FileTab,
    pairs: &[(&VPath, Landing<'_>)],
    captured: &HashSet<EntryId>,
    is_copy: bool,
) -> Option<CapturedCursor> {
    if is_copy {
        return None;
    }
    let (entry, observed) = tab.cursor_capture(captured)?;
    let mut path = tab.path().clone();
    path.push(VfsName::from(observed.row.name.as_str()));
    let (source, landing) = pairs.iter().find(|(source, _)| **source == path)?;
    let destination = &landing.resolve(source)?;
    // A destination that lands in this very directory under a DIFFERENT name
    // is a rename in place. A delete "lands" at the path it removes, so the
    // two paths being equal is exactly what tells a removal from a rename
    // without this having to know the request's shape.
    let renamed_to = (destination != *source
        && parent_of(destination).as_ref() == Some(tab.path()))
    .then(|| destination.segments().last().map(VfsName::display))
    .flatten();
    Some(CapturedCursor {
        object_identity: observed.object_identity,
        entry,
        row: observed.row,
        stamp: observed.stamp,
        index: observed.index,
        ordered_before: observed.ordered_before,
        destination: destination.display(),
        renamed_to,
    })
}

/// The view index a removed current row's cursor lands on, or `None` when the
/// listing has nothing left to land on.
///
/// `removed_before` is how far the former position itself slid up: every
/// captured row that was ordered before the cursor and has since left the
/// listing moved it one place toward the start. Landing past the end means the
/// cursor was in a removed tail, which takes the preceding survivor — the last
/// surviving row.
fn survivor_index(former_index: u64, removed_before: u64, total: u64) -> Option<u64> {
    if total == 0 {
        return None;
    }
    Some(former_index.saturating_sub(removed_before).min(total - 1))
}

impl Workspace {
    /// Capture the marks and the view context behind a request that is about
    /// to be submitted, or `None` when there is nothing to reconcile later.
    ///
    /// `None` covers every ordinary "this operation has nothing to reconcile"
    /// case: a request shape with no per-source destination, sources that are
    /// not in any open tab, a tab whose ids belong to a superseded
    /// enumeration, and a request that names neither a mark nor the row the
    /// cursor is on. Capturing nothing is always safe — the marks simply stay
    /// where the user put them, and so does the cursor.
    ///
    /// A cursor-only operation *is* captured: a rename is driven from the
    /// cursor with nothing marked at all, and the cursor contract still owes
    /// it a landing (see the module docs' "Cursor continuity").
    pub(crate) fn plan_operation_capture(
        &self,
        request: &quickthorn_ops::JobRequest,
    ) -> Option<PendingCapture> {
        if let quickthorn_ops::JobRequest::DeleteChildren { parent, names, .. }
        | quickthorn_ops::JobRequest::TrashChildren { parent, names } = request
        {
            return self.plan_children_removal_capture(parent, names);
        }
        self.plan_operation_capture_inner(request, None)
    }

    /// The capture an undo or redo owes. Its request names only the step it
    /// reverses, so the engine says which entries leave and where they go.
    pub(super) fn plan_reversal_capture(
        &self,
        pairs: Vec<(VPath, VPath)>,
    ) -> Option<PendingCapture> {
        self.plan_operation_capture(&quickthorn_ops::JobRequest::MultiRename { pairs })
    }

    /// Bounded capture for compact directory delete/trash requests: resolves
    /// at most [`MAX_CAPTURED_SOURCES`] marked rows plus the cursor and any
    /// matching pending-cut rows without materializing full `VPath`s or
    /// 100k-entry `Row` vectors under the workspace lock.
    fn plan_children_removal_capture(
        &self,
        parent: &VPath,
        names: &[VfsName],
    ) -> Option<PendingCapture> {
        if names.is_empty() {
            return None;
        }
        let tab = self.tab_showing(parent)?.file().ok()?;
        let epoch = tab.enumeration_epoch();
        let sorted = names
            .windows(2)
            .all(|w| w[0].as_os_str() <= w[1].as_os_str());
        let name_matches = |row_name: &str| {
            let needle = std::ffi::OsStr::new(row_name);
            if sorted {
                names
                    .binary_search_by(|candidate| candidate.as_os_str().cmp(needle))
                    .is_ok()
            } else {
                names
                    .iter()
                    .any(|candidate| candidate.as_os_str() == needle)
            }
        };
        let prefix = parent.display();
        let prefix = prefix.trim_end_matches('/');
        let destination_for = |row_name: &str| format!("{prefix}/{row_name}");

        let mut seen: HashSet<EntryId> = HashSet::new();
        let mut sources = Vec::new();
        if !tab.selection().is_empty() {
            let cap_ids: Vec<EntryId> = tab
                .selection()
                .iter()
                .copied()
                .take(MAX_CAPTURED_SOURCES)
                .collect();
            let marked = tab.session().ids_and_rows_within_epoch(epoch, &cap_ids)?;
            for (entry, row, stamp) in marked {
                if !name_matches(&row.name) || !seen.insert(entry) {
                    continue;
                }
                let destination = destination_for(&row.name);
                sources.push(CapturedSource {
                    entry,
                    row,
                    stamp,
                    destination,
                });
            }
        }

        let cursor = tab.cursor_capture(&seen).and_then(|(entry, observed)| {
            if !name_matches(&observed.row.name) {
                return None;
            }
            let destination = destination_for(&observed.row.name);
            Some(CapturedCursor {
                object_identity: observed.object_identity,
                entry,
                row: observed.row,
                stamp: observed.stamp,
                index: observed.index,
                ordered_before: observed.ordered_before,
                destination,
                renamed_to: None,
            })
        });

        let (cut_offer, cut_sources) = self
            .pending_cut
            .as_ref()
            .filter(|pending| pending.tab == tab.id() && pending.epoch == epoch)
            .and_then(|pending| {
                let ids: Vec<EntryId> = pending
                    .entries
                    .keys()
                    .copied()
                    .take(MAX_CAPTURED_SOURCES)
                    .collect();
                let rows = tab.session().ids_and_rows_within_epoch(epoch, &ids)?;
                let mut matched = Vec::new();
                for (entry, row, stamp) in rows {
                    if pending.entries.get(&entry) != Some(&stamp) || !name_matches(&row.name) {
                        continue;
                    }
                    let destination = destination_for(&row.name);
                    matched.push(CapturedSource {
                        entry,
                        row,
                        stamp,
                        destination,
                    });
                }
                (!matched.is_empty()).then_some((Some(pending.offer), matched))
            })
            .unwrap_or((None, Vec::new()));

        if sources.is_empty() && cursor.is_none() && cut_sources.is_empty() {
            return None;
        }
        Some(PendingCapture {
            tab: tab.id(),
            epoch,
            selection_revision: tab.selection_revision(),
            context_revision: tab.context_revision(),
            cursor_index: tab.cursor_view_index(),
            is_copy: false,
            whole_selection: None,
            sources,
            cursor,
            created: None,
            cut_offer,
            cut_sources,
        })
    }

    /// The scoped directory transfer contains the whole chosen set. Retain
    /// at most the existing reconciliation cap before projecting any Rows.
    pub(super) fn plan_transfer_operation_capture(
        &self,
        request: &quickthorn_ops::JobRequest,
        identities: &[(EntryId, u64)],
    ) -> Option<PendingCapture> {
        let ids = identities
            .iter()
            .take(MAX_CAPTURED_SOURCES)
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        if let quickthorn_ops::JobRequest::TransferChildren {
            operation,
            parent,
            names,
            destination,
        } = request
        {
            if *operation == quickthorn_api::TransferOperation::Copy {
                let tab = self.tab_showing(parent)?.file().ok()?;
                let chosen = identities
                    .iter()
                    .zip(names.iter())
                    .take(MAX_CAPTURED_SOURCES)
                    .filter(|((id, _), _)| tab.selection().contains(id))
                    .collect::<Vec<_>>();
                let ids = chosen.iter().map(|((id, _), _)| *id).collect::<Vec<_>>();
                let rows = tab
                    .session()
                    .ids_and_rows_within_epoch(tab.enumeration_epoch(), &ids)?;
                let prefix = destination.display();
                let prefix = prefix.trim_end_matches('/');
                let sources = rows
                    .into_iter()
                    .zip(chosen)
                    .filter_map(|((entry, row, stamp), ((_, expected), name))| {
                        if stamp != *expected {
                            return None;
                        }
                        Some(CapturedSource {
                            entry,
                            row,
                            stamp,
                            destination: format!("{prefix}/{}", name.display()),
                        })
                    })
                    .collect::<Vec<_>>();
                if sources.is_empty() {
                    return None;
                }
                return Some(PendingCapture {
                    tab: tab.id(),
                    epoch: tab.enumeration_epoch(),
                    selection_revision: tab.selection_revision(),
                    context_revision: tab.context_revision(),
                    cursor_index: tab.cursor_view_index(),
                    is_copy: true,
                    whole_selection: None,
                    sources,
                    cursor: None,
                    created: None,
                    cut_offer: None,
                    cut_sources: Vec::new(),
                });
            }
            let path = |name: &VfsName| {
                let mut path = parent.clone();
                path.push(name.clone());
                path
            };
            let mut sources = names
                .iter()
                .take(MAX_CAPTURED_SOURCES)
                .map(path)
                .collect::<Vec<_>>();
            // A moved cursor outside the mark cap still needs its own landing.
            if *operation == quickthorn_api::TransferOperation::Move {
                if let Some(cursor) = self
                    .tab_showing(parent)
                    .and_then(|tab| tab.file().ok())
                    .and_then(|tab| tab.cursor())
                {
                    if let Some(index) = identities
                        .iter()
                        .position(|(id, _)| *id == cursor)
                        .filter(|index| *index >= MAX_CAPTURED_SOURCES)
                    {
                        if let Some(name) = names.get(index) {
                            sources.push(path(name));
                        }
                    }
                }
            }
            let bounded = match operation {
                quickthorn_api::TransferOperation::Copy => quickthorn_ops::JobRequest::Copy {
                    sources,
                    destination: destination.clone(),
                },
                quickthorn_api::TransferOperation::Move => quickthorn_ops::JobRequest::Move {
                    sources,
                    destination: destination.clone(),
                },
            };
            return self.plan_operation_capture_inner(&bounded, Some(&ids));
        }
        self.plan_operation_capture_inner(request, Some(&ids))
    }

    fn plan_operation_capture_inner(
        &self,
        request: &quickthorn_ops::JobRequest,
        marked_ids: Option<&[EntryId]>,
    ) -> Option<PendingCapture> {
        // A nested `a/b/c` lands the cursor on `a`, the folder the current
        // listing will show.
        let created = match request {
            quickthorn_ops::JobRequest::Mkdir { path } => Some(path.clone()),
            quickthorn_ops::JobRequest::MkdirAll { path, levels } => {
                let segments = path.segments();
                let typed = (*levels as usize).clamp(1, segments.len().max(1));
                Some(VPath::from_segments(
                    segments[..segments.len() - typed + 1].to_vec(),
                ))
            }
            _ => None,
        };
        if let Some(path) = &created {
            let tab = self.tab_showing(&parent_of(path)?)?.file().ok()?;
            return Some(PendingCapture {
                tab: tab.id(),
                epoch: tab.enumeration_epoch(),
                selection_revision: tab.selection_revision(),
                context_revision: tab.context_revision(),
                cursor_index: tab.cursor_view_index(),
                is_copy: false,
                whole_selection: None,
                sources: Vec::new(),
                cursor: None,
                created: Some(path.clone()),
                cut_offer: None,
                cut_sources: Vec::new(),
            });
        }
        let is_copy = matches!(
            request,
            quickthorn_ops::JobRequest::Copy { .. }
                | quickthorn_ops::JobRequest::CopyTo { .. }
                | quickthorn_ops::JobRequest::TransferPairs {
                    op: quickthorn_api::TransferOperation::Copy,
                    ..
                }
        );
        let pairs = source_destination_pairs(request);
        let parent = parent_of(pairs.first()?.0)?;
        let tab = self.tab_showing(&parent)?.file().ok()?;
        // One lock hold, refused outright when the ids belong to an
        // enumeration a `Rescan` has superseded (ADR-0011).
        let marked = if let Some(ids) = marked_ids {
            let ids = ids
                .iter()
                .copied()
                .filter(|id| tab.selection().contains(id))
                .collect::<Vec<_>>();
            tab.session()
                .ids_and_rows_within_epoch(tab.enumeration_epoch(), &ids)?
        } else {
            tab.marked_rows_within_epoch()?
        };
        // Deduplicated by `EntryId`: a request may legally name the same
        // source twice (`JobSubmission::Delete { targets }` does not dedupe),
        // and the report counts MARKS, not list entries — two pairings for one
        // mark would report clearing it twice. First pairing wins, which for
        // every shape captured here means the same destination anyway.
        let mut seen: HashSet<EntryId> = HashSet::new();
        let sources = RowsByName::new(tab.path(), &marked).capture(&pairs, &mut seen);
        let cursor = capture_cursor(tab, &pairs, &seen, is_copy);
        // Explicit-path requests do not have the shared transfer capture.
        // Prove exact source membership once at submission, not by count.
        let whole_selection = if is_copy
            && marked_ids.is_none()
            && tab.selection().len() > MAX_CAPTURED_SOURCES
            && marked.len() == tab.selection().len()
            && pairs.len() == marked.len()
        {
            tab.session()
                .selection_request_covers(
                    tab.enumeration_epoch(),
                    tab.selection(),
                    tab.path(),
                    pairs.iter().map(|(path, _)| *path),
                )
                .then(|| Arc::new(crate::session::SelectionProof::from_rows(&marked)))
        } else {
            None
        };
        // A Cut staged with nothing marked pins the cursor's own row, so a
        // paste of it can carry pending rows with no marks and no captured
        // cursor at all. That is still worth capturing: its completion is
        // what ends the pending state.
        let (cut_offer, cut_sources) = self.capture_pending_cut(tab, &pairs, is_copy);
        if sources.is_empty() && cursor.is_none() && cut_sources.is_empty() {
            return None;
        }
        Some(PendingCapture {
            tab: tab.id(),
            epoch: tab.enumeration_epoch(),
            selection_revision: tab.selection_revision(),
            context_revision: tab.context_revision(),
            cursor_index: tab.cursor_view_index(),
            is_copy,
            whole_selection,
            sources,
            cursor,
            created: None,
            cut_offer,
            cut_sources,
        })
    }

    /// The owned Cut offer's rows that `pairs` moves, paired with where they
    /// were going — the pending-cut half of [`Self::plan_operation_capture`].
    ///
    /// `None`/empty whenever the offer cannot be spoken for: no offer, an
    /// offer staged from another tab, an offer whose ids belong to a
    /// superseded enumeration, or a request that carries none of its rows.
    /// Capturing nothing simply leaves those rows pending, which is the same
    /// safe direction every other "not proven" case takes.
    ///
    /// **A copy is never captured here.** Only a *moved* source loses its
    /// pending state (`file-interchange`: "Completed moved sources SHALL lose
    /// that state"), and [`Proof`] proves that the operation's DESTINATION
    /// was written — which for a copy leaves the source exactly where it is,
    /// still on the clipboard, still waiting to be moved. Move, Delete and
    /// Rename all remove the source they name; Copy is the one shape here
    /// that does not.
    fn capture_pending_cut(
        &self,
        tab: &super::FileTab,
        pairs: &[(&VPath, Landing<'_>)],
        is_copy: bool,
    ) -> (Option<u64>, Vec<CapturedSource>) {
        let none = (None, Vec::new());
        if is_copy {
            return none;
        }
        let Some(pending) = self.pending_cut.as_ref() else {
            return none;
        };
        if pending.tab != tab.id() || pending.epoch != tab.enumeration_epoch() {
            return none;
        }
        let ids: Vec<EntryId> = pending.entries.keys().copied().collect();
        // One lock hold, refused outright when the ids belong to an
        // enumeration a `Rescan` has superseded — exactly as the marks are
        // read above.
        let Some(rows) = tab.session().ids_and_rows_within_epoch(pending.epoch, &ids) else {
            return none;
        };
        let rows: Vec<(EntryId, Row, u64)> = rows
            .into_iter()
            .filter(|(entry, _, stamp)| pending.entries.get(entry) == Some(stamp))
            .collect();
        let sources = RowsByName::new(tab.path(), &rows).capture(pairs, &mut HashSet::new());
        if sources.is_empty() {
            return none;
        }
        (Some(pending.offer), sources)
    }

    /// File a planned capture under the id the engine answered with.
    ///
    /// Takes the `Option` so every submission site is one line and a
    /// non-capturing request needs no branch of its own.
    pub(crate) fn record_operation_capture(&mut self, job: JobId, pending: Option<PendingCapture>) {
        let Some(pending) = pending else {
            return;
        };
        if self.operation_captures.len() >= MAX_CAPTURED_OPERATIONS {
            self.operation_captures.remove(0);
        }
        self.operation_captures.push(CapturedOperation {
            job,
            tab: pending.tab,
            epoch: pending.epoch,
            selection_revision: pending.selection_revision,
            context_revision: pending.context_revision,
            cursor_index: pending.cursor_index,
            is_copy: pending.is_copy,
            whole_selection: pending.whole_selection,
            sources: pending.sources,
            cursor: pending.cursor,
            created: pending.created,
            cut_offer: pending.cut_offer,
            cut_sources: pending.cut_sources,
        });
        self.sync_watched_tabs_for_jobs();
    }

    /// Reconcile every captured operation whose job has reached a terminal
    /// state, and report what each one did.
    ///
    /// Called by `Query::Workspace` and the panel poll
    /// (`Workspace::query_list_window`) so snapshots and rows are already
    /// reconciled; safe to call directly, and
    /// idempotent — a capture reconciles exactly once and is then dropped.
    /// A capture whose job the engine no longer knows is dropped too: nothing
    /// can prove its sources succeeded, so its marks stay for good.
    ///
    /// Cursor landings that were still waiting on a watch event settle here
    /// too, before anything else — see this module's "Cursor continuity".
    pub fn reconcile_completed_operations(&mut self) -> Vec<OperationReconciliation> {
        self.prune_unused_archive_mounts();
        self.poll_edit_sessions();
        self.poll_missing_creations();
        self.reconcile_pending_create_edits();
        self.resolve_pending_cursor_continuity();
        self.rescan_watchless_tabs_for_settled_jobs();
        self.sync_watched_tabs_for_jobs();
        self.sync_trash_tabs_for_settled_jobs();
        self.reconcile_folder_tree();
        if self.operation_captures.is_empty() {
            return Vec::new();
        }
        let Some(engine) = self.engine.clone() else {
            return Vec::new();
        };
        let captures = std::mem::take(&mut self.operation_captures);
        let mut reports = Vec::new();
        let mut still_running = Vec::new();
        for capture in captures {
            match engine.job(capture.job) {
                Some(summary) if !summary.state.is_terminal() => still_running.push(capture),
                Some(summary) => {
                    let filtered = has_active_filter(&summary);
                    let proof = if whole_job_proven(&summary) {
                        Proof::WholeJob
                    } else if filtered
                        && summary.verb == "move"
                        && !summary.state.is_clean_success()
                    {
                        // A copy-then-delete row proves publication. The delete
                        // has no row of its own and may have failed or been skipped.
                        Proof::Rows(HashSet::new())
                    } else {
                        Proof::Rows(proven_destinations(&engine, &capture, filtered))
                    };
                    let report = self.apply_reconciliation(capture, &proof);
                    // Retained for the tab so a frontend that was not the one
                    // polling can still read it — see
                    // `Workspace::last_operation_reconciliation`.
                    self.last_reconciliations.insert(report.tab, report);
                    reports.push(report);
                }
                None => {}
            }
        }
        self.operation_captures = still_running;
        reports
    }

    /// Schedule an in-place background rescan for any open watchless file tab
    /// (archives, SFTP, or watch-degraded directories) whose path was mutated
    /// by a job that settled since the last watermark.
    fn rescan_watchless_tabs_for_settled_jobs(&mut self) {
        let Some(engine) = self.engine.as_ref() else {
            return;
        };
        let cursor = engine.terminal_sequence_cursor();
        if cursor <= self.watchless_rescan_cursor {
            return;
        }
        let mut watchless: Vec<(PaneSide, usize, VPath, bool)> = Vec::new();
        for side in [PaneSide::Left, PaneSide::Right] {
            for (index, tab) in self.column(side).tabs().iter().enumerate() {
                let Ok(file) = tab.file() else {
                    continue;
                };
                if file.session().has_watch_worker() {
                    continue;
                }
                let path = file.path().clone();
                let include_descendants = self.mounts.resolve(&path).is_ok_and(|(provider, _)| {
                    provider.kind() == quickthorn_vfs::ProviderKind::Archive
                });
                watchless.push((side, index, path, include_descendants));
            }
        }
        let targets: Vec<quickthorn_ops::MutationTarget<'_>> = watchless
            .iter()
            .map(
                |(_, _, path, include_descendants)| quickthorn_ops::MutationTarget {
                    path,
                    include_descendants: *include_descendants,
                },
            )
            .collect();
        let (matched, next_cursor) =
            engine.settled_mutated_targets(self.watchless_rescan_cursor, &targets);
        self.watchless_rescan_cursor = next_cursor;
        for idx in matched {
            let (side, tab_index, _, _) = &watchless[idx];
            if let Some(tab) = self.column(*side).tab(*tab_index) {
                if let Ok(file) = tab.file() {
                    file.session().request_rescan();
                }
            }
        }
    }

    /// Coordinate watched file tabs with bulk operations (`>= 64` items):
    /// - While a bulk job actively mutates a watched tab's folder, switch that
    ///   tab into coarse watch mode so per-file metadata re-stats don't compete
    ///   with the job.
    /// - When a bulk job settles on a watched tab's folder, schedule one
    ///   in-place background rescan to guarantee consistency after coarse mode
    ///   or OS watcher buffer overflow.
    ///
    /// Called both from workspace reconciliation and on job state transitions
    /// so coarse watch mode engages before bulk file mutations start and exits
    /// promptly once the job settles.
    pub fn sync_watched_tabs(&mut self) {
        self.sync_watched_tabs_for_jobs();
    }

    /// Compute directly-mutated folder targets for a bulk deferred job
    /// (`>= 64` top-level items) without cloning the request's item list.
    pub(crate) fn bulk_watch_targets(request: &quickthorn_ops::JobRequest) -> Vec<VPath> {
        const BULK_WATCH_THRESHOLD: usize = 64;
        let mut folders: Vec<VPath> = Vec::new();
        let mut push_unique = |path: VPath| {
            if !folders.contains(&path) {
                folders.push(path);
            }
        };
        let parent_of = |path: &VPath| {
            path.segments()
                .split_last()
                .map(|(_, prefix)| VPath::from_segments(prefix.to_vec()))
        };
        match request {
            quickthorn_ops::JobRequest::TransferChildren {
                operation,
                parent,
                names,
                destination,
            } if names.len() >= BULK_WATCH_THRESHOLD => {
                push_unique(destination.clone());
                if *operation == quickthorn_api::TransferOperation::Move {
                    push_unique(parent.clone());
                }
            }
            quickthorn_ops::JobRequest::DeleteChildren { parent, names, .. }
            | quickthorn_ops::JobRequest::TrashChildren { parent, names }
                if names.len() >= BULK_WATCH_THRESHOLD =>
            {
                push_unique(parent.clone());
            }
            quickthorn_ops::JobRequest::Copy {
                sources,
                destination,
            } if sources.len() >= BULK_WATCH_THRESHOLD => {
                push_unique(destination.clone());
            }
            quickthorn_ops::JobRequest::Move {
                sources,
                destination,
            } if sources.len() >= BULK_WATCH_THRESHOLD => {
                push_unique(destination.clone());
                for source in sources {
                    if let Some(parent) = parent_of(source) {
                        push_unique(parent);
                    }
                }
            }
            quickthorn_ops::JobRequest::Delete { targets, .. }
            | quickthorn_ops::JobRequest::Trash { targets }
                if targets.len() >= BULK_WATCH_THRESHOLD =>
            {
                for target in targets {
                    if let Some(parent) = parent_of(target) {
                        push_unique(parent);
                    }
                }
            }
            _ => {}
        }
        folders
    }

    /// Record pre-extracted bulk folder targets for a newly submitted deferred
    /// job while it is still `Preparing`, immediately enabling coarse watch
    /// mode before the worker begins mutating files.
    pub(crate) fn record_preparing_bulk_watch_targets(&mut self, job: JobId, folders: Vec<VPath>) {
        if !folders.is_empty() {
            if self.preparing_bulk_watch_targets.len() >= MAX_CAPTURED_OPERATIONS {
                self.preparing_bulk_watch_targets.remove(0);
            }
            self.preparing_bulk_watch_targets.push((job, folders));
            self.sync_watched_tabs_for_jobs();
        }
    }

    fn sync_watched_tabs_for_jobs(&mut self) {
        const BULK_WATCH_THRESHOLD: u64 = 64;

        let Some(engine) = self.engine.as_ref() else {
            return;
        };
        self.preparing_bulk_watch_targets.retain(|(job_id, _)| {
            engine.job(*job_id).is_some_and(|summary| {
                matches!(
                    summary.state,
                    quickthorn_ops::JobState::Queued | quickthorn_ops::JobState::Running
                )
            })
        });
        let mut watched: Vec<(PaneSide, usize, VPath, bool)> = Vec::new();
        for side in [PaneSide::Left, PaneSide::Right] {
            for (index, tab) in self.column(side).tabs().iter().enumerate() {
                let Ok(file) = tab.file() else {
                    continue;
                };
                if !file.session().has_watch_worker() {
                    continue;
                }
                let path = file.path().clone();
                watched.push((side, index, path, false));
            }
        }
        if watched.is_empty() {
            let cursor = engine.terminal_sequence_cursor();
            if cursor > self.bulk_watched_rescan_cursor {
                self.bulk_watched_rescan_cursor = cursor;
            }
            return;
        }
        let targets: Vec<quickthorn_ops::MutationTarget<'_>> = watched
            .iter()
            .map(
                |(_, _, path, include_descendants)| quickthorn_ops::MutationTarget {
                    path,
                    include_descendants: *include_descendants,
                },
            )
            .collect();

        let active = engine.active_bulk_mutated_targets(&targets, BULK_WATCH_THRESHOLD);
        let mut active_flags = vec![false; watched.len()];
        for idx in active {
            if let Some(slot) = active_flags.get_mut(idx) {
                *slot = true;
            }
        }
        if !self.preparing_bulk_watch_targets.is_empty() {
            for (idx, (_, _, path, _)) in watched.iter().enumerate() {
                if self
                    .preparing_bulk_watch_targets
                    .iter()
                    .any(|(_, folders)| folders.iter().any(|folder| folder == path))
                {
                    if let Some(slot) = active_flags.get_mut(idx) {
                        *slot = true;
                    }
                }
            }
        }
        let mut already_rescanned = vec![false; watched.len()];
        for ((idx, (side, tab_index, _, _)), is_active) in
            watched.iter().enumerate().zip(active_flags.iter().copied())
        {
            if let Some(tab) = self.column(*side).tab(*tab_index) {
                if let Ok(file) = tab.file() {
                    if file.session().set_coarse_watch(is_active) {
                        already_rescanned[idx] = true;
                    }
                }
            }
        }

        let cursor = engine.terminal_sequence_cursor();
        if cursor > self.bulk_watched_rescan_cursor {
            let (settled, next_cursor) = engine.settled_bulk_mutated_targets(
                self.bulk_watched_rescan_cursor,
                &targets,
                BULK_WATCH_THRESHOLD,
            );
            self.bulk_watched_rescan_cursor = next_cursor;
            for idx in settled {
                if active_flags.get(idx).copied().unwrap_or(false)
                    || already_rescanned.get(idx).copied().unwrap_or(false)
                {
                    continue;
                }
                let (side, tab_index, _, _) = &watched[idx];
                if let Some(tab) = self.column(*side).tab(*tab_index) {
                    if let Ok(file) = tab.file() {
                        file.session().request_rescan();
                    }
                }
            }
        }
    }

    /// The last completed operation's bounded outcome for `tab`, or `None`
    /// when none has completed since the tab opened.
    ///
    /// This is the pane's "what did that job do to my marks and cursor"
    /// answer, and it is deliberately all a frontend gets: counts, the cursor
    /// rule that fired, and the job id. **The retryable and identity-uncertain
    /// items stay on the existing job surface** — `Query::Job`,
    /// `Query::FileOutcomeWindow`, `Query::JobErrors` — reached through
    /// [`OperationReconciliation::job`]. Nothing here duplicates job status,
    /// and a non-zero [`OperationReconciliation::retained`] is precisely the
    /// signal that says the job is *not* to be presented as simply done.
    ///
    /// Read-only: reconciliation runs from `Query::Workspace`, a panel-window
    /// query, or an explicit [`Self::reconcile_completed_operations`] call. This
    /// accessor returns the most recently retained report without triggering work.
    pub fn last_operation_reconciliation(&self, tab: TabId) -> Option<OperationReconciliation> {
        self.last_reconciliations.get(&tab).copied()
    }

    /// The tab currently showing `path`: the active one if it is, otherwise
    /// the first open tab on either side that is.
    ///
    /// **Ambiguous by construction, and knowingly so.** Two tabs can be open
    /// on the same directory, and the submission seam this is called from
    /// (`import_files_request` / `to_job_request`, both immediately before
    /// `Engine::submit`) carries no tab identity to disambiguate with — a
    /// `JobRequest` is paths and nothing else. Submitting from the *inactive*
    /// one therefore attaches the capture to the active tab's marks.
    ///
    /// Preferring the active tab is the better half of that trade: it is the
    /// tab a keystroke `file.copy` actually read its sources from
    /// (`Workspace::chosen_paths`), which is where the overwhelming majority
    /// of captures come from. And the revision guards bound the damage — the
    /// worst case is clearing a *proven-copied* mark in the wrong pane, never
    /// clearing an unproven one. Threading real tab identity through the seam
    /// is the proper fix and belongs with whoever extends `JobRequest`.
    fn tab_showing(&self, path: &VPath) -> Option<&Tab> {
        let active = self.column(self.active_side()).active();
        if active.file().is_ok_and(|file| file.path() == path) {
            return Some(active);
        }
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .find_map(|side| {
                self.column(side)
                    .tabs()
                    .iter()
                    .find(|tab| tab.file().is_ok_and(|file| file.path() == path))
            })
    }

    /// Apply one terminal capture, or refuse it and say which guard fired.
    fn apply_reconciliation(
        &mut self,
        capture: CapturedOperation,
        proof: &Proof,
    ) -> OperationReconciliation {
        let succeeded = proven_entries(&capture.sources, proof).len() as u64;
        let mut report = OperationReconciliation {
            job: capture.job,
            tab: capture.tab,
            outcome: ReconciliationOutcome::Applied,
            succeeded,
            retained: capture.sources.len() as u64 - succeeded,
            cleared: 0,
            captured_cursor_index: capture.cursor_index,
            // The value every early return below keeps: an operation that
            // never captured the cursor had nothing to reconcile about it,
            // and one that did but was refused by a guard was superseded.
            // The two `begin_cursor_continuity` calls overwrite it with the
            // rule that actually fired.
            cursor_outcome: if capture.cursor.is_none() && capture.created.is_none() {
                CursorReconciliation::Unaffected
            } else {
                CursorReconciliation::Superseded
            },
        };
        // Before the guards below, because pending-cut is NOT selection
        // state: the guards protect the user's own marks and view context
        // from being overwritten by a job that finished after they moved on,
        // and a source the job proved it moved is simply gone from the disk
        // whatever the marks have done meanwhile.
        self.settle_pending_cut(&capture, proof);
        let Some(tab) = self.find_tab_mut(capture.tab) else {
            report.outcome = ReconciliationOutcome::TabGone;
            return report;
        };
        let Ok(tab) = tab.file_mut() else {
            report.outcome = ReconciliationOutcome::SupersededByContext;
            return report;
        };
        // Both epochs, not just the adopted one: a `Rescan` that has landed
        // but which this tab has not reconciled against yet still leaves the
        // captured ids naming a superseded enumeration. The ordinary clear
        // (`Tab::sync_enumeration_epoch`) happens first, exactly as today,
        // and this adds nothing back.
        if tab.enumeration_epoch() != capture.epoch
            || tab.session().enumeration_epoch() != capture.epoch
        {
            report.outcome = ReconciliationOutcome::SupersededByEpoch;
            return report;
        }
        if tab.selection_revision() != capture.selection_revision {
            // The cursor contract is about the user's VIEW context, not their
            // marks: design decision 4 guards it on "moved the cursor, changed
            // sort/filter, navigated or switched the originating tab's
            // context", none of which is a mark. So a job whose marks went
            // stale still owes the cursor its landing — provided the view
            // context really did stay put.
            let context_held = tab.context_revision() == capture.context_revision;
            report.outcome = ReconciliationOutcome::SupersededBySelection;
            if context_held {
                report.cursor_outcome = self.begin_cursor_continuity(&capture, proof);
            }
            return report;
        }
        if tab.context_revision() != capture.context_revision {
            report.outcome = ReconciliationOutcome::SupersededByContext;
            return report;
        }
        if let (Proof::WholeJob, Some(whole)) = (proof, &capture.whole_selection) {
            report.succeeded = whole.identities.len() as u64;
            report.retained = 0;
            if let Some(cleared) = tab.clear_selection_proof(capture.epoch, whole) {
                report.cleared = cleared.len() as u64;
                if !cleared.is_empty() {
                    self.previous_selections.insert(
                        capture.tab,
                        PreviousSelection {
                            epoch: capture.epoch,
                            entries: Vec::new(),
                            whole: Some((Arc::clone(whole), cleared)),
                            availability: Mutex::new(None),
                        },
                    );
                }
            }
            report.cursor_outcome = self.begin_cursor_continuity(&capture, proof);
            return report;
        }
        let proven_sources: Vec<_> = capture
            .sources
            .iter()
            .filter(|source| proof.covers(source))
            .map(|source| (source.entry, source.row.clone(), source.stamp))
            .collect();
        // Validate the submission's identities and mutate marks under the
        // same listing lock. A replacement cannot become a completed-copy
        // source merely by occupying the original slot at completion.
        if let Some((cleared, entries)) = tab.clear_matching_marks(capture.epoch, &proven_sources) {
            report.cleared = cleared;
            if capture.is_copy && !proven_sources.is_empty() {
                self.previous_selections.insert(
                    capture.tab,
                    PreviousSelection {
                        epoch: capture.epoch,
                        entries,
                        whole: None,
                        availability: Mutex::new(None),
                    },
                );
            }
        }
        report.cursor_outcome = self.begin_cursor_continuity(&capture, proof);
        report
    }

    /// End the pending-cut state of every row this terminal job *proved* it
    /// moved (`file-interchange`'s "Completed moved sources SHALL lose that
    /// state; outstanding sources SHALL remain identifiable").
    ///
    /// The same [`Proof`] a mark is cleared on, deliberately not a second
    /// notion of "did this actually go away": a failed, skipped, cancelled or
    /// unproven source stays pending, and stays visible as something still
    /// waiting to be moved.
    ///
    /// The offer identity is what makes this safe against a clipboard that
    /// moved on. If the user staged a new Cut while this job ran, the offer
    /// this capture recorded is no longer the one Quickthorn owns, and a completion
    /// must not reach into a newer owner's state — design decision 6's
    /// "never clear a newer clipboard owner", which the desktop enforces
    /// against the OS clipboard itself (`CutTracker::clear_candidate`) and
    /// this enforces over the product state.
    ///
    /// The offer itself is kept even once nothing is pending: it is what
    /// makes a second paste of an accepted Cut refer to the job that already
    /// consumed it rather than submit another move.
    fn settle_pending_cut(&mut self, capture: &CapturedOperation, proof: &Proof) {
        let Some(pending) = self.pending_cut.as_mut() else {
            return;
        };
        if capture.cut_offer != Some(pending.offer)
            || pending.tab != capture.tab
            || pending.epoch != capture.epoch
        {
            return;
        }
        for source in &capture.cut_sources {
            if proof.covers(source) {
                pending.entries.remove(&source.entry);
            }
        }
    }

    /// Give this capture's cursor its landing, or file the intent when the
    /// listing has not caught up with the operation yet.
    ///
    /// Nothing happens unless the job *proved* it took the cursor's row away —
    /// the same [`Proof`] a mark is cleared on, deliberately not a second
    /// notion of "did this actually go away". A failed, skipped, cancelled or
    /// unproven source leaves the cursor exactly where the user left it, which
    /// is the same safe direction every other "not proven" case takes.
    fn begin_cursor_continuity(
        &mut self,
        capture: &CapturedOperation,
        proof: &Proof,
    ) -> CursorReconciliation {
        let observed = |path: &VPath| {
            self.engine
                .as_ref()
                .and_then(|engine| engine.observed_entry(capture.job, path))
        };
        let created = capture.created.as_ref().and_then(|path| {
            (matches!(proof, Proof::WholeJob))
                .then(|| observed(path).map(|identity| (path.clone(), identity)))
                .flatten()
        });
        let mut cursor = capture
            .cursor
            .clone()
            .filter(|cursor| proof.proves(&cursor.destination));
        if let Some(cursor) = cursor.as_mut() {
            if cursor.object_identity.is_none() {
                if let Some(name) = &cursor.renamed_to {
                    if let Some(tab) = self.find_tab(capture.tab).and_then(|tab| tab.file().ok()) {
                        let mut target = tab.path().clone();
                        target.push(VfsName::from(name.as_str()));
                        cursor.object_identity = observed(&target);
                    }
                }
            }
        }
        if cursor.is_none() && created.is_none() {
            return CursorReconciliation::Unaffected;
        }
        let outcome = if let Some((path, identity)) = &created {
            self.apply_created_cursor(capture.tab, capture.epoch, path, *identity)
        } else if let Some(cursor) = &cursor {
            self.apply_cursor_continuity(capture.tab, capture.epoch, cursor)
        } else {
            CursorReconciliation::Unaffected
        };
        if outcome.waiting() {
            self.pending_cursor_continuity.insert(
                capture.tab,
                PendingCursorContinuity {
                    job: capture.job,
                    epoch: capture.epoch,
                    context_revision: capture.context_revision,
                    cursor,
                    created,
                },
            );
        }
        outcome
    }

    /// Re-try the cursor landings whose removal (or whose rename's
    /// destination) had not reached the listing when their job finished.
    ///
    /// Runs from [`Self::reconcile_completed_operations`], which the panel
    /// poll calls — the same pulled, lazy path everything else in this module
    /// hangs off. An intent that never settles costs one bounded lock hold per
    /// poll and is dropped the moment the user's own context moves, which any
    /// interaction with that tab does.
    ///
    /// Whatever an intent settles as is written back over the `Waiting` its
    /// completion filed ([`Self::revise_retained_cursor_outcome`]) — a
    /// `Waiting` report says "finished, but the landing is not settled, so
    /// present nothing as done", and the tab's retained report is the only
    /// place a frontend can ever learn that it now is.
    fn resolve_pending_cursor_continuity(&mut self) {
        if self.pending_cursor_continuity.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_cursor_continuity);
        let mut waiting = HashMap::new();
        for (tab_id, intent) in pending {
            let job = intent.job;
            let Some((epoch, context_revision)) = self
                .find_tab(tab_id)
                .and_then(|tab| tab.file().ok())
                .map(|file| (file.enumeration_epoch(), file.context_revision()))
            else {
                // The tab closed; `Workspace::close_tab` dropped its retained
                // report with it, so there is nothing left to revise either.
                continue;
            };
            // Newer user input still wins, however long the watch event took.
            if epoch != intent.epoch || context_revision != intent.context_revision {
                self.revise_retained_cursor_outcome(tab_id, job, CursorReconciliation::Superseded);
                continue;
            }
            let outcome = if let Some((path, identity)) = &intent.created {
                self.apply_created_cursor(tab_id, intent.epoch, path, *identity)
            } else if let Some(cursor) = &intent.cursor {
                self.apply_cursor_continuity(tab_id, intent.epoch, cursor)
            } else {
                CursorReconciliation::Unaffected
            };
            if outcome.waiting() {
                waiting.insert(tab_id, intent);
            } else {
                self.revise_retained_cursor_outcome(tab_id, job, outcome);
            }
        }
        self.pending_cursor_continuity = waiting;
    }

    pub(super) fn cancel_pending_cursor_continuity(&mut self, tab: TabId) {
        if let Some(intent) = self.pending_cursor_continuity.remove(&tab) {
            self.revise_retained_cursor_outcome(tab, intent.job, CursorReconciliation::Superseded);
        }
    }

    /// Write a settled cursor rule back over the `Waiting` the completion
    /// filed, in the tab's retained report.
    ///
    /// Only ever the report `job` itself filed: the tab keeps exactly one
    /// (see [`Self::last_operation_reconciliation`]), so a completion that
    /// finished while this landing was still owed already owns that slot and
    /// has filed its own cursor rule. Editing in place, never inserting, is
    /// also what keeps the retention bound exactly what it was — including
    /// for a tab whose report was dropped when it closed.
    fn revise_retained_cursor_outcome(
        &mut self,
        tab: TabId,
        job: JobId,
        outcome: CursorReconciliation,
    ) {
        if let Some(report) = self.last_reconciliations.get_mut(&tab) {
            if report.job == job {
                report.cursor_outcome = outcome;
            }
        }
    }

    /// One attempt at the cursor rules — see the module docs' "Cursor
    /// continuity" for the rules themselves and the order they apply in.
    ///
    /// Never activates a pane or a tab, and never reads or writes the *active*
    /// tab as such: everything goes through the originating [`TabId`], so
    /// reconciling a background tab moves that tab's cursor and nothing else.
    fn apply_created_cursor(
        &mut self,
        tab_id: TabId,
        epoch: u64,
        path: &VPath,
        identity: quickthorn_vfs::ObjectIdentity,
    ) -> CursorReconciliation {
        let Some(tab) = self
            .find_tab_mut(tab_id)
            .and_then(|tab| tab.file_mut().ok())
        else {
            return CursorReconciliation::Superseded;
        };
        if tab.enumeration_epoch() != epoch || tab.session().enumeration_epoch() != epoch {
            return CursorReconciliation::Superseded;
        }
        let Some(name) = path.segments().last() else {
            return CursorReconciliation::Superseded;
        };
        let (ids, found_epoch) = tab.session().resolve_basenames(&[name.display()]);
        if found_epoch != epoch {
            return CursorReconciliation::Superseded;
        }
        let Some(id) = ids.into_iter().next().flatten() else {
            return CursorReconciliation::Waiting;
        };
        if tab.session().ensure_entry_identity(epoch, id) {
            return CursorReconciliation::Waiting;
        }
        if tab.session().object_identity_within_epoch(epoch, id) != Some(identity) {
            return CursorReconciliation::Superseded;
        }
        tab.set_reconciled_cursor(Some(id));
        CursorReconciliation::CreatedEntry
    }

    fn apply_cursor_continuity(
        &mut self,
        tab_id: TabId,
        epoch: u64,
        cursor: &CapturedCursor,
    ) -> CursorReconciliation {
        let Some(tab) = self.find_tab_mut(tab_id) else {
            return CursorReconciliation::Superseded;
        };
        let Ok(tab) = tab.file_mut() else {
            return CursorReconciliation::Superseded;
        };
        // Both epochs, exactly as `apply_reconciliation` compares them: an id
        // from a superseded enumeration is dead, and the ordinary epoch reset
        // (`Tab::sync_enumeration_epoch`, including its basename rebind) is
        // left to do its own job untouched.
        if tab.enumeration_epoch() != epoch || tab.session().enumeration_epoch() != epoch {
            return CursorReconciliation::Superseded;
        }
        // Something else has placed the cursor since — a queued navigation
        // landing, a rescan's rebind, another operation's continuity. That is
        // not this operation's cursor any more.
        if tab.cursor() != Some(cursor.entry) {
            return CursorReconciliation::Superseded;
        }
        let Some(found) = tab
            .session()
            .ids_and_rows_within_epoch(epoch, &[cursor.entry])
        else {
            return CursorReconciliation::Superseded;
        };
        // Fresh verified identity, not a resolvable id: a freed slot is
        // recycled by the very next insert, so an id that still resolves may
        // name a completely different object (design decision 5).
        let still_listed = found
            .into_iter()
            .any(|(_, row, stamp)| row == cursor.row && stamp == cursor.stamp);
        if still_listed {
            // The job is finished, but the watch event carrying its removal
            // has not landed. Moving now would move the cursor off a row the
            // user can still see.
            return CursorReconciliation::Waiting;
        }
        if let Some(name) = cursor.renamed_to.as_deref() {
            let (ids, found_epoch) = tab.session().resolve_basenames(&[name]);
            if found_epoch != epoch {
                return CursorReconciliation::Superseded;
            }
            return match ids.into_iter().next().flatten() {
                Some(id) => {
                    if cursor.object_identity.is_some()
                        && tab.session().observe_entry_identity_now(epoch, id)
                    {
                        return CursorReconciliation::Waiting;
                    }
                    let destination_identity =
                        tab.session().object_identity_within_epoch(epoch, id);
                    if cursor.object_identity.is_none()
                        || destination_identity != cursor.object_identity
                    {
                        // A matching basename is not evidence of a rename:
                        // another object may already have replaced the result.
                        tab.set_reconciled_cursor(None);
                        return CursorReconciliation::Superseded;
                    }
                    tab.set_reconciled_cursor(Some(id));
                    CursorReconciliation::FollowedRename
                }
                // The destination's own watch event has not landed yet.
                None => CursorReconciliation::Waiting,
            };
        }
        let stamps: HashMap<EntryId, u64> = cursor.ordered_before.iter().copied().collect();
        let ids: Vec<EntryId> = cursor.ordered_before.iter().map(|(id, _)| *id).collect();
        let Some(present) = tab.session().ids_and_rows_within_epoch(epoch, &ids) else {
            return CursorReconciliation::Superseded;
        };
        // Same rule as the cursor's own row three lines up, and for the same
        // reason: a predecessor whose slot was freed and recycled still
        // resolves, but it is not the row that was ordered before the cursor.
        // Counting it as a survivor would leave the former position too low
        // and land past the survivor the cursor belongs on.
        let stayed = present
            .iter()
            .filter(|(id, _, stamp)| stamps.get(id) == Some(stamp))
            .count() as u64;
        let removed_before = cursor.ordered_before.len() as u64 - stayed;
        let former = cursor.index.saturating_sub(removed_before);
        let (id, total, found_epoch) = tab.session().resolve_id_at_with_total(former);
        if found_epoch != epoch {
            return CursorReconciliation::Superseded;
        }
        let Some(landing) = survivor_index(cursor.index, removed_before, total) else {
            // A truly empty listing gets no invented cursor — and no dangling
            // id left behind either.
            tab.set_reconciled_cursor(None);
            return CursorReconciliation::EmptyListing;
        };
        if landing == former && id.is_some() {
            tab.set_reconciled_cursor(id);
            return CursorReconciliation::NearestSurvivor;
        }
        // The cursor was in a removed tail: the preceding survivor takes it.
        let (last, found_epoch) = tab.session().resolve_id_at(landing);
        if found_epoch == epoch && last.is_some() {
            tab.set_reconciled_cursor(last);
            return CursorReconciliation::NearestSurvivor;
        }
        CursorReconciliation::Superseded
    }

    /// `select.restore_previous`: replace the active tab's marks with the
    /// surviving, verified sources of the one previous completed-copy
    /// selection it remembers (`selection-model`'s "Previous copy selection
    /// can be explicitly restored"). Touches no file and no undo history —
    /// a pure selection convenience.
    ///
    /// Refuses with [`CoreError::RestoreUnavailable`] rather than silently
    /// doing nothing when: no snapshot exists for the active tab; navigation
    /// or a rescan invalidated it (checked here by epoch, since navigation
    /// itself already drops the snapshot outright — see
    /// `Workspace::navigate_tab`); or none of its captured sources can still
    /// be verified against the current listing.
    pub fn restore_previous_selection(&mut self) -> Result<()> {
        // Sync epoch first, exactly like every other selection command
        // (`Workspace::active_tab_mut`), so a landed-but-unadopted rescan is
        // visible before the epoch comparison below rather than after it.
        let tab_id = self.active_tab_mut().id();
        let verified = self.verified_previous_selection(tab_id)?;
        let tab = self
            .find_tab_mut(tab_id)
            .ok_or(CoreError::UnknownTab(tab_id.get()))?;
        *tab.file_mut()?.selection_mut() = verified;
        Ok(())
    }

    /// Whether `select.restore_previous` on `tab` would succeed right now —
    /// the bounded signal [`quickthorn_api::SelectionSummary::restore_previous_available`]
    /// carries, and the only thing about the snapshot that ever crosses the
    /// frontend API.
    ///
    /// Caches availability for one source, epoch and listing generation.
    /// The command still rechecks every restored identity. Observing this
    /// flag never materializes the whole restored selection on each input.
    pub fn can_restore_previous_selection(&self, tab: TabId) -> bool {
        let Some(snapshot) = self.previous_selections.get(&tab) else {
            return false;
        };
        let Some(file) = self.find_tab(tab).and_then(|tab| tab.file().ok()) else {
            return false;
        };
        let session = file.session();
        if file.enumeration_epoch() != snapshot.epoch
            || session.enumeration_epoch() != snapshot.epoch
        {
            return false;
        }
        let key = (session.source_id(), snapshot.epoch, session.generation());
        let mut cache = snapshot
            .availability
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((source, epoch, generation, available)) = *cache {
            if (source, epoch, generation) == key {
                return available;
            }
        }
        let available = snapshot.whole.as_ref().map_or_else(
            || self.verified_previous_selection(tab).is_ok(),
            |(proof, eligible)| session.has_selection_proof(snapshot.epoch, proof, eligible),
        );
        *cache = Some((key.0, key.1, key.2, available));
        available
    }

    /// The sources of `tab`'s previous completed-copy selection that can
    /// still be verified against the listing as it stands, or the refusal
    /// that says why none can.
    ///
    /// The one place the snapshot is ever judged, shared by
    /// [`Self::restore_previous_selection`] (which applies what it returns)
    /// and [`Self::can_restore_previous_selection`] (which only asks whether
    /// it returns anything).
    ///
    /// Deliberately `&self`: it adopts no epoch and clears no mark, so the
    /// availability query is free of side effects. A rescan that has landed
    /// but which the tab has not adopted yet is still refused — the epoch
    /// comparison below passes in that window, but the read under the
    /// listing lock does not.
    fn verified_previous_selection(&self, tab_id: TabId) -> Result<HashSet<EntryId>> {
        // The route comes first: a catalogue tab has no selection to restore,
        // and saying "no previous selection is available" would blame the
        // snapshot for what the route decides. `frontend-api`: file-only work
        // on a Network/Server route answers with a typed not-file-route result.
        self.find_tab(tab_id)
            .ok_or(CoreError::UnknownTab(tab_id.get()))?
            .file()?;
        let Some(snapshot) = self.previous_selections.get(&tab_id) else {
            return Err(CoreError::RestoreUnavailable(
                "no previous selection is available for this tab".to_owned(),
            ));
        };
        let epoch = snapshot.epoch;
        if let Some((proof, eligible)) = &snapshot.whole {
            let file = self
                .find_tab(tab_id)
                .ok_or(CoreError::UnknownTab(tab_id.get()))?
                .file()?;
            if file.enumeration_epoch() == epoch {
                if let Some(verified) = file
                    .session()
                    .restore_selection_proof(epoch, proof, eligible)
                    .filter(|ids| !ids.is_empty())
                {
                    return Ok(verified);
                }
            }
            return Err(CoreError::RestoreUnavailable(
                "the copied source entries are no longer available".into(),
            ));
        }
        let captured = snapshot.entries.clone();
        let ids: Vec<EntryId> = captured.iter().map(|(id, _, _)| *id).collect();

        let tab = self
            .find_tab(tab_id)
            .ok_or(CoreError::UnknownTab(tab_id.get()))?;
        if tab.file()?.enumeration_epoch() != epoch {
            return Err(CoreError::RestoreUnavailable(
                "the source listing has changed since the copy completed".to_owned(),
            ));
        }
        // Same epoch-under-lock guarantee `apply_reconciliation` relies on:
        // refuses outright if a `Rescan` commits between the check above and
        // this read.
        let Some(current) = tab.file()?.session().ids_and_rows_within_epoch(epoch, &ids) else {
            return Err(CoreError::RestoreUnavailable(
                "the source listing has changed since the copy completed".to_owned(),
            ));
        };
        let current_by_id: HashMap<EntryId, (Row, u64)> = current
            .into_iter()
            .map(|(id, row, stamp)| (id, (row, stamp)))
            .collect();
        // A same-name replacement is not proof of the same object: an id that
        // still resolves within the same epoch may now name a DIFFERENT
        // object — a freed slot is recycled by the next insert, and the row
        // that lands in it can be byte-for-byte identical (same name, same
        // size, same second-granularity mtime: `cp -p`, `touch -r`, an rsync
        // `--times` restore, or simply two empty files).
        //
        // So the row is only the cheap first gate; the slot's insert stamp is
        // what decides. Anything that fails either is left unmarked — fail
        // closed, never resolved by basename alone (design decision 5).
        let verified: HashSet<EntryId> = captured
            .into_iter()
            .filter(|(id, row, stamp)| {
                current_by_id
                    .get(id)
                    .is_some_and(|(current_row, current_stamp)| {
                        current_row == row && current_stamp == stamp
                    })
            })
            .map(|(id, _, _)| id)
            .collect();
        if verified.is_empty() {
            return Err(CoreError::RestoreUnavailable(
                "none of the previously copied sources can be verified".to_owned(),
            ));
        }
        Ok(verified)
    }
}

/// The one previous completed-copy selection a tab remembers (design
/// decision 3). Written only by [`Workspace::apply_reconciliation`], when a
/// successful copy clears unchanged source marks; replaced by the next one;
/// dropped outright by navigation (`Workspace::navigate_tab`, including
/// `nav.refresh`) rather than left to expire on its own.
pub(super) struct PreviousSelection {
    /// The enumeration these ids and rows belong to. `EntryId`s from any
    /// other epoch are dead (see this module's docs) — a restore whose tab
    /// has since moved to a different epoch is refused outright, never
    /// resolved by name.
    epoch: u64,
    /// Each captured source's id, paired with its row and insert stamp at
    /// submission, verified again when the completed copy cleared its mark.
    ///
    /// Both halves are re-read at restore time and both must match. The row
    /// is the cheap gate; the **stamp is what decides**, because a row proves
    /// nothing about object continuity — a replacement of equal size written
    /// at the same second-granularity mtime compares exactly equal, and the
    /// freed slot is recycled by the very next insert. See
    /// [`crate::ListingTable::slot_stamp`].
    entries: Vec<(EntryId, Row, u64)>,
    whole: Option<(Arc<crate::session::SelectionProof>, HashSet<EntryId>)>,
    availability: Mutex<Option<(u64, u64, u64, bool)>>,
}

/// Page through one terminal job's outcome rows for the destinations this
/// capture is waiting on.
///
/// Stops as soon as every captured destination is accounted for, at the end
/// of the job's rows, or at [`MAX_RECONCILED_ROWS`] — whichever comes first.
fn proven_destinations(
    engine: &quickthorn_ops::Engine,
    capture: &CapturedOperation,
    filtered: bool,
) -> HashSet<String> {
    let wanted: HashSet<String> = capture
        .sources
        .iter()
        // A staged Cut remains independent of current marks and cursor.
        .chain(capture.cut_sources.iter())
        // File outcome rows cannot tell whether a filtered folder was copied in full.
        .filter(|source| !filtered || !source.row.is_dir)
        .map(|source| source.destination.clone())
        // The cursor's own row need not be marked at all (a rename is driven
        // from the cursor), so its destination is asked about in its own right.
        .chain(
            capture
                .cursor
                .iter()
                .filter(|cursor| !filtered || !cursor.row.is_dir)
                .map(|cursor| cursor.destination.clone()),
        )
        .collect();
    let mut found = HashSet::new();
    let mut offset = 0u64;
    while found.len() < wanted.len() && offset < MAX_RECONCILED_ROWS {
        let Some(window) = engine.file_outcomes(capture.job, offset, MAX_FILE_OUTCOME_WINDOW)
        else {
            break;
        };
        if window.rows.is_empty() {
            break;
        }
        collect_proven(&window.rows, &wanted, &mut found);
        offset = offset.saturating_add(window.rows.len() as u64);
        if offset >= window.total {
            break;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_api::JobState;
    use quickthorn_ops::{FileOutcomeResult, FileOutcomeRow, WorkTotal};
    use quickthorn_testkit::FakeVfs;

    #[test]
    fn review5_active_filter_without_counts_cannot_prove_whole_selection() {
        let mut summary = quickthorn_ops::JobSummary {
            id: JobId::new(1),
            retry_of: None,
            retried_as: None,
            verb: "move",
            kind: quickthorn_api::OpKind::Move,
            source: None,
            destination: None,
            retry: quickthorn_api::RetryAvailability::Unavailable {
                reason: quickthorn_api::RetryRefusal::NothingToRetry,
            },
            state: JobState::Completed,
            progress: Default::default(),
            transfer_options: Default::default(),
            filter_counts: None,
            filter_matched_nothing: false,
            source_folders_kept: 0,
            verified_files: 0,
            verify_failed_files: 0,
            generation: 0,
            failure_count: 0,
            skipped: 0,
            parked_on: None,
            parked_failure: None,
            decisions: None,
            pending_failure_count: 0,
            awaiting_resume: false,
            finish_time: None,
            recreated_parents: Vec::new(),
        };
        summary.transfer_options.filter = Some(quickthorn_ops::TransferFilter::default());
        assert!(whole_job_proven(&summary));
        summary
            .transfer_options
            .filter
            .as_mut()
            .unwrap()
            .exclude_files = vec!["*.log".into()];
        assert!(!whole_job_proven(&summary));

        summary.filter_counts = Some(quickthorn_ops::FilterCounts::default());
        assert!(whole_job_proven(&summary));
    }

    /// R2 / task 3.11: partial Cut outcomes do not depend on current marks or cursor.
    #[test]
    fn unmarked_cut_sources_reconcile_partial_move_without_watch_delivery() {
        use quickthorn_api::{Command, ConflictPolicy, ErrorPolicy, JobSubmission, QueryResult};
        use quickthorn_vfs::VfsProvider;
        use std::{
            sync::Arc,
            time::{Duration, Instant},
        };
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .dir("/dst")
                .file_with_content("/src/a", b"moved-a".to_vec())
                .file_with_content("/src/b", b"skipped-b".to_vec())
                .file_with_content("/src/c", b"cursor-c".to_vec())
                .file_with_content("/dst/b", b"existing-b".to_vec())
                .build(),
        );
        // Fake mutations deliver no watch changes until this script emits them.
        let _held_watch = vfs.watch_script(&vpath("/src"));
        let mut mounts = quickthorn_vfs::MountTable::new();
        mounts.mount(vpath("/"), vfs.clone());
        let mut ws = Workspace::new(mounts, vpath("/src"), vpath("/dst")).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .query_window(0, 10)
            .total
            != 3
        {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        let tab = ws.column_mut(PaneSide::Left).active_mut();
        let (ids, _) = tab
            .file()
            .expect("file fixture")
            .session()
            .resolve_basenames(&["a", "b", "c"]);
        tab.file_mut()
            .expect("file fixture")
            .selection_mut()
            .extend([ids[0].unwrap(), ids[1].unwrap()]);
        let tab_id = tab.id();
        ws.capture_clipboard_files(
            false,
            crate::workspace::interchange::ClipboardOffer::Cut,
            None,
        )
        .unwrap();
        assert_eq!(ws.pending_cut_entries(tab_id).len(), 2);
        let tab = ws.column_mut(PaneSide::Left).active_mut();
        tab.file_mut()
            .expect("file fixture")
            .selection_mut()
            .clear();
        tab.file_mut().expect("file fixture").set_cursor(ids[2]);
        ws.attach_engine(Arc::new(quickthorn_ops::Engine::new(
            vfs.clone(),
            ws.job_event_sink(),
        )));
        let registry = crate::build_registry().unwrap();
        let result = crate::handle_command(
            &mut ws,
            &registry,
            Command::SubmitJob {
                submission: JobSubmission::Move {
                    options: Default::default(),
                    sources: vec!["/src/a".into(), "/src/b".into()],
                    destination: "/dst".into(),
                },
                conflict: ConflictPolicy::Skip,
                error: ErrorPolicy::Continue,
            },
        )
        .unwrap();
        let Some(QueryResult::JobQueued(job)) = result else {
            panic!("move must queue");
        };
        let capture = ws.operation_captures.last().unwrap();
        assert!(capture.sources.is_empty());
        assert!(capture.cursor.is_none());
        assert_eq!(capture.cut_sources.len(), 2);
        let until = Instant::now() + Duration::from_secs(10);
        while !ws.engine().unwrap().job(job).unwrap().state.is_terminal() {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        assert_eq!(
            ws.engine().unwrap().job(job).unwrap().state,
            JobState::CompletedWithErrors
        );
        assert!(vfs.metadata(&vpath("/src/a")).is_err());
        assert_eq!(
            vfs.read(&vpath("/dst/a")).unwrap().read_to_end().unwrap(),
            b"moved-a"
        );
        assert_eq!(
            vfs.read(&vpath("/src/b")).unwrap().read_to_end().unwrap(),
            b"skipped-b"
        );
        assert_eq!(
            vfs.read(&vpath("/dst/b")).unwrap().read_to_end().unwrap(),
            b"existing-b"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .query_window(0, 10)
                .total,
            3,
            "watch delivery must remain held"
        );
        let reports = ws.reconcile_completed_operations();
        assert_eq!(reports.len(), 1);
        assert_eq!(ws.pending_cut_entries(tab_id), vec![ids[1].unwrap()], "moved a loses pending state; skipped b retains it even without marks or cursor capture");
        assert!(ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .selection()
            .is_empty());
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .cursor(),
            ids[2]
        );
    }

    /// Real ids from a real table — [`EntryId`] is deliberately not
    /// constructible from anywhere but the listing that minted it.
    fn ids(count: usize) -> Vec<EntryId> {
        let mut builder = FakeVfs::builder().dir("/ids");
        for n in 0..count {
            builder = builder.file(&format!("/ids/e{n}.txt"), 1);
        }
        let table = crate::ListingTable::enumerate(&builder.build(), &vpath("/ids"))
            .expect("the fixture listing must enumerate");
        (0..count)
            .map(|at| table.id_at(at).expect("one id per fixture entry"))
            .collect()
    }

    fn vpath(path: &str) -> quickthorn_vfs::VPath {
        quickthorn_vfs::VPath::parse(path).expect("valid test path")
    }

    fn wanted(paths: &[&str]) -> HashSet<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    }

    fn settled(path: &str, result: FileOutcomeResult) -> FileOutcomeRow {
        FileOutcomeRow::Settled {
            path: path.to_owned(),
            result,
            transferred: WorkTotal::Unknown,
            total: WorkTotal::Unknown,
        }
    }

    fn pending(path: &str) -> FileOutcomeRow {
        FileOutcomeRow::Pending {
            path: path.to_owned(),
            total: WorkTotal::Unknown,
        }
    }

    fn captured(entry: EntryId, destination: &str) -> CapturedSource {
        CapturedSource {
            entry,
            row: Row {
                name: "proof-only".into(),
                size: 0,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                mtime: None,
                selected: false,
                pending_cut: false,
                dir_size_computed: false,
                dir_size_pending: false,
                is_parent: false,
                match_line: None,
                match_column: None,
                entry_token: None,
                file_color: None,
                content_identity: None,
                entry_kind: None,
            },
            stamp: 1,
            destination: destination.to_owned(),
        }
    }

    /// The whole rule in one assertion: an explicit `Succeeded` row is the
    /// only shape that proves anything. Every other row shape — and the
    /// absence of a row — leaves its source marked.
    #[test]
    fn only_an_explicit_succeeded_row_counts_as_proof() {
        let good = "/dst/good.txt";
        let bad = "/dst/bad.txt";
        let skipped = "/dst/skipped.txt";
        let waiting = "/dst/waiting.txt";
        let gone = "/dst/gone.txt";
        let asked = wanted(&[good, bad, skipped, waiting, gone]);
        let rows = vec![
            settled(good, FileOutcomeResult::Succeeded),
            settled(bad, FileOutcomeResult::Failed),
            settled(skipped, FileOutcomeResult::Skipped),
            pending(waiting),
            // An evicted row names nothing at all — which is exactly why a
            // capture can never read success out of one.
            FileOutcomeRow::Expired,
        ];

        let mut found = HashSet::new();
        collect_proven(&rows, &asked, &mut found);

        assert_eq!(found, wanted(&[good]));
    }

    /// An expired row is the retention limit talking, not an outcome. The
    /// source it would have named keeps its mark.
    #[test]
    fn an_expired_row_proves_nothing_about_the_source_it_would_have_named() {
        let destination = "/dst/evicted.txt";
        let sources = vec![captured(ids(1)[0], destination)];
        let asked = wanted(&[destination]);

        let mut found = HashSet::new();
        collect_proven(&[FileOutcomeRow::Expired], &asked, &mut found);

        assert!(found.is_empty());
        assert!(
            proven_entries(&sources, &Proof::Rows(found)).is_empty(),
            "an expired row must leave its source marked"
        );
    }

    /// The blocker's proof path, at unit level: a source the per-row
    /// evidence can never reach — a directory, whose plan items are all
    /// directory-shaped and so emit no row at all — is still covered when the
    /// job itself finished provably clean.
    #[test]
    fn the_whole_job_proof_covers_a_source_with_no_row_of_its_own() {
        let destination = "/dst/photos";
        let sources = vec![captured(ids(1)[0], destination)];

        // The row evidence is empty: this is exactly the directory case.
        let mut found = HashSet::new();
        collect_proven(&[], &wanted(&[destination]), &mut found);
        assert!(
            proven_entries(&sources, &Proof::Rows(found)).is_empty(),
            "per-row evidence cannot reach a directory — that is the whole problem"
        );

        assert_eq!(
            proven_entries(&sources, &Proof::WholeJob),
            vec![sources[0].entry],
            "a provably clean job proves every source it carried"
        );
    }

    /// The cancelled case: the job stopped before it ever reached this item,
    /// so there is no row of any shape.
    #[test]
    fn a_source_with_no_row_at_all_keeps_its_mark() {
        let destination = "/dst/never-reached.txt";
        let sources = vec![captured(ids(1)[0], destination)];

        let mut found = HashSet::new();
        collect_proven(&[], &wanted(&[destination]), &mut found);

        assert!(proven_entries(&sources, &Proof::Rows(found)).is_empty());
    }

    /// Bounded storage: paging a huge job's outcomes must not grow the proven
    /// set past the capture that asked for it.
    #[test]
    fn a_succeeded_row_this_capture_never_asked_about_is_not_retained() {
        let mine = "/dst/mine.txt";
        let theirs = "/dst/someone-elses.txt";

        let mut found = HashSet::new();
        collect_proven(
            &[
                settled(mine, FileOutcomeResult::Succeeded),
                settled(theirs, FileOutcomeResult::Succeeded),
            ],
            &wanted(&[mine]),
            &mut found,
        );

        assert_eq!(found, wanted(&[mine]));
    }

    /// The cursor rule's boundaries, stated once on the pure function the
    /// landing goes through. The fixture is a six-row view whose rows are
    /// named by index, so every expectation below is a position in it.
    #[test]
    fn the_survivor_a_removed_cursor_lands_on_is_its_former_position_among_survivors() {
        let total = 6u64;

        // Nothing before the cursor went: the survivor that slid into its own
        // index takes it.
        assert_eq!(survivor_index(2, 0, total - 1), Some(2));

        // A marked block covering the cursor and two rows above it: the raw
        // former index would now point two rows PAST the nearest survivor.
        let removed_before = 2;
        assert_eq!(
            survivor_index(3, removed_before, total - 3),
            Some(3 - removed_before),
            "the former position slides up by every removed row that was before it"
        );

        // The cursor was in the removed tail — there is no survivor at or
        // after its former position, so the last surviving row takes it.
        let survivors = 4;
        assert_eq!(survivor_index(5, 1, survivors), Some(survivors - 1));

        // And a listing with nothing left invents nothing.
        assert_eq!(survivor_index(3, 3, 0), None);
    }

    /// The load-bearing case. Outcome rows carry the destination, so a
    /// capture whose destination basename differs from its source basename is
    /// resolvable only through the pairing the capture itself recorded.
    #[test]
    fn pairing_is_by_captured_destination_not_by_source_name() {
        let entry = ids(1)[0];
        let destination = "/left/renamed.txt";
        let sources = vec![captured(entry, destination)];

        let mut found = HashSet::new();
        collect_proven(
            &[settled(destination, FileOutcomeResult::Succeeded)],
            &wanted(&[destination]),
            &mut found,
        );
        assert_eq!(
            proven_entries(&sources, &Proof::Rows(found)),
            vec![entry],
            "the captured destination is what a row can be matched against"
        );

        // The same job, matched the way it cannot be: by the source's own
        // name, which no outcome row ever carries.
        let mut by_source_name = HashSet::new();
        collect_proven(
            &[settled("/left/old.txt", FileOutcomeResult::Succeeded)],
            &wanted(&[destination]),
            &mut by_source_name,
        );
        assert!(
            proven_entries(&sources, &Proof::Rows(by_source_name)).is_empty(),
            "a row naming the source path is not proof about the destination"
        );
    }
}

#[cfg(test)]
mod tab_lifetime_tests {
    use super::*;
    use quickthorn_api::JobState;
    use quickthorn_testkit::FakeVfs;
    use std::sync::Arc;

    fn vpath(path: &str) -> VPath {
        VPath::parse(path).expect("valid test path")
    }

    /// A workspace over a two-directory fake tree, with a second tab already
    /// open on the left so one can be closed without hitting the
    /// never-empty-column invariant.
    fn workspace_with_two_left_tabs() -> Workspace {
        let vfs = FakeVfs::builder()
            .dir("/left")
            .file("/left/a.txt", 1)
            .dir("/right")
            .build();
        let mut mounts = quickthorn_vfs::MountTable::new();
        mounts.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
        let mut ws = Workspace::new(mounts, vpath("/left"), vpath("/right"))
            .expect("the fixture workspace must open");
        ws.new_tab(PaneSide::Left)
            .expect("a second left tab must open");
        ws
    }

    #[test]
    fn phase4_restore_availability_verifies_once_per_listing_observation() {
        use std::sync::atomic::Ordering;
        let mut ws = workspace_with_two_left_tabs();
        let tab = ws.column(PaneSide::Left).active();
        let file = tab.file().expect("file");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !file.session().is_complete() {
            assert!(std::time::Instant::now() < until);
            std::thread::yield_now();
        }
        let (ids, epoch) = file.session().resolve_view_ids();
        let rows = file
            .session()
            .ids_and_rows_within_epoch(epoch, &ids)
            .expect("rows");
        let proof = Arc::new(crate::session::SelectionProof::from_rows(&rows));
        let tab_id = tab.id();
        ws.previous_selections.insert(
            tab_id,
            PreviousSelection {
                epoch,
                entries: Vec::new(),
                whole: Some((Arc::clone(&proof), ids.into_iter().collect())),
                availability: Mutex::new(None),
            },
        );
        for _ in 0..20 {
            assert!(ws.can_restore_previous_selection(tab_id));
        }
        assert_eq!(proof.checks.load(Ordering::SeqCst), 1);
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .session()
            .set_filter("none");
        for _ in 0..20 {
            assert!(ws.can_restore_previous_selection(tab_id));
        }
        assert_eq!(
            proof.checks.load(Ordering::SeqCst),
            2,
            "a changed observation must invalidate the availability cache"
        );
    }

    /// Fix round 1, finding 5: `previous_selections` documents itself as
    /// bounded by the number of open tabs, but `TabId`s are never reused — so
    /// a snapshot left behind by a closed tab would be retained for the
    /// workspace's lifetime and never be reachable again.
    ///
    /// White-box on purpose: this is a retention guarantee, not user-visible
    /// behaviour — a closed tab's snapshot has no query that could observe it.
    #[test]
    fn closing_a_tab_drops_its_previous_selection_snapshot() {
        let mut ws = workspace_with_two_left_tabs();
        let doomed = ws.column(PaneSide::Left).active().id();
        ws.previous_selections.insert(
            doomed,
            PreviousSelection {
                epoch: ws
                    .column(PaneSide::Left)
                    .active()
                    .file()
                    .expect("file fixture")
                    .session()
                    .enumeration_epoch(),
                entries: Vec::new(),
                whole: None,
                availability: Mutex::new(None),
            },
        );

        ws.close_tab_by_id(doomed).expect("the tab must close");

        assert!(
            !ws.previous_selections.contains_key(&doomed),
            "a closed tab's snapshot is unreachable forever — it must not be retained"
        );
    }

    /// The same guarantee through `tab.close_others`, which closes tabs
    /// without going through `close_tab`.
    #[test]
    fn closing_other_tabs_drops_their_previous_selection_snapshots() {
        let mut ws = workspace_with_two_left_tabs();
        let epoch = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .enumeration_epoch();
        let kept = ws.column(PaneSide::Left).active().id();
        let doomed: Vec<_> = ws
            .column(PaneSide::Left)
            .tabs()
            .iter()
            .map(|tab| tab.id())
            .filter(|id| *id != kept)
            .collect();
        assert!(
            !doomed.is_empty(),
            "the fixture must have a tab to close besides the active one"
        );
        for id in ws
            .column(PaneSide::Left)
            .tabs()
            .iter()
            .map(|tab| tab.id())
            .collect::<Vec<_>>()
        {
            ws.previous_selections.insert(
                id,
                PreviousSelection {
                    epoch,
                    entries: Vec::new(),
                    whole: None,
                    availability: Mutex::new(None),
                },
            );
        }

        ws.close_other_tabs().expect("close_others must succeed");

        for id in &doomed {
            assert!(
                !ws.previous_selections.contains_key(id),
                "every closed tab's snapshot must go with it"
            );
        }
        assert!(
            ws.previous_selections.contains_key(&kept),
            "the surviving tab keeps its own snapshot"
        );
    }

    fn zip_fixture_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;
        use zip::{CompressionMethod, ZipWriter};

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            for (name, bytes) in entries {
                writer.start_file(*name, opts).expect("start zip entry");
                writer.write_all(bytes).expect("write zip bytes");
            }
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    fn wait_session_ready(session: &crate::session::ListingSession) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !session.is_complete() {
            assert!(
                std::time::Instant::now() < deadline,
                "listing session did not complete"
            );
            std::thread::yield_now();
        }
    }

    fn wait_rescan_done(ws: &mut Workspace) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while ws.has_pending_rescans() {
            assert!(
                std::time::Instant::now() < deadline,
                "watchless rescan did not complete"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        ws.reconcile_completed_operations();
    }

    fn list_row_names(ws: &mut Workspace, tab: TabId) -> Vec<String> {
        ws.query_list_window(tab, 0, 100)
            .expect("query_list_window")
            .rows
            .into_iter()
            .filter(|row| !row.is_parent)
            .map(|row| row.name)
            .collect()
    }

    #[test]
    fn copy_into_and_delete_inside_zip_auto_refresh_without_manual_refresh() {
        use quickthorn_testkit::FakeVfs;
        use quickthorn_vfs::MountTable;
        use std::time::{Duration, Instant};

        let zip_bytes = zip_fixture_bytes(&[("alpha.txt", b"alpha"), ("beta.txt", b"beta")]);
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/work")
                .dir("/out")
                .file_with_content("/work/gamma.txt", b"gamma".to_vec())
                .file_with_content("/work/bundle.zip", zip_bytes)
                .build(),
        );
        let mut table = MountTable::new();
        table.mount(
            VPath::parse("/").expect("root"),
            Arc::clone(&vfs) as Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync>,
        );
        let mut ws = Workspace::new(
            table,
            VPath::parse("/work").unwrap(),
            VPath::parse("/work").unwrap(),
        )
        .expect("workspace");
        let engine = Arc::new(quickthorn_ops::Engine::new(
            ws.vfs_provider(),
            ws.job_event_sink(),
        ));
        ws.attach_engine(Arc::clone(&engine));

        let left_tab = ws.column(PaneSide::Left).active().id();
        let right_tab = ws.column(PaneSide::Right).active().id();
        wait_session_ready(ws.find_tab(left_tab).unwrap().file().unwrap().session());
        wait_session_ready(ws.find_tab(right_tab).unwrap().file().unwrap().session());

        // Enter bundle.zip in the right pane so it mounts ZipArchiveProvider (watch: false).
        ws.set_active_side(PaneSide::Right);
        let right_names = list_row_names(&mut ws, right_tab);
        let zip_idx = right_names
            .iter()
            .position(|name| name == "bundle.zip")
            .expect("bundle.zip listed");
        ws.cursor_to((zip_idx + 1) as u64)
            .expect("cursor onto bundle.zip");
        ws.enter().expect("enter bundle.zip");
        wait_session_ready(ws.find_tab(right_tab).unwrap().file().unwrap().session());
        assert_eq!(
            list_row_names(&mut ws, right_tab),
            vec!["alpha.txt", "beta.txt"]
        );
        assert!(
            !ws.find_tab(right_tab)
                .unwrap()
                .file()
                .unwrap()
                .session()
                .has_watch_worker(),
            "zip archive session must have no watch worker"
        );

        let rx = ws.subscribe();

        // 1. Copy an unmarked file from Left (/work/gamma.txt) into Right (/work/bundle.zip).
        ws.set_active_side(PaneSide::Left);
        let copy_job = engine
            .submit(quickthorn_ops::JobSpec::new(
                quickthorn_ops::JobRequest::Copy {
                    sources: vec![VPath::parse("/work/gamma.txt").unwrap()],
                    destination: VPath::parse("/work/bundle.zip").unwrap(),
                },
                quickthorn_ops::ConflictPolicy::Fail,
            ))
            .expect("submit copy into zip");
        assert_eq!(engine.wait(copy_job), Some(JobState::Completed));

        let gen_before_copy = ws
            .find_tab(right_tab)
            .unwrap()
            .file()
            .unwrap()
            .session()
            .generation();
        ws.reconcile_completed_operations();
        wait_rescan_done(&mut ws);

        assert_eq!(
            list_row_names(&mut ws, right_tab),
            vec!["alpha.txt", "beta.txt", "gamma.txt"],
            "copied file must appear in the open zip pane without manual refresh"
        );
        let gen_after_copy = ws
            .find_tab(right_tab)
            .unwrap()
            .file()
            .unwrap()
            .session()
            .generation();
        assert!(
            gen_after_copy > gen_before_copy,
            "rescan must bump the zip session generation"
        );
        let mut saw_right_invalidation = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match rx.try_recv() {
                Some(crate::TaggedEvent::Listing {
                    tab,
                    event: crate::WorkspaceEvent::Listing(updated),
                    ..
                }) if tab == right_tab && updated.generation >= gen_after_copy => {
                    saw_right_invalidation = true;
                    break;
                }
                Some(_) => continue,
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        assert!(
            saw_right_invalidation,
            "zip rescan must emit a Listing invalidation event for the open zip tab"
        );

        // 2. Delete alpha.txt inside /work/bundle.zip while cursor is on alpha.txt.
        ws.set_active_side(PaneSide::Right);
        // Index 0 is synthetic parent `..`, index 1 is `alpha.txt`.
        ws.cursor_to(1).expect("cursor onto alpha.txt");
        let registry = crate::build_registry().expect("registry");
        registry
            .dispatch(
                &mut ws,
                "file.delete_permanent",
                serde_json::json!({"confirmed": true}),
            )
            .expect("delete alpha.txt inside zip");
        let delete_job = engine
            .jobs()
            .into_iter()
            .map(|j| j.id)
            .max()
            .expect("delete job id");
        assert_eq!(engine.wait(delete_job), Some(JobState::Completed));

        ws.reconcile_completed_operations();
        wait_rescan_done(&mut ws);

        assert_eq!(
            list_row_names(&mut ws, right_tab),
            vec!["beta.txt", "gamma.txt"],
            "deleted file must vanish from the open zip pane without manual refresh"
        );
        assert_eq!(
            ws.cursor_path().expect("cursor landed").display(),
            "/work/bundle.zip/beta.txt",
            "cursor continuity must settle onto the nearest surviving zip entry"
        );

        // 3. Copying OUT of the zip into /out must NOT spuriously rescan the zip tab.
        let gen_before_extract = ws
            .find_tab(right_tab)
            .unwrap()
            .file()
            .unwrap()
            .session()
            .generation();
        let extract_job = engine
            .submit(quickthorn_ops::JobSpec::new(
                quickthorn_ops::JobRequest::Copy {
                    sources: vec![VPath::parse("/work/bundle.zip/beta.txt").unwrap()],
                    destination: VPath::parse("/out").unwrap(),
                },
                quickthorn_ops::ConflictPolicy::Fail,
            ))
            .expect("submit extract from zip");
        assert_eq!(engine.wait(extract_job), Some(JobState::Completed));

        ws.reconcile_completed_operations();
        assert!(
            !ws.has_pending_rescans(),
            "read-only copy out of zip must not trigger a rescan of the zip tab"
        );
        assert_eq!(
            ws.find_tab(right_tab)
                .unwrap()
                .file()
                .unwrap()
                .session()
                .generation(),
            gen_before_extract
        );
    }

    #[test]
    fn bulk_deferred_job_engages_coarse_watch_immediately_and_clears_on_settlement() {
        let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
        for i in 0..70 {
            builder = builder.file_with_content(&format!("/src/f{i:03}.txt"), b"x".to_vec());
        }
        let vfs = Arc::new(builder.build());
        let _watch_src = vfs.watch_script(&vpath("/src"));
        let _watch_dst = vfs.watch_script(&vpath("/dst"));
        let mut mounts = quickthorn_vfs::MountTable::new();
        mounts.mount(vpath("/"), vfs.clone());
        let mut ws = Workspace::new(mounts, vpath("/src"), vpath("/dst")).unwrap();
        let engine = Arc::new(quickthorn_ops::Engine::new(vfs, ws.job_event_sink()));
        ws.attach_engine(engine.clone());
        let left_tab = ws.column(PaneSide::Left).active().id();
        let right_tab = ws.column(PaneSide::Right).active().id();
        wait_rescan_done(&mut ws);

        // Small (< 64 item) job does not enter preparing_bulk_watch_targets.
        let small_req = quickthorn_ops::JobRequest::Copy {
            sources: vec![vpath("/src/f000.txt")],
            destination: vpath("/dst"),
        };
        let small_targets = Workspace::bulk_watch_targets(&small_req);
        let small_job = engine
            .submit(quickthorn_ops::JobSpec::new(
                small_req,
                quickthorn_ops::ConflictPolicy::Fail,
            ))
            .expect("submit small copy");
        ws.record_preparing_bulk_watch_targets(small_job, small_targets);
        assert!(ws.preparing_bulk_watch_targets.is_empty());
        assert_eq!(engine.wait(small_job), Some(JobState::Completed));

        // Bulk (>= 64 items) job engages coarse_watch immediately on the
        // watched destination tab when noted, even before worker runs, and
        // drops it on sync after settlement.
        let names: Vec<VfsName> = (0..70)
            .map(|i| VfsName::from(format!("f{i:03}.txt")))
            .collect();
        let bulk_req = quickthorn_ops::JobRequest::TransferChildren {
            operation: quickthorn_api::TransferOperation::Copy,
            parent: vpath("/src"),
            names: names.into(),
            destination: vpath("/dst"),
        };
        let bulk_targets = Workspace::bulk_watch_targets(&bulk_req);
        let bulk_job = engine
            .submit(quickthorn_ops::JobSpec::new(
                bulk_req,
                quickthorn_ops::ConflictPolicy::Overwrite,
            ))
            .expect("submit bulk copy");
        ws.record_preparing_bulk_watch_targets(bulk_job, bulk_targets);
        assert!(
            ws.find_tab(right_tab)
                .unwrap()
                .file()
                .unwrap()
                .session()
                .is_coarse_watch()
                || engine.job(bulk_job).is_some_and(|j| j.state.is_terminal()),
            "watched destination tab must enable coarse_watch while bulk job is active"
        );
        assert!(
            !ws.find_tab(left_tab)
                .unwrap()
                .file()
                .unwrap()
                .session()
                .is_coarse_watch(),
            "read-only copy source tab must not enter coarse_watch"
        );

        assert_eq!(engine.wait(bulk_job), Some(JobState::Completed));
        ws.sync_watched_tabs();
        assert!(ws.preparing_bulk_watch_targets.is_empty());
        assert!(
            !ws.find_tab(right_tab)
                .unwrap()
                .file()
                .unwrap()
                .session()
                .is_coarse_watch(),
            "coarse_watch must clear once the bulk job settles"
        );
    }
}
