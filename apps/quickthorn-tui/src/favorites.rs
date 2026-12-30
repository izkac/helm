//! Favorites and folders presentation. Core owns identity, ranking, and the store.

use std::collections::HashMap;

use quickthorn_api::{
    FavoriteGroup, FavoriteGroupSummary, FavoriteHiddenEntries, FavoriteLanding, FavoriteRecord,
    FavoriteSortDirection, FavoriteSortKey, FavoriteTarget, FavoriteViewPreset, FavoriteViewSort,
    FolderAvailability, FolderCompletionWindow, FolderExistingTab, FolderOpenContext,
    FolderOpenMode, FolderOutlineItem, FolderOutlineSection, FolderOutlineSectionKind,
    FolderResolveArgs, FolderSearchArgs, FolderSearchPairRow, FolderSearchRow, FolderSearchSource,
    FolderSearchWindow, HotlistEntry, HotlistWindow,
};

use crate::places::{self, PlaceFeedback, Tone};
use crate::presentation;

pub(crate) const FAVORITES_CHROME_ROWS: u16 = 4;

/// How one rendered line is styled; the app maps it onto the theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineKind {
    Plain,
    Selected,
    Muted,
    Warning,
    Failure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StyledLine {
    pub(crate) text: String,
    pub(crate) kind: LineKind,
}

fn styled(text: impl Into<String>, kind: LineKind) -> StyledLine {
    StyledLine {
        text: text.into(),
        kind,
    }
}

fn tone_kind(tone: Tone) -> LineKind {
    match tone {
        Tone::Ok | Tone::Reused => LineKind::Plain,
        Tone::Pending | Tone::Skipped => LineKind::Warning,
        Tone::Failed => LineKind::Failure,
    }
}

/// Wrapped, indented detail text: two cells in, continuation rows four.
fn detail_lines(text: &str, cells: usize, kind: LineKind) -> Vec<StyledLine> {
    presentation::wrap(text, cells.saturating_sub(4).max(1))
        .into_iter()
        .enumerate()
        .map(|(index, part)| {
            styled(
                format!("{}{part}", if index == 0 { "  " } else { "    " }),
                kind,
            )
        })
        .collect()
}

fn feedback_lines(feedback: &PlaceFeedback, cells: usize) -> Vec<StyledLine> {
    let title_kind = if feedback.clean() {
        LineKind::Plain
    } else {
        LineKind::Warning
    };
    let mut out: Vec<StyledLine> = presentation::wrap(&feedback.title, cells)
        .into_iter()
        .map(|part| styled(part, title_kind))
        .collect();
    for line in &feedback.lines {
        out.extend(detail_lines(&line.text, cells, tone_kind(line.tone)));
    }
    out
}

/// One picker entry: its header row and, for the selected pair, its details.
struct Block {
    selected: bool,
    header: Vec<StyledLine>,
    detail: Vec<StyledLine>,
}

impl Block {
    fn single(selected: bool, line: StyledLine) -> Self {
        Self {
            selected,
            header: vec![line],
            detail: Vec::new(),
        }
    }

    fn len(&self) -> usize {
        self.header.len() + self.detail.len()
    }
}

/// `rows` detail rows starting at `scroll` (clamped), with the indicator row
/// that numbers them. Records the (visible, total) bound the paging keys use.
fn detail_window(
    detail: &[StyledLine],
    rows: usize,
    scroll: usize,
    view: &std::cell::Cell<(usize, usize)>,
) -> (StyledLine, Vec<StyledLine>) {
    let total = detail.len();
    let visible = rows.min(total);
    let start = scroll.min(total - visible);
    view.set((visible, total));
    (
        styled(
            format!(
                "  Details {}-{} of {total}  (PgUp/PgDn)",
                start + 1,
                start + visible
            ),
            LineKind::Muted,
        ),
        detail[start..start + visible].to_vec(),
    )
}

/// A group over the tab limit waiting for the user's yes or no.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GroupAsk {
    pub(crate) group_id: String,
    pub(crate) name: String,
    pub(crate) eligible: u64,
    pub(crate) limit: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Selected {
    Path,
    AliasCompletion(usize),
    Child(usize),
    Row(String),
    Pair(String),
    /// The heading of a folded group; an unfolded one is never selected.
    Group(String),
}

/// The positions of this page, in core's order. A window without an outline
/// lists its rows, then its pairs.
fn positions(window: &FolderSearchWindow) -> Vec<FolderOutlineItem> {
    match &window.outline {
        Some(outline) => outline.items.clone(),
        None => (0u32..)
            .take(window.rows.len())
            .map(|row| FolderOutlineItem::Folder { row })
            .chain(
                (0u32..)
                    .take(window.pairs.len())
                    .map(|pair| FolderOutlineItem::Pair { pair }),
            )
            .collect(),
    }
}

fn sections(window: &FolderSearchWindow) -> &[FolderOutlineSection] {
    window
        .outline
        .as_ref()
        .map_or(&[], |outline| outline.sections.as_slice())
}

fn total(window: &FolderSearchWindow) -> u64 {
    window
        .outline
        .as_ref()
        .map_or(positions(window).len() as u64, |outline| outline.total)
}

/// What selecting `item` selects; nothing for a heading that is not folded.
fn selection_of(window: &FolderSearchWindow, item: FolderOutlineItem) -> Option<Selected> {
    match item {
        FolderOutlineItem::Heading { section } => sections(window)
            .get(section as usize)
            .filter(|section| section.folded)
            .and_then(|section| section.id.clone())
            .map(Selected::Group),
        FolderOutlineItem::Folder { row } => window
            .rows
            .get(row as usize)
            .map(|row| Selected::Row(row.id.clone())),
        FolderOutlineItem::Pair { pair } => window
            .pairs
            .get(pair as usize)
            .map(|pair| Selected::Pair(pair.id.clone())),
    }
}

/// What is at `position` of the whole list, when this page holds it.
fn selection_at(window: &FolderSearchWindow, position: u64) -> Option<Selected> {
    let index = usize::try_from(position.checked_sub(window.offset)?).ok()?;
    selection_of(window, *positions(window).get(index)?)
}

/// Entries under a group heading are indented.
fn indent(window: &FolderSearchWindow, position: u64) -> &'static str {
    let section = sections(window)
        .iter()
        .rfind(|section| section.offset <= position);
    match section {
        Some(section) if section.kind == FolderOutlineSectionKind::Group => "  ",
        _ => "",
    }
}

pub(crate) fn has_dynamic_side(pair: &FolderSearchPairRow) -> bool {
    pair.left.dynamic.is_some() || pair.right.dynamic.is_some()
}

/// The heading at `position`, whether or not this page holds it.
fn heading_at(window: &FolderSearchWindow, position: u64) -> Option<&FolderOutlineSection> {
    sections(window).iter().find(|section| {
        section.offset == position
            && matches!(
                section.kind,
                FolderOutlineSectionKind::Group | FolderOutlineSectionKind::Elsewhere
            )
    })
}

/// Whether core read the text as a search, not as a path or an alias.
fn is_search(window: &FolderSearchWindow) -> bool {
    matches!(
        window.entry,
        None | Some(quickthorn_api::FolderEntryObservation::Search)
    )
}

#[cfg(test)]
impl Selected {
    fn id(&self) -> &str {
        match self {
            Self::Path => "path",
            Self::AliasCompletion(_) => "alias-completion",
            Self::Child(_) => "child",
            Self::Row(id) | Self::Pair(id) | Self::Group(id) => id,
        }
    }
}

pub(crate) fn favorites_query_len(height: u16) -> u32 {
    if height < 6 {
        return 0;
    }
    u32::from(height.saturating_sub(FAVORITES_CHROME_ROWS)).clamp(1, 200)
}

/// The picker's views, in the order F2 goes through them.
fn views(project: bool, suggestions: bool) -> Vec<FolderSearchSource> {
    let mut views = vec![
        FolderSearchSource::Favorites,
        FolderSearchSource::Recent,
        FolderSearchSource::OpenTabs,
    ];
    if project {
        views.push(FolderSearchSource::Project);
    }
    if suggestions {
        views.push(FolderSearchSource::Suggested);
    }
    views
}

pub(crate) fn source_label(source: FolderSearchSource) -> &'static str {
    match source {
        FolderSearchSource::All => "All",
        FolderSearchSource::Favorites => "Favorites",
        FolderSearchSource::Recent => "Recent",
        FolderSearchSource::OpenTabs => "Open tabs",
        FolderSearchSource::Suggested => "Suggested",
        FolderSearchSource::Project => "Project",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FolderActivation {
    pub(crate) project: Option<quickthorn_api::ProjectPlaceIdentity>,
    pub(crate) path: Option<String>,
    pub(crate) alias: Option<quickthorn_api::ResolvedAliasPath>,
    pub(crate) mode: FolderOpenMode,
    pub(crate) favorite_id: Option<String>,
    pub(crate) target: Option<FavoriteTarget>,
    pub(crate) existing_tab: Option<FolderExistingTab>,
    pub(crate) source: FolderSearchSource,
}

#[derive(Debug, Clone)]
pub(crate) struct FavoritesPicker {
    pub(crate) project_actions: bool,
    pub(crate) project_diagnostics: bool,
    pub(crate) resolutions: Vec<quickthorn_api::DynamicTargetResolution>,
    pub(crate) dynamic_side: quickthorn_api::PairSide,
    pub(crate) open_mode: FolderOpenMode,
    pub(crate) pending_chords: Vec<String>,
    query: String,
    source: FolderSearchSource,
    selected: Option<Selected>,
    context: FolderOpenContext,
    window: Option<FolderSearchWindow>,
    completion: Option<FolderCompletionWindow>,
    requested_len: u32,
    /// First position asked of core.
    page: u64,
    /// Position to select once a page that holds it arrives.
    goal: Option<u64>,
    /// The live shortcuts that open this picker; inside it they show the next view.
    pub(crate) view_keys: Vec<String>,
    completion_text: Option<String>,
    completion_generation: u64,
    want_completion: bool,
    truncation: Option<GroupAsk>,
    feedback: Option<PlaceFeedback>,
    /// First visible row of an overflowing pair detail, and the last drawn
    /// (visible, total) detail rows that bound it.
    detail_scroll: usize,
    detail_view: std::cell::Cell<(usize, usize)>,
    accepted_child: Option<quickthorn_api::ResolvedFolderDestination>,
    suggestions_visible: bool,
    /// Epoch, total and status of the last suggestions observation, so an
    /// open picker notices when the published snapshot changes under it.
    suggestions_seen: Option<(u64, u64, quickthorn_api::FolderSuggestionsStatus)>,
    selection_missing: bool,
    suggestion_actions: bool,
    forget_offer: Option<FolderSearchRow>,
    suggestion_feedback: Option<StyledLine>,
}

impl FavoritesPicker {
    pub(crate) fn new(context: FolderOpenContext, requested_len: u32) -> Self {
        Self {
            project_actions: false,
            project_diagnostics: false,
            resolutions: Vec::new(),
            dynamic_side: quickthorn_api::PairSide::Left,
            open_mode: FolderOpenMode::Current,
            pending_chords: Vec::new(),
            query: String::new(),
            source: FolderSearchSource::Favorites,
            selected: None,
            context,
            window: None,
            completion: None,
            requested_len,
            page: 0,
            goal: None,
            view_keys: Vec::new(),
            completion_text: None,
            completion_generation: 0,
            want_completion: false,
            truncation: None,
            feedback: None,
            detail_scroll: 0,
            detail_view: std::cell::Cell::new((0, 0)),
            accepted_child: None,
            suggestions_visible: false,
            suggestions_seen: None,
            selection_missing: false,
            suggestion_actions: false,
            forget_offer: None,
            suggestion_feedback: None,
        }
    }

    /// PageUp/PageDown: page an overflowing pair detail. No effect when the
    /// whole detail is visible.
    pub(crate) fn scroll_details(&mut self, down: bool) {
        let (visible, total) = self.detail_view.get();
        if total <= visible {
            return;
        }
        let step = visible.max(1);
        let last = total - visible;
        self.detail_scroll = if down {
            (self.detail_scroll + step).min(last)
        } else {
            self.detail_scroll.saturating_sub(step)
        };
    }

    pub(crate) fn destination_args(&self) -> Option<quickthorn_api::FolderDestinationArgs> {
        if self.pure_project_row().is_some() {
            return None;
        }
        let window = self.window.as_ref()?;
        if let Some(alias) = self.displayed_alias() {
            return Some(quickthorn_api::FolderDestinationArgs {
                input: quickthorn_api::FolderDestinationInput::Target {
                    target: alias.target.clone(),
                    source: self.source,
                },
                context: Some(self.context.clone()),
                generation: 0,
            });
        }
        if let Some(child) = self.selected_destination() {
            return Some(quickthorn_api::FolderDestinationArgs {
                input: quickthorn_api::FolderDestinationInput::Target {
                    target: child.target.clone(),
                    source: self.source,
                },
                context: Some(self.context.clone()),
                generation: 0,
            });
        }
        if let Some(destination) = self.resolutions.iter().find_map(|r| match &r.outcome {
            Some(quickthorn_api::DynamicResolutionOutcome::Resolved { destination }) => {
                Some(destination)
            }
            _ => None,
        }) {
            return Some(quickthorn_api::FolderDestinationArgs {
                input: quickthorn_api::FolderDestinationInput::Target {
                    target: destination.target.clone(),
                    source: self.source,
                },
                context: Some(self.context.clone()),
                generation: 0,
            });
        }
        if matches!(self.selected, Some(Selected::Path)) {
            return Some(quickthorn_api::FolderDestinationArgs {
                input: quickthorn_api::FolderDestinationInput::Path {
                    dynamic_resolution: None,
                    text: self.query.clone(),
                },
                context: Some(self.context.clone()),
                generation: 0,
            });
        }
        Some(quickthorn_api::FolderDestinationArgs {
            input: quickthorn_api::FolderDestinationInput::SearchResult {
                id: self.selected_id()?.to_string(),
                query: self.search_args(),
                revision: window.revision.clone(),
            },
            context: Some(self.context.clone()),
            generation: 0,
        })
    }

    /// The selected folder row's search ID; `None` while a pair or group is selected.
    pub(crate) fn selected_id(&self) -> Option<&str> {
        match &self.selected {
            Some(Selected::Row(id)) => Some(id),
            _ => None,
        }
    }

    /// The selected entry's ID whatever its kind (folder row, pair or group).
    #[cfg(test)]
    pub(crate) fn selected_entry_id(&self) -> Option<&str> {
        self.selected.as_ref().map(Selected::id)
    }

    pub(crate) fn selected_pair(&self) -> Option<&FolderSearchPairRow> {
        let Some(Selected::Pair(id)) = &self.selected else {
            return None;
        };
        self.window
            .as_ref()?
            .pairs
            .iter()
            .find(|pair| &pair.id == id)
    }

    /// The group whose folded heading is selected.
    pub(crate) fn selected_group(&self) -> Option<&FavoriteGroupSummary> {
        let Some(Selected::Group(id)) = &self.selected else {
            return None;
        };
        self.group(id)
    }

    fn group(&self, id: &str) -> Option<&FavoriteGroupSummary> {
        self.window
            .as_ref()?
            .groups
            .iter()
            .find(|group| group.id == id)
    }

    /// The saved group the selection is in, or whose heading it is on.
    fn section(&self) -> Option<&FolderOutlineSection> {
        let position = self.position()?;
        sections(self.window.as_ref()?)
            .iter()
            .rfind(|section| section.offset <= position)
            .filter(|section| section.kind == FolderOutlineSectionKind::Group)
    }

    /// The group Open group as tabs would open for the selection.
    pub(crate) fn group_in_reach(&self) -> Option<&FavoriteGroupSummary> {
        if let Some(section) = self.section() {
            return self.group(section.id.as_deref()?);
        }
        // Typed results are not under headings; the record names its group.
        let name = match (self.selected_row(), self.selected_pair()) {
            (Some(row), _) if row.favorite_id.is_some() => row.group.as_ref()?,
            (_, Some(pair)) => pair.group.as_ref()?,
            _ => return None,
        };
        self.window
            .as_ref()?
            .groups
            .iter()
            .find(|group| &group.name == name)
    }

    /// The group Left folds (`folded`) or Right unfolds.
    pub(crate) fn fold_target(&self, folded: bool) -> Option<String> {
        // Left and Right choose the side of such a pair.
        if self.selected_pair().is_some_and(has_dynamic_side) {
            return None;
        }
        self.section()
            .filter(|section| section.folded != folded)
            .and_then(|section| section.id.clone())
    }

    /// Stay with the group that was just folded or unfolded: on its heading, or
    /// on its first entry.
    pub(crate) fn follow_fold(&mut self, id: String, folded: bool) {
        self.goal = self
            .section()
            .map(|section| section.offset + u64::from(!folded));
        self.selected = Some(Selected::Group(id));
    }

    /// Where the selection is in the whole list; none for an entered path.
    fn position(&self) -> Option<u64> {
        self.position_in(self.window.as_ref()?)
    }

    /// Ask for the page that holds `position` and select it there.
    pub(crate) fn seek(&mut self, position: u64) {
        let len = u64::from(self.requested_len.max(1));
        if position < self.page {
            let headed = self.window.as_ref().is_some_and(|window| {
                position > 0 && len > 1 && heading_at(window, position - 1).is_some()
            });
            self.page = position - u64::from(headed);
        } else if position >= self.page + len {
            self.page = position + 1 - len;
        }
        self.goal = Some(position);
    }

    /// A different list: start at its top.
    fn restart(&mut self) {
        self.page = 0;
        self.goal = None;
    }

    /// Whether `window` is the same list as before without the selected entry,
    /// which may only have moved to another page.
    pub(crate) fn lost_selection(&self, window: &FolderSearchWindow) -> bool {
        self.goal.is_none()
            && is_search(window)
            && positions(window).len() < total(window) as usize
            && self
                .window
                .as_ref()
                .is_some_and(|old| old.text == window.text && old.source == window.source)
            && matches!(
                self.selected,
                Some(Selected::Row(_) | Selected::Pair(_) | Selected::Group(_))
            )
            && self.position_in(window).is_none()
    }

    /// The selected entry's position, if `window` holds it.
    pub(crate) fn position_in(&self, window: &FolderSearchWindow) -> Option<u64> {
        let selected = self.selected.as_ref()?;
        let index = positions(window)
            .into_iter()
            .position(|item| selection_of(window, item).as_ref() == Some(selected))?;
        Some(window.offset + index as u64)
    }

    fn entries_for(window: &FolderSearchWindow) -> Vec<Selected> {
        if let Some(quickthorn_api::FolderEntryObservation::Alias {
            outcome,
            completions,
        }) = &window.entry
        {
            let mut entries = Vec::new();
            if matches!(**outcome, quickthorn_api::AliasPathOutcome::Resolved { .. }) {
                entries.push(Selected::Path);
            }
            if let Some(completions) = completions {
                entries.extend((0..completions.rows.len()).map(Selected::AliasCompletion));
            }
            return entries;
        }
        if matches!(
            window.entry,
            Some(quickthorn_api::FolderEntryObservation::Path)
        ) {
            return vec![Selected::Path];
        }
        positions(window)
            .into_iter()
            .filter_map(|item| selection_of(window, item))
            .collect()
    }

    fn entries(&self) -> Vec<Selected> {
        let mut entries = self
            .window
            .as_ref()
            .map(Self::entries_for)
            .unwrap_or_default();
        if let Some(completion) = &self.completion {
            entries.extend((0..completion.rows.len()).map(Selected::Child));
        }
        entries
    }

    pub(crate) fn set_feedback(&mut self, feedback: Option<PlaceFeedback>) {
        self.feedback = feedback;
        self.detail_scroll = 0;
    }

    pub(crate) fn truncation(&self) -> Option<&GroupAsk> {
        self.truncation.as_ref()
    }

    pub(crate) fn ask_truncation(&mut self, ask: Option<GroupAsk>) {
        self.truncation = ask;
    }

    pub(crate) fn context(&self) -> &FolderOpenContext {
        &self.context
    }

    pub(crate) fn requested_len(&self) -> u32 {
        self.requested_len
    }

    pub(crate) fn bindings(&self) -> Option<&quickthorn_api::FolderPickerBindings> {
        self.window.as_ref().map(|window| &window.bindings)
    }

    pub(crate) fn search_args(&self) -> FolderSearchArgs {
        FolderSearchArgs {
            context: Some(self.context.source.clone()),
            alias_len: 20,
            text: self.query.clone(),
            source: self.source,
            offset: self.page,
            len: self.requested_len.max(1),
            expected_revision: None,
            mode: quickthorn_api::FolderSearchMode::Browse,
            generation: 0,
            outline: true,
        }
    }

    pub(crate) fn set_len(&mut self, len: u32) -> bool {
        if self.requested_len == len {
            return false;
        }
        self.requested_len = len;
        true
    }

    /// Show `window`. True when the entry to select is on another page, which
    /// `search_args` then asks for.
    pub(crate) fn apply_search(&mut self, window: FolderSearchWindow) -> bool {
        if window.text != self.query || window.generation != self.search_args().generation {
            return false;
        }
        let goal = self.goal.take().filter(|_| is_search(&window));
        if let Some(selected) = goal.and_then(|goal| selection_at(&window, goal)) {
            self.selected = Some(selected);
            self.selection_missing = false;
            self.detail_scroll = 0;
        } else if let Some(goal) = goal.filter(|goal| {
            let page = window.offset..window.offset + positions(&window).len() as u64;
            *goal < total(&window) && !page.contains(goal)
        }) {
            self.window = Some(window);
            self.seek(goal);
            return true;
        }
        if matches!(self.selected, Some(Selected::AliasCompletion(_)))
            && matches!(&window.entry, Some(quickthorn_api::FolderEntryObservation::Alias { outcome, .. }) if matches!(**outcome, quickthorn_api::AliasPathOutcome::Resolved { .. }))
            && self
                .window
                .as_ref()
                .is_none_or(|old| old.text != window.text)
        {
            self.selected = Some(Selected::Path);
        }
        let same_query = self
            .window
            .as_ref()
            .is_some_and(|old| old.text == window.text && old.source == window.source);
        let project_selected = self.pure_project_row().is_some()
            || (self.selection_missing && self.selected.is_some());
        let mut entries = Self::entries_for(&window);
        if let Some(completion) = &self.completion {
            entries.extend((0..completion.rows.len()).map(Selected::Child));
        }
        let kept = self
            .selected
            .as_ref()
            .is_some_and(|selected| entries.contains(selected));
        if kept {
            self.selection_missing = false;
        } else if same_query && project_selected {
            self.selection_missing = true;
            if window
                .project
                .as_ref()
                .is_none_or(|state| state.status != quickthorn_api::ProjectPlacesStatus::Pending)
            {
                self.selected = None;
            }
        } else if !self.selection_missing {
            let initial = window
                .outline
                .as_ref()
                .filter(|_| is_search(&window))
                .and_then(|outline| outline.initial);
            self.selected = match initial {
                Some(initial) => selection_at(&window, initial),
                None => entries.into_iter().next(),
            };
            self.detail_scroll = 0;
            if let (Some(initial), None) = (initial, &self.selected) {
                self.window = Some(window);
                self.seek(initial);
                return true;
            }
        }
        self.window = Some(window);
        false
    }

    pub(crate) fn apply_completion(&mut self, window: FolderCompletionWindow) {
        if window.text != self.query || window.generation != self.completion_generation {
            return;
        }
        self.completion = Some(window);
    }

    pub(crate) fn displayed_alias(&self) -> Option<&quickthorn_api::ResolvedAliasPath> {
        if let Some(Selected::Child(index)) = self.selected {
            return self
                .completion
                .as_ref()?
                .rows
                .get(index)?
                .destination
                .alias
                .as_ref();
        }
        if let Some(child) = &self.accepted_child {
            return child.alias.as_ref();
        }
        match self.window.as_ref()?.entry.as_ref()? {
            quickthorn_api::FolderEntryObservation::Alias { outcome, .. } => match &**outcome {
                quickthorn_api::AliasPathOutcome::Resolved { resolution } => Some(resolution),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn unresolved_dynamic_alias(&self) -> Option<(String, String)> {
        let quickthorn_api::FolderEntryObservation::Alias { outcome, .. } =
            self.window.as_ref()?.entry.as_ref()?
        else {
            return None;
        };
        let quickthorn_api::AliasPathOutcome::Error {
            error:
                quickthorn_api::AliasPathError::DynamicTarget {
                    text, favorite_id, ..
                },
        } = &**outcome
        else {
            return None;
        };
        Some((text.clone(), favorite_id.clone()))
    }
    pub(crate) fn dynamic_alias_entry(&self) -> Option<(String, String)> {
        self.displayed_alias()
            .map(|a| (a.text.clone(), a.favorite_id.clone()))
            .or_else(|| self.unresolved_dynamic_alias())
    }

    fn selected_destination(&self) -> Option<&quickthorn_api::ResolvedFolderDestination> {
        match self.selected {
            Some(Selected::Child(index)) => self
                .completion
                .as_ref()?
                .rows
                .get(index)
                .map(|row| &row.destination),
            Some(Selected::Path) => self.accepted_child.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn redisplay_alias(&mut self, outcome: quickthorn_api::AliasPathOutcome) {
        let child_source = self.selected_destination().map(|child| child.source);
        self.accepted_child = match (&outcome, child_source) {
            (quickthorn_api::AliasPathOutcome::Resolved { resolution }, Some(source)) => {
                Some(quickthorn_api::ResolvedFolderDestination {
                    project: None,
                    target: resolution.target.clone(),
                    path: resolution.display.clone().into(),
                    source,
                    alias: Some(resolution.clone()),
                })
            }
            _ => None,
        };
        self.completion = None;
        self.completion_text = None;
        if let Some(window) = &mut self.window {
            window.entry = Some(quickthorn_api::FolderEntryObservation::Alias {
                outcome: Box::new(outcome),
                completions: None,
            });
            self.selected = Some(Selected::Path);
        }
    }

    pub(crate) fn accept_completion(&mut self) -> bool {
        let child = match self.selected {
            Some(Selected::Child(i)) => self.completion.as_ref().and_then(|c| c.rows.get(i)),
            _ => self.completion.as_ref().and_then(|c| c.rows.first()),
        }
        .map(|row| row.destination.clone());
        if let Some(child) = child {
            self.restart();
            self.query = child.alias.as_ref().map_or_else(
                || child.path.as_str().to_string(),
                |alias| alias.text.clone(),
            );
            self.accepted_child = Some(child);
            self.completion = None;
            self.selected = Some(Selected::Path);
            return true;
        }
        let index = match self.selected {
            Some(Selected::AliasCompletion(i)) => i,
            _ => 0,
        };
        let insert = self.window.as_ref().and_then(|w| match &w.entry {
            Some(quickthorn_api::FolderEntryObservation::Alias {
                completions: Some(c),
                ..
            }) => c.rows.get(index).map(|r| r.insert_text.clone()),
            _ => None,
        });
        if let Some(insert) = insert {
            self.query = insert;
            self.restart();
            self.accepted_child = None;
            self.selected = Some(Selected::Path);
            return true;
        }
        false
    }

    pub(crate) fn clear_plain_completion(&mut self) {
        if !self.query.contains('/') && !self.query.contains('\\') {
            self.completion = None;
            self.completion_text = None;
        }
    }

    pub(crate) fn request_completion(&mut self) {
        self.want_completion = true;
        self.completion_text = None;
    }

    pub(crate) fn completion_request(&self) -> Option<String> {
        // Keep the completed native target's provenance until the entry changes.
        if self.accepted_child.is_some() {
            return None;
        }
        let alias_child = self
            .displayed_alias()
            .is_some_and(|a| a.directory_intent || !a.bare);
        if !self.want_completion && !alias_child {
            return None;
        }
        let text = self.query.clone();
        if !text.contains('/') && !text.contains('\\') {
            return None;
        }
        if self.completion_text.as_deref() == Some(text.as_str()) {
            return None;
        }
        Some(text)
    }

    pub(crate) fn note_completion_request(&mut self, generation: u64, text: String) {
        self.want_completion = false;
        self.completion_generation = generation;
        self.completion_text = Some(text);
        self.completion = None;
    }

    pub(crate) fn completion_poll(&self) -> Option<(u64, &str)> {
        self.completion_text
            .as_deref()
            .map(|text| (self.completion_generation, text))
    }

    pub(crate) fn push_char(&mut self, ch: char) {
        if self.query.len() + ch.len_utf8() > 1024 {
            return;
        }
        self.query.push(ch);
        self.restart();
        self.accepted_child = None;
        self.completion = None;
        self.feedback = None;
        self.selection_missing = false;
        self.forget_offer = None;
        self.suggestion_feedback = None;
    }

    pub(crate) fn pop_char(&mut self) {
        self.query.pop();
        self.restart();
        self.accepted_child = None;
        self.completion = None;
        self.feedback = None;
        self.selection_missing = false;
        self.forget_offer = None;
        self.suggestion_feedback = None;
    }

    /// Move by one entry. True when it is on another page, which `search_args`
    /// then asks for.
    pub(crate) fn move_selection(&mut self, delta: isize) -> bool {
        if self.completion.is_none() {
            if let (Some(position), Some(window)) = (self.position(), &self.window) {
                let mut next = position;
                loop {
                    let step = next.checked_add_signed(delta.signum() as i64);
                    let Some(step) = step.filter(|step| *step < total(window)) else {
                        return false;
                    };
                    next = step;
                    // An unfolded heading is passed over.
                    if heading_at(window, next).is_none_or(|section| section.folded) {
                        return self.go_to(next);
                    }
                }
            }
        }
        let entries = self.entries();
        if entries.is_empty() {
            return false;
        }
        self.selection_missing = false;
        self.forget_offer = None;
        if self.selected.is_none() {
            self.selected = entries.into_iter().next();
            return false;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|selected| entries.iter().position(|entry| entry == selected))
            .unwrap_or(0);
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current
                .saturating_add(delta as usize)
                .min(entries.len() - 1)
        };
        if self.selected.as_ref() != Some(&entries[next]) {
            self.detail_scroll = 0;
        }
        self.selected = Some(entries[next].clone());
        false
    }

    /// Move to the first entry of the next or previous group, or to its heading
    /// when it is folded. True when it is on another page.
    pub(crate) fn move_group(&mut self, down: bool) -> bool {
        let (Some(position), Some(window)) = (self.position(), &self.window) else {
            return false;
        };
        let sections = sections(window);
        let current = sections
            .iter()
            .rposition(|section| section.offset <= position);
        let next = match (current, down) {
            (Some(current), true) => current + 1,
            (Some(current), false) if current > 0 => current - 1,
            _ => return false,
        };
        let Some(section) = sections.get(next) else {
            return false;
        };
        let headed = heading_at(window, section.offset).is_some() && !section.folded;
        let target = section.offset + u64::from(headed);
        self.go_to(target)
    }

    fn go_to(&mut self, position: u64) -> bool {
        self.selection_missing = false;
        self.forget_offer = None;
        self.detail_scroll = 0;
        let here = self
            .window
            .as_ref()
            .and_then(|window| selection_at(window, position));
        if here.is_some() {
            self.selected = here;
            return false;
        }
        self.seek(position);
        true
    }

    pub(crate) fn cycle_source(&mut self) {
        self.selection_missing = false;
        self.forget_offer = None;
        self.restart();
        let views = views(self.project_visible(), self.suggestions_visible);
        let next = views.iter().position(|view| *view == self.source);
        self.source = views[next.map_or(0, |next| (next + 1) % views.len())];
    }

    pub(crate) fn project_state(&self) -> Option<&quickthorn_api::ProjectPlacesState> {
        self.window.as_ref()?.project.as_ref()
    }

    pub(crate) fn project_visible(&self) -> bool {
        self.project_state().is_some_and(|state| {
            matches!(
                state.status,
                quickthorn_api::ProjectPlacesStatus::Active
                    | quickthorn_api::ProjectPlacesStatus::Invalid
            )
        })
    }

    pub(crate) fn project_source(&mut self) {
        self.source = FolderSearchSource::Project;
        self.restart();
        self.selected = None;
        self.selection_missing = false;
    }

    pub(crate) fn pure_project_row(&self) -> Option<&FolderSearchRow> {
        self.selected_row()
            .filter(|row| row.project.is_some() && row.favorite_id.is_none())
    }

    pub(crate) fn reveal_favorite(&mut self, id: String) {
        self.selected = Some(Selected::Row(id));
        self.selection_missing = true;
    }

    /// Cached only at picker open and after mutations; never read from disk here.
    /// True when `window` differs from the last observation applied.
    pub(crate) fn suggestions_changed(
        &self,
        window: &quickthorn_api::FolderSuggestionsWindow,
    ) -> bool {
        self.suggestions_seen
            .as_ref()
            .is_none_or(|(epoch, total, status)| {
                *epoch != window.epoch || *total != window.total || *status != window.status
            })
    }

    pub(crate) fn apply_suggestions_status(
        &mut self,
        window: &quickthorn_api::FolderSuggestionsWindow,
    ) {
        self.suggestions_seen = Some((window.epoch, window.total, window.status.clone()));
        self.suggestions_visible = window.total > 0
            && matches!(
                window.status,
                quickthorn_api::FolderSuggestionsStatus::Enabled {}
                    | quickthorn_api::FolderSuggestionsStatus::RecoveredFromCorruption { .. }
            );
        if !self.suggestions_visible && self.source == FolderSearchSource::Suggested {
            self.source = FolderSearchSource::Favorites;
            self.restart();
            self.clear_suggestion_selection();
        }
    }

    pub(crate) fn suggestion_row(&self) -> Option<&FolderSearchRow> {
        self.selected_row().filter(|row| is_suggestion(row))
    }

    pub(crate) fn suggestion_actions(&self) -> bool {
        self.suggestion_actions
    }

    pub(crate) fn ask_suggestion_actions(&mut self, open: bool) {
        self.suggestion_actions = open && self.suggestion_row().is_some();
    }

    pub(crate) fn store_revision(&self) -> Option<&str> {
        self.window
            .as_ref()
            .map(|window| window.store_revision.as_str())
    }

    pub(crate) fn forget_offer(&self) -> Option<&FolderSearchRow> {
        self.forget_offer.as_ref()
    }

    pub(crate) fn offer_forget(&mut self) {
        self.forget_offer = self.suggestion_row().cloned();
    }

    pub(crate) fn suggestion_notice(&mut self, text: String, failed: bool) {
        self.suggestion_feedback = Some(styled(
            text,
            if failed {
                LineKind::Failure
            } else {
                LineKind::Plain
            },
        ));
    }

    pub(crate) fn clear_suggestion_selection(&mut self) {
        self.selected = None;
        self.selection_missing = true;
        self.suggestion_actions = false;
        self.forget_offer = None;
    }

    pub(crate) fn quick_favorite_id(&self, slot: u8) -> Option<String> {
        self.window.as_ref().and_then(|window| {
            window
                .quick_keys
                .iter()
                .find(|key| key.slot == slot)
                .map(|key| key.id.clone())
        })
    }

    pub(crate) fn selected_activation(&self, mode: FolderOpenMode) -> Option<FolderActivation> {
        if matches!(self.selected, Some(Selected::AliasCompletion(_))) {
            return None;
        }
        if let Some(alias) = self.displayed_alias() {
            let existing_tab = (mode == FolderOpenMode::SwitchTab)
                .then(|| alias.existing_tabs.first().cloned())
                .flatten();
            if mode == FolderOpenMode::SwitchTab && existing_tab.is_none() {
                return None;
            }
            let native =
                self.accepted_child.is_some() || matches!(self.selected, Some(Selected::Child(_)));
            let mut activation = self.activation(
                mode,
                None,
                native.then(|| alias.target.clone()),
                existing_tab,
            );
            activation.path = (!native).then(|| self.query.clone());
            activation.alias = Some(alias.clone());
            return Some(activation);
        }
        if let Some(child) = self.selected_destination() {
            if mode == FolderOpenMode::SwitchTab {
                return None;
            }
            return Some(self.activation(mode, None, Some(child.target.clone()), None));
        }
        if matches!(self.selected, Some(Selected::Path)) {
            let mut activation = self.activation(mode, None, None, None);
            activation.path = Some(self.query.clone());
            return Some(activation);
        }
        let row = self.selected_row()?;
        let existing_tab = if mode == FolderOpenMode::SwitchTab {
            row.switch_tab
                .clone()
                .or_else(|| row.existing_tabs.first().cloned())
        } else {
            None
        };
        if mode == FolderOpenMode::SwitchTab && existing_tab.is_none() {
            return None;
        }
        let mut activation = self.activation(
            mode,
            row.favorite_id.clone(),
            Some(row.target.clone()),
            existing_tab,
        );
        if row.project.is_some() && row.favorite_id.is_none() {
            activation.project = Some(quickthorn_api::ProjectPlaceIdentity(row.id.clone()));
            activation.target = None;
        }
        Some(activation)
    }

    pub(crate) fn quick_activation(&self, slot: u8) -> Option<FolderActivation> {
        let id = self.quick_favorite_id(slot)?;
        Some(self.activation(FolderOpenMode::Current, Some(id), None, None))
    }

    fn activation(
        &self,
        mode: FolderOpenMode,
        favorite_id: Option<String>,
        target: Option<FavoriteTarget>,
        existing_tab: Option<FolderExistingTab>,
    ) -> FolderActivation {
        let target = if favorite_id.is_some() { None } else { target };
        FolderActivation {
            project: None,
            path: None,
            alias: None,
            mode,
            favorite_id,
            target,
            existing_tab,
            source: self.source,
        }
    }

    pub(crate) fn selected_row(&self) -> Option<&FolderSearchRow> {
        let window = self.window.as_ref()?;
        match &self.selected {
            Some(
                Selected::Pair(_)
                | Selected::Group(_)
                | Selected::Path
                | Selected::AliasCompletion(_)
                | Selected::Child(_),
            ) => None,
            Some(Selected::Row(id)) => window.rows.iter().find(|row| &row.id == id),
            None => None,
        }
    }

    pub(crate) fn to_resolve(&self, activation: &FolderActivation) -> FolderResolveArgs {
        FolderResolveArgs {
            project: activation.project.clone(),
            dynamic_resolution: self
                .displayed_alias()
                .and_then(|a| a.dynamic_resolution.clone()),
            favorite_id: activation.favorite_id.clone(),
            target: activation.target.clone(),
            path: activation.path.clone(),
            source: activation.source,
            context: Some(self.context.clone()),
            side: None,
        }
    }

    /// Plain text of the picker for a terminal of unbounded width.
    #[cfg(test)]
    pub(crate) fn lines(&self, height: u16) -> Vec<String> {
        self.styled_lines(u16::MAX, height)
            .into_iter()
            .map(|line| line.text)
            .collect()
    }

    /// Action hints for the place entries. Plain function keys and letters: no
    /// action depends on a modifier combination a terminal cannot distinguish.
    /// Every key comes from the shared scoped binding metadata the window
    /// carries, so a rebound or unbound action changes its hint with it.
    fn place_hints(&self, paging: bool) -> Vec<String> {
        if let Some(ask) = &self.truncation {
            return vec![format!("y Open first {}", ask.limit), "n Cancel".into()];
        }
        let Some(keys) = self.bindings() else {
            return Vec::new();
        };
        let mut hints = Vec::new();
        if self.selected_pair().is_some() {
            hints.push(format!("{} Open (new tabs)", keys.open));
            if let Some(key) = &keys.pair_current_tabs {
                hints.push(format!("{key} Current tabs"));
            }
            if let Some(key) = &keys.pair_swapped {
                hints.push(format!("{key} Swapped"));
            }
        }
        if self.fold_target(true).is_some() {
            hints.push("Left Fold group".into());
        } else if self.fold_target(false).is_some() {
            hints.push(format!("{} or Right Unfold group", keys.open));
        }
        if let Some(group) = self.group_in_reach().filter(|group| group.eligible > 0) {
            hints.push(format!(
                "Ctrl+G Open {} as tabs ({})",
                group.name, group.eligible
            ));
        }
        if paging {
            hints.push("PgUp/PgDn Details".into());
        }
        if let Some(key) = &keys.add_both_panes {
            hints.push(format!("{key} Add both panes"));
        }
        if let Some(key) = &keys.undo_open {
            hints.push(format!("{key} Undo open"));
        }
        hints
    }

    fn row_hints(&self) -> Vec<String> {
        let Some(keys) = self.bindings() else {
            return vec!["Esc".into()];
        };
        let mut hints = Vec::new();
        if self.project_visible() {
            hints.push(
                if self
                    .project_state()
                    .is_some_and(|s| s.status == quickthorn_api::ProjectPlacesStatus::Invalid)
                {
                    "Shift+F10 Diagnostics / Show file".into()
                } else {
                    "Shift+F10 Project actions".into()
                },
            );
        }
        if self.suggestion_row().is_some() {
            hints.push("Shift+F10 Suggestion actions".into());
        }
        if let Some(key) = &keys
            .copy_here
            .as_ref()
            .filter(|_| self.pure_project_row().is_none())
        {
            hints.push(format!("{key} Copy here"));
        }
        if let Some(key) = &keys
            .move_here
            .as_ref()
            .filter(|_| self.pure_project_row().is_none())
        {
            hints.push(format!("{key} Move here"));
        }
        hints.extend([
            format!("{} New", keys.new_tab),
            format!("{} Other", keys.other),
            format!("{}+1 Quick", keys.quick_key_modifier),
            format!("{} Open", keys.open),
            "Ctrl+E Tab".into(),
            "Ctrl+Alt+Enter Other new".into(),
            "Tab Accept completion".into(),
            "Ctrl+I Complete".into(),
            std::iter::once("F2")
                .chain(self.view_keys.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join("/")
                + " Next view",
            "Esc".into(),
        ]);
        hints
    }

    fn truncation_prompt(ask: &GroupAsk) -> String {
        format!(
            "Open group {}? It has {} folders; only the first {} open as tabs.",
            ask.name, ask.eligible, ask.limit
        )
    }

    /// Every entry of the page in core's order, one line each. The selected one
    /// also shows its targets and details in full.
    fn entry_blocks(&self, cells: usize) -> Vec<Block> {
        let Some(window) = &self.window else {
            return Vec::new();
        };
        let mut blocks = Vec::new();
        if let Some(entry) = &window.entry {
            match entry {
                quickthorn_api::FolderEntryObservation::Alias {
                    outcome,
                    completions,
                } => {
                    match &**outcome {
                        quickthorn_api::AliasPathOutcome::Resolved { resolution } => {
                            let alias = self
                                .accepted_child
                                .as_ref()
                                .and_then(|c| c.alias.as_ref())
                                .unwrap_or(resolution);
                            let mut block = Block::single(
                                matches!(self.selected, Some(Selected::Path)),
                                styled(
                                    "Open path",
                                    if matches!(self.selected, Some(Selected::Path)) {
                                        LineKind::Selected
                                    } else {
                                        LineKind::Plain
                                    },
                                ),
                            );
                            block.detail.extend(detail_lines(
                                &alias_summary(alias),
                                cells,
                                LineKind::Plain,
                            ));
                            blocks.push(block);
                        }
                        quickthorn_api::AliasPathOutcome::Error { error } => {
                            let mut block = Block::single(
                                !matches!(self.selected, Some(Selected::AliasCompletion(_))),
                                styled("Alias error", LineKind::Failure),
                            );
                            block.detail.extend(detail_lines(
                                &alias_error(error),
                                cells,
                                LineKind::Warning,
                            ));
                            blocks.push(block);
                        }
                    }
                    if let Some(c) = completions {
                        for (i, row) in c.rows.iter().enumerate() {
                            let selected = self.selected == Some(Selected::AliasCompletion(i));
                            let mut block = Block::single(
                                selected,
                                styled(
                                    format!("{}  {}", row.insert_text, row.label),
                                    if selected {
                                        LineKind::Selected
                                    } else {
                                        LineKind::Plain
                                    },
                                ),
                            );
                            if selected {
                                block.detail.extend(detail_lines(
                                    &format!("{}: {}", row.label, row.display),
                                    cells,
                                    LineKind::Plain,
                                ));
                            }
                            blocks.push(block);
                        }
                        if c.more {
                            blocks.push(Block::single(
                                false,
                                styled("More alias matches; refine entry", LineKind::Muted),
                            ));
                        }
                    }
                }
                quickthorn_api::FolderEntryObservation::Path => blocks.push(Block::single(
                    matches!(self.selected, Some(Selected::Path)),
                    styled(
                        format!("Open path: {}", self.query),
                        if matches!(self.selected, Some(Selected::Path)) {
                            LineKind::Selected
                        } else {
                            LineKind::Plain
                        },
                    ),
                )),
                quickthorn_api::FolderEntryObservation::Search => {}
            }
        }
        if let Some(completion) = &self.completion {
            for (i, row) in completion.rows.iter().enumerate() {
                let selected = self.selected == Some(Selected::Child(i));
                let mut block = Block::single(
                    selected,
                    styled(
                        format!("Complete:{}", row.name),
                        if selected {
                            LineKind::Selected
                        } else {
                            LineKind::Plain
                        },
                    ),
                );
                if selected {
                    if let Some(alias) = &row.destination.alias {
                        block.detail.extend(detail_lines(
                            &alias_summary(alias),
                            cells,
                            LineKind::Plain,
                        ));
                    }
                }
                blocks.push(block);
            }
        }
        let mut project_header = self.source == FolderSearchSource::Favorites;
        for (index, item) in positions(window).into_iter().enumerate() {
            let indent = indent(window, self.page + index as u64);
            let row = match item {
                FolderOutlineItem::Heading { section } => {
                    if let Some(section) = sections(window).get(section as usize) {
                        blocks.push(self.heading_block(section));
                    }
                    continue;
                }
                FolderOutlineItem::Pair { pair } => {
                    if let Some(pair) = window.pairs.get(pair as usize) {
                        blocks.push(self.pair_block(pair, indent, cells));
                    }
                    continue;
                }
                FolderOutlineItem::Folder { row } => window.rows.get(row as usize),
            };
            let Some(row) = row else { continue };
            if let Some(project) = row.project.as_ref().filter(|_| !project_header) {
                let root = project
                    .project_root
                    .as_str()
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or("");
                blocks.push(Block::single(
                    false,
                    styled(format!("Project · {root}"), LineKind::Muted),
                ));
                project_header = true;
            }
            let selected = self.selected == Some(Selected::Row(row.id.clone()));
            let heading = if row.project.is_some() && row.favorite_id.is_none() {
                format!("{}  Project", row.name)
            } else {
                let badge = if row.project.is_some() {
                    "  Project"
                } else if let Some(connection) = &row.connection {
                    match connection.kind {
                        quickthorn_api::ConnectionKind::Sftp => "  SFTP connection",
                        quickthorn_api::ConnectionKind::Ftp => "  FTP connection",
                        quickthorn_api::ConnectionKind::Ftps => "  FTPS connection",
                        quickthorn_api::ConnectionKind::WebDav => "  WebDAV connection",
                        quickthorn_api::ConnectionKind::Smb => "  SMB connection",
                    }
                } else if is_suggestion(row) {
                    "  Suggested"
                } else {
                    ""
                };
                format!("Id:{} {}{badge}", row.id, row.name)
            };
            let mut heading = indent.to_owned() + &presentation::escape(&heading);
            let mut notes: Vec<(String, LineKind)> =
                crate::favorite_observations::labels(row.health.as_ref(), row.identity.as_ref())
                    .into_iter()
                    .map(|text| (text, LineKind::Muted))
                    .collect();
            // Typed results are not under their group's heading.
            if let Some(group) = row.group.as_ref().filter(|_| {
                row.project.is_none() && row.favorite_id.is_some() && !window.text.is_empty()
            }) {
                heading.push_str(&format!(" · {}", presentation::escape(group)));
            }
            if let Some(project) = &row.project {
                let group = row.group.as_ref().map(|group| format!(" · {group}"));
                let group = group.unwrap_or_default();
                notes.push((
                    format!("{}{group}", project.relative_target),
                    LineKind::Muted,
                ));
            }
            if let Some(dynamic) = &row.dynamic {
                notes.push((format!("Dynamic: {}", dynamic.template), LineKind::Plain));
            }
            if !selected {
                heading.push_str(&inline(&notes));
            }
            let target = row.path.as_str();
            let wrapped_target = if selected && row.project.is_none() {
                let escaped_target = presentation::escape(target);
                let width =
                    presentation::width(&heading) + 1 + presentation::width(&escaped_target);
                if width <= cells {
                    heading.push(' ');
                    heading.push_str(&escaped_target);
                    None
                } else {
                    Some(target)
                }
            } else {
                None
            };
            let mut block = Block::single(
                selected,
                styled(
                    heading,
                    if selected {
                        LineKind::Selected
                    } else {
                        LineKind::Plain
                    },
                ),
            );
            if let Some(target) = wrapped_target {
                block
                    .detail
                    .extend(detail_lines(target, cells, LineKind::Plain));
            }
            if selected {
                for (text, kind) in &notes {
                    block.detail.extend(detail_lines(text, cells, *kind));
                }
            }
            if selected && row.dynamic.is_some() {
                if let Some(binding) = self.bindings().and_then(|b| b.show_target.as_deref()) {
                    block.detail.extend(detail_lines(
                        &format!("{binding} Show target"),
                        cells,
                        LineKind::Muted,
                    ));
                }
                for result in &self.resolutions {
                    block.detail.extend(detail_lines(
                        &crate::app::dynamic_targets::resolution_text(result),
                        cells,
                        LineKind::Plain,
                    ));
                }
            }
            blocks.push(block);
        }
        blocks
    }

    fn heading_block(&self, section: &FolderOutlineSection) -> Block {
        let selected = section.folded
            && matches!(&self.selected, Some(Selected::Group(id)) if Some(id) == section.id.as_ref());
        let text = match (section.kind, section.folded) {
            (FolderOutlineSectionKind::Elsewhere, _) => {
                format!("Not in favorites ({})", section.count)
            }
            (_, folded) => format!(
                "[{}] {} ({})",
                if folded { '+' } else { '-' },
                presentation::escape(section.name.as_deref().unwrap_or_default()),
                section.count
            ),
        };
        let kind = if selected {
            LineKind::Selected
        } else {
            LineKind::Muted
        };
        Block::single(selected, styled(text, kind))
    }

    fn pair_block(&self, pair: &FolderSearchPairRow, indent: &str, cells: usize) -> Block {
        let selected = self.selected == Some(Selected::Pair(pair.id.clone()));
        let labels =
            crate::favorite_observations::labels(pair.health.as_ref(), pair.identity.as_ref());
        let group = pair
            .group
            .as_ref()
            .filter(|_| indent.is_empty())
            .map(|group| format!(" · {group}"))
            .unwrap_or_default();
        let mut heading = format!("{indent}Pair:{} {}  Pair{group}", pair.id, pair.name);
        if !selected {
            let notes: Vec<_> = labels
                .iter()
                .map(|text| (text.clone(), LineKind::Muted))
                .collect();
            heading.push_str(&inline(&notes));
        }
        let mut block = Block::single(
            selected,
            styled(
                heading,
                if selected {
                    LineKind::Selected
                } else {
                    LineKind::Plain
                },
            ),
        );
        if selected {
            for text in &labels {
                block
                    .detail
                    .extend(detail_lines(text, cells, LineKind::Muted));
            }
            block.detail.extend(detail_lines(
                &places::side_line("Left", &pair.left),
                cells,
                LineKind::Plain,
            ));
            block.detail.extend(detail_lines(
                &places::side_line("Right", &pair.right),
                cells,
                LineKind::Plain,
            ));
            for (label, side) in [("Left", &pair.left), ("Right", &pair.right)] {
                if let Some(dynamic) = &side.dynamic {
                    block.detail.extend(detail_lines(
                        &format!("{label} Dynamic: {}", dynamic.template),
                        cells,
                        LineKind::Plain,
                    ));
                }
            }
            for result in &self.resolutions {
                block.detail.extend(detail_lines(
                    &crate::app::dynamic_targets::resolution_text(result),
                    cells,
                    LineKind::Plain,
                ));
            }
            if let Some(binding) = self
                .bindings()
                .and_then(|b| b.show_target.as_deref())
                .filter(|_| has_dynamic_side(pair))
            {
                block.detail.extend(detail_lines(
                    &format!("Left/Right select side · {binding} Show target"),
                    cells,
                    LineKind::Muted,
                ));
            }
        }
        block
    }

    /// Whether the outcome feedback and the selected entry's block cannot both
    /// fit `budget` rows, so they are paged together instead.
    fn paged(&self, cells: usize, feedback: &[StyledLine], budget: usize) -> bool {
        let blocks = self.entry_blocks(cells);
        let selected = blocks.iter().find(|block| block.selected);
        let detail = selected.map_or(0, |block| block.detail.len());
        let block = selected.map_or(0, Block::len);
        feedback.len() + detail > 0 && feedback.len() + block > budget
    }

    /// When the feedback and the selected block outgrow the body, the selected
    /// entry's header stays and a numbered window pages through the feedback
    /// rows followed by the entry's detail, so every row stays reachable and the
    /// footer keeps its place.
    fn paged_body(&self, cells: usize, feedback: &[StyledLine], budget: usize) -> Vec<StyledLine> {
        let selected = self
            .entry_blocks(cells)
            .into_iter()
            .find(|block| block.selected);
        let (header, detail) =
            selected.map_or_else(Default::default, |block| (block.header, block.detail));
        let content: Vec<StyledLine> = feedback.iter().cloned().chain(detail).collect();
        let rows = budget.saturating_sub(header.len() + 1).max(1);
        let (indicator, window) =
            detail_window(&content, rows, self.detail_scroll, &self.detail_view);
        let mut body = header;
        body.push(indicator);
        body.extend(window);
        body.truncate(budget);
        body
    }

    /// The lines that fit `budget`, scrolled so the selected entry is whole.
    fn body_lines(&self, cells: usize, budget: usize) -> Vec<StyledLine> {
        let blocks = self.entry_blocks(cells);
        let selected = blocks.iter().position(|block| block.selected);
        self.detail_view.set((0, 0));
        let mut start = 0;
        if let Some(selected) = selected {
            while start < selected
                && blocks[start..=selected]
                    .iter()
                    .map(Block::len)
                    .sum::<usize>()
                    > budget
            {
                start += 1;
            }
        }
        let mut body: Vec<StyledLine> = blocks
            .into_iter()
            .skip(start)
            .flat_map(|block| block.header.into_iter().chain(block.detail))
            .collect();
        body.truncate(budget);
        body
    }

    /// Every view with the current one in brackets, or only that one when narrow.
    fn views_line(&self, cells: usize) -> String {
        let all = views(self.project_visible(), self.suggestions_visible)
            .into_iter()
            .map(|view| match source_label(view) {
                label if view == self.source => format!("[{label}]"),
                label => label.to_string(),
            })
            .collect::<Vec<_>>()
            .join("  ");
        if presentation::width(&all) <= cells {
            all
        } else {
            format!("[{}]", source_label(self.source))
        }
    }

    /// What to show in place of an empty list.
    fn empty_line(&self) -> Option<&'static str> {
        let window = self.window.as_ref()?;
        if window.diagnostic.is_some() || !is_search(window) || total(window) > 0 {
            return None;
        }
        Some(match self.source {
            _ if !self.query.trim().is_empty() => "No folder matches.",
            FolderSearchSource::Favorites => {
                "No favorites yet. Type to find a folder, or press F2 for recent folders."
            }
            FolderSearchSource::Recent => "No recent folders.",
            FolderSearchSource::OpenTabs => "No other folders are open.",
            _ => "Nothing here.",
        })
    }

    /// The picker for a terminal `width` cells wide: hints and details wrap
    /// rather than clip, so every target and every action stays readable.
    pub(crate) fn styled_lines(&self, width: u16, height: u16) -> Vec<StyledLine> {
        let cells = usize::from(width).max(8);
        let height = usize::from(height);
        let mut lines = vec![
            styled(self.views_line(cells), LineKind::Plain),
            styled(format!("Search: {}_", self.query), LineKind::Plain),
            styled(format!("Rows:{}", self.requested_len), LineKind::Muted),
        ];
        if let Some(state) = self.project_state() {
            use quickthorn_api::ProjectPlacesStatus as Status;
            let status = match state.status {
                Status::Pending => Some((": pending", LineKind::Muted)),
                Status::Invalid => Some((": invalid", LineKind::Warning)),
                Status::Disabled => Some((": disabled", LineKind::Muted)),
                Status::Unavailable => Some((": unavailable", LineKind::Warning)),
                Status::Active if self.source == FolderSearchSource::Project => {
                    Some(("", LineKind::Muted))
                }
                _ => None,
            };
            if let Some((status, kind)) = status {
                let root = state
                    .root
                    .as_ref()
                    .map(|root| {
                        format!(
                            " · {}",
                            root.as_str()
                                .trim_end_matches('/')
                                .rsplit('/')
                                .next()
                                .unwrap_or("")
                        )
                    })
                    .unwrap_or_default();
                lines.push(styled(format!("Project{root}{status}"), kind));
            }
        }
        let unavailable = self.window.as_ref().and_then(|w| w.diagnostic.as_deref());
        if let Some(cause) = unavailable {
            lines.extend(detail_lines(
                &format!("Favorites unavailable: {cause}"),
                cells,
                LineKind::Failure,
            ));
        }
        let folding = self.window.as_ref().and_then(|window| {
            let outline = window.outline.as_ref()?;
            outline.fold_diagnostic.as_deref()
        });
        for text in folding.into_iter().chain(self.empty_line()) {
            let kind = if folding == Some(text) {
                LineKind::Warning
            } else {
                LineKind::Muted
            };
            lines.extend(
                presentation::wrap(text, cells)
                    .into_iter()
                    .map(|line| styled(line, kind)),
            );
        }
        if self.project_actions {
            let add = if self.pure_project_row().is_some() {
                "a Add to favorites · "
            } else {
                ""
            };
            lines.extend(
                presentation::wrap(
                    &format!("Project actions: {add}d Diagnostics · s Show file · Esc Cancel"),
                    cells,
                )
                .into_iter()
                .map(|line| styled(line, LineKind::Muted)),
            );
        }
        if let Some(ask) = &self.truncation {
            lines.extend(
                presentation::wrap(&Self::truncation_prompt(ask), cells)
                    .into_iter()
                    .map(|part| styled(part, LineKind::Warning)),
            );
        }
        if self.suggestion_actions {
            if let Some(row) = self.suggestion_row() {
                let project = if self.project_visible() {
                    " · d Project diagnostics · s Show file"
                } else {
                    ""
                };
                lines.extend(
                    presentation::wrap(
                        &format!(
                    "Suggested: {} — f Forget · n Never suggest · a Add to favorites{project} · Esc Cancel",
                    row.name,
                ),
                        cells,
                    )
                    .into_iter()
                    .map(|text| styled(text, LineKind::Warning)),
                );
            }
        }
        if let Some(notice) = &self.suggestion_feedback {
            lines.extend(
                presentation::wrap(&notice.text, cells)
                    .into_iter()
                    .map(|text| styled(text, notice.kind)),
            );
        }
        let mut feedback = self
            .feedback
            .as_ref()
            .map(|feedback| feedback_lines(feedback, cells))
            .unwrap_or_default();
        if self.project_diagnostics {
            feedback.push(styled("Project diagnostics · Esc Back", LineKind::Warning));
            if let Some(state) = self.project_state() {
                for diagnostic in &state.diagnostics {
                    let entry = diagnostic
                        .index
                        .map(|index| format!("place {} · ", index + 1))
                        .unwrap_or_default();
                    let line = diagnostic
                        .line
                        .map(|line| format!(" · line {line}"))
                        .unwrap_or_default();
                    feedback.extend(detail_lines(
                        &format!(
                            "{entry}{:?}{line}: {}",
                            diagnostic.field, diagnostic.message
                        ),
                        cells,
                        LineKind::Warning,
                    ));
                }
            }
        }
        let footer_for = |paging: bool| -> Vec<StyledLine> {
            places::wrap_items(&self.place_hints(paging), cells)
                .into_iter()
                .chain(places::wrap_items(&self.row_hints(), cells))
                .map(|row| styled(row, LineKind::Muted))
                .collect()
        };
        // The paging hint takes footer rows, so decide on it with those rows counted.
        let mut footer = footer_for(false);
        if self.paged(
            cells,
            &feedback,
            height.saturating_sub(lines.len() + footer.len()),
        ) {
            footer = footer_for(true);
        }
        let budget = height.saturating_sub(lines.len() + footer.len());
        if self.paged(cells, &feedback, budget) {
            lines.extend(self.paged_body(cells, &feedback, budget));
        } else {
            self.detail_view.set((0, 0));
            let budget = budget.saturating_sub(feedback.len());
            lines.extend(feedback);
            lines.extend(self.body_lines(cells, budget));
        }
        while lines.len() + footer.len() < height {
            lines.push(styled("", LineKind::Plain));
        }
        lines.extend(footer);
        lines.truncate(height);
        lines
    }
}

/// Notes on the entry's own line, so an entry that is not selected takes one row.
fn inline(notes: &[(String, LineKind)]) -> String {
    notes
        .iter()
        .map(|(text, _)| format!("  {}", presentation::escape(text)))
        .collect()
}

fn is_suggestion(row: &FolderSearchRow) -> bool {
    row.suggested && row.favorite_id.is_none() && row.project.is_none()
}

pub(crate) fn alias_expectation(
    alias: &quickthorn_api::ResolvedAliasPath,
) -> quickthorn_api::AliasPathExpectation {
    quickthorn_api::AliasPathExpectation {
        dynamic_resolution: alias.dynamic_resolution.clone(),
        text: alias.text.clone(),
        store_revision: alias.store_revision.clone(),
        target: alias.target.clone(),
        directory_intent: alias.directory_intent,
        bare: alias.bare,
    }
}

pub(crate) fn alias_summary(alias: &quickthorn_api::ResolvedAliasPath) -> String {
    format!(
        "{}: {} → {}{}",
        alias.label,
        alias.text,
        alias.display,
        alias
            .connection_label
            .as_ref()
            .map(|c| format!(" ({c})"))
            .unwrap_or_default()
    )
}

pub(crate) fn alias_error(error: &quickthorn_api::AliasPathError) -> String {
    match error {
        quickthorn_api::AliasPathError::DynamicTarget { error, .. } => {
            crate::app::dynamic_targets::error_text(error)
        }
        quickthorn_api::AliasPathError::UnknownAlias {
            entered_name,
            suggestions,
            literal_hint,
            ..
        } => format!(
            "Unknown alias {entered_name}. {} Literal: {literal_hint}",
            suggestions
                .iter()
                .map(|s| format!(
                    "{} ({}) [{}]",
                    s.alias.as_deref().unwrap_or(&s.label),
                    s.label,
                    s.favorite_id
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        quickthorn_api::AliasPathError::AliasUnavailable {
            cause, diagnostic, ..
        } => format!(
            "Aliases unavailable ({cause:?}). {}",
            diagnostic
                .as_deref()
                .unwrap_or("Open Favorites and refresh the store.")
        ),
        quickthorn_api::AliasPathError::InvalidAliasPath { reason, .. } => format!(
            "Invalid alias path ({reason:?}). Use an exact saved alias and stay within its folder."
        ),
        quickthorn_api::AliasPathError::TargetNeedsRepair {
            favorite_id, cause, ..
        } => format!("Favorite {favorite_id} needs repair: {cause}"),
        quickthorn_api::AliasPathError::NotAFolderDestination { favorite_id, .. } => {
            format!("Favorite {favorite_id} is not one folder destination.")
        }
        quickthorn_api::AliasPathError::StaleResolution { .. } => {
            "Alias changed. Review the current destination and activate again.".into()
        }
        quickthorn_api::AliasPathError::LocalOnly {
            alias,
            connection_label,
            ..
        } => format!("@{alias} uses {connection_label}. Open it with quickthorn-cli workspace."),
        quickthorn_api::AliasPathError::NotConnected {
            connection_label, ..
        } => format!("{connection_label} is not connected. Open this favorite first."),
    }
}

const MANAGER_HINTS: [&str; 9] = [
    "Ctrl+A Add",
    "Ctrl+S Save",
    "Esc Cancel",
    "Del Remove",
    "Ctrl+Z Undo",
    "Ctrl+Down Reorder",
    "Ctrl+G Group",
    "Ctrl+F Filter",
    "Ctrl+R Refresh",
];

pub(crate) fn availability_label(availability: &FolderAvailability) -> String {
    match availability {
        FolderAvailability::Ready => "Ready".to_string(),
        FolderAvailability::ConnectionRequired => "Connection required".to_string(),
        FolderAvailability::Repair { reason } => reason.clone(),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct FavoritesManager {
    pub(crate) target_input: Option<String>,
    pub(crate) native_variables: quickthorn_api::NativeVariablePolicy,
    pub(crate) target_edited: bool,
    pub(crate) show_target_binding: Option<String>,
    pub(crate) target_retry: Option<quickthorn_api::DynamicResolveArgs>,
    pub(crate) target_preview: Option<quickthorn_api::DynamicTargetResolution>,
    pub(crate) target_dynamic: bool,
    pub(crate) literal_preview: Option<FavoriteTarget>,
    revision: String,
    entries: Vec<HotlistEntry>,
    groups: Vec<FavoriteGroup>,
    availability: HashMap<String, String>,
    selected: Option<String>,
    draft_name: String,
    group_name: String,
    filter: String,
    filtering: bool,
    naming_group: bool,
    dirty: bool,
    confirm_discard: bool,
    diagnostic: Option<String>,
    error: Option<String>,
    undo_token: Option<String>,
    draft_sides: Vec<DraftSide>,
    focus: usize,
    view_filter_input: Option<String>,
    detail_scroll: usize,
    detail_view: std::cell::Cell<(usize, usize)>,
}

/// One target of the selected record as the editor holds it: displayed order,
/// so a swap exchanges target and preset together.
#[derive(Debug, Clone)]
struct DraftSide {
    path: String,
    target: FavoriteTarget,
    view: Option<FavoriteViewPreset>,
    availability: FolderAvailability,
}

/// Sort presets in cycling order; `None` keeps the current sort.
const SORT_CYCLE: [Option<FavoriteViewSort>; 9] = {
    const fn sort(
        key: FavoriteSortKey,
        direction: FavoriteSortDirection,
    ) -> Option<FavoriteViewSort> {
        Some(FavoriteViewSort { key, direction })
    }
    use FavoriteSortDirection::{Asc, Desc};
    use FavoriteSortKey::{Ext, Mtime, Name, Size};
    [
        None,
        sort(Name, Asc),
        sort(Name, Desc),
        sort(Ext, Asc),
        sort(Ext, Desc),
        sort(Size, Asc),
        sort(Size, Desc),
        sort(Mtime, Asc),
        sort(Mtime, Desc),
    ]
};

impl FavoritesManager {
    pub(crate) fn new() -> Self {
        Self {
            target_input: None,
            native_variables: quickthorn_api::NativeVariablePolicy::Convert,
            target_edited: false,
            show_target_binding: None,
            target_retry: None,
            target_preview: None,
            target_dynamic: false,
            literal_preview: None,
            revision: String::new(),
            entries: Vec::new(),
            groups: Vec::new(),
            availability: HashMap::new(),
            selected: None,
            draft_name: String::new(),
            group_name: String::new(),
            filter: String::new(),
            filtering: false,
            naming_group: false,
            dirty: false,
            confirm_discard: false,
            diagnostic: None,
            error: None,
            undo_token: None,
            draft_sides: Vec::new(),
            focus: 0,
            view_filter_input: None,
            detail_scroll: 0,
            detail_view: std::cell::Cell::new((0, 0)),
        }
    }

    /// PageUp/PageDown: page an overflowing place detail. The draft is untouched.
    pub(crate) fn scroll_details(&mut self, down: bool) {
        let (visible, total) = self.detail_view.get();
        if total <= visible {
            return;
        }
        let step = visible.max(1);
        self.detail_scroll = if down {
            (self.detail_scroll + step).min(total - visible)
        } else {
            self.detail_scroll.saturating_sub(step)
        };
    }

    pub(crate) fn revision(&self) -> &str {
        &self.revision
    }

    pub(crate) fn begin_target(&mut self, toggle: bool) {
        self.target_retry = None;
        let Some(side) = self.draft_sides.get(self.focus) else {
            return;
        };
        let dynamic = matches!(
            side.target,
            FavoriteTarget::Template { .. } | FavoriteTarget::RemoteTemplate { .. }
        );
        self.target_dynamic = if toggle { !dynamic } else { dynamic };
        self.target_input = Some(match &side.target {
            FavoriteTarget::Template { template }
            | FavoriteTarget::RemoteTemplate { template, .. } => template.clone(),
            FavoriteTarget::SavedConnection { relative_path, .. } => relative_path.clone(),
            _ => side.path.clone(),
        });
        self.target_preview = None;
        self.literal_preview = None;
        self.native_variables = quickthorn_api::NativeVariablePolicy::Convert;
        self.target_edited = toggle;
    }
    pub(crate) fn focused_target(&self) -> Option<FavoriteTarget> {
        self.draft_sides.get(self.focus).map(|s| s.target.clone())
    }

    pub(crate) fn draft_target(&self) -> Option<FavoriteTarget> {
        let input = self.target_input.as_ref()?;
        let side = self.draft_sides.get(self.focus)?;
        Some(match &side.target {
            FavoriteTarget::RemoteTemplate { connection_id, .. }
            | FavoriteTarget::SavedConnection { connection_id, .. } => {
                if self.target_dynamic {
                    FavoriteTarget::RemoteTemplate {
                        connection_id: connection_id.clone(),
                        template: input.clone(),
                    }
                } else {
                    FavoriteTarget::SavedConnection {
                        connection_id: connection_id.clone(),
                        relative_path: input.clone(),
                    }
                }
            }
            _ => FavoriteTarget::Template {
                template: input.clone(),
            },
        })
    }
    pub(crate) fn keep_target(&mut self) -> bool {
        let target = if self.target_dynamic {
            self.target_preview
                .as_ref()
                .filter(|p| p.status == quickthorn_api::DynamicResolutionStatus::Complete)
                .and_then(|p| p.canonical_target.clone())
        } else {
            self.literal_preview.clone()
        };
        let Some(target) = target else { return false };
        let Some(side) = self.draft_sides.get_mut(self.focus) else {
            return false;
        };
        side.path = match &target {
            FavoriteTarget::Template { template }
            | FavoriteTarget::RemoteTemplate { template, .. } => template.clone(),
            _ => self.target_input.clone().unwrap_or_default(),
        };
        side.target = target;
        self.target_input = None;
        self.dirty = true;
        true
    }
    pub(crate) fn cancel_target(&mut self) {
        self.target_retry = None;
        self.target_input = None;
        self.target_preview = None;
        self.literal_preview = None;
    }

    pub(crate) fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub(crate) fn group_name(&self) -> &str {
        &self.group_name
    }

    pub(crate) fn filter(&self) -> &str {
        &self.filter
    }

    pub(crate) fn dirty(&self) -> bool {
        self.dirty
    }

    pub(crate) fn undo_token(&self) -> Option<&str> {
        self.undo_token.as_deref()
    }

    pub(crate) fn naming_group(&self) -> bool {
        self.naming_group
    }

    pub(crate) fn group_id_named(&self, name: &str) -> Option<String> {
        self.groups
            .iter()
            .find(|group| group.name == name)
            .map(|group| group.id.clone())
    }

    pub(crate) fn selected_record(&self) -> Option<FavoriteRecord> {
        if self.target_input.is_some() {
            return None;
        }
        let entry = self.selected_entry()?;
        // The draft holds the observed place with the edits made to it: a pair
        // keeps both sides, every target keeps its preset unless it was edited.
        let place_target = |side: &DraftSide| quickthorn_api::FavoritePlaceTarget {
            target: side.target.clone(),
            // An emptied preset is no preset.
            view: side
                .view
                .clone()
                .filter(|view| *view != FavoriteViewPreset::default()),
        };
        let place = match (&entry.kind, self.draft_sides.as_slice()) {
            (quickthorn_api::FavoriteRecordKind::Pair, [left, right]) => {
                quickthorn_api::FavoritePlace::Pair {
                    left: place_target(left),
                    right: place_target(right),
                }
            }
            // A pair observed without its sides cannot be saved faithfully.
            (quickthorn_api::FavoriteRecordKind::Pair, _) => return None,
            (quickthorn_api::FavoriteRecordKind::Folder, [only]) => {
                quickthorn_api::FavoritePlace::Folder(place_target(only))
            }
            (quickthorn_api::FavoriteRecordKind::Folder, _) => return None,
        };
        Some(FavoriteRecord {
            id: entry.id.clone(),
            name: self.draft_name.clone(),
            place,
            group_id: entry.group_id.clone(),
            alias: entry.alias.clone(),
            quick_key: entry.quick_key,
        })
    }

    pub(crate) fn apply_window(&mut self, window: HotlistWindow, preserve_draft: bool) {
        self.revision = window.revision;
        self.entries = window.entries;
        self.groups = window.groups;
        self.diagnostic = window.diagnostic;
        if self
            .selected
            .as_ref()
            .is_none_or(|id| !self.entries.iter().any(|entry| &entry.id == id))
        {
            self.selected = self.entries.first().map(|entry| entry.id.clone());
        }
        if !preserve_draft {
            self.reset_draft();
        }
    }

    pub(crate) fn set_availability(&mut self, availability: HashMap<String, String>) {
        self.availability = availability;
    }

    /// A sidecar notification must not move the editor's metadata baseline,
    /// revision, selected draft, conflict or Undo state.
    pub(crate) fn apply_observations(&mut self, window: HotlistWindow) {
        for entry in &mut self.entries {
            if let Some(current) = window.entries.iter().find(|current| {
                current.id == entry.id
                    && current.target == entry.target
                    && current.kind == entry.kind
                    && current
                        .pair
                        .as_ref()
                        .map(|pair| (&pair.left.target, &pair.right.target))
                        == entry
                            .pair
                            .as_ref()
                            .map(|pair| (&pair.left.target, &pair.right.target))
            }) {
                entry.health.clone_from(&current.health);
                entry.identity.clone_from(&current.identity);
            }
        }
    }

    pub(crate) fn note_mutation(&mut self, revision: String, undo_token: Option<String>) {
        self.revision = revision;
        if undo_token.is_some() {
            self.undo_token = undo_token;
        }
        self.error = None;
        self.dirty = false;
        self.confirm_discard = false;
        self.naming_group = false;
    }

    pub(crate) fn fail(&mut self, message: String) {
        self.error = Some(message);
    }
    pub(crate) fn clear_error(&mut self) {
        self.error = None;
    }

    pub(crate) fn begin_filter(&mut self) {
        self.filtering = true;
        self.filter.clear();
        self.confirm_discard = false;
    }

    pub(crate) fn begin_group(&mut self) {
        self.naming_group = true;
        self.filtering = false;
        self.group_name.clear();
        self.confirm_discard = false;
    }

    pub(crate) fn push_char(&mut self, ch: char) {
        if self.confirm_discard {
            return;
        }
        if let Some(input) = self.view_filter_input.as_mut() {
            if input.len() + ch.len_utf8() <= 1024 {
                input.push(ch);
            }
            return;
        }
        if self.filtering {
            self.filter.push(ch);
            return;
        }
        if self.naming_group {
            self.group_name.push(ch);
            return;
        }
        self.draft_name.push(ch);
        self.dirty = true;
        self.confirm_discard = false;
    }

    pub(crate) fn pop_char(&mut self) {
        if let Some(input) = self.view_filter_input.as_mut() {
            input.pop();
            return;
        }
        if self.filtering {
            self.filter.pop();
            return;
        }
        if self.naming_group {
            self.group_name.pop();
            return;
        }
        if self.draft_name.pop().is_some() {
            self.dirty = true;
        }
    }

    pub(crate) fn clear_filter(&mut self) {
        self.filtering = false;
        self.filter.clear();
    }

    pub(crate) fn move_selection(&mut self, delta: isize) -> bool {
        if self.dirty || self.entries.is_empty() {
            return false;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|id| self.entries.iter().position(|entry| &entry.id == id))
            .unwrap_or(0);
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current
                .saturating_add(delta as usize)
                .min(self.entries.len() - 1)
        };
        self.selected = Some(self.entries[next].id.clone());
        self.reset_draft();
        true
    }

    pub(crate) fn request_discard(&mut self) -> bool {
        if self.filtering {
            return false;
        }
        if !self.dirty {
            return false;
        }
        self.confirm_discard = true;
        true
    }

    pub(crate) fn keep_draft(&mut self) {
        self.confirm_discard = false;
    }

    pub(crate) fn confirm_discard(&self) -> bool {
        self.confirm_discard
    }

    fn reset_draft(&mut self) {
        self.target_input = None;
        self.target_preview = None;
        self.draft_name = self
            .selected_entry()
            .map(|entry| entry.name.clone())
            .unwrap_or_default();
        self.draft_sides = self
            .selected_entry()
            .map(|entry| match (&entry.kind, &entry.pair) {
                (quickthorn_api::FavoriteRecordKind::Pair, Some(pair)) => [&pair.left, &pair.right]
                    .into_iter()
                    .map(|row| DraftSide {
                        path: row.path.as_str().to_string(),
                        target: row.target.clone(),
                        view: row.view.clone(),
                        availability: row.availability.clone(),
                    })
                    .collect(),
                (quickthorn_api::FavoriteRecordKind::Pair, None) => Vec::new(),
                (quickthorn_api::FavoriteRecordKind::Folder, _) => vec![DraftSide {
                    path: entry.path.as_str().to_string(),
                    target: entry.target.clone(),
                    view: entry.view.clone(),
                    availability: FolderAvailability::Ready,
                }],
            })
            .unwrap_or_default();
        self.focus = 0;
        self.detail_scroll = 0;
        self.view_filter_input = None;
        self.dirty = false;
        self.confirm_discard = false;
        self.naming_group = false;
    }

    fn is_pair(&self) -> bool {
        self.draft_sides.len() == 2
    }

    /// Preset edits apply to the focused target and need a plain editor state.
    fn edit_view(&mut self, edit: impl FnOnce(&mut FavoriteViewPreset)) {
        if self.confirm_discard
            || self.filtering
            || self.naming_group
            || self.view_filter_input.is_some()
        {
            return;
        }
        let Some(side) = self.draft_sides.get_mut(self.focus) else {
            return;
        };
        edit(side.view.get_or_insert_with(FavoriteViewPreset::default));
        self.dirty = true;
    }

    /// F2: which side of a pair the preset keys edit.
    pub(crate) fn cycle_focus(&mut self) {
        if self.is_pair() && !self.confirm_discard && self.view_filter_input.is_none() {
            self.focus = 1 - self.focus;
        }
    }

    /// F3: step the focused target's sort through name, extension, size and
    /// modified, ascending then descending, then back to the current sort.
    pub(crate) fn cycle_sort(&mut self) {
        self.edit_view(|view| {
            let at = SORT_CYCLE
                .iter()
                .position(|state| *state == view.sort)
                .unwrap_or(0);
            view.sort = SORT_CYCLE[(at + 1) % SORT_CYCLE.len()];
        });
    }

    /// F4: leave hidden files as they are, show them, or hide them.
    pub(crate) fn cycle_hidden(&mut self) {
        self.edit_view(|view| {
            view.hidden = match view.hidden {
                None => Some(FavoriteHiddenEntries::Show),
                Some(FavoriteHiddenEntries::Show) => Some(FavoriteHiddenEntries::Hide),
                Some(FavoriteHiddenEntries::Hide) => None,
            };
        });
    }

    /// F5: land the cursor on the newest file when the target opens.
    pub(crate) fn toggle_newest_file(&mut self) {
        self.edit_view(|view| {
            view.landing = match view.landing {
                None => Some(FavoriteLanding::NewestFile),
                Some(FavoriteLanding::NewestFile) => None,
            };
        });
    }

    /// F6: type the focused target's arrival filter.
    pub(crate) fn begin_view_filter(&mut self) {
        if self.confirm_discard || self.filtering || self.naming_group {
            return;
        }
        let current = self
            .draft_sides
            .get(self.focus)
            .and_then(|side| side.view.as_ref())
            .and_then(|view| view.filter.clone())
            .unwrap_or_default();
        if !self.draft_sides.is_empty() {
            self.view_filter_input = Some(current);
        }
    }

    pub(crate) fn editing_view_filter(&self) -> bool {
        self.view_filter_input.is_some()
    }

    /// Enter keeps the typed filter in the draft; an empty one clears it.
    pub(crate) fn commit_view_filter(&mut self) {
        let Some(text) = self.view_filter_input.take() else {
            return;
        };
        self.edit_view(|view| view.filter = (!text.is_empty()).then_some(text));
    }

    pub(crate) fn cancel_view_filter(&mut self) {
        self.view_filter_input = None;
    }

    /// F7: exchange the two targets of a pair, each keeping its own preset.
    pub(crate) fn swap_sides(&mut self) {
        if self.is_pair()
            && !self.confirm_discard
            && !self.filtering
            && !self.naming_group
            && self.view_filter_input.is_none()
        {
            self.draft_sides.swap(0, 1);
            self.dirty = true;
        }
    }

    fn selected_entry(&self) -> Option<&HotlistEntry> {
        self.selected
            .as_ref()
            .and_then(|id| self.entries.iter().find(|entry| &entry.id == id))
    }

    fn hints(&self, paging: bool) -> Vec<String> {
        if self.target_input.is_some() {
            let mut hints = vec![
                "Enter Keep canonical target · Esc Cancel target · Ctrl+L Convert/Literal".into(),
            ];
            if let Some(binding) = &self.show_target_binding {
                hints.push(format!("{binding} Show target"));
            }
            return hints;
        }
        if self.view_filter_input.is_some() {
            return vec!["Enter Keep filter".into(), "Esc Cancel filter".into()];
        }
        let mut hints: Vec<String> = MANAGER_HINTS
            .iter()
            .map(|hint| (*hint).to_string())
            .collect();
        if self.draft_sides.is_empty() {
            return hints;
        }
        if self.is_pair() {
            hints.push("F2 Side".into());
        }
        hints.extend([
            "F3 Sort".to_string(),
            "F4 Hidden".into(),
            "F5 Newest file".into(),
            "F6 View filter".into(),
        ]);
        if self.is_pair() {
            hints.push("F7 Swap sides".into());
        }
        hints.push("F8 Add both panes".into());
        hints.push("Ctrl+P Target · Ctrl+T Folder/Dynamic".into());
        if paging {
            hints.push("PgUp/PgDn Details".into());
        }
        hints
    }

    /// The selected record's place: the kind row, each target in full with its
    /// preset, and the row of the view filter being typed.
    fn place_lines(&self, cells: usize) -> Option<PlaceLines> {
        let entry = self.selected_entry()?;
        let pair = self.is_pair();
        let kind = match entry.kind {
            quickthorn_api::FavoriteRecordKind::Pair => "Pair",
            quickthorn_api::FavoriteRecordKind::Folder => "Folder",
        };
        let mut detail = Vec::new();
        for text in
            crate::favorite_observations::labels(entry.health.as_ref(), entry.identity.as_ref())
        {
            detail.extend(wrap_marked("  ", &text, cells));
        }
        for (index, side) in self.draft_sides.iter().enumerate() {
            let label = match (pair, index) {
                (false, _) => "Folder",
                (true, 0) => "Left",
                (true, _) => "Right",
            };
            let marker = if pair && index == self.focus {
                "> "
            } else {
                "  "
            };
            let target = places::side_text(label, &side.path, None, &side.availability);
            detail.extend(wrap_marked(marker, &target, cells));
            if let FavoriteTarget::Template { template }
            | FavoriteTarget::RemoteTemplate { template, .. } = &side.target
            {
                detail.extend(wrap_marked("    ", &format!("Dynamic: {template}"), cells));
            }
            let summary = places::preset_summary(side.view.as_ref());
            let view = if summary.is_empty() {
                "View: unchanged".to_string()
            } else {
                format!("View: {summary}")
            };
            detail.extend(wrap_marked("    ", &view, cells));
        }
        if let Some(input) = &self.target_input {
            detail.extend(wrap_marked(
                "  ",
                &format!(
                    "Type: {} · Target: {input}_ · Native {:?}",
                    if self.target_dynamic {
                        "Dynamic"
                    } else {
                        "Folder"
                    },
                    self.native_variables
                ),
                cells,
            ));
            detail.extend(wrap_marked("  ", "Tokens: {yyyy} {mm} {dd} {yyyy-mm} {yyyy-mm-dd}; local first: {home} {desktop} {documents} {downloads} {repo}; {env:NAME}; local last: {newest:PATTERN}; {{ and }} literal braces. Absolute local path; one base and one newest; no dot or parent segments. Remote: dates and literals only. Limits: 4096 UTF-8 bytes, 32 tokens, 128-byte variable names, 255-byte patterns.", cells));
        }
        if self.target_retry.is_some() {
            detail.extend(wrap_marked(
                "  ",
                "Waiting for a resolver slot · Esc Cancel",
                cells,
            ));
        }
        if let Some(result) = &self.target_preview {
            if let Some(canonical) = &result.canonical_template {
                detail.extend(wrap_marked(
                    "  ",
                    &format!("Canonical before Save: {canonical}"),
                    cells,
                ));
            }
            detail.extend(wrap_marked(
                "  ",
                &crate::app::dynamic_targets::resolution_text(result),
                cells,
            ));
            for warning in &result.warnings {
                let quickthorn_api::DynamicDraftWarning::UndefinedVariable { name } = warning;
                detail.extend(wrap_marked(
                    "  ",
                    &format!("Warning: {name} undefined here; valid syntax can still be saved"),
                    cells,
                ));
            }
        }
        Some(PlaceLines {
            kind: styled(format!("Kind: {kind}"), LineKind::Plain),
            detail,
            editing: self
                .view_filter_input
                .as_ref()
                .map(|input| styled(format!("View filter: {input}_"), LineKind::Warning)),
        })
    }

    /// The manager for a terminal `width` cells wide: details and hints wrap
    /// rather than clip, the hints always keep their rows, and a place detail
    /// taller than the viewport is paged.
    pub(crate) fn styled_lines(&self, width: u16, height: u16) -> Vec<StyledLine> {
        let cells = usize::from(width).max(8);
        let height = usize::from(height);
        let mut lines = vec![
            styled("Favorites manager", LineKind::Plain),
            styled(format!("Filter: {}", self.filter), LineKind::Plain),
            styled(format!("Draft:{}", self.draft_name), LineKind::Plain),
            styled(format!("Group:{}", self.group_name), LineKind::Plain),
        ];
        if self.confirm_discard {
            lines.push(styled(
                "Discard draft? y discards, n keeps editing",
                LineKind::Plain,
            ));
        }
        for text in self
            .error
            .iter()
            .map(|error| format!("Error: {error}"))
            .chain(
                self.diagnostic
                    .iter()
                    .map(|diagnostic| format!("Store: {diagnostic}")),
            )
        {
            lines.extend(
                presentation::wrap(&text, cells)
                    .into_iter()
                    .map(|part| styled(part, LineKind::Warning)),
            );
        }
        let mut entry_lines: Vec<(bool, StyledLine)> = Vec::new();
        if self.entries.is_empty() {
            entry_lines.push((
                false,
                styled(
                    if self.filter.trim().is_empty() {
                        "No favorites"
                    } else {
                        "No match"
                    },
                    LineKind::Plain,
                ),
            ));
        }
        for entry in &self.entries {
            let availability = self
                .availability
                .get(&entry.id)
                .map(String::as_str)
                .unwrap_or("");
            let group = entry
                .group_id
                .as_ref()
                .and_then(|id| self.groups.iter().find(|group| &group.id == id))
                .map(|group| group.name.as_str())
                .unwrap_or("");
            let kind = if entry.kind == quickthorn_api::FavoriteRecordKind::Pair {
                " (pair)"
            } else {
                ""
            };
            let selected = self.selected.as_deref() == Some(entry.id.as_str());
            entry_lines.push((
                selected,
                styled(
                    format!(
                        "Id:{} {}{kind} {} {} {}",
                        entry.id,
                        entry.name,
                        availability,
                        group,
                        crate::favorite_observations::labels(
                            entry.health.as_ref(),
                            entry.identity.as_ref()
                        )
                        .join(" · ")
                    ),
                    if selected {
                        LineKind::Selected
                    } else {
                        LineKind::Plain
                    },
                ),
            ));
        }
        let place = self.place_lines(cells);
        let fixed = place
            .as_ref()
            .map_or(0, |place| 1 + usize::from(place.editing.is_some()));
        let detail_len = place.as_ref().map_or(0, |place| place.detail.len());
        let left = |footer: usize| height.saturating_sub(footer + lines.len());
        // The paging hint takes footer rows, so decide on it with those rows counted.
        // One row is kept for the selected record whatever the detail needs.
        let overflows = |footer: usize| detail_len > 0 && fixed + detail_len + 1 > left(footer);
        let mut footer = places::wrap_items(&self.hints(false), cells);
        if overflows(footer.len()) {
            footer = places::wrap_items(&self.hints(true), cells);
        }
        self.detail_view.set((0, 0));
        match place {
            Some(place) if overflows(footer.len()) => {
                let rows = left(footer.len()).saturating_sub(fixed + 2).max(1);
                let (indicator, window) =
                    detail_window(&place.detail, rows, self.detail_scroll, &self.detail_view);
                lines.push(place.kind);
                lines.push(indicator);
                lines.extend(window);
                lines.extend(place.editing);
                lines.extend(
                    entry_lines
                        .into_iter()
                        .filter(|(selected, _)| *selected)
                        .map(|(_, line)| line),
                );
            }
            place => {
                if let Some(place) = place {
                    lines.push(place.kind);
                    lines.extend(place.detail);
                    lines.extend(place.editing);
                }
                lines.extend(entry_lines.into_iter().map(|(_, line)| line));
            }
        }
        lines.truncate(height.saturating_sub(footer.len()));
        while lines.len() + footer.len() < height {
            lines.push(styled("", LineKind::Plain));
        }
        lines.extend(footer.into_iter().map(|row| styled(row, LineKind::Muted)));
        lines.truncate(height);
        lines
    }
}

/// The selected record's rows in the manager.
struct PlaceLines {
    kind: StyledLine,
    detail: Vec<StyledLine>,
    editing: Option<StyledLine>,
}

/// Wrapped text whose first row starts with `marker` and later rows are
/// indented to match.
fn wrap_marked(marker: &str, text: &str, cells: usize) -> Vec<StyledLine> {
    let indent = " ".repeat(marker.len().max(4));
    presentation::wrap(text, cells.saturating_sub(indent.len()).max(1))
        .into_iter()
        .enumerate()
        .map(|(index, part)| {
            let prefix = if index == 0 { marker } else { indent.as_str() };
            styled(format!("{prefix}{part}"), LineKind::Plain)
        })
        .collect()
}

#[cfg(test)]
mod scoped_binding_tests {
    use super::*;

    #[test]
    fn picker_hints_use_supplied_transfer_and_navigation_bindings() {
        let context = serde_json::from_value(serde_json::json!({
            "source":{"pane":"left","tab":1,"route_generation":0},
            "other":{"pane":"right","tab":2,"route_generation":0}
        }))
        .expect("context");
        let mut picker = FavoritesPicker::new(context, 5);
        let bindings = quickthorn_api::FolderPickerBindings {
            copy_here: Some("Ctrl+K, Ctrl+C".into()),
            move_here: None,
            new_tab: "Ctrl+T".into(),
            ..Default::default()
        };
        picker.apply_search(FolderSearchWindow {
            project: None,
            entry: None,
            mode: quickthorn_api::FolderSearchMode::Browse,
            generation: 0,
            path_input: false,
            bindings,
            revision: "test".into(),
            store_revision: "test".into(),
            offset: 0,
            total: 0,
            rows: vec![],
            diagnostic: None,
            more: false,
            text: String::new(),
            source: FolderSearchSource::All,
            quick_keys: vec![],
            pairs: vec![],
            pairs_total: 0,
            groups: vec![],
            outline: None,
        });
        let hint = picker.lines(10).pop().expect("hints");
        assert!(hint.contains("Ctrl+K, Ctrl+C Copy here"), "{hint}");
        assert!(hint.contains("Ctrl+T New"), "{hint}");
        assert!(!hint.contains("F6"), "{hint}");
    }
}
