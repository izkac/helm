use std::num::NonZeroU16;
use std::time::{SystemTime, UNIX_EPOCH};

use quickthorn_api::{
    ApiError, ApiErrorKind, EnumerationPhase, FindCriteriaDraft, FindIndexAvailability,
    FindIndexBackend, FindIndexFallbackReason, FindIndexFreshness, FindIndexMode, FindIndexProbe,
    FindIndexUnavailableReason, FindModified, FindOutcome, FindQueryInfo, FindResultSort,
    FindResultsPage, FindRoot, FindScope, FindSource, FindStatus,
};
use ratatui::{style::Style, text::Line};

/// Where typing goes. `Filter` (after `Results`) edits the refinement text
/// of a live search; the other text fields are `find.start` drafts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SearchFocus {
    Name,
    Content,
    Root,
    Results,
    Filter,
    Method,
}

impl SearchFocus {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Name => Self::Content,
            Self::Content => Self::Root,
            Self::Root => Self::Results,
            Self::Results => Self::Filter,
            Self::Filter => Self::Method,
            Self::Method => Self::Name,
        }
    }

    pub(crate) fn previous(self) -> Self {
        match self {
            Self::Name => Self::Method,
            Self::Method => Self::Filter,
            Self::Content => Self::Name,
            Self::Root => Self::Content,
            Self::Results => Self::Root,
            Self::Filter => Self::Results,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SearchDrafts {
    pub(crate) name: String,
    pub(crate) content: String,
    pub(crate) root: String,
    /// Refinement text sent with `find.refine` (not a `find.start` field).
    pub(crate) filter: String,
}

impl SearchDrafts {
    pub(crate) fn push(&mut self, focus: SearchFocus, character: char) {
        if let Some(field) = self.field_mut(focus) {
            field.push(character);
        }
    }

    pub(crate) fn backspace(&mut self, focus: SearchFocus) {
        if let Some(field) = self.field_mut(focus) {
            field.pop();
        }
    }

    fn field_mut(&mut self, focus: SearchFocus) -> Option<&mut String> {
        match focus {
            SearchFocus::Name => Some(&mut self.name),
            SearchFocus::Content => Some(&mut self.content),
            SearchFocus::Root => Some(&mut self.root),
            SearchFocus::Filter => Some(&mut self.filter),
            SearchFocus::Results | SearchFocus::Method => None,
        }
    }
}

pub(crate) fn search_method_label(mode: FindIndexMode) -> &'static str {
    match mode {
        FindIndexMode::Off => "Folders",
        FindIndexMode::Auto => "Index when possible",
        FindIndexMode::Require => "Index only",
    }
}

fn backend_label(backend: Option<FindIndexBackend>) -> &'static str {
    match backend {
        Some(FindIndexBackend::Everything) => "Everything",
        Some(FindIndexBackend::Spotlight) => "Spotlight",
        Some(FindIndexBackend::Plocate | FindIndexBackend::Mlocate) => "locate",
        None => "System index",
    }
}

fn freshness_label(freshness: &FindIndexFreshness) -> String {
    match *freshness {
        FindIndexFreshness::Live => "live".into(),
        FindIndexFreshness::AsOf { unix_ms } => {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let minutes = (now.as_millis() as i128 - i128::from(unix_ms)).max(0) / 60_000;
            match minutes {
                0 => "updated just now".into(),
                1..=59 => format!("updated {minutes} min ago"),
                _ => format!("updated {} h ago", minutes / 60),
            }
        }
    }
}

pub(crate) fn index_availability_label(probe: &FindIndexProbe) -> String {
    let backend = backend_label(probe.backend);
    match &probe.availability {
        FindIndexAvailability::Available { freshness, .. } => {
            format!("{backend} available · {}", freshness_label(freshness))
        }
        FindIndexAvailability::Unavailable { reason, fix } => {
            use FindIndexUnavailableReason::*;
            let problem = match reason {
                NoBackend => "This platform has no system index".into(),
                NotInstalled => format!("{backend} is not installed"),
                NotRunning => format!("{backend} is not running"),
                DatabaseMissing => format!("The {backend} database is missing"),
                DatabaseUnreadable => format!("The {backend} database cannot be read"),
                IpcRefused => format!("Could not connect to {backend}"),
                UnsupportedVersion => format!("This version of {backend} is unsupported"),
                Timeout => format!("{backend} did not respond in time"),
            };
            format!("{problem}. {fix}")
        }
    }
}

fn fallback_label(reason: FindIndexFallbackReason) -> &'static str {
    use FindIndexFallbackReason::*;
    match reason {
        SettingOff => "Folder search selected",
        NoBackend => "This platform has no system index",
        BackendUnavailable => "The system index was unavailable",
        RootNotLocal => "The folder is not local",
        RootNotCovered => "The index does not cover this folder",
        CoverageUnknown => "Index coverage could not be checked",
        CriteriaNotSupported => "The index cannot answer these criteria",
        ProbeTimeout => "The system index did not respond in time",
        IndexQueryFailed => "The system index could not finish the search",
        IndexLimitReached => "The index candidate limit was reached",
    }
}

pub(crate) fn index_refusal_label(error: &ApiError) -> Option<String> {
    let ApiErrorKind::IndexUnavailable { reason, .. } = error.kind else {
        return None;
    };
    Some(format!(
        "{}. Choose Folders or check index availability.",
        fallback_label(reason)
    ))
}

pub(crate) fn has_index_results(status: &FindStatus) -> bool {
    status
        .coverage
        .roots
        .iter()
        .any(|root| matches!(root.source, FindSource::Index { .. }))
}

/// Reuse the resolved folders and submitted criteria. The current draft and pane
/// selection may have changed since core accepted this search.
pub(crate) fn folder_retry_criteria(query: &FindQueryInfo) -> Option<FindCriteriaDraft> {
    if query.name.truncated
        || query.content.as_ref().is_some_and(|text| text.truncated)
        || query.roots.is_empty()
        || query.roots.iter().any(|root| root.path.truncated)
    {
        return None;
    }
    Some(FindCriteriaDraft {
        skip_git_ignored: query.skip_git_ignored,
        scope: FindScope::Custom,
        roots: query
            .roots
            .iter()
            .map(|root| FindRoot {
                path: root.path.text.clone(),
                remote: root.remote.clone(),
            })
            .collect(),
        name: query.name.text.clone(),
        name_mode: query.name_mode,
        name_target: query.name_target,
        name_match_case: query.name_match_case,
        content: query.content.as_ref().map(|text| text.text.clone()),
        content_mode: query.content_mode,
        content_match_case: query.content_match_case,
        content_whole_word: query.content_whole_word,
        target: query.target,
        index: Some(FindIndexMode::Off),
        extension_groups: query.extension_groups.clone(),
        size_min: query.size_min,
        size_max: query.size_max,
        modified: query.modified.clone().or_else(|| {
            query
                .modified_within_days
                .map(|amount| FindModified::Within {
                    amount,
                    unit: quickthorn_api::FindAgeUnit::Days,
                })
        }),
        hidden: query.hidden,
        max_depth: query.max_depth,
        exclude_files: query.exclude_files.clone(),
        exclude_folders: query.exclude_folders.clone(),
        search_archives: query.search_archives,
        max_archive_depth: query.max_archive_depth,
    })
}

pub(crate) fn can_retry_as_folders(status: &FindStatus) -> bool {
    status.complete && has_index_results(status)
}

/// The next sort key `s` selects in the result list. Only picks the key to
/// send with `find.refine`; core does the sorting.
pub(crate) fn next_sort(sort: FindResultSort) -> FindResultSort {
    match sort {
        FindResultSort::Discovery => FindResultSort::Name,
        FindResultSort::Name => FindResultSort::Size,
        FindResultSort::Size => FindResultSort::Modified,
        FindResultSort::Modified => FindResultSort::Discovery,
    }
}

/// Short label of a sort key and direction for the result list title.
pub(crate) fn sort_label(sort: FindResultSort, descending: bool) -> String {
    let key = match sort {
        FindResultSort::Discovery => "found",
        FindResultSort::Name => "name",
        FindResultSort::Size => "size",
        FindResultSort::Modified => "modified",
    };
    format!("{key} {}", if descending { "desc" } else { "asc" })
}

/// One observation of the active search: its status (phase, outcome,
/// failure) and one page of core's refined result view, read together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchView {
    pub(crate) status: FindStatus,
    pub(crate) page: FindResultsPage,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SearchSelection {
    highlighted: Option<u64>,
}

impl SearchSelection {
    pub(crate) fn new(total: u64) -> Self {
        let mut selection = Self::default();
        selection.reconcile(total);
        selection
    }

    pub(crate) fn highlighted(self) -> Option<u64> {
        self.highlighted
    }

    /// Put the highlight on view position `position` (core's result cursor
    /// position, so the highlight follows its hit through re-sorts).
    pub(crate) fn place(&mut self, position: u64) {
        self.highlighted = Some(position);
    }

    pub(crate) fn reconcile(&mut self, total: u64) {
        self.highlighted = match (self.highlighted, total) {
            (_, 0) => None,
            (Some(index), _) => Some(index.min(total - 1)),
            (None, _) => Some(0),
        };
    }

    pub(crate) fn row_up(&mut self, total: u64) {
        self.reconcile(total);
        self.highlighted = self.highlighted.map(|index| index.saturating_sub(1));
    }

    pub(crate) fn row_down(&mut self, total: u64) {
        self.reconcile(total);
        self.highlighted = self
            .highlighted
            .map(|index| index.saturating_add(1).min(total.saturating_sub(1)));
    }

    pub(crate) fn page_up(&mut self, rows: NonZeroU16, total: u64) {
        self.reconcile(total);
        self.highlighted = self
            .highlighted
            .map(|index| index.saturating_sub(u64::from(rows.get())));
    }

    pub(crate) fn page_down(&mut self, rows: NonZeroU16, total: u64) {
        self.reconcile(total);
        self.highlighted = self.highlighted.map(|index| {
            index
                .saturating_add(u64::from(rows.get()))
                .min(total.saturating_sub(1))
        });
    }

    pub(crate) fn home(&mut self, total: u64) {
        self.highlighted = (total != 0).then_some(0);
    }

    pub(crate) fn end(&mut self, total: u64) {
        self.highlighted = total.checked_sub(1);
    }
}

pub(crate) enum SearchProjectionState<'a> {
    Ready,
    Starting,
    Fresh(&'a SearchView),
    Stale {
        last_good: &'a SearchView,
        error: &'a ApiError,
    },
    Error(&'a ApiError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchProjection {
    pub(crate) rows: Vec<String>,
    pub(crate) status: String,
}

pub(crate) fn project_search(
    state: SearchProjectionState<'_>,
    width: u16,
    height: u16,
) -> SearchProjection {
    if width == 0 {
        return SearchProjection {
            rows: Vec::new(),
            status: String::new(),
        };
    }

    let (result, status) = match state {
        SearchProjectionState::Ready => (None, "Ready · Enter to search".into()),
        SearchProjectionState::Starting => (None, "Starting".into()),
        SearchProjectionState::Fresh(result) => (Some(result), fresh_status(result)),
        SearchProjectionState::Stale { last_good, error } => {
            (Some(last_good), format!("Stale · {}", typed_error(error)))
        }
        SearchProjectionState::Error(error) => (None, typed_error(error)),
    };
    let mut rows = result
        .into_iter()
        .flat_map(|result| result.page.hits.iter())
        .take(usize::from(height))
        .map(|hit| {
            let label = match (hit.match_line, hit.match_column) {
                (Some(line), Some(column)) => format!("{line}:{column}  {}", hit.path),
                (Some(line), None) => format!("{line}  {}", hit.path),
                _ => return display_columns(&hit.path, u64::from(width)),
            };
            display_columns(&label, u64::from(width))
        })
        .collect::<Vec<_>>();
    rows.truncate(usize::from(height));

    SearchProjection {
        rows,
        status: display_columns(&status, u64::from(width)),
    }
}

/// Status line for a fresh observation. How a settled walk ended comes from
/// core's typed [`FindOutcome`], never from the phase: a stopped walk also
/// settles on [`EnumerationPhase::Complete`], and an observation without an
/// outcome is not proof that the walk finished. With a refinement filter
/// the count reads "`filtered` of `collected`"; "No matches" means the
/// search itself found nothing.
fn fresh_status(result: &SearchView) -> String {
    let page = &result.page;
    let total = if page.filter.is_empty() {
        page.collected.to_string()
    } else {
        format!("{} of {}", page.filtered, page.collected)
    };
    let status = &result.status;
    let state = match (status.outcome, status.enumeration_phase) {
        (FindOutcome::Failed, _) | (_, EnumerationPhase::Failed) => match status.failure.as_ref() {
            Some(error) => format!("Failed · {}", typed_error(error)),
            None => "Failed".into(),
        },
        (FindOutcome::Stopped, _) => format!("Stopped · {total} hits (partial)"),
        (FindOutcome::Exhausted, _) if has_index_results(status) => {
            format!("Index results · {total} hits")
        }
        (FindOutcome::Exhausted, _) if !status.coverage.complete => {
            let coverage = &status.coverage;
            let mut reasons = Vec::new();
            for (label, count) in [
                ("metadata", coverage.skipped_unknown_metadata),
                ("unreadable", coverage.skipped_unreadable),
                ("encoding", coverage.skipped_invalid_encoding),
                ("binary", coverage.skipped_binary),
                ("limit", coverage.skipped_over_limit),
                ("online only", coverage.skipped_online_only),
                ("listing", coverage.skipped_listing_failures),
                ("encrypted archives", coverage.skipped_archives_encrypted),
                ("corrupt archives", coverage.skipped_archives_corrupt),
                ("truncated archives", coverage.skipped_archives_truncated),
            ] {
                if count != 0 {
                    reasons.push(format!("{label} {count}"));
                }
            }
            let failed = coverage
                .roots
                .iter()
                .filter(|root| root.state == quickthorn_api::FindRootState::Failed)
                .count();
            let partial = coverage
                .roots
                .iter()
                .filter(|root| root.state == quickthorn_api::FindRootState::Partial)
                .count();
            if failed != 0 {
                reasons.push(format!("failed roots {failed}"));
            }
            if partial != 0 {
                reasons.push(format!("partial roots {partial}"));
            }
            if reasons.is_empty() {
                reasons.push("coverage unknown".into());
            }
            format!("Partial · {total} hits · {}", reasons.join(", "))
        }
        (FindOutcome::Exhausted, _) if page.collected == 0 => "Complete · No matches".into(),
        (FindOutcome::Exhausted, _) => format!("Complete · {total} hits"),
        (FindOutcome::CompleteFromIndex, _) => format!("Index results · {total} hits"),
        (_, EnumerationPhase::Streaming) => format!("Searching · {total} hits"),
        (_, EnumerationPhase::Slow) => format!("Slow · {total} hits"),
        (_, EnumerationPhase::Stalled) => format!("Stalled · {total} hits"),
        (_, EnumerationPhase::Cancelled) => "Cancelled".into(),
        (FindOutcome::Running | FindOutcome::Unknown, EnumerationPhase::Complete) => {
            format!("Ended · {total} hits")
        }
    };
    let mut parts = vec![state];
    if let Some(progress) = status.progress {
        if let Some(work) = progress.content {
            let suffix = if work.discovery_complete {
                ""
            } else {
                " so far"
            };
            parts.push(format!(
                "{}/{} files processed{suffix}",
                work.processed, work.discovered
            ));
        }
        let ms = progress.elapsed_ms;
        parts.push(if ms < 1000 {
            format!("{ms} ms")
        } else {
            format!("{}.{:01} s", ms / 1000, ms / 100 % 10)
        });
    }
    let coverage = &status.coverage;
    if coverage.skipped_git_ignored > 0 {
        parts.push(format!("Git-ignored: {}", coverage.skipped_git_ignored));
    }
    for (index, root) in coverage.roots.iter().enumerate() {
        if let Some(note) = git_ignore_root_note(root.git_ignore) {
            parts.push(format!("Folder {}: {note}", index + 1));
        }
        match &root.source {
            FindSource::Index {
                backend,
                freshness,
                omissions,
                stale_entries,
                limited,
            } => {
                let name = backend_label(Some(*backend));
                parts.push(format!(
                    "From the {name} index · {}",
                    freshness_label(freshness)
                ));
                if *stale_entries > 0 {
                    let unit = if *stale_entries == 1 {
                        "entry"
                    } else {
                        "entries"
                    };
                    parts.push(format!("{stale_entries} stale {unit}"));
                }
                if *limited {
                    parts.push("Partial coverage (index candidate limit reached)".into());
                }
                parts.extend(omissions.iter().cloned());
            }
            FindSource::Walk => {
                if let Some(reason) = root
                    .fallback_reason
                    .filter(|reason| *reason != FindIndexFallbackReason::SettingOff)
                {
                    parts.push(format!("Searched folders: {}", fallback_label(reason)));
                }
            }
        }
    }
    let state = parts.join(" · ");
    if coverage.excluded_files != 0 || coverage.excluded_folders != 0 {
        format!(
            "{state} · excluded {} files/{} folders",
            coverage.excluded_files, coverage.excluded_folders
        )
    } else {
        state
    }
}

pub(crate) fn git_ignore_root_note(
    status: Option<quickthorn_api::FindGitIgnoreCoverage>,
) -> Option<&'static str> {
    use quickthorn_api::FindGitIgnoreCoverage::*;
    match status? {
        Applied => None,
        OutsideWorktree => Some("outside a Git worktree"),
        NonLocal => Some("non-local folder"),
        Unavailable => Some("Git ignore rules unavailable"),
    }
}

fn typed_error(error: &ApiError) -> String {
    format!("{:?}: {}", error.kind, error.reason)
}

fn display_columns(text: &str, width: u64) -> String {
    let line = Line::from(crate::presentation::escape(text));
    let mut used = 0_u64;
    let mut visible = String::new();

    for grapheme in line.styled_graphemes(Style::default()) {
        let grapheme_width = Line::from(grapheme.symbol).width() as u64;
        if grapheme_width == 0 {
            visible.push_str(grapheme.symbol);
            continue;
        }
        if used.saturating_add(grapheme_width) > width {
            break;
        }
        visible.push_str(grapheme.symbol);
        used = used.saturating_add(grapheme_width);
    }
    visible
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use quickthorn_api::{
        ApiError, ApiErrorKind, EnumerationPhase, FindOutcome, FindResultHit, FindResultSort,
        FindResultsPage, FindStatus,
    };
    use ratatui::text::Line;

    use super::{
        project_search, SearchDrafts, SearchFocus, SearchProjectionState, SearchSelection,
        SearchView,
    };

    #[test]
    fn focus_cycles_fields_and_results_in_both_directions() {
        let order = [
            SearchFocus::Name,
            SearchFocus::Content,
            SearchFocus::Root,
            SearchFocus::Results,
            SearchFocus::Filter,
            SearchFocus::Method,
        ];
        let mut focus = order[0];

        for expected in order.iter().copied().cycle().skip(1).take(order.len()) {
            focus = focus.next();
            assert_eq!(focus, expected);
        }
        for expected in order.iter().copied().rev().cycle().take(order.len()) {
            focus = focus.previous();
            assert_eq!(focus, expected);
        }
    }

    #[test]
    fn draft_editing_changes_only_the_focused_field_and_preserves_unicode() {
        let mut drafts = SearchDrafts {
            name: "*.rs".into(),
            content: "needle".into(),
            root: "/work".into(),
            filter: "ne".into(),
        };

        drafts.push(SearchFocus::Name, '🦀');
        drafts.backspace(SearchFocus::Content);
        drafts.push(SearchFocus::Root, '窗');
        drafts.push(SearchFocus::Results, 'x');
        drafts.backspace(SearchFocus::Results);

        assert_eq!(drafts.name, "*.rs🦀");
        assert_eq!(drafts.content, "needl");
        assert_eq!(drafts.root, "/work窗");
        assert_eq!(
            drafts.filter, "ne",
            "only the Filter focus edits the filter"
        );
        drafts.push(SearchFocus::Filter, 'é');
        drafts.backspace(SearchFocus::Filter);
        drafts.push(SearchFocus::Filter, 'x');
        assert_eq!(drafts.filter, "nex");
        assert_eq!(drafts.name, "*.rs🦀");
    }

    /// workspace-find-redesign 7.5: `s` walks every core sort key once and
    /// comes back to discovery order.
    #[test]
    fn sort_cycling_visits_every_core_sort_key_once() {
        use super::next_sort;

        let mut sort = FindResultSort::Discovery;
        let mut seen = Vec::new();
        for _ in 0..4 {
            sort = next_sort(sort);
            seen.push(sort);
        }
        assert_eq!(
            seen,
            vec![
                FindResultSort::Name,
                FindResultSort::Size,
                FindResultSort::Modified,
                FindResultSort::Discovery,
            ]
        );
    }

    #[test]
    fn result_selection_uses_absolute_saturating_row_page_home_and_end_movement() {
        let hits = ["a", "b", "c", "d", "e"];
        let total = hits.len() as u64;
        let visible = &hits[..3];
        let page = NonZeroU16::new(visible.len() as u16).expect("fixture page is non-zero");
        let mut selection = SearchSelection::new(total);

        assert_eq!(selection.highlighted(), Some(0));
        selection.row_up(total);
        assert_eq!(selection.highlighted(), Some(0));
        selection.page_down(page, total);
        assert_eq!(selection.highlighted(), Some(visible.len() as u64));
        selection.page_down(page, total);
        assert_eq!(selection.highlighted(), Some(total - 1));
        selection.row_down(total);
        assert_eq!(selection.highlighted(), Some(total - 1));
        selection.page_up(page, total);
        assert_eq!(
            selection.highlighted(),
            Some(total - 1 - visible.len() as u64)
        );
        selection.home(total);
        assert_eq!(selection.highlighted(), Some(0));
        selection.end(total);
        assert_eq!(selection.highlighted(), Some(total - 1));

        selection.reconcile(0);
        assert_eq!(selection.highlighted(), None);
        selection.row_down(0);
        assert_eq!(selection.highlighted(), None);
    }

    fn row(name: &str) -> FindResultHit {
        FindResultHit {
            hit: 0,
            path: name.into(),
            name: name.rsplit('/').next().unwrap_or(name).into(),
            size: 0,
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            mtime: None,
            match_line: None,
            match_column: None,
            match_excerpt: None,
        }
    }

    fn find_result(
        rows: Vec<FindResultHit>,
        total: u64,
        phase: EnumerationPhase,
        error: Option<ApiError>,
    ) -> SearchView {
        let complete = matches!(phase, EnumerationPhase::Complete | EnumerationPhase::Failed);
        // What core reports alongside each phase; the stop/unknown cases are
        // built explicitly where a test needs them.
        let outcome = match phase {
            EnumerationPhase::Streaming | EnumerationPhase::Slow => FindOutcome::Running,
            EnumerationPhase::Complete => FindOutcome::Exhausted,
            EnumerationPhase::Failed => FindOutcome::Failed,
            EnumerationPhase::Stalled | EnumerationPhase::Cancelled => FindOutcome::Unknown,
        };
        SearchView {
            status: FindStatus {
                progress: None,
                session: 1,
                generation: 1,
                total,
                scanned: 0,
                complete,
                enumeration_phase: phase,
                outcome,
                failure: error,
                current_dir: None,
                query: None,
                coverage: quickthorn_api::FindCoverage {
                    complete: outcome == FindOutcome::Exhausted,
                    ..Default::default()
                },
            },
            page: FindResultsPage {
                session: 1,
                view_generation: 1,
                filter: String::new(),
                sort: FindResultSort::Discovery,
                descending: false,
                collected: total,
                filtered: total,
                offset: 0,
                hits: rows,
                cursor: None,
                complete,
                outcome,
            },
        }
    }

    fn with_outcome(mut view: SearchView, outcome: FindOutcome) -> SearchView {
        view.status.outcome = outcome;
        view.page.outcome = outcome;
        view
    }

    /// workspace-find-redesign 2.4: a stopped walk settles on the legacy
    /// Complete phase (`complete` = "a poller may stop"), so the status must
    /// come from the typed outcome — a stop reads as partial results, and an
    /// observation without an outcome is never shown as a finished search.
    #[test]
    fn find_redesign_2_4_status_reads_the_typed_outcome_not_the_complete_phase() {
        let rows = vec![row("/tmp/alpha.rs"), row("/tmp/beta.rs")];
        let total = rows.len() as u64;
        let settled = |outcome: FindOutcome| {
            with_outcome(
                find_result(rows.clone(), total, EnumerationPhase::Complete, None),
                outcome,
            )
        };
        let status = |result: &SearchView| {
            project_search(SearchProjectionState::Fresh(result), 80, 4).status
        };

        let stopped = status(&settled(FindOutcome::Stopped));
        assert!(stopped.contains("Stopped"), "{stopped:?}");
        assert!(stopped.contains(&total.to_string()), "{stopped:?}");
        assert!(!stopped.contains("Complete"), "{stopped:?}");

        let exhausted = status(&settled(FindOutcome::Exhausted));
        assert!(exhausted.contains("Complete"), "{exhausted:?}");
        assert!(!exhausted.contains("Stopped"), "{exhausted:?}");

        let unknown = status(&settled(FindOutcome::Unknown));
        assert!(unknown.contains(&total.to_string()), "{unknown:?}");
        for claim in ["Complete", "No matches", "Stopped", "Searching"] {
            assert!(
                !unknown.contains(claim),
                "{unknown:?} must not claim {claim}"
            );
        }

        let stopped_empty = status(&with_outcome(
            find_result(Vec::new(), 0, EnumerationPhase::Complete, None),
            FindOutcome::Stopped,
        ));
        assert!(stopped_empty.contains("Stopped"), "{stopped_empty:?}");
        assert!(
            !stopped_empty.contains("No matches"),
            "a stopped walk has not proven there are no matches: {stopped_empty:?}"
        );
    }

    fn typed_error(reason: &str) -> ApiError {
        ApiError {
            kind: ApiErrorKind::Ops,
            target: Some("fixture".into()),
            reason: reason.into(),
            action: Some("retry".into()),
        }
    }

    #[test]
    fn projection_distinguishes_every_lifecycle_empty_stale_and_typed_error_state() {
        let fixture_rows = vec![row("/tmp/alpha.rs")];
        let total = fixture_rows.len() as u64;
        let width = 80;
        let height = 4;
        let cases = [
            ("starting", SearchProjectionState::Starting, "Starting"),
            (
                "searching",
                SearchProjectionState::Fresh(&find_result(
                    fixture_rows.clone(),
                    total,
                    EnumerationPhase::Streaming,
                    None,
                )),
                "Searching",
            ),
            (
                "slow",
                SearchProjectionState::Fresh(&find_result(
                    Vec::new(),
                    0,
                    EnumerationPhase::Slow,
                    None,
                )),
                "Slow",
            ),
            (
                "complete",
                SearchProjectionState::Fresh(&find_result(
                    fixture_rows.clone(),
                    total,
                    EnumerationPhase::Complete,
                    None,
                )),
                "Complete",
            ),
            (
                "empty",
                SearchProjectionState::Fresh(&find_result(
                    Vec::new(),
                    0,
                    EnumerationPhase::Complete,
                    None,
                )),
                "No matches",
            ),
            (
                "failed",
                SearchProjectionState::Fresh(&find_result(
                    Vec::new(),
                    0,
                    EnumerationPhase::Failed,
                    Some(typed_error("walk denied")),
                )),
                "Failed",
            ),
            (
                "stalled",
                SearchProjectionState::Fresh(&find_result(
                    fixture_rows.clone(),
                    total,
                    EnumerationPhase::Stalled,
                    None,
                )),
                "Stalled",
            ),
            (
                "cancelled",
                SearchProjectionState::Fresh(&find_result(
                    Vec::new(),
                    0,
                    EnumerationPhase::Cancelled,
                    None,
                )),
                "Cancelled",
            ),
            (
                "stale",
                SearchProjectionState::Stale {
                    last_good: &find_result(
                        fixture_rows.clone(),
                        total,
                        EnumerationPhase::Streaming,
                        None,
                    ),
                    error: &typed_error("refresh denied"),
                },
                "Stale",
            ),
            (
                "typed error",
                SearchProjectionState::Error(&typed_error("query denied")),
                "Ops: query denied",
            ),
        ];

        for (name, state, expected) in cases {
            let projection = project_search(state, width, height);
            assert!(
                projection.status.contains(expected),
                "{name} status {:?} must contain {expected:?}",
                projection.status
            );
            assert!(projection.rows.len() <= usize::from(height));
        }

        let failed = project_search(
            SearchProjectionState::Fresh(&find_result(
                Vec::new(),
                0,
                EnumerationPhase::Failed,
                Some(typed_error("walk denied")),
            )),
            width,
            height,
        );
        assert!(!failed.status.contains("Complete"));
        assert!(!failed.status.contains("No matches"));

        // Spec requirement (network-listing-budgets, frontend-api): Stalled and
        // Cancelled must each be distinguishable from Failed and from a
        // finished (Complete) listing, not just present as *some* status text.
        let stalled = project_search(
            SearchProjectionState::Fresh(&find_result(
                fixture_rows.clone(),
                total,
                EnumerationPhase::Stalled,
                None,
            )),
            width,
            height,
        );
        assert!(
            stalled.status.contains(&total.to_string()),
            "stalled status {:?} must still surface the hit count",
            stalled.status
        );
        assert!(!stalled.status.contains("Failed"));
        assert!(!stalled.status.contains("Complete"));

        let cancelled = project_search(
            SearchProjectionState::Fresh(&find_result(
                Vec::new(),
                0,
                EnumerationPhase::Cancelled,
                None,
            )),
            width,
            height,
        );
        assert!(!cancelled.status.contains("Failed"));
        assert!(!cancelled.status.contains("Complete"));
    }

    #[test]
    fn projection_clips_paths_by_display_columns_and_keeps_graphemes_whole() {
        let paths = [
            "/界/alpha.rs",
            "e\u{301}/very-long-name.rs",
            "\u{200b}/zero-width.rs",
        ];
        let rows = paths.iter().map(|path| row(path)).collect::<Vec<_>>();
        let width = Line::from("/界/al").width() as u16;
        let result = find_result(rows, paths.len() as u64, EnumerationPhase::Complete, None);

        let projection = project_search(
            SearchProjectionState::Fresh(&result),
            width,
            paths.len() as u16,
        );

        assert_eq!(projection.rows.len(), paths.len());
        assert_eq!(projection.rows[0], "/界/al");
        assert!(projection.rows[1].starts_with("e\u{301}"));
        assert!(projection.rows[2].starts_with('\u{200b}'));
        assert!(projection
            .rows
            .iter()
            .all(|path| Line::from(path.as_str()).width() <= usize::from(width)));
    }
}
