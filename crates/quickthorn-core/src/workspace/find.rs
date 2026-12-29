//! Active [`FindSession`] on [`Workspace`]: start / stop / cancel / jump /
//! feed-to-listbox (Phase 6 find-files + power-search filters).
//!
//! # Feed-to-listbox = find-results pane mode
//!
//! `find.feed_to_listbox` puts the ACTIVE tab into find-results mode: a view
//! overlay ([`super::tab::FindViewState`]) that renders this workspace's find
//! hits flat, in place of the tab's directory listing. The listing session
//! stays alive underneath — the overlay carries only an index-based cursor
//! (find windows have no [`crate::listing::EntryId`]s, so the listing
//! cursor/selection machinery is bypassed; the overlay keeps its own sort
//! and marks by hit id — see [`super::fed_view`], UX-10). Any
//! navigation (`nav.enter`/`parent`/breadcrumb/…) exits the overlay via
//! [`super::tab::Tab::apply_navigation`], and a `ListWindow` query that finds
//! the session gone clears a stale overlay and falls back to the directory.
//! `find.close_results` ([`Workspace::close_find_results`]) is the one exit
//! that does not navigate: it drops a single tab's overlay and nothing else.
//! `find.cancel` drops every tab's overlay together with the session.
//!
//! # Hit identity, refined view and the result cursor
//!
//! A hit's stable id is its discovery number — its index in the session's
//! append-only hit list. A fed pane's row number is a hit id until the tab
//! is sorted (`FindViewState::hit_id` maps rows to hits); a legacy
//! `find.jump` `index` is always a hit id.
//! The Find dialog's refined view (`find.refine`, `Query::FindResults`) and
//! the result cursor live in the [`FindSession`], by hit id: they go with
//! their search, and no sort, filter or incoming hit can move the cursor
//! onto another hit (reconciliation C7 — this replaced a workspace-wide
//! cursor INDEX that every feed reset). Each fed tab keeps its own row
//! cursor; moving it moves the result cursor to that hit, and a bare
//! `find.jump` from a fed tab jumps to the tab's own hit.

use std::sync::Arc;

use quickthorn_api::WindowResult;

use crate::EntryId;
use quickthorn_vfs::VPath;

use quickthorn_api::FindScope;

use crate::clock::{SystemWallClock, WallClock};
use crate::command::{FindCriteria, FindJumpArgs, FindRefineArgs, FindStartArgs};
use crate::error::{CoreError, Result};
use crate::find::git_ignore::{require_git, GitIgnoreBackend, SystemGit};
use crate::find::{
    resolve_modified, FindFilters, FindHit, FindQuery, FindSession, FindTarget, OsLocalZone,
    ZoneRules,
};

use super::history::HistoryMode;
use super::{PaneSide, TabId, Workspace};

#[cfg(test)]
#[path = "find_dialog_open_tests.rs"]
mod find_dialog_open_tests;

struct ResolvedFindAlias {
    index: usize,
    path: VPath,
    remote: Option<quickthorn_api::RemoteRouteIdentity>,
}

/// Parent of `path`, or `None` at mount root.
fn parent_of(path: &VPath) -> Option<VPath> {
    let segments = path.segments();
    if segments.is_empty() {
        return None;
    }
    Some(VPath::from_segments(
        segments[..segments.len() - 1].to_vec(),
    ))
}

/// Wall clock for file colour windows and the clock and time zone used by
/// `find.start` to resolve date criteria at submission.
#[derive(Clone)]
pub(super) struct FindTime {
    wall: Arc<dyn WallClock>,
    zone: Arc<dyn ZoneRules>,
}

impl FindTime {
    /// The system wall clock and the OS local zone — production.
    pub(super) fn system() -> Self {
        Self {
            wall: Arc::new(SystemWallClock),
            zone: Arc::new(OsLocalZone),
        }
    }

    pub(super) fn calendar(&self) -> Option<super::timeline::Bounds> {
        super::timeline::cutoffs(self.wall.now_unix_seconds(), self.zone())
    }

    pub(super) fn zone(&self) -> &dyn ZoneRules {
        self.zone.as_ref()
    }
}

impl Workspace {
    /// Replace the wall clock for file colour windows and the clock and local
    /// zone that `find.start` uses to resolve relative ages and calendar days.
    /// Existing searches keep their resolved criteria.
    pub fn set_find_time(&mut self, wall: Arc<dyn WallClock>, zone: Arc<dyn ZoneRules>) {
        self.find_time = FindTime { wall, zone };
    }

    /// Borrow the active find session, if any.
    pub fn find_session(&self) -> Option<&FindSession> {
        self.find_session.as_ref()
    }

    /// Bounded window over find hits (same wire shape as listings).
    pub fn query_find_window(&self, offset: u64, len: u32) -> Option<WindowResult> {
        self.find_session
            .as_ref()
            .map(|session| session.query_window_by(offset, len, |row| row, self.window_colors()))
    }

    fn window_colors(&self) -> Option<crate::file_colors::FileColorEvaluator<'_>> {
        self.file_colors
            .for_window(|| self.find_time.wall.now_unix_seconds())
    }

    pub(crate) fn query_file_color_preview(
        &self,
        rules: &[quickthorn_api::FileColorRule],
        tab: TabId,
        offset: u64,
        len: u32,
    ) -> Result<quickthorn_api::FileColorPreviewResult> {
        use crate::file_colors::{
            FileColorError, FileColorStore, MAX_PREVIEW_ROWS, STORE_FILE_NAME,
        };

        let file = self
            .find_tab(tab)
            .ok_or(CoreError::UnknownTab(tab.get()))?
            .file()?;
        let fallback;
        let store = match &self.file_color_store {
            Some(store) => store,
            None => {
                fallback = FileColorStore::at(STORE_FILE_NAME);
                &fallback
            }
        };
        let draft = match store.draft(rules) {
            Ok(draft) => draft,
            Err(FileColorError::Invalid(issue)) => {
                return Ok(quickthorn_api::FileColorPreviewResult {
                    window: None,
                    issues: vec![issue.as_ref().into()],
                });
            }
            Err(error) => return Err(error.into()),
        };
        let colors = draft.for_window(|| self.find_time.wall.now_unix_seconds());
        let len = len.min(MAX_PREVIEW_ROWS);
        // Read retained rows directly. The normal window query may reconcile
        // a rescan, settle a remote failure, or schedule Git work.
        let window = match self.fed_view_of(tab) {
            Some(view) => view.window(offset, len, colors),
            None => file.query_window_with_colors(offset, len, None, colors).0,
        };
        Ok(quickthorn_api::FileColorPreviewResult {
            window: Some(window),
            issues: Vec::new(),
        })
    }

    /// True when the active tab is in find-results mode, regardless of
    /// session liveness — sort/filter/selection commands gate on this so a
    /// fed tab's view commands never touch the listing underneath.
    pub(super) fn active_tab_in_find_mode(&self) -> bool {
        self.column(self.active_side())
            .active()
            .find_view()
            .is_some()
    }

    /// The find hit under the active tab's find-results cursor: outer `Some`
    /// when the active tab is in find-results mode with a live session,
    /// inner `None` when there is no hit at the cursor (empty results).
    pub(super) fn active_find_cursor_hit(&self) -> Option<Option<FindHit>> {
        Some(self.active_fed_view()?.cursor_hit())
    }

    /// Land the active tab's find-results cursor on view row `index`
    /// (callers clamp against the hit count), moving the session's result
    /// cursor to the hit that row shows, so the Find dialog and a later
    /// `find.jump` without an index target the hit the user sees.
    pub(super) fn land_find_cursor(&mut self, index: usize) {
        let Ok(file) = self.active_tab_mut().file_mut() else {
            return;
        };
        file.set_find_view_cursor(index);
        let hit = file.find_view().map(|view| view.hit_id(index));
        if let (Some(session), Some(hit)) = (self.find_session.as_mut(), hit) {
            // Clamped by every caller, so the hit exists.
            let _ = session.set_cursor_hit(hit as u64);
        }
        // Quick view resolves through `cursor_path`, which is find-mode
        // aware — a moved find cursor previews its hit.
        self.sync_quick_view();
    }

    /// `Query::ListWindow`, find-results aware.
    ///
    /// A tab in find-results mode with a live session is served the find
    /// session's window (rows carry full paths), with `cursor_index` set
    /// from the tab's find cursor — clamped to the last hit, `None` when
    /// there are no hits. A stale overlay (session cancelled since the feed)
    /// is cleared here and the tab falls back to its directory listing,
    /// which stayed alive underneath. Directory windows reconcile a watch
    /// `Rescan` before they answer, including cancelling a size job from the
    /// old enumeration.
    pub(crate) fn query_list_window(
        &mut self,
        tab: TabId,
        offset: u64,
        len: u32,
    ) -> Result<WindowResult> {
        let rescanned = self
            .find_tab_mut(tab)
            .ok_or(CoreError::UnknownTab(tab.get()))?
            .sync_enumeration_epoch();
        if rescanned {
            self.size_jobs.remove(&tab);
        }
        // Apply a settled cursor landing (navigation's parent/enter
        // placement, or a session-restore rebind) before answering: this is
        // the query the panels poll, so it is the earliest moment the
        // landing can become visible — deferring to the next command would
        // show no cursor until the user touched a key.
        if let Some(found) = self.find_tab_mut(tab) {
            found.try_rebind_pending();
        }
        // remote-recovery spec, "Permission failure" / "Connection drops
        // after listing": a live remote tab's listing that has settled
        // Failed becomes Unavailable here, classified from the real
        // failure — see `settle_failed_remote_listing`'s doc comment for
        // why this is the earliest (and only) place it can happen. Past
        // this point `tab` may already be Unavailable; every read below
        // already refuses that state through `Tab::file`'s typed error,
        // same as any other Unavailable tab queried by id.
        self.settle_failed_remote_listing(tab);
        // task 3.4 deferral: a live remote tab that already has rows loaded
        // can never itself settle `EnumerationPhase::Failed` (see
        // `settle_lost_provider_tab`'s own doc comment) — the provider's own
        // retry handle is the only place that loss ever becomes observable.
        self.poll_live_remote_recovery(tab);
        // After the ordinary epoch reconciliation above, never before it:
        // an operation that finished while the user was away clears the
        // marks it proved copied, and this poll is the earliest moment a
        // frontend (or `quickthorn-cli`) asks for the rows that show it. See
        // `workspace::reconcile`'s module docs for why this is pulled here
        // rather than pushed from the engine's event sink.
        self.reconcile_completed_operations();
        let fed = self
            .find_tab(tab)
            .ok_or(CoreError::UnknownTab(tab.get()))?
            .find_view()
            .is_some();
        if fed {
            if let Some(view) = self.fed_view_of(tab) {
                let window = view.window(offset, len, self.window_colors());
                self.git_changes.markers.forget_tab(tab);
                self.enrichment.forget_tab(tab);
                return Ok(window);
            }
            if let Some(found) = self.find_tab_mut(tab) {
                found.file_mut()?.exit_find_view();
            }
        }
        // Directory rows only: find-result ids belong to another source.
        // Pass the offer's captured evidence, not a prefiltered id set: the
        // session must check slot stamps while it reads the window, or a
        // watch replacement between two reads could inherit pending state.
        let pending = self
            .pending_cut
            .as_ref()
            .filter(|pending| pending.tab == tab)
            .map(|pending| (pending.epoch, &pending.entries));
        let found = self.find_tab(tab).ok_or(CoreError::UnknownTab(tab.get()))?;
        let file = found.file()?;
        let timeline = self.pane_layout(found) == quickthorn_api::PaneViewMode::Timeline;
        let bounds = if timeline {
            let bounds = self.find_time.calendar();
            file.session().calendar(bounds);
            bounds
        } else {
            None
        };
        let (mut window, ids) =
            file.query_window_with_colors(offset, len, pending, self.window_colors());
        // Zero-row initial-reading probes (`len == 0` while enumerating) only
        // report `initial_read_count` and phase; skip row-oriented decorations
        // (timeline, usage, git/svn markers, enrichment) and their extra table
        // lock acquisitions until rows are actually requested.
        if len == 0 && window.initial_read_count.is_some() {
            window.view_mode = self.pane_layout(found);
            return Ok(window);
        }
        if timeline {
            window.timeline = Some(super::timeline::groups(&window.rows, bounds.as_ref()));
        }
        if self.has_usage_scan() {
            if let Some(usage) = self.usage_window_for(file.path(), &window.rows) {
                window.usage = Some(Box::new(usage));
            }
        }
        if self.git_changes.enabled || self.git_changes.svn_panes {
            let directory = self
                .mounts
                .resolve(file.path())
                .ok()
                .and_then(|(provider, relative)| provider.to_os_path(&relative).ok());
            if let Some(directory) = directory {
                let names = if window.rows.is_empty() {
                    Vec::new()
                } else {
                    file.session().window_native_names(window.generation, &ids)
                };
                (window.git, window.svn) = self.git_changes.markers.window(
                    tab,
                    directory,
                    &window.rows,
                    &names,
                    self.git_changes.enabled,
                    self.git_changes.svn_panes,
                    window.complete,
                );
            } else {
                self.git_changes.markers.forget_tab(tab);
            }
        }
        self.enrich_window(tab, &mut window, &ids);
        Ok(window)
    }

    /// Column-set cells and thumbnails for a directory window (ADR-0096:
    /// the rows above are already complete; this only queues background reads).
    fn enrich_window(&mut self, tab: TabId, window: &mut WindowResult, ids: &[Option<EntryId>]) {
        let Some(found) = self.find_tab(tab) else {
            return;
        };
        let column_set = self.tab_column_set(found);
        window.view_mode = self.pane_layout(found);
        let thumbnails = (window.view_mode == quickthorn_api::PaneViewMode::Thumbnails)
            .then_some(self.enrichment.thumbnail_size);
        // The common case: nothing to decorate. Skip the per-row name and
        // attribute reads below so plain Details windows cost nothing extra.
        if thumbnails.is_none()
            && !matches!(
                column_set,
                quickthorn_api::ColumnSetId::Media | quickthorn_api::ColumnSetId::Permissions
            )
        {
            self.enrichment.forget_tab(tab);
            return;
        }
        let Ok(file) = found.file() else {
            return;
        };
        let Ok((provider, directory)) = self.mounts.resolve(file.path()) else {
            self.enrichment.forget_tab(tab);
            return;
        };
        let session = file.session();
        let names = session.window_native_names(window.generation, ids);
        let attributes = session.window_attributes(window.generation, ids);
        (window.columns, window.thumbnails) =
            self.enrichment.window(super::enrichment::WindowRequest {
                tab,
                provider,
                directory,
                workspace_directory: file.path().clone(),
                rows: &window.rows,
                names: &names,
                attributes: &attributes,
                column_set,
                thumbnails,
            });
    }

    /// The session's result cursor as a legacy index (the hit id; `0`
    /// without a session or before a cursor is set) — `Query::Find`'s
    /// `find_cursor`.
    pub fn find_cursor(&self) -> usize {
        self.find_session
            .as_ref()
            .and_then(FindSession::cursor_hit)
            .map_or(0, |hit| hit as usize)
    }

    /// Put the session's result cursor on hit `index` (a legacy index is
    /// the hit id). No session, or no such hit: nothing changes.
    pub fn set_find_cursor(&mut self, index: usize) {
        if let Some(session) = self.find_session.as_mut() {
            let _ = session.set_cursor_hit(index as u64);
        }
    }

    /// The active find session, checked against the one the caller names:
    /// [`CoreError::NoFindSession`] without one, and
    /// [`CoreError::StaleFindSession`] when `expected` was replaced.
    fn checked_find_session(&mut self, expected: Option<u64>) -> Result<&mut FindSession> {
        let session = self.find_session.as_mut().ok_or(CoreError::NoFindSession)?;
        if let Some(expected) = expected {
            let actual = session.source_id();
            if expected != actual {
                return Err(CoreError::StaleFindSession { expected, actual });
            }
        }
        Ok(session)
    }

    fn resolve_find_hit(&mut self, session: u64, hit: u64) -> Result<FindHit> {
        let session = self.checked_find_session(Some(session))?;
        let total = session.hit_count();
        usize::try_from(hit)
            .ok()
            .and_then(|index| session.hit_at(index))
            .ok_or(CoreError::FindHitOutOfRange { index: hit, total })
    }

    pub(super) fn find_hit_for_open(
        &mut self,
        command: &str,
        has_path: bool,
        session: Option<u64>,
        hit: Option<u64>,
    ) -> Result<Option<FindHit>> {
        match (session, hit) {
            (None, None) => Ok(None),
            (Some(session), Some(hit)) if !has_path => {
                self.resolve_find_hit(session, hit).map(Some)
            }
            _ => Err(CoreError::InvalidArguments {
                id: command.into(),
                message: "find_session and find_hit must be used together and without path".into(),
            }),
        }
    }

    /// `Query::FindPreview`: bounded text context for hit `hit` of
    /// `session` — a replaced session is [`CoreError::StaleFindSession`],
    /// never answered for the replacement. Temporarily mounts any containing
    /// archive chain if needed and rolls back those mounts afterwards so
    /// previewing never leaks entries into `MountTable`.
    pub fn find_preview(&mut self, session: u64, hit: u64) -> Result<quickthorn_api::FindPreview> {
        let hit_path = self.resolve_find_hit(session, hit)?.path;
        let newly_mounted = self
            .ensure_archive_chain_mounted(&hit_path)
            .unwrap_or_default();
        let preview = self
            .checked_find_session(Some(session))
            .and_then(|found_session| found_session.preview(hit));
        self.rollback_archive_mounts(&newly_mounted);
        preview
    }

    /// `find.refine`: replace the session's refined result view. Rebuilds
    /// over every collected hit; nothing is listed, stat'ed or read.
    pub fn refine_find_results(&mut self, args: FindRefineArgs) -> Result<()> {
        self.checked_find_session(args.session)?
            .refine(args.filter, args.sort, args.descending)
    }

    /// `find.set_cursor`: put the result cursor on `hit` of `session`.
    pub fn set_find_result_cursor(&mut self, session: u64, hit: u64) -> Result<()> {
        self.checked_find_session(Some(session))?
            .set_cursor_hit(hit)
    }

    /// `Query::FindResults`: one page of the refined view (see
    /// [`FindSession::results_page`]).
    pub fn find_results_page(
        &mut self,
        session: Option<u64>,
        view: Option<u64>,
        offset: u64,
        len: Option<u32>,
    ) -> Result<quickthorn_api::FindResultsPage> {
        self.checked_find_session(session)?
            .results_page(view, offset, len)
    }

    /// `find.start`: start a new walk, replacing any prior session.
    ///
    /// The arguments become one resolved [`FindCriteria`] (legacy mapping,
    /// contradictions, limits — [`FindStartArgs::criteria`]); the scope
    /// resolves to concrete folders now, at submission. Omitted
    /// scope/root → active pane path. Uses the workspace mounted VFS.
    /// Every refusal — including an invalid regex name pattern — happens
    /// BEFORE the prior session is touched, so a rejected start never
    /// destroys running results.
    ///
    /// With `[find] record_recent_searches` on, the started search's
    /// criteria are recorded in the recent-searches history once the new
    /// session is in place (see `workspace::saved_searches`); a refused start
    /// records nothing, and a failed recording does not fail the start.
    /// Native custom roots that cannot be stored losslessly report the
    /// recording limitation through `Query::RecentSearches`.
    pub fn start_find(&mut self, args: FindStartArgs) -> Result<()> {
        self.start_find_with_git(args, Arc::new(SystemGit))
    }

    pub(crate) fn start_find_with_git(
        &mut self,
        args: FindStartArgs,
        git: Arc<dyn GitIgnoreBackend>,
    ) -> Result<()> {
        if !self.has_prepared_picks()
            && args
                .alias_expectations
                .iter()
                .any(|e| e.expectation.dynamic_resolution.is_some())
        {
            let command = quickthorn_api::Command::Execute {
                id: "find.start".into(),
                binding_chord: None,
                args: serde_json::to_value(&args)
                    .map_err(|e| crate::favorites::invalid("alias_expectations", e.to_string()))?,
            };
            let prepared = self.prepare_pick_command(&command)?;
            let outcome = prepared.map(|p| p.perform());
            return self.finish_pick(outcome, |ws| ws.start_find_with_git(args, git))?;
        }
        let mut args = args;
        let aliases = self.resolve_find_alias_entries(&mut args)?;
        let mut criteria = args.criteria()?;
        if criteria.skip_git_ignored {
            require_git(self.git_enabled(), git.as_ref())?;
        }
        // Relative ages and calendar days resolve once, now, against the
        // workspace's wall clock and local zone; the submitted query records
        // the zone a `local` range resolved to.
        let dates = criteria
            .modified
            .as_ref()
            .map(|modified| {
                resolve_modified(
                    modified,
                    self.find_time.wall.now_unix_seconds(),
                    self.find_time.zone.as_ref(),
                )
            })
            .transpose()?;
        if let Some(dates) = &dates {
            criteria.modified = Some(dates.recorded.clone());
        }
        let started = std::time::Instant::now();
        let roots = self.resolve_find_roots(&criteria, &aliases)?;
        let mode = self.resolve_find_index_mode(criteria.index);
        let choices = self.resolve_find_index_roots(mode, &criteria, &roots)?;
        let resolved_remotes: Vec<_> = roots.iter().map(|(_, remote)| remote.clone()).collect();
        // The persisted custom-root contract is text-only. Do not record a
        // lossy spelling of an exact native alias destination.
        let native_custom_root = criteria.scope == FindScope::Custom
            && roots.iter().any(|(path, _)| {
                path.segments()
                    .iter()
                    .any(|part| part.as_os_str().to_str().is_none())
            });
        let recordable = if native_custom_root {
            None
        } else {
            self.recordable_criteria(&args, &resolved_remotes)
        };
        let Some((root, _)) = roots.first().cloned() else {
            return Err(CoreError::InvalidFindCriteria {
                field: "roots".to_owned(),
                problem: quickthorn_api::FindCriteriaProblem::Missing,
                reason: "the scope resolved to no folder".to_owned(),
            });
        };
        let filters = FindFilters {
            skip_git_ignored: criteria.skip_git_ignored,
            case_sensitive: criteria.name_match_case,
            regex: false,
            name_mode: criteria.name_mode,
            name_target: criteria.name_target,
            content_case_sensitive: Some(criteria.content_match_case),
            content_regex: criteria.content_mode == quickthorn_api::FindContentMode::Regex,
            whole_words: criteria.content_whole_word,
            content_negated: criteria.content_mode == quickthorn_api::FindContentMode::NotContains,
            target: match criteria.target {
                quickthorn_api::FindQueryTarget::All => FindTarget::All,
                quickthorn_api::FindQueryTarget::Files => FindTarget::Files,
                quickthorn_api::FindQueryTarget::Dirs => FindTarget::Dirs,
            },
            size_min: criteria.size_min,
            size_max: criteria.size_max,
            extensions: criteria.extensions.clone(),
            modified_after: dates.as_ref().and_then(|dates| dates.after),
            // The engine's bound is inclusive; mtimes are whole seconds.
            modified_before: dates
                .as_ref()
                .and_then(|dates| dates.before)
                .map(|before| before.saturating_sub(1)),
            max_depth: criteria.max_depth,
            exclude_hidden: criteria.hidden == quickthorn_api::FindHidden::Exclude,
            exclude_files: criteria.exclude_files.clone(),
            exclude_folders: criteria.exclude_folders.clone(),
            search_archives: criteria.search_archives,
            max_archive_depth: criteria.max_archive_depth,
        };
        let mut submitted = criteria.submitted_summary(&roots);
        submitted.index = mode;
        let query = FindQuery::new(root, criteria.name, criteria.content)
            .with_roots(roots.into_iter().map(|(path, _)| path).collect())
            .with_filters(filters);
        // Validates the name regex (typed error, nothing spawned) before the
        // prior session is cancelled.
        let bus = self.bus.global_sender();
        let on_update: crate::find::FindEventNotifier = Arc::new(move |session, generation| {
            let _ = bus.send(super::events::TaggedEvent::FindUpdated {
                session,
                generation,
            });
        });
        let session = FindSession::start_with_index(
            self.vfs_provider(),
            query,
            choices,
            git,
            started,
            Some(on_update),
        )?
        .with_submitted(submitted);
        if let Some(prev) = self.find_session.take() {
            prev.cancel();
        }
        self.find_session = Some(session);
        if let Some(recorded) = recordable {
            self.record_recent_search(&recorded);
        } else if native_custom_root && self.recording_recent_searches() {
            self.recent_record_error = Some(
                "This search used a native folder name that recent-search history cannot store losslessly."
                    .into(),
            );
        }
        Ok(())
    }

    /// Resolve every alias before criteria parsing, cancellation or recording.
    /// Transient root-index fences never enter saved criteria or session data.
    fn resolve_find_alias_entries(
        &self,
        args: &mut FindStartArgs,
    ) -> Result<Vec<ResolvedFindAlias>> {
        let texts: Vec<_> = if let Some(root) = &args.root {
            vec![root.clone()]
        } else {
            args.roots
                .as_ref()
                .map(|roots| roots.iter().map(|root| root.path.clone()).collect())
                .unwrap_or_default()
        };
        let mut expected = std::collections::HashMap::new();
        for fence in &args.alias_expectations {
            let index = usize::try_from(fence.root_index).map_err(|_| {
                crate::favorites::invalid(
                    "alias_expectations",
                    "Choose a submitted alias root index",
                )
            })?;
            if !texts.get(index).is_some_and(|text| text.starts_with('@'))
                || expected.insert(index, &fence.expectation).is_some()
            {
                return Err(crate::favorites::invalid(
                    "alias_expectations",
                    "Provide one expectation for each submitted alias root index",
                )
                .into());
            }
        }
        let mut resolved = Vec::new();
        for (index, text) in texts
            .iter()
            .enumerate()
            .filter(|(_, text)| text.starts_with('@'))
        {
            let alias = self
                .check_alias_commit(
                    text,
                    expected.get(&index).copied(),
                    "alias_expectations",
                    true,
                )?
                .ok_or_else(|| {
                    crate::favorites::invalid(
                        "alias_expectations",
                        "Preview the alias root before committing",
                    )
                })?;
            let needs_repair = |cause| {
                CoreError::AliasPath(Box::new(
                    quickthorn_api::AliasPathError::TargetNeedsRepair {
                        text: text.clone(),
                        favorite_id: alias.favorite_id.clone(),
                        cause,
                    },
                ))
            };
            let (path, remote) = match &alias.target {
                quickthorn_api::FavoriteTarget::Template { .. }
                | quickthorn_api::FavoriteTarget::RemoteTemplate { .. } => {
                    return Err(CoreError::CommandNotWired(
                        "dynamic favorite resolution".into(),
                    ));
                }
                quickthorn_api::FavoriteTarget::Local { .. } => {
                    let path = crate::favorites::favorite_local_path(&alias.target)?;
                    if self
                        .mounts
                        .provider_kind_at(&path)
                        .is_ok_and(|kind| kind != quickthorn_vfs::ProviderKind::Local)
                    {
                        return Err(needs_repair(
                            "This runtime route has no durable local-folder identity".into(),
                        ));
                    }
                    (path, None)
                }
                quickthorn_api::FavoriteTarget::SavedConnection {
                    connection_id,
                    relative_path,
                } => {
                    let saved = self.cached_saved_folder_connection(connection_id)?;
                    let path = self
                        .mounted_saved_folder(&saved, relative_path)?
                        .ok_or_else(|| {
                            CoreError::AliasPath(Box::new(
                                quickthorn_api::AliasPathError::NotConnected {
                                    text: text.clone(),
                                    alias: alias.alias.clone(),
                                    connection_id: saved.id.clone(),
                                    connection_label: saved.nickname.clone(),
                                },
                            ))
                        })?;
                    // A mounted endpoint does not own a child hidden by a
                    // different mount. Reuse the cached route-ownership check.
                    use quickthorn_api::FolderDestinationAvailability as Availability;
                    if let Availability::NeedsRepair { reason }
                    | Availability::Unsupported { reason } =
                        self.cached_transfer_destination(&alias.target).availability
                    {
                        return Err(needs_repair(reason));
                    }
                    let identity =
                        super::folder_remotes::saved_identity(&saved, relative_path.clone());
                    (path, Some(identity))
                }
                quickthorn_api::FavoriteTarget::UnresolvedLegacy { .. } => {
                    return Err(crate::favorites::invalid(
                        "roots",
                        "Repair the alias target before searching",
                    )
                    .into())
                }
            };
            if let Some(root) = args.roots.as_ref().and_then(|roots| roots.get(index)) {
                if root.remote.is_some() && root.remote != remote {
                    return Err(CoreError::InvalidFindCriteria {
                        field: format!("roots[{index}].remote"),
                        problem: quickthorn_api::FindCriteriaProblem::InvalidValue,
                        reason: "this alias no longer names that remote location".into(),
                    });
                }
            }
            if let Some(root) = args.roots.as_mut().and_then(|roots| roots.get_mut(index)) {
                root.path = path.display();
                root.remote = remote.clone();
            } else if let Some(root) = &mut args.root {
                *root = path.display();
            }
            resolved.push(ResolvedFindAlias {
                index,
                path,
                remote,
            });
        }
        args.alias_expectations.clear();
        Ok(resolved)
    }

    /// Resolve `criteria`'s scope to concrete folders, once, at submission:
    /// each is its path plus the remote identity core derives for it — the
    /// pair a tab route carries, so the submitted summary reopens the same
    /// place. A submitted `remote` must equal what core derives for its path
    /// now; otherwise that root is refused rather than searched as if it
    /// were the same place.
    fn resolve_find_roots(
        &self,
        criteria: &FindCriteria,
        aliases: &[ResolvedFindAlias],
    ) -> Result<Vec<(VPath, Option<quickthorn_api::RemoteRouteIdentity>)>> {
        match criteria.scope {
            FindScope::CurrentPane => {
                let path = self
                    .column(self.active_side())
                    .active()
                    .file()?
                    .path()
                    .clone();
                let remote = self.remote_identity_at(&path);
                Ok(vec![(path, remote)])
            }
            FindScope::Custom => {
                let mut resolved = Vec::with_capacity(criteria.roots.len());
                for (index, root) in criteria.roots.iter().enumerate() {
                    let alias = aliases.iter().find(|alias| alias.index == index);
                    let path = if let Some(alias) = alias {
                        alias.path.clone()
                    } else if criteria.legacy_root {
                        // The legacy `root` keeps its old refusal.
                        VPath::parse(&root.path)?
                    } else {
                        VPath::parse(&root.path).map_err(|err| CoreError::InvalidFindCriteria {
                            field: format!("roots[{index}].path"),
                            problem: quickthorn_api::FindCriteriaProblem::InvalidValue,
                            reason: err.to_string(),
                        })?
                    };
                    let remote = alias.map_or_else(
                        || self.remote_identity_at(&path),
                        |alias| alias.remote.clone(),
                    );
                    if root.remote.is_some() && root.remote != remote {
                        return Err(CoreError::InvalidFindCriteria {
                            field: format!("roots[{index}].remote"),
                            problem: quickthorn_api::FindCriteriaProblem::InvalidValue,
                            reason: "this path no longer names that remote location".to_owned(),
                        });
                    }
                    resolved.push((path, remote));
                }
                Ok(resolved)
            }
            // The active pane's folder, then the other pane's.
            FindScope::BothPanes => {
                let active = self.active_side();
                let mut resolved = Vec::with_capacity(2);
                for side in [active, active.other()] {
                    let path = self
                        .column(side)
                        .active()
                        .file()
                        .map_err(|_| CoreError::InvalidFindCriteria {
                            field: "scope".to_owned(),
                            problem: quickthorn_api::FindCriteriaProblem::InvalidValue,
                            reason: format!("the {side:?} pane shows no folder to search"),
                        })?
                        .path()
                        .clone();
                    let remote = self.remote_identity_at(&path);
                    resolved.push((path, remote));
                }
                Ok(resolved)
            }
            // The folders selected in the active pane, by name — the
            // selection as it is now; a later change does not reach a
            // running search.
            FindScope::SelectedFolders => {
                let none_selected = |reason: &str| CoreError::InvalidFindCriteria {
                    field: "scope".to_owned(),
                    problem: quickthorn_api::FindCriteriaProblem::Missing,
                    reason: reason.to_owned(),
                };
                let tab = self.column(self.active_side()).active().file()?;
                let selection: Vec<crate::listing::EntryId> =
                    tab.selection().iter().copied().collect();
                // One extra name proves overflow without cloning every
                // selected name or losing native path identity.
                let mut names = tab
                    .session()
                    .folder_names_within_epoch(
                        tab.enumeration_epoch(),
                        &selection,
                        quickthorn_api::FIND_MAX_ROOTS + 1,
                    )
                    .ok_or_else(|| {
                        none_selected(
                            "the folder changed since the selection was made; select again",
                        )
                    })?;
                if names.is_empty() {
                    return Err(none_selected("no folder is selected in the active pane"));
                }
                if names.len() > quickthorn_api::FIND_MAX_ROOTS {
                    return Err(CoreError::InvalidFindCriteria {
                        field: "roots".to_owned(),
                        problem: quickthorn_api::FindCriteriaProblem::TooMany {
                            max: u32::try_from(quickthorn_api::FIND_MAX_ROOTS).unwrap_or(u32::MAX),
                        },
                        reason: format!(
                            "select at most {} folders",
                            quickthorn_api::FIND_MAX_ROOTS
                        ),
                    });
                }
                names.sort_unstable();
                let folder = tab.path();
                Ok(names
                    .into_iter()
                    .map(|name| {
                        let mut path = folder.clone();
                        path.push(name);
                        let remote = self.remote_identity_at(&path);
                        (path, remote)
                    })
                    .collect())
            }
        }
    }

    /// `find.stop`: signal the worker to finish (same stop semantics as
    /// cancel — phase settles Complete, `complete: true`, as before) but KEEP
    /// the session so its hits stay queryable, unlike [`Self::cancel_find`]
    /// which drops it. A walk that still had work settles with outcome
    /// [`quickthorn_api::FindOutcome::Stopped`], never `Exhausted`; one that had
    /// already finished keeps the outcome it settled with.
    pub fn stop_find(&mut self) -> Result<()> {
        let Some(session) = self.find_session.as_ref() else {
            return Err(CoreError::NoFindSession);
        };
        session.cancel();
        Ok(())
    }

    /// `find.cancel`: stop the active session and drop it so a fresh
    /// `Query::Find` / second cancel sees [`CoreError::NoFindSession`].
    /// Esc uses this path; Close-without-cancel leaves the session for resume.
    ///
    /// Every fed view goes with the session (reconciliation C4): a marker
    /// left behind would otherwise revive as results of the NEXT search in
    /// any tab no `ListWindow` polled in between.
    pub fn cancel_find(&mut self) -> Result<()> {
        let Some(session) = self.find_session.take() else {
            return Err(CoreError::NoFindSession);
        };
        session.cancel();
        self.clear_all_find_views();
        Ok(())
    }

    /// Drop every tab's find-results overlay in both columns — the cleanup
    /// that must accompany dropping the shared find session.
    pub(super) fn clear_all_find_views(&mut self) {
        for side in [PaneSide::Left, PaneSide::Right] {
            let count = self.column(side).tabs().len();
            for index in 0..count {
                if let Some(tab) = self.column_mut(side).tab_mut(index) {
                    if let Ok(file) = tab.file_mut() {
                        file.exit_find_view();
                    }
                }
            }
        }
    }

    /// `find.close_results`: return one tab from its find-results overlay to
    /// its own directory listing, without navigating.
    ///
    /// `tab` omitted → the active tab at dispatch. An explicit id resolves
    /// that exact live tab in either column; it is not activated and the
    /// active pane does not change. A missing id is
    /// [`CoreError::UnknownTab`] — never a fallback to another tab.
    ///
    /// Only the overlay marker is dropped: the listing session, path,
    /// cursor, selection, filter, sort and history underneath were never
    /// touched by the feed, so they are what the tab shows again. The shared
    /// search, its workspace cursor and every other fed tab are left alone.
    /// A tab already showing its directory, a non-file (catalogue or
    /// unavailable) tab, and a stale marker whose search is gone all succeed
    /// — the last one is cleared like a live one.
    ///
    /// Quick view follows the active tab's cursor, which a fed tab resolved
    /// to a find hit; when the closed tab is the active one it is re-synced
    /// so the preview (like every file action through `cursor_path`) targets
    /// the restored directory entry.
    pub fn close_find_results(&mut self, tab: Option<TabId>) -> Result<()> {
        let active = self.column(self.active_side()).active().id();
        let id = tab.unwrap_or(active);
        let found = self
            .find_tab_mut(id)
            .ok_or(CoreError::UnknownTab(id.get()))?;
        let Ok(file) = found.file_mut() else {
            // Catalogue / unavailable tabs never carry an overlay.
            return Ok(());
        };
        if file.find_view().is_none() {
            return Ok(());
        }
        file.exit_find_view();
        if id == active {
            self.sync_quick_view();
        }
        Ok(())
    }

    /// `find.jump`: navigate the active pane to a hit's parent and place the
    /// cursor on the file when it appears in the listing — see
    /// [`FindJumpArgs`] for how the hit is named. Every refusal (ambiguous
    /// arguments, a replaced session, an unknown hit) happens before
    /// anything moves.
    pub fn jump_find(&mut self, args: FindJumpArgs) -> Result<()> {
        let refuse = |message: &str| CoreError::InvalidArguments {
            id: "find.jump".into(),
            message: message.to_owned(),
        };
        if args.index.is_some() && args.hit.is_some() {
            return Err(refuse(
                "name the hit by `hit` or by legacy `index`, not both",
            ));
        }
        if args.hit.is_some() && args.session.is_none() {
            return Err(refuse("a `hit` id needs the `session` it belongs to"));
        }
        let fed_cursor = self
            .active_fed_view()
            .map(|view| view.cursor_hit_id() as u64);
        let session = self.checked_find_session(args.session)?;
        let hit = args
            .hit
            .or(args.index)
            .or(fed_cursor)
            .or_else(|| session.cursor_hit())
            .unwrap_or(0);
        self.jump_to_find_hit(hit)
    }

    /// Jump to hit `hit` of the active session (see [`Self::jump_find`]) and
    /// put the result cursor on it.
    pub(super) fn jump_to_find_hit(&mut self, hit: u64) -> Result<()> {
        let (found_path, parent, leaf) = {
            let session = self.find_session.as_mut().ok_or(CoreError::NoFindSession)?;
            session.set_cursor_hit(hit)?;
            let found = usize::try_from(hit)
                .ok()
                .and_then(|index| session.hit_at(index))
                .ok_or(CoreError::FindHitOutOfRange {
                    index: hit,
                    total: session.hit_count(),
                })?;
            let parent = parent_of(&found.path).unwrap_or_else(|| VPath::from_segments(Vec::new()));
            (found.path, parent, found.display_name)
        };

        let newly_mounted = self.ensure_archive_chain_mounted(&found_path)?;
        let side = self.active_side;
        let tab_index = self.column(side).active_index();
        if let Err(err) = self.navigate_tab(side, tab_index, parent, HistoryMode::Push) {
            self.rollback_archive_mounts(&newly_mounted);
            return Err(err);
        }

        // Wait until the new listing finishes (or the leaf appears) so the
        // cursor can target the hit when present — FakeVfs completes without
        // a wall-clock budget in assertions; this is completeness, not timing.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            // `set_cursor_to_basename` resolves the name and records the
            // enumeration it came from in ONE lock hold. This loop can spin
            // for up to five seconds after `navigate_tab` while the listing
            // streams, and `session.rs` escalates an ordinary `NotFound`
            // stat race into a full `Rescan` — so one can, and in the test
            // below reliably does, land right here. Resolving the name and
            // recording the epoch separately would file a CURRENT id under a
            // STALE epoch, and every epoch-checked reader would then refuse
            // a cursor the user can see.
            //
            // `active_tab_mut` first for its `select.toggle_size`
            // cancellation, which only it can reach.
            let tab = self.active_tab_mut();
            // Sampled BEFORE the attempt: a listing that completes between a
            // failed attempt and this check would otherwise end the wait
            // without the cursor ever seeing the finished rows.
            let complete = tab.file()?.session().is_complete();
            if tab.file_mut()?.set_cursor_to_basename(&leaf) {
                // Direct tab set_cursor bypasses land_cursor_at; sync QV here
                // so a jump lands on a preview when quick-view is enabled.
                self.sync_quick_view();
                break;
            }
            if complete || std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::yield_now();
        }
        Ok(())
    }

    /// `find.feed_to_listbox`: put the ACTIVE tab into find-results mode —
    /// a view overlay showing the workspace find session's hits flat (see
    /// module docs). Requires a live find session; the tab's directory
    /// listing stays alive underneath and any navigation exits the overlay.
    ///
    /// The feed is the whole collected session in discovery order — never
    /// the Find dialog's refined view — and it leaves the session's result
    /// cursor alone: feeding a second tab must not reset the cursor another
    /// fed tab or the dialog placed (reconciliation C7).
    pub fn feed_find_to_listbox(&mut self) -> Result<()> {
        let _session = self.find_session.as_ref().ok_or(CoreError::NoFindSession)?;
        self.active_tab_mut().file_mut()?.enter_find_view();
        Ok(())
    }
}

// `entry_id_named` used to live here: a basename→id scan that took the table
// lock once per candidate row and told the caller nothing about which
// enumeration the id came from. Its call sites now use
// `Tab::set_cursor_to_basename`, which resolves and records the epoch in one
// lock hold (ADR-0011).

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_support::LocalTestClock;
    use crate::command::PaneSide;
    use crate::dispatch::handle_query;
    use crate::keymap::default_keymap;
    use crate::workspace::commands::build_registry;
    use quickthorn_api::{Query, QueryResult};
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, VfsProvider};
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    fn mounts(vfs: FakeVfs) -> MountTable {
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
        table
    }

    /// Parks exactly ONE `list` call, so a test can hold an enumeration open
    /// while something else happens on another thread.
    ///
    /// One, not all: the `Rescan` this exists to let land does its own
    /// `list`, and parking that too would deadlock rather than open a window
    /// — which is also why the testkit's own `FaultRule::hang` cannot serve
    /// here (`FakeVfs::check` holds the fault-schedule mutex across
    /// `HangGate::await_release`, so hanging `list` blocks the watch worker's
    /// rescan as well). Blocking happens *before* delegating, so no `FakeVfs`
    /// lock and no listing-table lock is held while parked.
    #[derive(Default)]
    struct ListGate {
        state: std::sync::Mutex<GateState>,
        signal: std::sync::Condvar,
    }

    #[derive(Default, PartialEq, Clone, Copy)]
    enum GateState {
        /// Calls pass straight through.
        #[default]
        Open,
        /// The next call parks.
        Armed,
        /// A call is parked right now.
        Parked,
        /// The parked call may proceed; later calls pass through.
        Released,
    }

    impl ListGate {
        fn arm(&self) {
            *self.state.lock().expect("gate") = GateState::Armed;
        }

        /// Called from the provider: park iff armed, exactly once.
        fn pass(&self) {
            let mut state = self.state.lock().expect("gate");
            if *state != GateState::Armed {
                return;
            }
            *state = GateState::Parked;
            self.signal.notify_all();
            while *state != GateState::Released {
                state = self.signal.wait(state).expect("gate wait");
            }
        }

        fn wait_until_parked(&self) {
            let mut state = self.state.lock().expect("gate");
            let deadline = Instant::now() + Duration::from_secs(30);
            while *state != GateState::Parked {
                assert!(Instant::now() < deadline, "no list call ever parked");
                let (next, timeout) = self
                    .signal
                    .wait_timeout(state, Duration::from_millis(50))
                    .expect("gate wait");
                state = next;
                let _ = timeout;
            }
        }

        fn release(&self) {
            *self.state.lock().expect("gate") = GateState::Released;
            self.signal.notify_all();
        }
    }

    /// A `FakeVfs` whose `list` of one directory can be parked by a
    /// [`ListGate`].
    ///
    /// **Only `capabilities`, `list`, `metadata` and `watch` are delegated** —
    /// exactly what opening and watching a listing needs. Everything else
    /// (`read`, `write`, `mkdir`, `delete`, `rename`, `to_os_path`, …) falls
    /// through to the trait's defaults and answers `Unsupported`, even though
    /// `capabilities()` reports the inner `FakeVfs`'s full set. Anyone reusing
    /// this for a test that touches files must delegate those first.
    struct GatedVfs {
        inner: Arc<FakeVfs>,
        gate: Arc<ListGate>,
        gated: VPath,
    }

    impl VfsProvider for GatedVfs {
        fn capabilities(&self) -> quickthorn_vfs::Capabilities {
            quickthorn_vfs::Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.inner.capabilities()
            }
        }

        fn list(
            &self,
            path: &VPath,
            opts: quickthorn_vfs::ListOptions,
        ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
            if path.segments() == self.gated.segments() {
                self.gate.pass();
            }
            self.inner.list(path, opts)
        }

        fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
            self.inner.metadata(path)
        }

        fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::WatchStream> {
            self.inner.watch(path)
        }
    }

    fn wait_listing(session: &crate::session::ListingSession) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "listing never completed");
    }

    fn wait_find(session: &FindSession) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "find never completed");
    }

    fn workspace(vfs: FakeVfs, left: &str, right: &str) -> Workspace {
        let ws = Workspace::new(mounts(vfs), vp(left), vp(right)).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        ws
    }

    fn cursor_name(ws: &Workspace) -> Option<String> {
        let tab = ws.column(ws.active_side()).active();
        tab.file()
            .expect("file fixture")
            .cursor()
            .and_then(|id| tab.file().expect("file fixture").session().entry(id))
            .map(|r| r.name)
    }

    /// Start a find, wait for it, and feed it to the active tab.
    fn start_and_feed(
        ws: &mut Workspace,
        registry: &crate::command::Registry<Workspace>,
        name: &str,
        root: &str,
    ) {
        registry
            .dispatch(ws, "find.start", json!({ "name": name, "root": root }))
            .expect("find.start");
        wait_find(ws.find_session().expect("session"));
        registry
            .dispatch(ws, "find.feed_to_listbox", json!(null))
            .expect("feed");
    }

    /// The fed (active) tab's window.
    fn fed_window(ws: &mut Workspace) -> WindowResult {
        let tab = ws.column(ws.active_side()).active().id();
        ws.query_list_window(tab, 0, 100).expect("window")
    }

    fn fed_window_names(ws: &mut Workspace) -> Vec<String> {
        fed_window(ws).rows.iter().map(|r| r.name.clone()).collect()
    }

    #[test]
    fn jump_navigates_active_pane_to_hit_parent_and_targets_file() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/elsewhere")
            .dir("/dir")
            .file("/dir/file.txt", 1)
            .file("/elsewhere/other.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/elsewhere", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({ "name": "file.txt", "root": "/" }),
            )
            .expect("find.start");
        wait_find(ws.find_session().expect("session"));

        registry
            .dispatch(&mut ws, "find.jump", json!({ "index": 0 }))
            .expect("find.jump");

        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/dir"),
            "jump must open the hit's parent"
        );
        assert_eq!(
            cursor_name(&ws).as_deref(),
            Some("file.txt"),
            "cursor must target the hit file when listed"
        );
    }

    #[test]
    fn feed_to_listbox_puts_the_active_tab_into_find_results_mode() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/here")
            .dir("/elsewhere")
            .file("/here/a.txt", 1)
            .file("/here/b.txt", 1)
            .file("/elsewhere/c.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/here", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({ "name": "*.txt", "root": "/" }),
            )
            .expect("find.start");
        wait_find(ws.find_session().expect("session"));

        registry
            .dispatch(&mut ws, "find.feed_to_listbox", json!(null))
            .expect("feed");

        // The fed pane serves the find hits flat — full paths, cursor on the
        // first hit — while the tab's real directory is untouched.
        let left_tab = ws.column(PaneSide::Left).active().id();
        let window = ws.query_list_window(left_tab, 0, 100).expect("window");
        let names: Vec<&str> = window.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["/elsewhere/c.txt", "/here/a.txt", "/here/b.txt"],
            "the fed pane must show EVERY hit flat, not same-directory ones"
        );
        assert_eq!(window.cursor_index, Some(0));
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/here"),
            "the tab's real path is unchanged by the overlay"
        );

        // The other pane still serves its directory listing.
        let right_tab = ws.column(PaneSide::Right).active().id();
        let right = ws
            .query_list_window(right_tab, 0, 100)
            .expect("right window");
        let right_names: Vec<&str> = right.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            right_names,
            vec!["elsewhere", "here"],
            "the unfed pane must keep its directory listing (dirs first, name asc)"
        );
    }

    #[test]
    fn list_window_query_reconciles_rescanned_active_and_background_tabs() {
        // Guards the epoch path a rescan no longer takes (2026-11-17 reconcile).
        crate::session::use_superseding_rescans_on_this_thread();
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .dir("/left")
                .file("/left/left-target.txt", 1)
                .dir("/right")
                .file("/right/right-target.txt", 1)
                .build(),
        );
        let left_script = vfs.watch_script(&vp("/left"));
        let right_script = vfs.watch_script(&vp("/right"));
        let clock = LocalTestClock::new();
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let mut ws =
            Workspace::new_with_clock(table, vp("/left"), vp("/right"), Arc::new(clock.clone()))
                .expect("workspace must open");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("default keymap");

        for (side, path, new_dir, script) in [
            (
                PaneSide::Left,
                vp("/left"),
                vp("/left/new-dir"),
                left_script,
            ),
            (
                PaneSide::Right,
                vp("/right"),
                vp("/right/new-dir"),
                right_script,
            ),
        ] {
            let (tab_id, stale_id, saved_name) = {
                let tab = ws.column_mut(side).active_mut();
                let initial = tab.file().expect("file fixture").query_window(0, u32::MAX);
                let saved_name = initial
                    .rows
                    .iter()
                    .find(|row| !row.is_parent)
                    .expect("fixture directory has one target")
                    .name
                    .clone();
                assert!(tab
                    .file_mut()
                    .expect("file fixture")
                    .set_cursor_to_basename(&saved_name));
                let stale_id = tab
                    .file()
                    .expect("file fixture")
                    .cursor()
                    .expect("cursor was placed");
                tab.file_mut()
                    .expect("file fixture")
                    .selection_mut()
                    .insert(stale_id);
                (tab.id(), stale_id, saved_name)
            };
            let cancelled = Arc::new(AtomicBool::new(false));
            ws.size_jobs.insert(
                tab_id,
                super::super::selection::SizeJobHandle::new(Arc::clone(&cancelled)),
            );

            vfs.mkdir(&new_dir).expect("add rescan entry");
            script.emit(quickthorn_vfs::WatchEvent {
                path,
                kind: quickthorn_vfs::WatchEventKind::Rescan,
            });
            std::thread::sleep(Duration::from_millis(100));
            clock.advance(Duration::from_millis(100));
            let deadline = Instant::now() + Duration::from_secs(5);
            while ws
                .column(side)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .enumeration_epoch()
                == 0
            {
                assert!(Instant::now() < deadline, "the rescan never landed");
                std::thread::yield_now();
            }

            let tab = ws.column(side).active();
            assert_ne!(
                tab.file()
                    .expect("file fixture")
                    .session()
                    .entry(stale_id)
                    .map(|row| row.name),
                Some(saved_name.clone()),
                "fixture must make the superseded id name a different entry"
            );
            let unreconciled = tab.file().expect("file fixture").query_window(0, u32::MAX);
            assert_eq!(
                unreconciled.cursor_index, None,
                "a reader other than ListWindow must stay blank on an epoch mismatch"
            );
            assert!(
                unreconciled.rows.iter().all(|row| !row.selected),
                "an unreconciled selection must decorate no rows"
            );

            let result = handle_query(
                Some(&mut ws),
                &registry,
                &keymap,
                Query::ListWindow {
                    tab: tab_id,
                    offset: 0,
                    len: u32::MAX,
                },
            )
            .expect("ListWindow query");
            let QueryResult::Window(window) = result else {
                panic!("ListWindow must return a window");
            };
            let rebound_index = window
                .rows
                .iter()
                .position(|row| row.name == saved_name)
                .expect("saved basename remains in the current enumeration")
                as u64;
            assert_eq!(
                window.cursor_index,
                Some(rebound_index),
                "the query must rebind the cursor to its recorded basename"
            );
            assert!(
                window.rows.iter().all(|row| !row.selected),
                "the query must clear selection decoration from the old enumeration"
            );
            assert_ne!(
                ws.column(side)
                    .active()
                    .file()
                    .expect("file fixture")
                    .cursor(),
                Some(stale_id),
                "the reconciled tab must not retain the superseded id"
            );
            assert!(
                !ws.size_jobs.contains_key(&tab_id),
                "the query must remove the rescanned tab's size job"
            );
            assert!(
                cancelled.load(Ordering::SeqCst),
                "dropping the size-job handle must signal cancellation"
            );
        }
    }

    #[test]
    fn list_window_query_reconciles_an_inactive_tab_within_a_tab_strip() {
        // Guards the epoch path a rescan no longer takes (2026-11-17 reconcile).
        crate::session::use_superseding_rescans_on_this_thread();
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .dir("/left")
                .file("/left/target.txt", 1)
                .dir("/right")
                .build(),
        );
        let script = vfs.watch_script(&vp("/left"));
        let clock = LocalTestClock::new();
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let mut ws =
            Workspace::new_with_clock(table, vp("/left"), vp("/right"), Arc::new(clock.clone()))
                .expect("workspace must open");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        ws.new_tab(PaneSide::Left)
            .expect("open an independent second tab session");
        wait_listing(
            ws.column(PaneSide::Left)
                .tab(1)
                .expect("second tab")
                .file()
                .expect("file fixture")
                .session(),
        );
        ws.set_active_tab(PaneSide::Left, 0)
            .expect("leave the second tab inactive");
        let (tab_id, stale_id, saved_name) = {
            let tab = ws
                .column_mut(PaneSide::Left)
                .tab_mut(1)
                .expect("inactive second tab");
            let initial = tab.file().expect("file fixture").query_window(0, u32::MAX);
            let saved_name = initial
                .rows
                .iter()
                .find(|row| !row.is_parent)
                .expect("fixture tab has one target")
                .name
                .clone();
            assert!(tab
                .file_mut()
                .expect("file fixture")
                .set_cursor_to_basename(&saved_name));
            let stale_id = tab
                .file()
                .expect("file fixture")
                .cursor()
                .expect("cursor was placed");
            tab.file_mut()
                .expect("file fixture")
                .selection_mut()
                .insert(stale_id);
            (tab.id(), stale_id, saved_name)
        };
        assert_ne!(
            ws.column(PaneSide::Left).active().id(),
            tab_id,
            "the queried tab must remain inactive inside its tab strip"
        );
        let cancelled = Arc::new(AtomicBool::new(false));
        ws.size_jobs.insert(
            tab_id,
            super::super::selection::SizeJobHandle::new(Arc::clone(&cancelled)),
        );

        vfs.mkdir(&vp("/left/new-dir"))
            .expect("add an entry ahead of the saved basename");
        script.emit(quickthorn_vfs::WatchEvent {
            path: vp("/left"),
            kind: quickthorn_vfs::WatchEventKind::Rescan,
        });
        std::thread::sleep(Duration::from_millis(100));
        clock.advance(Duration::from_millis(100));
        let deadline = Instant::now() + Duration::from_secs(5);
        while ws
            .column(PaneSide::Left)
            .tab(1)
            .expect("inactive second tab")
            .file()
            .expect("file fixture")
            .session()
            .enumeration_epoch()
            == 0
        {
            assert!(
                Instant::now() < deadline,
                "the inactive tab never rescanned"
            );
            std::thread::yield_now();
        }
        assert_ne!(
            ws.find_tab(tab_id)
                .expect("inactive tab by id")
                .file()
                .expect("file fixture")
                .session()
                .entry(stale_id)
                .map(|row| row.name),
            Some(saved_name.clone()),
            "fixture must make the inactive tab's stale id name a different entry"
        );

        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("default keymap");
        let result = handle_query(
            Some(&mut ws),
            &registry,
            &keymap,
            Query::ListWindow {
                tab: tab_id,
                offset: 0,
                len: u32::MAX,
            },
        )
        .expect("ListWindow query for inactive tab");
        let QueryResult::Window(window) = result else {
            panic!("ListWindow must return a window");
        };
        let rebound_index = window
            .rows
            .iter()
            .position(|row| row.name == saved_name)
            .expect("saved basename remains in the inactive tab's enumeration")
            as u64;
        assert_eq!(
            window.cursor_index,
            Some(rebound_index),
            "the inactive tab's cursor must rebind to its recorded basename"
        );
        assert!(
            window.rows.iter().all(|row| !row.selected),
            "the inactive tab's old selection must decorate no rows"
        );
        assert_ne!(
            ws.find_tab(tab_id)
                .expect("inactive tab by id")
                .file()
                .expect("file fixture")
                .cursor(),
            Some(stale_id),
            "the inactive tab must not retain its superseded id"
        );
        assert!(
            !ws.size_jobs.contains_key(&tab_id),
            "the inactive tab's size job must be removed"
        );
        assert!(
            cancelled.load(Ordering::SeqCst),
            "removing the inactive tab's size job must signal cancellation"
        );
        assert_ne!(
            ws.column(PaneSide::Left).active().id(),
            tab_id,
            "querying a tab must not activate it"
        );
    }

    /// The fed overlay must not notice a `Rescan` of the listing underneath:
    /// the find window keeps serving hits, and `chosen_paths` still resolves
    /// the cursor hit's full path — no `EntryId` machinery is involved in
    /// find-results mode, so the enumeration-epoch reconciliation that
    /// directory selections depend on simply does not apply here.
    #[test]
    fn feed_to_listbox_is_unaffected_by_a_rescan_of_the_underlying_listing() {
        // Guards the epoch path a rescan no longer takes (2026-11-17 reconcile).
        crate::session::use_superseding_rescans_on_this_thread();
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .dir("/here")
                .file("/here/a.txt", 1)
                .file("/here/b.txt", 1)
                .build(),
        );
        let script = vfs.watch_script(&vp("/here"));
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync>,
        );
        let mut ws = Workspace::new(table, vp("/here"), vp("/")).expect("workspace must open");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({ "name": "*.txt", "root": "/here" }),
            )
            .expect("find.start");
        wait_find(ws.find_session().expect("session"));
        registry
            .dispatch(&mut ws, "find.feed_to_listbox", json!(null))
            .expect("feed");

        // Land a rescan on the listing underneath the overlay.
        vfs.mkdir(&vp("/here/sub")).expect("mkdir must succeed");
        script.emit(quickthorn_vfs::WatchEvent {
            path: vp("/here"),
            kind: quickthorn_vfs::WatchEventKind::Rescan,
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        while ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .enumeration_epoch()
            == 0
        {
            assert!(Instant::now() < deadline, "the rescan never landed");
            std::thread::yield_now();
        }

        let left_tab = ws.column(PaneSide::Left).active().id();
        let window = ws.query_list_window(left_tab, 0, 100).expect("window");
        let names: Vec<&str> = window.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["/here/a.txt", "/here/b.txt"],
            "the fed window must keep serving find hits across the rescan"
        );
        assert_eq!(
            ws.chosen_paths()
                .expect("the cursor hit must be actionable"),
            vec![vp("/here/a.txt")],
            "chosen_paths in find mode is the cursor hit's full path"
        );
    }

    /// The `find.jump` half of the same false-refusal class, with the window
    /// held open deterministically rather than argued about.
    ///
    /// `jump_find` navigates and then spins up to five seconds waiting for
    /// the new listing to yield the hit's name. A `Rescan` landing inside
    /// that wait (routine — `session.rs` escalates a `NotFound` stat race
    /// into one) moves the session's epoch while the tab's cached epoch
    /// stays where `apply_navigation` left it. Setting the cursor without
    /// reconciling then records a CURRENT id under a STALE epoch, and every
    /// epoch-checked reader refuses a cursor the user can see.
    ///
    /// The gate makes it deterministic: the destination's first enumeration
    /// is parked, so the loop cannot finish early; the rescan is emitted only
    /// once that parking is observed; and the rescan's own `list` runs
    /// unparked, which is what lands the table and lets the loop proceed.
    /// The epoch assertion below proves the window was actually exercised
    /// rather than skipped.
    #[test]
    fn find_jump_leaves_the_cursor_usable_when_a_rescan_lands_during_its_wait() {
        // Guards the epoch path a rescan no longer takes (2026-11-17 reconcile).
        crate::session::use_superseding_rescans_on_this_thread();
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .dir("/start")
                .dir("/nest")
                .file("/nest/target.txt", 1)
                .build(),
        );
        let gate = Arc::new(ListGate::default());
        let provider = Arc::new(GatedVfs {
            inner: Arc::clone(&vfs),
            gate: Arc::clone(&gate),
            gated: vp("/nest"),
        });
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            provider as Arc<dyn VfsProvider + Send + Sync>,
        );
        let mut ws = Workspace::new(table, vp("/start"), vp("/")).expect("workspace must open");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({ "name": "target.txt", "root": "/" }),
            )
            .expect("find.start");
        wait_find(ws.find_session().expect("session"));

        // Arm only now: the find walk itself lists `/nest`, and parking that
        // would stall the search instead of the jump.
        gate.arm();
        let emitter_vfs = Arc::clone(&vfs);
        let emitter_gate = Arc::clone(&gate);
        let emitter = std::thread::spawn(move || {
            // The jump's destination enumeration is parked — now land a
            // rescan on that same session, inside the jump's wait loop.
            emitter_gate.wait_until_parked();
            emitter_vfs
                .watch_script(&vp("/nest"))
                .emit(quickthorn_vfs::WatchEvent {
                    path: vp("/nest"),
                    kind: quickthorn_vfs::WatchEventKind::Rescan,
                });
        });

        registry
            .dispatch(&mut ws, "find.jump", json!({ "index": 0 }))
            .expect("find.jump");

        emitter.join().expect("emitter thread");
        gate.release();

        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/nest"),
            "the jump must have navigated to the hit's parent"
        );
        assert!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .enumeration_epoch()
                > 0,
            "the rescan must have landed DURING the jump's wait — without \
             that this test proves nothing about the window"
        );
        assert_eq!(
            ws.chosen_paths()
                .expect("the cursor the jump landed must be actionable"),
            vec![vp("/nest/target.txt")],
            "a cursor set during the jump's wait must be recorded against the \
             enumeration it was resolved from — otherwise a file command \
             refuses a cursor the user can see"
        );
    }

    #[test]
    fn cancel_and_jump_without_session_are_typed_errors() {
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        let err = registry
            .dispatch(&mut ws, "find.cancel", json!(null))
            .expect_err("no session");
        assert!(matches!(err, CoreError::NoFindSession));

        let err = registry
            .dispatch(&mut ws, "find.jump", json!({}))
            .expect_err("no session");
        assert!(matches!(err, CoreError::NoFindSession));

        let err = registry
            .dispatch(&mut ws, "find.feed_to_listbox", json!(null))
            .expect_err("feed without a session");
        assert!(matches!(err, CoreError::NoFindSession));
    }

    /// Esc / `find.cancel` must drop the session so a fresh `Query::Find`
    /// (and a second cancel) see `NoFindSession` — matching the desktop
    /// Esc-cancel path vs Close-without-cancel resume. Stopping the worker
    /// alone while leaving `find_session: Some` made the autorun's
    /// NoFindSession assertion unreachable.
    #[test]
    fn cancel_clears_the_session_so_query_find_is_refused() {
        let vfs = FakeVfs::builder().dir("/").file("/hit.txt", 1).build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "find.start", json!({ "name": "hit.txt" }))
            .expect("find.start");
        wait_find(ws.find_session().expect("session after start"));

        registry
            .dispatch(&mut ws, "find.cancel", json!(null))
            .expect("find.cancel");
        assert!(
            ws.find_session().is_none(),
            "cancel must drop the session, not only stop the worker"
        );

        let err = registry
            .dispatch(&mut ws, "find.cancel", json!(null))
            .expect_err("second cancel");
        assert!(matches!(err, CoreError::NoFindSession));
    }

    #[test]
    fn invalid_regex_start_fails_and_keeps_the_prior_session() {
        let vfs = FakeVfs::builder().dir("/").file("/hit.txt", 1).build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "find.start", json!({ "name": "hit.txt" }))
            .expect("find.start");
        wait_find(ws.find_session().expect("session"));

        let err = registry
            .dispatch(&mut ws, "find.start", json!({ "name": "[", "regex": true }))
            .expect_err("invalid regex must fail find.start");
        assert!(
            matches!(err, CoreError::InvalidNameRegex { .. }),
            "expected InvalidNameRegex, got {err:?}"
        );

        let window = ws
            .query_find_window(0, 10)
            .expect("the rejected start must not have dropped the prior session");
        assert_eq!(
            window
                .rows
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            vec!["/hit.txt"],
            "prior session hits must remain queryable"
        );
    }

    /// `find.stop` freezes the walk but keeps the session (Close-without-
    /// cancel semantics); `find.cancel` still drops it (Esc semantics).
    #[test]
    fn stop_keeps_hits_queryable_while_cancel_drops_the_session() {
        let vfs = FakeVfs::builder().dir("/").file("/hit.txt", 1).build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "find.start", json!({ "name": "hit.txt" }))
            .expect("find.start");
        wait_find(ws.find_session().expect("session"));

        registry
            .dispatch(&mut ws, "find.stop", json!(null))
            .expect("find.stop");
        let window = ws
            .query_find_window(0, 10)
            .expect("stop must keep the session queryable");
        assert_eq!(window.total, 1);
        assert!(window.complete, "stopped walk must settle as complete");

        registry
            .dispatch(&mut ws, "find.cancel", json!(null))
            .expect("find.cancel");
        assert!(
            ws.find_session().is_none(),
            "cancel must still drop the session"
        );
    }

    #[test]
    fn stop_without_session_is_a_typed_error() {
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        let err = registry
            .dispatch(&mut ws, "find.stop", json!(null))
            .expect_err("no session");
        assert!(matches!(err, CoreError::NoFindSession));
    }

    #[test]
    fn power_search_args_reach_the_walk_via_dispatch() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/sub")
            .file("/Top.txt", 1)
            .file("/top.log", 1)
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({ "name": "top", "match_case": true, "target": "files" }),
            )
            .expect("find.start");
        wait_find(ws.find_session().expect("session"));

        let window = ws.query_find_window(0, 100).expect("window");
        let paths: Vec<String> = window.rows.into_iter().map(|r| r.name).collect();
        assert_eq!(
            paths,
            vec!["/top.log".to_owned()],
            "match_case + target=files must leave only the lowercase file"
        );
    }

    #[test]
    fn modified_within_days_excludes_entries_without_mtime() {
        // FakeVfs reports no mtimes; any date filter (here derived from
        // `modified_within_days`) must exclude every entry.
        let vfs = FakeVfs::builder().dir("/").file("/hit.txt", 1).build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({ "name": "hit.txt", "modified_within_days": 1 }),
            )
            .expect("find.start");
        wait_find(ws.find_session().expect("session"));

        let window = ws.query_find_window(0, 10).expect("window");
        assert_eq!(
            window.total, 0,
            "entries with no mtime must be excluded once a date filter is set"
        );
    }

    #[test]
    fn find_start_defaults_root_to_active_pane_path() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/scope")
            .file("/scope/in.txt", 1)
            .file("/out.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/scope", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "find.start", json!({ "name": "*.txt" }))
            .expect("find.start");
        wait_find(ws.find_session().expect("session"));

        let paths: Vec<String> = ws
            .query_find_window(0, 100)
            .expect("window")
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(paths, vec!["/scope/in.txt".to_owned()]);
    }

    #[test]
    fn cursor_commands_move_within_find_hits_and_clamp() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file("/a.txt", 1)
            .file("/b.txt", 1)
            .file("/c.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");
        start_and_feed(&mut ws, &registry, "*.txt", "/");

        assert_eq!(fed_window(&mut ws).cursor_index, Some(0));

        registry
            .dispatch(&mut ws, "cursor.down", json!(null))
            .expect("down");
        registry
            .dispatch(&mut ws, "cursor.down", json!(null))
            .expect("down");
        assert_eq!(fed_window(&mut ws).cursor_index, Some(2));
        assert_eq!(
            ws.chosen_paths()
                .expect("the cursor hit must be actionable"),
            vec![vp("/c.txt")],
            "chosen_paths in find mode is the cursor hit's full path"
        );

        // Down at the last hit clamps; it does not wrap.
        registry
            .dispatch(&mut ws, "cursor.down", json!(null))
            .expect("down at the last hit");
        assert_eq!(fed_window(&mut ws).cursor_index, Some(2));

        registry
            .dispatch(&mut ws, "cursor.up", json!(null))
            .expect("up");
        assert_eq!(fed_window(&mut ws).cursor_index, Some(1));

        registry
            .dispatch(&mut ws, "cursor.first", json!(null))
            .expect("first");
        assert_eq!(fed_window(&mut ws).cursor_index, Some(0));
        registry
            .dispatch(&mut ws, "cursor.last", json!(null))
            .expect("last");
        assert_eq!(fed_window(&mut ws).cursor_index, Some(2));
        registry
            .dispatch(&mut ws, "cursor.page_up", json!({ "rows": 10 }))
            .expect("page up clamps at the first hit");
        assert_eq!(fed_window(&mut ws).cursor_index, Some(0));
        registry
            .dispatch(&mut ws, "cursor.page_down", json!({ "rows": 10 }))
            .expect("page down clamps at the last hit");
        assert_eq!(fed_window(&mut ws).cursor_index, Some(2));

        assert_eq!(
            ws.find_cursor(),
            2,
            "the workspace find cursor must track the visible one (find.jump default)"
        );
    }

    /// Click-to-set is index-based (`cursor.to`), so it works in
    /// find-results mode — with the same reject-not-clamp rule.
    #[test]
    fn cursor_to_lands_the_find_cursor_and_rejects_out_of_range() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file("/a.txt", 1)
            .file("/b.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");
        start_and_feed(&mut ws, &registry, "*.txt", "/");

        registry
            .dispatch(&mut ws, "cursor.to", json!({ "index": 1 }))
            .expect("cursor.to within range");
        assert_eq!(fed_window(&mut ws).cursor_index, Some(1));

        let err = registry
            .dispatch(&mut ws, "cursor.to", json!({ "index": 5 }))
            .expect_err("index 5 is out of range for a 2-hit view");
        assert!(matches!(
            err,
            CoreError::CursorIndexOutOfRange { index: 5, total: 2 }
        ));
        assert_eq!(
            fed_window(&mut ws).cursor_index,
            Some(1),
            "a rejected cursor.to must leave the find cursor where it was"
        );
    }

    #[test]
    fn enter_on_a_directory_hit_navigates_into_it_and_exits_find_mode() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/target")
            .file("/target/x.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/work", "/");
        let registry = build_registry().expect("registry");
        start_and_feed(&mut ws, &registry, "target", "/");

        registry
            .dispatch(&mut ws, "nav.enter", json!(null))
            .expect("enter");

        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/target")
        );
        assert!(
            ws.column(PaneSide::Left).active().find_view().is_none(),
            "navigation must exit find-results mode"
        );
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        assert_eq!(
            fed_window(&mut ws)
                .rows
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            vec!["..", "x.txt"],
            "the pane must show the entered directory afterwards"
        );
    }

    #[test]
    fn enter_on_a_file_hit_lands_like_find_jump() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/nest")
            .file("/nest/target.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/work", "/");
        let registry = build_registry().expect("registry");
        start_and_feed(&mut ws, &registry, "target.txt", "/");

        registry
            .dispatch(&mut ws, "nav.enter", json!(null))
            .expect("enter");

        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/nest"),
            "a file hit must land in its parent directory"
        );
        assert!(
            ws.column(PaneSide::Left).active().find_view().is_none(),
            "the jump landing exits find-results mode"
        );
        assert_eq!(
            cursor_name(&ws).as_deref(),
            Some("target.txt"),
            "the cursor must land on the hit file"
        );
    }

    #[test]
    fn nav_parent_exits_find_mode_back_to_a_real_directory() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/a")
            .dir("/a/b")
            .file("/a/b/hit.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a/b", "/");
        let registry = build_registry().expect("registry");
        start_and_feed(&mut ws, &registry, "hit.txt", "/a");

        registry
            .dispatch(&mut ws, "nav.parent", json!(null))
            .expect("nav.parent");

        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/a")
        );
        assert!(
            ws.column(PaneSide::Left).active().find_view().is_none(),
            "nav.parent must exit find-results mode"
        );
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        assert_eq!(
            fed_window(&mut ws)
                .rows
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            vec!["..", "b"],
            "the pane must show the parent directory's real listing"
        );
    }

    #[test]
    fn list_window_after_find_cancel_falls_back_to_the_directory_listing() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/here")
            .file("/here/a.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/here", "/");
        let registry = build_registry().expect("registry");
        start_and_feed(&mut ws, &registry, "*.txt", "/here");
        assert_eq!(fed_window_names(&mut ws), vec!["/here/a.txt".to_owned()]);

        registry
            .dispatch(&mut ws, "find.cancel", json!(null))
            .expect("find.cancel");

        let window = fed_window(&mut ws);
        assert_eq!(
            window
                .rows
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            vec!["..", "a.txt"],
            "with the session gone the pane must fall back to its directory"
        );
        assert!(
            ws.column(PaneSide::Left).active().find_view().is_none(),
            "the fallback must clear the stale overlay"
        );
    }

    /// Task 2.2, consumer inventory: `chosen_paths` — the source list
    /// `file.copy` / `file.move` / `file.trash` / `file.delete_permanent` /
    /// `file.pack` / multi-rename submit — is the hit while fed and the
    /// restored directory selection after `find.close_results`.
    #[test]
    fn close_results_hands_file_operations_the_directory_selection() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/here")
            .file("/here/a.txt", 1)
            .file("/here/b.txt", 1)
            .dir("/there")
            .file("/there/hit.log", 1)
            .build();
        let mut ws = workspace(vfs, "/here", "/");
        let registry = build_registry().expect("registry");
        registry
            .dispatch(&mut ws, "select.pattern", json!({ "pattern": "b.*" }))
            .expect("select.pattern");
        let selected = ws.chosen_paths().expect("directory selection");
        assert_eq!(selected, vec![vp("/here/b.txt")], "fixture selection");
        start_and_feed(&mut ws, &registry, "*.log", "/there");
        assert_eq!(
            ws.chosen_paths().expect("fed chosen set"),
            vec![vp("/there/hit.log")],
            "fixture: while fed, file operations target the hit"
        );

        registry
            .dispatch(&mut ws, "find.close_results", json!(null))
            .expect("find.close_results");

        assert_eq!(
            ws.chosen_paths().expect("restored chosen set"),
            selected,
            "file operations must target the restored selection, not the hit"
        );
    }

    /// find-files "Stale overlay without a live session closes": a marker
    /// that outlived its search is cleared by `find.close_results` itself —
    /// no live search required, no `NoFindSession` refusal, and no reliance
    /// on a `ListWindow` poll to clean up after it. The session is dropped
    /// directly here (not via `find.cancel`, which now clears fed views
    /// itself) so the marker really is still in place when the close runs.
    #[test]
    fn close_results_clears_a_stale_marker_without_a_session() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/here")
            .file("/here/a.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/here", "/");
        let registry = build_registry().expect("registry");
        start_and_feed(&mut ws, &registry, "*.txt", "/here");
        ws.find_session.take().expect("live session").cancel();
        assert!(
            ws.column(PaneSide::Left).active().find_view().is_some(),
            "fixture: the marker outlives the session"
        );

        registry
            .dispatch(&mut ws, "find.close_results", json!(null))
            .expect("a stale overlay must close without a live search");

        assert!(
            ws.column(PaneSide::Left).active().find_view().is_none(),
            "find.close_results must clear the stale marker"
        );
    }

    /// UX-10: sort and selection act on the fed results, never on the
    /// listing underneath; the quick filter stays off in a fed pane.
    #[test]
    fn sort_and_selection_act_on_the_results_not_the_listing_underneath() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/here")
            .file("/here/bbb.txt", 3)
            .file("/here/aaa.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/here", "/");
        let registry = build_registry().expect("registry");
        start_and_feed(&mut ws, &registry, "*.txt", "/here");

        registry
            .dispatch(
                &mut ws,
                "view.sort",
                json!({ "key": "Size", "direction": "Desc" }),
            )
            .expect("view.sort");
        registry
            .dispatch(&mut ws, "nav.quick_filter", json!({ "pattern": "zzz" }))
            .expect("nav.quick_filter");
        registry
            .dispatch(&mut ws, "select.all", json!(null))
            .expect("select.all");

        let window = fed_window(&mut ws);
        assert_eq!(
            window
                .rows
                .iter()
                .map(|r| r.name.clone())
                .collect::<Vec<_>>(),
            vec!["/here/bbb.txt".to_owned(), "/here/aaa.txt".to_owned()],
            "the fed results sort by size, largest first, and are not filtered"
        );
        assert!(
            window.rows.iter().all(|r| r.selected),
            "select.all marks every fed row"
        );

        // Drop the session: the fallback listing must be exactly what the
        // tab had before the feed: name-ascending, unfiltered, unselected.
        registry
            .dispatch(&mut ws, "find.cancel", json!(null))
            .expect("find.cancel");
        assert_eq!(
            fed_window_names(&mut ws),
            vec!["..".to_owned(), "aaa.txt".to_owned(), "bbb.txt".to_owned()],
            "the underlying listing must keep its own sort state"
        );
        assert!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .selection()
                .is_empty(),
            "selection commands in find mode must not tick the listing underneath"
        );
    }

    /// Fixture for the UX-10 tests: hits in two folders, fed into the left
    /// pane.
    fn fed_two_folders(registry: &crate::command::Registry<Workspace>) -> Workspace {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/a")
            .dir("/b")
            .dir("/out")
            .file("/a/one.txt", 10)
            .file("/b/two.txt", 20)
            .file("/b/three.txt", 30)
            .build();
        let mut ws = workspace(vfs, "/a", "/out");
        start_and_feed(&mut ws, registry, "*.txt", "/");
        ws
    }

    fn fed_selected_names(ws: &mut Workspace) -> Vec<String> {
        fed_window(ws)
            .rows
            .into_iter()
            .filter(|r| r.selected)
            .map(|r| r.name)
            .collect()
    }

    /// UX-10: Insert marks the hit under the cursor and moves down; the
    /// chosen set is then every marked hit, from both folders, as full
    /// paths; the summary counts them; `select.clear` drops them.
    #[test]
    fn fed_marks_choose_hits_from_several_folders() {
        let registry = build_registry().expect("registry");
        let mut ws = fed_two_folders(&registry);
        let rows = fed_window_names(&mut ws);
        assert_eq!(rows.len(), 3, "fixture: three hits");

        registry
            .dispatch(&mut ws, "select.toggle", json!(null))
            .expect("Insert");
        assert_eq!(
            fed_window(&mut ws).cursor_index,
            Some(1),
            "Insert moves down"
        );
        registry
            .dispatch(&mut ws, "cursor.last", json!(null))
            .expect("End");
        registry
            .dispatch(&mut ws, "select.toggle_size", json!(null))
            .expect("Space");
        assert_eq!(fed_window(&mut ws).cursor_index, Some(2), "Space stays");

        let marked = fed_selected_names(&mut ws);
        assert_eq!(marked, vec![rows[0].clone(), rows[2].clone()]);
        let chosen: Vec<String> = ws
            .chosen_paths()
            .expect("marked hits are chosen")
            .iter()
            .map(VPath::display)
            .collect();
        assert_eq!(chosen, marked, "file operations take the marked hits");

        let tab = ws.column(PaneSide::Left).active().id();
        let summary = ws.selection_summary(tab).expect("summary");
        assert_eq!(summary.selected_count, 2);
        assert_eq!(summary.unknown_size_count, 0);

        registry
            .dispatch(&mut ws, "select.clear", json!(null))
            .expect("clear");
        assert!(fed_selected_names(&mut ws).is_empty());
        assert_eq!(
            ws.chosen_paths().expect("cursor hit"),
            vec![vp(&rows[2])],
            "with no marks the cursor hit is chosen"
        );
    }

    /// UX-10: pattern marks, invert, and a re-sort that keeps every mark on
    /// its hit and the cursor on the hit it was on.
    #[test]
    fn fed_pattern_marks_survive_a_resort() {
        let registry = build_registry().expect("registry");
        let mut ws = fed_two_folders(&registry);
        registry
            .dispatch(&mut ws, "select.pattern", json!({ "pattern": "t*" }))
            .expect("Num +");
        let mut marked = fed_selected_names(&mut ws);
        marked.sort();
        assert_eq!(
            marked,
            vec!["/b/three.txt".to_owned(), "/b/two.txt".to_owned()]
        );

        registry
            .dispatch(&mut ws, "select.invert", json!(null))
            .expect("Num *");
        assert_eq!(fed_selected_names(&mut ws), vec!["/a/one.txt".to_owned()]);
        registry
            .dispatch(
                &mut ws,
                "select.pattern_deselect",
                json!({ "pattern": "*" }),
            )
            .expect("Num -");
        assert!(fed_selected_names(&mut ws).is_empty());

        // Mark /b/two.txt with the cursor on it, then sort by size
        // descending: the mark and the cursor follow the hit.
        let two = fed_window_names(&mut ws)
            .iter()
            .position(|name| name == "/b/two.txt")
            .expect("two.txt row");
        registry
            .dispatch(&mut ws, "select.toggle_at", json!({ "index": two }))
            .expect("toggle_at");
        let generation = fed_window(&mut ws).generation;
        registry
            .dispatch(
                &mut ws,
                "view.sort",
                json!({ "key": "Size", "direction": "Desc" }),
            )
            .expect("sort");
        let window = fed_window(&mut ws);
        assert!(
            window.generation > generation,
            "a re-sort moves the generation on"
        );
        let names: Vec<String> = window.rows.iter().map(|r| r.name.clone()).collect();
        assert_eq!(names, vec!["/b/three.txt", "/b/two.txt", "/a/one.txt"]);
        assert_eq!(window.cursor_index, Some(1), "the cursor follows its hit");
        assert_eq!(fed_selected_names(&mut ws), vec!["/b/two.txt".to_owned()]);

        // The same key again reverses (a second header click).
        registry
            .dispatch(&mut ws, "view.sort", json!({ "key": "Size" }))
            .expect("sort toggle");
        assert_eq!(
            fed_window_names(&mut ws),
            vec!["/a/one.txt", "/b/two.txt", "/b/three.txt"]
        );
        let tab = ws.column(PaneSide::Left).active().id();
        let chrome = ws.pane_chrome(tab).expect("chrome");
        assert_eq!(chrome.sort_key, quickthorn_api::SortKey::Size);
        assert!(chrome.find_results.expect("fed").sorted);
    }

    /// UX-10: a chosen-scope capture over fed marks resolves every marked
    /// hit and goes stale once the marks change.
    #[test]
    fn fed_chosen_scope_covers_the_marks_and_refuses_after_they_change() {
        let registry = build_registry().expect("registry");
        let mut ws = fed_two_folders(&registry);
        registry
            .dispatch(&mut ws, "select.all", json!(null))
            .expect("select.all");
        let capture = ws.capture_chosen_scope().expect("capture");
        assert_eq!(
            ws.chosen_paths_captured(Some(&capture))
                .expect("resolves")
                .len(),
            3
        );
        registry
            .dispatch(&mut ws, "select.toggle", json!(null))
            .expect("unmark one");
        assert!(matches!(
            ws.chosen_paths_captured(Some(&capture)),
            Err(CoreError::ContextScopeStale)
        ));
    }

    /// Session capture is runtime-state only for the overlay: a fed tab is
    /// persisted as its underlying DIRECTORY (real path, the listing's own
    /// cursor), never as find results.
    #[test]
    fn session_capture_persists_a_fed_tab_as_its_underlying_directory() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/here")
            .file("/here/a.txt", 1)
            .file("/here/b.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/here", "/");
        let registry = build_registry().expect("registry");

        // Place the underlying listing cursor BEFORE feeding.
        registry
            .dispatch(&mut ws, "cursor.down", json!(null))
            .expect("down");
        registry
            .dispatch(&mut ws, "cursor.down", json!(null))
            .expect("down");
        registry
            .dispatch(&mut ws, "cursor.down", json!(null))
            .expect("down");
        assert_eq!(cursor_name(&ws).as_deref(), Some("b.txt"));

        start_and_feed(&mut ws, &registry, "*.txt", "/here");

        let snapshot = ws.session_snapshot();
        let tab = &snapshot.left.tabs[snapshot.left.active_tab];
        assert_eq!(
            tab.route.file_path().expect("file fixture"),
            "/here",
            "a fed tab must persist as its real directory"
        );
        assert_eq!(
            tab.cursor_name.as_deref(),
            Some("b.txt"),
            "the persisted cursor is the underlying listing's, not a find hit"
        );
    }

    #[test]
    fn find_start_emits_find_updated_event_on_completion() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/here")
            .file("/here/match.txt", 1)
            .file("/here/other.log", 1)
            .build();
        let mut ws = workspace(vfs, "/here", "/");
        let events = ws.subscribe();
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({ "name": "*.txt", "root": "/here" }),
            )
            .expect("find.start");
        let session_id = ws.find_session().expect("session").source_id();
        wait_find(ws.find_session().expect("session"));
        let expected_gen = ws.find_session().expect("session").generation();

        let matched = crate::workspace::events::test_support::poll_for_tagged_event(
            &events,
            Duration::from_secs(2),
            Duration::from_millis(5),
            |event| {
                matches!(
                    event,
                    crate::TaggedEvent::FindUpdated { session, generation }
                        if *session == session_id && *generation == expected_gen
                )
            },
        );
        assert!(
            matched.is_some(),
            "settled find session must emit TaggedEvent::FindUpdated with final generation"
        );
    }
}
