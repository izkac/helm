//! Explicit file handoffs. Only lexical path conversion runs under the workspace lock.
//!
//! # The owned Cut offer
//! A Cut is staged, not performed: `file.clipboard_cut` exports the chosen
//! set and writes it to the native clipboard, and nothing moves until that
//! offer is pasted. [`PendingCut`] is the product state that follows from
//! owning such an offer — which rows are waiting to be moved, and whether the
//! offer has already been consumed by a job (`file-interchange`'s "Pending cut
//! is visible without becoming selection state", design decision 6 and trace
//! correction 4).
//!
//! It is deliberately **not** a selection flag. A row can be marked,
//! pending-cut, both or neither; staging preserves marks either way
//! ([`Workspace::capture_clipboard_files`] never touches the selection set).
//!
//! **The OS clipboard machinery stays where it is.** `quickthorn-platform`'s
//! `CutTracker` remains the epoch/ownership authority and the enforcer of
//! single consumption against the native clipboard; nothing here reads or
//! clears a native clipboard, and nothing here can hand a caller a second
//! consumption of an accepted offer. What lives here is the part `quickthorn-cli`
//! and `quickthorn-tui` must also be able to drive (`AGENTS.md` P2): the offer's
//! rows, its source set, and the job that consumed it.
use std::collections::{HashMap, HashSet};

use super::Workspace;
use crate::listing::EntryId;
use crate::{CoreError, Result};
use quickthorn_api::{
    FileDestination, FileExport, FileExportEntry, FileTransferIntent, FolderTarget, JobId,
    PaneSide, TabId, VPathRepr, MAX_FILE_HANDOFF_BYTES, MAX_FILE_HANDOFF_ENTRIES,
};
use quickthorn_vfs::{VPath, VfsName, VfsProvider};

/// Which native clipboard offer a captured export is about to become.
///
/// Every clipboard command resolves its chosen set through the same export
/// ([`Workspace::capture_clipboard_files`]), so this is what tells one that
/// stages a Cut from one that replaces the offer with something else — and
/// from the two that are not clipboard writes at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipboardOffer {
    /// `file.clipboard_cut`: the exported rows become pending-cut.
    Cut,
    /// `file.clipboard_copy`, `file.copy_path`, `file.copy_names` — a native
    /// clipboard write that replaces whatever offer was there, so no row
    /// stays pending.
    Replaced,
    /// Not a clipboard write: `file.properties` / `file.open_with` resolve the
    /// same chosen set only to refuse an empty or superseded pane.
    Unchanged,
}

/// Which offer one of the four clipboard command ids stages.
///
/// Called only for those ids (`crate::dispatch`'s `Command::Execute` arm and
/// `workspace::commands`' handler for the same list); any other id is not a
/// clipboard write and must not reach this.
pub(crate) fn clipboard_offer_for(id: &str) -> ClipboardOffer {
    match id {
        "file.clipboard_cut" => ClipboardOffer::Cut,
        _ => ClipboardOffer::Replaced,
    }
}

/// The one Cut offer Quickthorn owns, and the rows it still holds pending.
///
/// **One per workspace, not one per tab.** The native clipboard holds exactly
/// one offer at a time, so two tabs cannot each own a live Cut; a per-tab set
/// could represent a state the clipboard it mirrors can never be in. The tab
/// the offer was staged from is recorded instead.
///
/// Bounded by the export that built it: [`Workspace::capture_clipboard_files`]
/// refuses a chosen set larger than [`MAX_FILE_HANDOFF_ENTRIES`] before it
/// ever returns one, and a new staging replaces this whole value rather than
/// adding to it.
pub(super) struct PendingCut {
    /// This offer's identity, distinct from every other offer this workspace
    /// has staged. A job captured against an older offer must never settle —
    /// or consume — a newer one (design decision 6's "never clear a newer
    /// clipboard owner", in the shape core owns).
    pub(super) offer: u64,
    /// The offer's source paths, spelled as [`VPath::display`] spells them.
    /// This is the offer's identity as a *paste* sees it, which is why it
    /// survives a rescan that kills every [`EntryId`] below.
    pub(super) sources: HashSet<String>,
    /// The job an accepted paste of this offer submitted, if any. Set once:
    /// a second paste of the same offer is refused and names this job rather
    /// than submitting another destructive move.
    pub(super) consumed: Option<JobId>,
    /// The tab whose rows [`Self::entries`] name.
    pub(super) tab: TabId,
    /// The enumeration those ids belong to. Re-checked on every read: ids
    /// from a superseded enumeration must never alias onto whatever now
    /// occupies their slots (ADR-0011), so a rescan hides the pending state
    /// rather than painting the wrong rows.
    pub(super) epoch: u64,
    /// The rows still waiting to be moved, paired with their insert stamps.
    /// Slot reuse in the same enumeration must not transfer Cut ownership.
    /// A source the consuming job
    /// *proved* it moved is removed here (`workspace::reconcile`'s
    /// `settle_pending_cut`); anything not proven stays pending.
    pub(super) entries: HashMap<EntryId, u64>,
}

fn refused(reason: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: "file.handoff".into(),
        message: reason.into(),
    }
}

fn check_count(count: usize) -> Result<()> {
    if count == 0 {
        return Err(CoreError::NothingChosen);
    }
    if count > MAX_FILE_HANDOFF_ENTRIES {
        return Err(refused(
            "File handoff exceeds the entry limit; choose a smaller batch",
        ));
    }
    Ok(())
}

/// JSON string length, including escaping and quotes, without allocating.
pub(super) fn text_bytes(text: &str) -> usize {
    text.bytes().fold(2usize, |sum, byte| {
        sum.saturating_add(match byte {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 2,
            0..=31 => 6,
            _ => 1,
        })
    })
}

fn add_bytes(bytes: &mut usize, extra: usize) -> Result<()> {
    *bytes = bytes.saturating_add(extra);
    if *bytes > MAX_FILE_HANDOFF_BYTES {
        return Err(refused(
            "File handoff exceeds the byte limit; choose a smaller batch",
        ));
    }
    Ok(())
}

pub(super) fn capture_count(count: usize) -> Result<()> {
    if count == 0 {
        return Err(CoreError::NothingChosen);
    }
    if count > MAX_FILE_HANDOFF_ENTRIES {
        return Err(CoreError::TransferCaptureLimit {
            field: "entries".into(),
            max: MAX_FILE_HANDOFF_ENTRIES as u64,
        });
    }
    Ok(())
}

pub(super) fn capture_bytes(bytes: &mut usize, extra: usize) -> Result<()> {
    *bytes = bytes.saturating_add(extra);
    if *bytes > MAX_FILE_HANDOFF_BYTES {
        return Err(CoreError::TransferCaptureLimit {
            field: "bytes".into(),
            max: MAX_FILE_HANDOFF_BYTES as u64,
        });
    }
    Ok(())
}

fn legacy_export_error(error: CoreError) -> CoreError {
    match error {
        CoreError::TransferCaptureLimit { field, .. } => {
            let noun = if field == "entries" { "entry" } else { "byte" };
            refused(format!(
                "File handoff exceeds the {noun} limit; choose a smaller batch"
            ))
        }
        other => other,
    }
}

pub(super) struct ExportSource {
    pub path: VPath,
    pub directory: bool,
    pub symlink: bool,
    pub size: u64,
}

fn exact_path(path: &VPath) -> Result<VPathRepr> {
    if path
        .segments()
        .iter()
        .any(|part| part.as_os_str().to_str().is_none())
    {
        return Err(refused("This path cannot be represented exactly as UTF-8"));
    }
    let repr = path.to_string();
    if !VPath::parse(&repr).is_ok_and(|parsed| parsed == *path) {
        return Err(refused(
            "This path cannot be represented exactly by the file API",
        ));
    }
    Ok(repr.into())
}

impl Workspace {
    /// Registry/headless capture uses the same atomic export as addressed UI requests.
    ///
    /// Deliberately NOT routed through
    /// [`Workspace::query_list_window`]. That entry point is the *panel poll*:
    /// it runs `Tab::sync_enumeration_epoch`, which reconciles a watch
    /// `Rescan` by rebinding the cursor from its saved basename. Calling it
    /// here made a file command perform a reconcile the user never asked for,
    /// so `file.copy_path` answered `Ok` for a cursor id a rescan had
    /// superseded while `Query::CursorPath` — which reads through
    /// `Tab::cursor_row_within_epoch` without reconciling — still reported
    /// absence. A command and a query that disagree about which entry the
    /// cursor is on is exactly the aliasing hazard of finding F60 (ADR-0011),
    /// and the command-registry spec requires `file.copy_path` to "refuse an
    /// absent or stale chosen set".
    ///
    /// So the source and generation the export must agree with are read from
    /// the tab as it stands. `Tab::export_names` still checks them, plus the
    /// tab's enumeration epoch, under the listing lock — which is what turns a
    /// superseded cursor into [`CoreError::NothingChosen`] here. The reconcile
    /// stays where it belongs: the panel poll, and the next cursor command
    /// (`Workspace::active_tab_mut`), which is what makes the refusal
    /// transient rather than a dead pane.
    ///
    /// `offer` says which native clipboard offer the caller is about to write
    /// from this export, and is the only reason this takes `&mut self`: a Cut
    /// stages [`PendingCut`], and every other clipboard write replaces it.
    /// [`Self::capture_chosen_export`], which is `&self`, still resolves the
    /// export from the tab exactly as it stands and reconciles nothing.
    ///
    /// `fallback_index` is the optional row address
    /// ([`crate::command::ClipboardCaptureArgs`]) — the same one
    /// [`quickthorn_api::Query::ExportFiles`] carries, resolved by the same
    /// [`Self::export_files`]. A context menu opened over a row that is not
    /// the cursor's names that row, and the offer this stages is about it.
    /// `None` is what every caller passed before it existed: the chosen set,
    /// or the cursor's row when nothing is marked. A chosen set still wins —
    /// it is a *fallback*, and `export_files` only consults it when no row is
    /// marked.
    pub(crate) fn capture_clipboard_files(
        &mut self,
        require_native: bool,
        offer: ClipboardOffer,
        fallback_index: Option<u64>,
    ) -> Result<FileExport> {
        let mut export = self.capture_chosen_export(require_native, fallback_index)?;
        // Only once the export succeeded: a refused capture (nothing chosen, a
        // superseded generation, a provider with no native path) writes no
        // clipboard offer at all, so it must not disturb the one already
        // there.
        match offer {
            ClipboardOffer::Cut => {
                self.stage_pending_cut(&export);
                export.cut_offer = self.clipboard_offer();
            }
            ClipboardOffer::Replaced => self.pending_cut = None,
            ClipboardOffer::Unchanged => {}
        }
        Ok(export)
    }

    /// The chosen-set export itself — see [`Self::capture_clipboard_files`],
    /// whose doc comment explains why this reads the tab as it stands.
    fn capture_chosen_export(
        &self,
        require_native: bool,
        fallback_index: Option<u64>,
    ) -> Result<FileExport> {
        let pane = self.active_side();
        let tab = self.column(pane).active();
        let tab_id = tab.id();
        // Mirrors `Self::export_files`' own branch, so the window this capture
        // addresses and the listing that export reads are the same one.
        let window = match (tab.find_view(), self.fed_view_of(tab_id)) {
            (Some(_), Some(view)) => view.window(0, 0, None),
            (Some(_), None) => return Err(CoreError::NothingChosen),
            (None, _) => tab.file()?.query_window(0, 0),
        };
        self.export_files(
            window.source_id,
            pane,
            tab_id,
            window.generation,
            fallback_index,
            require_native,
        )
    }

    /// Make `export` the owned Cut offer, replacing whatever offer was there.
    ///
    /// The rows are resolved from the export's own names, under one listing
    /// lock, and only for entries that really are in this tab's directory —
    /// a find-results export carries paths from other directories, whose
    /// [`EntryId`]s this tab does not have. When they cannot be resolved
    /// within the tab's current enumeration the offer is still recorded (a
    /// paste of it must still be single-use) with no pending rows at all,
    /// which is the same fail-closed direction the rest of this change takes.
    fn stage_pending_cut(&mut self, export: &FileExport) {
        let Ok(tab) = self.column(export.pane).active().file() else {
            return;
        };
        let tab_id = tab.id();
        let epoch = tab.enumeration_epoch();
        let sources: HashSet<String> = export
            .entries
            .iter()
            .map(|entry| entry.path.as_str().to_owned())
            .collect();
        // Rows only for entries that really are in this tab's own directory.
        // A find-results export carries hits from anywhere under the search
        // root, and resolving one of those by basename could pin a DIFFERENT
        // file of the same name in this listing — a basename is never proof
        // of identity anywhere in this change.
        let names: Vec<&str> = export
            .entries
            .iter()
            .filter(|entry| {
                let mut path = tab.path().clone();
                path.push(VfsName::from(entry.name.as_str()));
                path.display() == entry.path.as_str()
            })
            .map(|entry| entry.name.as_str())
            .collect();
        let entries =
            tab.session()
                .capture_named_stamps(epoch, export.source_id, export.generation, &names);
        self.next_cut_offer = self.next_cut_offer.wrapping_add(1);
        self.pending_cut = Some(PendingCut {
            offer: self.next_cut_offer,
            sources,
            consumed: None,
            tab: tab_id,
            epoch,
            entries,
        });
    }

    /// The rows of `tab` the owned Cut offer still holds pending.
    ///
    /// Returns only entries whose epoch and slot stamp still match the offer.
    /// This is a snapshot for queries, not evidence to decorate a later
    /// window. Rendering passes the captured stamps into the session so they
    /// are checked under the same lock that reads the window's rows.
    pub fn pending_cut_entries(&self, tab: TabId) -> Vec<EntryId> {
        let Some(pending) = self.pending_cut.as_ref() else {
            return Vec::new();
        };
        if pending.tab != tab {
            return Vec::new();
        }
        let Some(found) = self.find_tab(tab) else {
            return Vec::new();
        };
        let Ok(found) = found.file() else {
            return Vec::new();
        };
        if found.enumeration_epoch() != pending.epoch
            || found.session().enumeration_epoch() != pending.epoch
        {
            return Vec::new();
        }
        let ids: Vec<EntryId> = pending.entries.keys().copied().collect();
        found
            .session()
            .ids_and_rows_within_epoch(pending.epoch, &ids)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(id, _, stamp)| (pending.entries.get(&id) == Some(&stamp)).then_some(id))
            .collect()
    }

    /// `file.clipboard_offer_lost`: Quickthorn no longer owns the Cut offer these
    /// rows describe, so nothing is pending any more.
    ///
    /// Called by the frontend that owns the OS clipboard, and only by it:
    /// the desktop knows two things core cannot see — that a clipboard
    /// *write* failed, so the offer never reached the clipboard at all, and
    /// that a later ownership check found a foreign owner, so the offer has
    /// been replaced by another application's. Both leave core describing an
    /// offer that is not on the clipboard, and `file-interchange` says
    /// outstanding sources stay identifiable only "until the offer is
    /// replaced or cleared".
    ///
    /// Drops the offer outright rather than only its rows: an offer that
    /// does not own the clipboard cannot be pasted, so there is no second
    /// consumption left to refuse. Touches no mark and no file — a lost
    /// offer is not a selection change and moves nothing.
    pub fn forget_clipboard_offer(&mut self) {
        self.forget_clipboard_offer_if(None);
    }

    pub fn clipboard_offer(&self) -> Option<u64> {
        self.pending_cut.as_ref().map(|pending| pending.offer)
    }

    pub fn forget_clipboard_offer_if(&mut self, expected: Option<u64>) -> bool {
        if expected.is_some() && expected != self.clipboard_offer() {
            return false;
        }
        self.pending_cut.take().is_some()
    }

    /// Whether `request` is a paste of the whole owned Cut offer — the one
    /// shape that consumes it.
    ///
    /// Decided before submission, where the request is still ours, and
    /// recorded after it with the id the engine answered
    /// ([`Self::record_cut_offer_paste`]) — the same two-step
    /// `plan_operation_capture` / `record_operation_capture` use, and for the
    /// same reason.
    ///
    /// A Move that is *not* this offer (a drag-and-drop, another
    /// application's clipboard, an explicit `ImportFiles` from a script)
    /// leaves the offer alone: it is a different transfer, and its own
    /// completion still settles any pending row it proves it moved.
    pub(crate) fn request_pastes_cut_offer(&self, request: &quickthorn_ops::JobRequest) -> bool {
        let quickthorn_ops::JobRequest::Move { sources, .. } = request else {
            return false;
        };
        self.pending_cut.as_ref().is_some_and(|pending| {
            pending.consumed.is_none()
                && sources
                    .iter()
                    .all(|source| pending.sources.contains(&source.display()))
        })
    }

    /// Record that `job` is the accepted paste of the owned Cut offer.
    pub(crate) fn record_cut_offer_paste(&mut self, job: JobId) {
        if let Some(pending) = self.pending_cut.as_mut() {
            pending.consumed.get_or_insert(job);
        }
    }

    /// The job that already consumed the owned Cut offer, when `paths` is
    /// that offer being pasted a second time.
    ///
    /// Matched on the offer's *whole* source set, not on any single path: a
    /// transfer that merely happens to carry one of these files (a drop, a
    /// scripted import) is a different operation and is not refused.
    fn cut_offer_already_pasted(&self, paths: &[VPath]) -> Option<JobId> {
        let pending = self.pending_cut.as_ref()?;
        let job = pending.consumed?;
        paths
            .iter()
            .all(|path| pending.sources.contains(&path.display()))
            .then_some(job)
    }

    pub(crate) fn export_files(
        &self,
        source_id: u64,
        pane: PaneSide,
        tab_id: TabId,
        generation: u64,
        fallback_index: Option<u64>,
        require_native: bool,
    ) -> Result<FileExport> {
        self.capture_file_export(
            source_id,
            pane,
            tab_id,
            generation,
            fallback_index,
            require_native,
        )
        .map(|(export, _)| export)
        .map_err(legacy_export_error)
    }

    pub(super) fn capture_file_export(
        &self,
        source_id: u64,
        pane: PaneSide,
        tab_id: TabId,
        generation: u64,
        fallback_index: Option<u64>,
        require_native: bool,
    ) -> Result<(FileExport, Vec<ExportSource>)> {
        let tab = self.column(pane).active();
        if tab.id() != tab_id {
            return Err(refused("The source tab changed; select the files again"));
        }
        let (base, names) = if tab.find_view().is_some() {
            let view = self.fed_view_of(tab_id).ok_or(CoreError::NothingChosen)?;
            // A clipboard or drag export names one folder; marked results
            // span many. File operations (F5/F6/F8/Alt+F5) take them all.
            if !view.state.selected.is_empty() && fallback_index.is_none() {
                return Err(refused(
                    "Clipboard and drag work on one find result at a time; use Copy (F5) or Move (F6) for marked results",
                ));
            }
            let row = fallback_index
                .map(usize::try_from)
                .transpose()
                .map_err(|_| CoreError::NothingChosen)?
                .unwrap_or(view.cursor());
            if generation != view.generation() {
                return Err(CoreError::CursorGenerationMismatch {
                    expected: generation,
                    actual: view.generation(),
                });
            }
            let row = if fallback_index.is_none() {
                row.min((view.total() as usize).saturating_sub(1))
            } else {
                row
            };
            let hit = view.session.export_hit(
                source_id,
                view.session.generation(),
                view.hit_id(row),
                false,
            )?;
            let path = hit.path;
            let name = path
                .segments()
                .last()
                .cloned()
                .ok_or(CoreError::NothingChosen)?;
            let base = VPath::from_segments(path.segments()[..path.segments().len() - 1].to_vec());
            (base, vec![(name, (hit.is_dir, hit.is_symlink, hit.size))])
        } else {
            let file = tab.file()?;
            let selection = file.action_selection()?;
            // Bound the chosen set BEFORE collecting its ids or names.
            capture_count(selection.len().max(1))?;
            let shape = crate::view_shape::ViewShape {
                has_parent: file.has_parent(),
            };
            let fallback_index = fallback_index.filter(|_| file.live_context_target().is_none());
            // `to_content` is None for the parent slot. That is an address of
            // the parent row, not an omitted index, so it must not fall
            // through to the cursor's file. A marked set never consults the
            // fallback.
            if selection.is_empty() {
                if let Some(index) = fallback_index {
                    if shape.to_content(index).is_none() {
                        return Err(CoreError::NothingChosen);
                    }
                }
            }
            let fallback_index = fallback_index.and_then(|index| shape.to_content(index));
            let ids: Vec<_> = if !selection.is_empty() {
                selection.iter().copied().collect()
            } else if fallback_index.is_none() {
                file.cursor().into_iter().collect()
            } else {
                Vec::new()
            };
            let mut names = file
                .export_rows(source_id, generation, &ids, fallback_index)?
                .into_iter()
                .map(|(name, row)| (name, (row.is_dir, row.is_symlink, row.size)))
                .collect::<Vec<_>>();
            names.sort_by(|(a, _), (b, _)| a.cmp(b));
            (file.path().clone(), names)
        };
        let directory = exact_path(tab.file()?.path())?;
        // Includes envelope, scalar fields and punctuation. Every repeated path
        // and escaped name is charged below, before retaining another entry.
        let mut bytes = 256;
        capture_bytes(&mut bytes, text_bytes(directory.as_str()))?;
        let mut entries = Vec::with_capacity(names.len());
        let mut sources = Vec::with_capacity(names.len());
        for (name, (directory, symlink, size)) in names {
            let mut path = base.clone();
            path.push(name.clone());
            let text = name
                .as_os_str()
                .to_str()
                .ok_or_else(|| refused("This filename cannot be represented exactly as UTF-8"))?;
            let repr = exact_path(&path)?;
            let native = match self.mounts.project_os_path(&path) {
                // Plain `C:\…` for outside tools; dunce keeps `\\?\` only
                // where the plain form would not reach the same file.
                #[cfg(windows)]
                Ok(native) if native.is_absolute() => Some(dunce::simplified(&native).to_path_buf()),
                #[cfg(not(windows))]
                Ok(native) if native.is_absolute() => Some(native),
                Ok(_) | Err(_) if !require_native => None,
                Ok(_) | Err(_) => return Err(refused("This provider has no native file path; copy the files to a local directory first")),
            };
            let os_path = native
                .as_ref()
                .map(|path| {
                    path.to_str().ok_or_else(|| {
                        refused("This native path cannot be represented exactly as UTF-8")
                    })
                })
                .transpose()?;
            capture_bytes(&mut bytes, 64)?;
            capture_bytes(&mut bytes, text_bytes(text))?;
            capture_bytes(&mut bytes, text_bytes(repr.as_str()))?;
            capture_bytes(&mut bytes, os_path.map_or(4, text_bytes))?;
            entries.push(FileExportEntry {
                name: text.into(),
                path: repr,
                os_path: os_path.map(str::to_owned),
            });
            // Do not clone the full directory prefix for every source until
            // its encoded payload has passed the byte bound.
            sources.push(ExportSource {
                path,
                directory,
                symlink,
                size,
            });
        }
        Ok((
            FileExport {
                cut_offer: None,
                source_id,
                pane,
                tab: tab_id,
                generation,
                directory,
                entries,
            },
            sources,
        ))
    }

    /// The captured folder itself as a one-entry export — what background
    /// Properties inspects, instead of the folder's marked files.
    ///
    /// Refuses with [`CoreError::ContextScopeStale`] once that pane no longer
    /// shows the folder from the captured listing: another tab, another path,
    /// a replaced listing, or find results over it. It never answers for
    /// whatever the pane shows now.
    pub(crate) fn export_folder(&self, folder: &FolderTarget) -> Result<FileExport> {
        let tab = self.column(folder.pane).active();
        let session = tab.file()?.session();
        if tab.id() != folder.tab
            || session.source_id() != folder.source_id
            || tab.find_view().is_some()
            || exact_path(tab.file()?.path())? != folder.path
        {
            return Err(CoreError::ContextScopeStale);
        }
        let path = tab.file()?.path();
        let repr = exact_path(path)?;
        let name = match path.segments().last() {
            Some(name) => name
                .as_os_str()
                .to_str()
                .ok_or_else(|| refused("This folder name cannot be represented exactly as UTF-8"))?
                .to_owned(),
            // The root has no name of its own; its path is the name.
            None => repr.as_str().to_owned(),
        };
        let segments = path.segments();
        let parent = VPath::from_segments(segments[..segments.len().saturating_sub(1)].to_vec());
        let directory = exact_path(&parent)?;
        let os_path = match self.mounts.project_os_path(path) {
            Ok(native) if native.is_absolute() => Some(
                native
                    .to_str()
                    .ok_or_else(|| {
                        refused("This native path cannot be represented exactly as UTF-8")
                    })?
                    .to_owned(),
            ),
            Ok(_) | Err(_) => None,
        };
        let mut bytes = 256;
        add_bytes(&mut bytes, text_bytes(directory.as_str()))?;
        add_bytes(&mut bytes, text_bytes(&name))?;
        add_bytes(&mut bytes, text_bytes(repr.as_str()))?;
        add_bytes(&mut bytes, os_path.as_deref().map_or(4, text_bytes))?;
        Ok(FileExport {
            cut_offer: None,
            source_id: folder.source_id,
            pane: folder.pane,
            tab: folder.tab,
            generation: session.generation(),
            directory,
            entries: vec![FileExportEntry {
                name,
                path: repr,
                os_path,
            }],
        })
    }

    /// `file.copy` / `file.move`'s destination folder.
    ///
    /// No destination keeps the F5/F6 meaning: the other pane's folder. A
    /// captured one must name the other pane (an internal drop onto its own
    /// source pane does no work) and then resolves exactly like an import.
    pub(crate) fn transfer_destination(
        &self,
        id: &str,
        args: Option<crate::command::TransferArgs>,
    ) -> Result<VPath> {
        let Some(destination) = args.and_then(|args| args.destination) else {
            return self.other_pane_path();
        };
        if destination.pane == self.active_side() {
            return Err(CoreError::InvalidArguments {
                id: id.into(),
                message: "A drop must target the other pane; same-pane drops do no work".into(),
            });
        }
        self.resolve_drop_destination(&destination)
    }

    /// The one rule for a captured drop destination, shared by
    /// `ImportFiles` and `file.copy`/`file.move`.
    ///
    /// The pane must still show the captured tab and folder (no find view),
    /// from the captured listing when `source_id` is given — the folder rule
    /// background menus use. Then:
    /// - no row, or an ordinary file row: the pane folder;
    /// - a real directory row: that child directory;
    /// - the parent entry (view index 0): refused.
    ///
    /// A row is resolved by [`crate::session::ListingSession::resolve_context_row`]
    /// — generation, `source_id` and entry token under one lock hold — so a
    /// replaced or recycled row refuses. Every refusal is final: nothing falls
    /// back to the pane folder. Symlink rows are not directory rows here; loop
    /// and self-descendant checks stay in the operation engine.
    pub(crate) fn resolve_drop_destination(&self, destination: &FileDestination) -> Result<VPath> {
        let tab = self.column(destination.pane).active();
        let session = tab.file()?.session();
        if tab.id() != destination.tab
            || tab.find_view().is_some()
            || exact_path(tab.file()?.path())? != destination.path
            || destination
                .source_id
                .is_some_and(|expected| expected != session.source_id())
        {
            return Err(CoreError::ContextScopeStale);
        }
        let folder = tab.file()?.path().clone();
        let Some(row) = &destination.row else {
            return Ok(folder);
        };
        let Some(source_id) = destination.source_id else {
            return Err(refused(
                "A destination row needs the source_id of the listing it was read from",
            ));
        };
        let shape = crate::view_shape::ViewShape {
            has_parent: tab.file()?.has_parent(),
        };
        let Some(index) = shape.to_content(row.index) else {
            return Err(refused("The parent row is not a drop destination"));
        };
        let resolved = session.resolve_context_row(
            Some(index),
            None,
            0,
            Some(row.generation),
            Some(source_id),
            row.entry_token
                .as_deref()
                .map_or(crate::session::CapturedToken::Absent, |token| {
                    crate::session::CapturedToken::AtIndex(token)
                }),
        )?;
        if !resolved.is_dir {
            return Ok(folder);
        }
        let mut child = folder;
        child.push(VfsName::from(resolved.name.as_str()));
        Ok(child)
    }

    pub(crate) fn import_files_request(
        &self,
        destination: FileDestination,
        sources: Vec<String>,
        intent: FileTransferIntent,
    ) -> Result<quickthorn_ops::JobRequest> {
        check_count(sources.len())?;
        let dest_dir = self.resolve_drop_destination(&destination)?;
        let mut bytes = 256;
        add_bytes(&mut bytes, text_bytes(destination.path.as_str()))?;
        let mut paths = Vec::with_capacity(sources.len());
        for source in sources {
            add_bytes(&mut bytes, text_bytes(&source).saturating_add(1))?;
            let path = self.native_transfer_path(&source).map_err(refused)?;
            paths.push(path);
        }
        paths.sort_by(|a, b| a.segments().cmp(b.segments()));
        paths.dedup();
        // An accepted Cut is consumed once. Re-pasting it refers to the job
        // that already has it — including when that job failed, skipped or
        // was cancelled partway, because a second destructive move over the
        // same sources is exactly what must not happen (`file-interchange`'s
        // "Partial move is not resubmitted"). The desktop's `CutTracker`
        // refuses this before core is ever reached; this is the same refusal
        // for every frontend that has no native clipboard to track.
        if intent == FileTransferIntent::Move {
            if let Some(job) = self.cut_offer_already_pasted(&paths) {
                return Err(refused(format!(
                    "This Cut was already pasted as job {job}; \
                     it will not be moved a second time"
                )));
            }
        }
        Ok(match intent {
            FileTransferIntent::Copy => quickthorn_ops::JobRequest::Copy {
                sources: paths,
                destination: dest_dir,
            },
            FileTransferIntent::Move => quickthorn_ops::JobRequest::Move {
                sources: paths,
                destination: dest_dir,
            },
        })
    }

    pub(super) fn native_import_path(
        &self,
        source: &str,
    ) -> std::result::Result<VPath, &'static str> {
        self.native_import_path_with(source, VPath::from_os_path)
    }

    /// Pure projection and inverse checks shared by paste and recorded drops.
    pub(super) fn native_transfer_path(
        &self,
        source: &str,
    ) -> std::result::Result<VPath, &'static str> {
        self.native_import_path_with(source, |native| {
            #[cfg(windows)]
            return VPath::from_os_path(native).or_else(|_| VPath::from_windows_unc(native));
            #[cfg(not(windows))]
            VPath::from_os_path(native)
        })
    }

    fn native_import_path_with(
        &self,
        source: &str,
        parse: impl Fn(&std::path::Path) -> std::result::Result<VPath, quickthorn_vfs::VPathError>,
    ) -> std::result::Result<VPath, &'static str> {
        if source.contains('\0') {
            return Err("Native file paths must not contain NUL");
        }
        let native = std::path::Path::new(source);
        // Path::components normalizes interior `.` away, so refuse the raw
        // spelling before conversion can erase that evidence.
        if !native.is_absolute()
            || source
                .split(std::path::is_separator)
                .any(|part| part == "." || part == "..")
        {
            return Err("Supply absolute native file paths, without URLs or '.'/'..' components");
        }
        let path = parse(native).map_err(|_| {
            "Supply absolute native file paths, without URLs or '.'/'..' components"
        })?;
        let mapped = self
            .mounts
            .project_os_path(&path)
            .map_err(|_| "The imported path is not accessible through a native provider")?;
        if !parse(&mapped).is_ok_and(|physical| physical == path) {
            return Err("The imported native path maps to a different file in this workspace");
        }
        Ok(path)
    }
}

#[cfg(test)]
mod pending_cut_identity_tests {
    use super::*;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{DeleteMode, MountTable, RenameOptions, WatchEvent, WatchEventKind};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn vp(path: &str) -> VPath {
        VPath::parse(path).expect("fixture path")
    }

    fn until(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < deadline, "watch update did not arrive");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn replaced_cut(replacement: &str) -> (Workspace, TabId, FileExport) {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .dir("/dst")
                .file("/src/a", 7)
                .file("/src/keep", 7)
                .file("/donor", 7)
                .build(),
        );
        let script = vfs.watch_script(&vp("/src"));
        let mut mounts = MountTable::new();
        mounts.mount(vp("/"), vfs.clone());
        let mut ws = Workspace::new(mounts, vp("/src"), vp("/dst")).expect("workspace");
        let tab = ws.column(PaneSide::Left).active().id();
        until(|| {
            let file = ws.find_tab(tab).expect("tab").file().expect("file fixture");
            // The end of the listing still changes its generation.
            file.session().is_complete() && file.query_window(0, 10).total == 2
        });
        let before = ws
            .find_tab(tab)
            .expect("tab")
            .file()
            .expect("file fixture")
            .query_window(0, 10);
        let (old_ids, epoch) = ws
            .find_tab(tab)
            .expect("tab")
            .file()
            .expect("file fixture")
            .session()
            .resolve_basenames(&["a"]);
        let export = FileExport {
            cut_offer: None,
            source_id: before.source_id,
            pane: PaneSide::Left,
            tab,
            generation: before.generation,
            directory: "/src".into(),
            entries: ["a", "keep"]
                .into_iter()
                .map(|name| FileExportEntry {
                    name: name.into(),
                    path: format!("/src/{name}").into(),
                    os_path: None,
                })
                .collect(),
        };
        ws.stage_pending_cut(&export);
        assert!(ws
            .query_list_window(tab, 0, 10)
            .expect("window")
            .rows
            .iter()
            .filter(|row| !row.is_parent)
            .all(|row| row.pending_cut));
        vfs.delete(&vp("/src/a"), DeleteMode::Single)
            .expect("remove source");
        script.emit(WatchEvent {
            path: vp("/src/a"),
            kind: WatchEventKind::Deleted,
        });
        until(|| {
            ws.find_tab(tab)
                .expect("tab")
                .file()
                .expect("file fixture")
                .query_window(0, 10)
                .total
                == 1
        });
        let destination = format!("/src/{replacement}");
        vfs.rename(&vp("/donor"), &vp(&destination), RenameOptions::default())
            .expect("replacement");
        script.emit(WatchEvent {
            path: vp(&destination),
            kind: WatchEventKind::Created,
        });
        until(|| {
            ws.find_tab(tab)
                .expect("tab")
                .file()
                .expect("file fixture")
                .query_window(0, 10)
                .total
                == 2
        });
        let (new_ids, new_epoch) = ws
            .find_tab(tab)
            .expect("tab")
            .file()
            .expect("file fixture")
            .session()
            .resolve_basenames(&[replacement]);
        assert_eq!(
            old_ids == new_ids,
            replacement == "a",
            "only the same name takes the staged slot back"
        );
        assert_eq!(
            epoch, new_epoch,
            "fixture must stay in the same enumeration"
        );
        if replacement == "a" {
            // The recycled slot holds a row whose user-visible metadata is
            // byte-for-byte the one that was there before, so nothing a
            // frontend can see distinguishes them — which is exactly why
            // identity has to come from elsewhere. `entry_token` IS that
            // "elsewhere": it is the identity evidence the row carries, so the
            // two rows are compared with it stripped (proving the rest is
            // identical) and then its difference is asserted on its own (the
            // proof the fix depends on).
            let after = ws
                .find_tab(tab)
                .expect("tab")
                .file()
                .expect("file fixture")
                .query_window(0, 10);
            let strip = |mut rows: Vec<quickthorn_api::Row>| {
                for row in rows.iter_mut() {
                    row.entry_token = None;
                }
                rows
            };
            assert_eq!(
                strip(before.rows.clone()),
                strip(after.rows.clone()),
                "identical row metadata cannot prove identity"
            );
            let content_token = |rows: &[quickthorn_api::Row]| {
                rows.iter()
                    .find(|row| !row.is_parent)
                    .expect("content row")
                    .entry_token
                    .clone()
            };
            assert!(
                content_token(&before.rows).is_some() && content_token(&after.rows).is_some(),
                "a content row must carry an object token"
            );
            assert_ne!(
                content_token(&before.rows),
                content_token(&after.rows),
                "the replacement object must not carry the captured object's token"
            );
        }
        (ws, tab, export)
    }

    #[test]
    fn pending_cut_staging_rejects_an_export_from_before_a_replacement() {
        let (mut ws, tab, export) = replaced_cut("a");
        ws.stage_pending_cut(&export);
        assert!(
            ws.query_list_window(tab, 0, 10)
                .expect("window")
                .rows
                .iter()
                .all(|row| !row.pending_cut),
            "an old export cannot acquire fresh identity for replacement rows"
        );
    }

    #[test]
    fn takeover_during_native_publication_clears_only_its_pending_cut() {
        let (mut ws, tab, _) = replaced_cut("a");
        let offer = ws.clipboard_offer().expect("staged Cut");
        let result = quickthorn_platform::clipboard::Publication::verified(
            "published-by-quickthorn",
            10,
            Some("foreign-owner"),
            10,
        );
        assert!(
            result.is_err(),
            "a failed publication must never bind the foreign owner"
        );
        let registry = crate::build_registry().expect("registry");
        crate::handle_command(
            &mut ws,
            &registry,
            quickthorn_api::Command::Execute {
                binding_chord: None,
                id: "file.clipboard_offer_lost".into(),
                args: serde_json::json!({"offer": offer}),
            },
        )
        .expect("scoped failed-publication report");
        assert_eq!(ws.clipboard_offer(), None);
        assert!(ws
            .query_list_window(tab, 0, 10)
            .expect("window")
            .rows
            .iter()
            .all(|row| !row.pending_cut));
    }

    #[test]
    fn scoped_clipboard_loss_cannot_clear_a_newer_cut_offer() {
        let (mut ws, tab, mut export) = replaced_cut("a");
        let older = ws.clipboard_offer().expect("first offer");
        let window = ws.query_list_window(tab, 0, 10).expect("window");
        export.generation = window.generation;
        ws.stage_pending_cut(&export);
        let newer = ws.clipboard_offer().expect("newer offer");
        assert_ne!(older, newer);
        let registry = crate::build_registry().expect("registry");
        let lost = |offer| quickthorn_api::Command::Execute {
            binding_chord: None,
            id: "file.clipboard_offer_lost".into(),
            args: serde_json::json!({"offer": offer}),
        };
        crate::handle_command(&mut ws, &registry, lost(older)).expect("old report dispatches");
        assert_eq!(ws.clipboard_offer(), Some(newer));
        assert!(ws
            .query_list_window(tab, 0, 10)
            .expect("window")
            .rows
            .iter()
            .filter(|row| !row.is_parent)
            .all(|row| row.pending_cut));
        crate::handle_command(&mut ws, &registry, lost(newer)).expect("current report dispatches");
        assert_eq!(ws.clipboard_offer(), None);
    }

    #[test]
    fn pending_cut_rendering_rejects_recycled_slots_even_with_identical_rows() {
        for replacement in ["a", "b"] {
            let (mut ws, tab, _) = replaced_cut(replacement);
            let window = ws.query_list_window(tab, 0, 10).expect("window");
            assert!(
                !window
                    .rows
                    .iter()
                    .find(|row| row.name == replacement)
                    .expect("replacement")
                    .pending_cut
            );
            assert!(
                window
                    .rows
                    .iter()
                    .find(|row| row.name == "keep")
                    .expect("survivor")
                    .pending_cut
            );
        }
    }

    #[test]
    fn pending_cut_operation_capture_rejects_recycled_slots_even_with_identical_rows() {
        for replacement in ["a", "b"] {
            let (ws, _tab, _) = replaced_cut(replacement);
            let request = |name: &str| quickthorn_ops::JobRequest::Move {
                sources: vec![vp(&format!("/src/{name}"))],
                destination: vp("/dst"),
            };
            assert!(
                ws.plan_operation_capture(&request("keep")).is_some(),
                "valid pending source remains capturable"
            );
            assert!(
                ws.plan_operation_capture(&request(replacement)).is_none(),
                "replacement must not be attributed to the old Cut"
            );
        }
    }
}
