//! Favorite places in the terminal: wording only. Core decides which tabs open,
//! which side fails and what Undo open reverts; this module names the outcomes
//! and never builds a path or an identity from a display string.

use quickthorn_api::{
    ApiError, ApiErrorKind, FavoriteHiddenEntries, FavoriteLanding, FavoritePairSideRow,
    FavoriteSortDirection, FavoriteSortKey, FavoriteViewPreset, FolderAvailability,
    GroupEntryOutcome, PairOpenResult, PairSide, PaneSide, PlaceOpenOutcome, UndoOpenResult,
    UndoOpenTabOutcome, PLACE_GROUP_TAB_LIMIT,
};

use crate::presentation;

/// The per-activation group tab cap frozen by the contract.
pub(crate) const GROUP_TAB_LIMIT: u64 = PLACE_GROUP_TAB_LIMIT;

pub(crate) fn pane_name(pane: PaneSide) -> &'static str {
    match pane {
        PaneSide::Left => "left pane",
        PaneSide::Right => "right pane",
    }
}

pub(crate) fn side_name(side: PairSide) -> &'static str {
    match side {
        PairSide::Left => "Left",
        PairSide::Right => "Right",
    }
}

fn sort_key_name(key: FavoriteSortKey) -> &'static str {
    match key {
        FavoriteSortKey::Name => "name",
        FavoriteSortKey::Ext => "extension",
        FavoriteSortKey::Size => "size",
        FavoriteSortKey::Mtime => "modified",
    }
}

fn sort_direction_name(direction: FavoriteSortDirection) -> &'static str {
    match direction {
        FavoriteSortDirection::Asc => "ascending",
        FavoriteSortDirection::Desc => "descending",
    }
}

/// Concise, ordered preset summary; empty when the target keeps the current view.
pub(crate) fn preset_summary(view: Option<&FavoriteViewPreset>) -> String {
    let Some(view) = view else {
        return String::new();
    };
    let mut parts = Vec::new();
    if let Some(sort) = view.sort {
        parts.push(format!(
            "Sort {} {}",
            sort_key_name(sort.key),
            sort_direction_name(sort.direction)
        ));
    }
    if let Some(filter) = &view.filter {
        parts.push(format!("Filter \"{filter}\""));
    }
    match view.hidden {
        Some(FavoriteHiddenEntries::Show) => parts.push("Show hidden files".into()),
        Some(FavoriteHiddenEntries::Hide) => parts.push("Hide hidden files".into()),
        None => {}
    }
    if view.landing == Some(FavoriteLanding::NewestFile) {
        parts.push("Newest file".into());
    }
    parts.join(" · ")
}

/// Cache-only availability note for one stored side; ready sides say nothing.
pub(crate) fn availability_note(availability: &FolderAvailability) -> &'static str {
    match availability {
        FolderAvailability::Ready => "",
        FolderAvailability::ConnectionRequired => "Connect on Open",
        FolderAvailability::Repair { .. } => "Needs repair",
    }
}

/// `Left: <full target> (preset · availability)` for one stored side.
pub(crate) fn side_line(label: &str, row: &FavoritePairSideRow) -> String {
    side_text(
        label,
        row.path.as_str(),
        row.view.as_ref(),
        &row.availability,
    )
}

pub(crate) fn side_text(
    label: &str,
    path: &str,
    view: Option<&FavoriteViewPreset>,
    availability: &FolderAvailability,
) -> String {
    let summary = preset_summary(view);
    let note = availability_note(availability);
    let detail = [summary.as_str(), note]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    if detail.is_empty() {
        format!("{label}: {path}")
    } else {
        format!("{label}: {path} ({detail})")
    }
}

/// How a feedback line reads: ok and reused are clean, the rest need attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Ok,
    Reused,
    Pending,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FeedbackLine {
    pub(crate) tone: Tone,
    pub(crate) text: String,
}

/// One place activation's visible result, with whether Undo open can revert it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlaceFeedback {
    pub(crate) title: String,
    pub(crate) lines: Vec<FeedbackLine>,
    pub(crate) undo_available: bool,
}

impl PlaceFeedback {
    fn new(title: impl Into<String>, lines: Vec<FeedbackLine>, undo_available: bool) -> Self {
        Self {
            title: title.into(),
            lines,
            undo_available,
        }
    }

    pub(crate) fn notice(title: impl Into<String>) -> Self {
        Self::new(title, Vec::new(), false)
    }

    /// A refusal: the title and the one cause.
    pub(crate) fn failure(title: impl Into<String>, cause: impl Into<String>) -> Self {
        Self::new(title, vec![line(Tone::Failed, cause)], false)
    }

    pub(crate) fn clean(&self) -> bool {
        self.lines
            .iter()
            .all(|line| matches!(line.tone, Tone::Ok | Tone::Reused))
    }

    /// One status-bar line: the title, the first thing that needs attention
    /// and, when a receipt exists, where Undo open lives.
    pub(crate) fn status(&self, undo_hint: &str) -> String {
        let mut text = self.title.clone();
        if let Some(problem) = self
            .lines
            .iter()
            .find(|line| !matches!(line.tone, Tone::Ok | Tone::Reused))
        {
            text.push_str(": ");
            text.push_str(&problem.text);
        }
        if self.undo_available {
            text.push_str(". ");
            text.push_str(undo_hint);
        }
        text
    }
}

/// Where Undo open lives, from the effective picker-scoped binding: its key in
/// the Favorites picker, or command search when the user unbound it.
pub(crate) fn undo_open_hint(key: Option<&str>) -> String {
    match key {
        Some(key) => format!("Undo open: {key} in the Favorites picker"),
        None => "Undo open: command search (Undo Open)".to_string(),
    }
}

/// Friendly text for the typed place errors a palette or shortcut can raise;
/// `None` for any other error.
pub(crate) fn place_error_text(error: &ApiError) -> Option<String> {
    match &error.kind {
        ApiErrorKind::NothingToUndoOpen => Some("Nothing to undo open".into()),
        ApiErrorKind::GroupEmpty => {
            Some("This group has no single-folder favorites to open as tabs.".into())
        }
        ApiErrorKind::GroupExceedsTabLimit { eligible, limit } => Some(format!(
            "This group has {eligible} folders; only the first {limit} open as tabs. Open it from the Favorites picker to confirm."
        )),
        ApiErrorKind::PairSideInvalid { sides, .. } => {
            let named = sides
                .iter()
                .map(|side| format!("{} side", side_name(*side)))
                .collect::<Vec<_>>()
                .join(" and ");
            Some(format!(
                "{named} cannot open, so nothing changed. {}",
                error.reason
            ))
        }
        _ => None,
    }
}

/// Add both panes: a refused side is named by its pane.
pub(crate) fn both_panes_failure_text(error: &ApiError) -> String {
    match &error.kind {
        ApiErrorKind::FavoriteValidation { field } if field == "left" || field == "right" => {
            format!(
                "{} pane: {}",
                if field == "left" { "Left" } else { "Right" },
                error.reason
            )
        }
        _ => error.reason.clone(),
    }
}

fn line(tone: Tone, text: impl Into<String>) -> FeedbackLine {
    FeedbackLine {
        tone,
        text: text.into(),
    }
}

fn describe_outcome(outcome: &PlaceOpenOutcome) -> (Tone, String) {
    match outcome {
        PlaceOpenOutcome::Opened { .. } => (Tone::Ok, "opened".into()),
        PlaceOpenOutcome::Reused { .. } => (Tone::Reused, "already open, reused".into()),
        PlaceOpenOutcome::PendingConnection { .. } => {
            (Tone::Pending, "waiting for the connection".into())
        }
        PlaceOpenOutcome::Failed { error, tab } => {
            let action = error
                .action
                .as_deref()
                .filter(|action| !action.is_empty())
                .map(|action| format!(" - {action}"))
                .unwrap_or_default();
            let recovery = if tab.is_some() {
                "; its tab stays open for recovery"
            } else {
                ""
            };
            (
                Tone::Failed,
                format!("failed, {}{action}{recovery}", error.reason),
            )
        }
        PlaceOpenOutcome::Stale { .. } => (
            Tone::Failed,
            "not opened because the pane changed first".into(),
        ),
        PlaceOpenOutcome::Skipped { reason } => match reason {
            quickthorn_api::PlaceSkipReason::NeedsRepair { reason } => {
                (Tone::Skipped, format!("skipped, needs repair ({reason})"))
            }
        },
    }
}

/// A pair activation: each side by name, target and the pane it went to.
pub(crate) fn describe_pair(
    result: &PairOpenResult,
    name: &str,
    paths: [&str; 2],
) -> PlaceFeedback {
    let lines: Vec<FeedbackLine> = [
        (PairSide::Left, &result.left, paths[0]),
        (PairSide::Right, &result.right, paths[1]),
    ]
    .into_iter()
    .map(|(side, placed, path)| {
        let (tone, text) = describe_outcome(&placed.outcome);
        line(
            tone,
            format!(
                "{} side ({path}) in the {}: {text}",
                side_name(side),
                pane_name(placed.pane)
            ),
        )
    })
    .collect();
    let title = if lines
        .iter()
        .all(|line| matches!(line.tone, Tone::Ok | Tone::Reused))
    {
        format!("Opened pair {name}")
    } else {
        format!("Pair {name} opened with problems")
    };
    PlaceFeedback::new(title, lines, result.undo_available)
}

/// The shared fields of Open group as tabs and of its `GroupNothingOpened` detail.
pub(crate) struct GroupSummary<'a> {
    pub(crate) entries: &'a [GroupEntryOutcome],
    pub(crate) not_attempted: u64,
    pub(crate) skipped_pair_ids: &'a [String],
    pub(crate) skipped_pairs: u64,
    pub(crate) pane: Option<PaneSide>,
    pub(crate) undo_available: bool,
}

fn plural<'a>(count: u64, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 {
        one
    } else {
        many
    }
}

pub(crate) fn describe_group(
    summary: &GroupSummary<'_>,
    name_of: &dyn Fn(&str) -> String,
    group_name: &str,
) -> PlaceFeedback {
    // An entry already open in its tab is as good as one just opened.
    let opened = summary
        .entries
        .iter()
        .filter(|entry| {
            matches!(
                entry.outcome,
                PlaceOpenOutcome::Opened { .. } | PlaceOpenOutcome::Reused { .. }
            )
        })
        .count();
    let total = summary.entries.len();
    let location = summary
        .pane
        .map(|pane| format!(" in the {}", pane_name(pane)))
        .unwrap_or_default();
    let mut lines = vec![line(
        if opened > 0 { Tone::Ok } else { Tone::Failed },
        format!(
            "{opened} of {total} {} opened{location}",
            plural(total as u64, "folder", "folders")
        ),
    )];
    for entry in summary.entries {
        if matches!(entry.outcome, PlaceOpenOutcome::Opened { .. }) {
            continue;
        }
        let (tone, text) = describe_outcome(&entry.outcome);
        lines.push(line(tone, format!("{}: {text}", name_of(&entry.id))));
    }
    if summary.not_attempted > 0 {
        lines.push(line(
            Tone::Skipped,
            format!(
                "{} more {} not opened (limit {GROUP_TAB_LIMIT})",
                summary.not_attempted,
                plural(summary.not_attempted, "folder was", "folders were")
            ),
        ));
    }
    for id in summary.skipped_pair_ids {
        lines.push(line(
            Tone::Skipped,
            format!(
                "Skipped pair {} (pairs open from their own row)",
                name_of(id)
            ),
        ));
    }
    let rest = summary
        .skipped_pairs
        .saturating_sub(summary.skipped_pair_ids.len() as u64);
    if rest > 0 {
        lines.push(line(
            Tone::Skipped,
            format!(
                "{rest} more {} skipped (pairs open from their own rows)",
                plural(rest, "pair was", "pairs were")
            ),
        ));
    }
    let problems = lines[1..]
        .iter()
        .any(|line| !matches!(line.tone, Tone::Ok | Tone::Reused));
    let title = if opened == 0 {
        format!("Nothing opened from group {group_name}")
    } else if problems {
        format!("Group {group_name} opened with problems")
    } else {
        format!("Opened group {group_name}")
    };
    PlaceFeedback::new(title, lines, summary.undo_available)
}

pub(crate) fn describe_undo(result: &UndoOpenResult) -> PlaceFeedback {
    let count = |wanted: UndoOpenTabOutcome| {
        result
            .tabs
            .iter()
            .filter(|tab| tab.outcome == wanted)
            .count()
    };
    let closed = count(UndoOpenTabOutcome::Closed);
    let returned = count(UndoOpenTabOutcome::Returned);
    let mut parts = Vec::new();
    if closed > 0 {
        parts.push(format!("{closed} closed"));
    }
    if returned > 0 {
        parts.push(format!(
            "{returned} returned to {}",
            if returned == 1 {
                "its previous folder"
            } else {
                "their previous folders"
            }
        ));
    }
    let summary = if parts.is_empty() {
        "No tabs were closed".to_string()
    } else {
        parts.join(", ")
    };
    let mut lines = vec![line(Tone::Ok, summary)];
    for tab in &result.tabs {
        let (tone, note) = match tab.outcome {
            UndoOpenTabOutcome::Closed | UndoOpenTabOutcome::Returned => continue,
            UndoOpenTabOutcome::Changed => (Tone::Reused, "was left open because it changed"),
            UndoOpenTabOutcome::KeptLastTab => (
                Tone::Reused,
                "was kept because it is the last tab in its pane",
            ),
            UndoOpenTabOutcome::Gone => (Tone::Skipped, "was already closed"),
        };
        lines.push(line(
            tone,
            format!(
                "Tab {} in the {} {note}",
                tab.tab.get(),
                pane_name(tab.pane)
            ),
        ));
    }
    PlaceFeedback::new("Undo open", lines, false)
}

pub(crate) fn nothing_to_undo() -> PlaceFeedback {
    PlaceFeedback::notice("Nothing to undo open")
}

/// A synchronous pair refusal: every failing side is named with its stored
/// target, and nothing changed. `None` when the error is not that refusal.
pub(crate) fn pair_failure(
    error: &ApiError,
    name: &str,
    paths: [&str; 2],
) -> Option<PlaceFeedback> {
    let ApiErrorKind::PairSideInvalid { sides, .. } = &error.kind else {
        return None;
    };
    let named = sides
        .iter()
        .map(|side| {
            let path = match side {
                PairSide::Left => paths[0],
                PairSide::Right => paths[1],
            };
            format!("{} side ({path})", side_name(*side))
        })
        .collect::<Vec<_>>()
        .join(" and ");
    Some(PlaceFeedback::new(
        format!("Pair {name} cannot open: nothing changed"),
        vec![
            line(Tone::Failed, format!("{named} cannot open")),
            line(Tone::Failed, error.reason.clone()),
        ],
        false,
    ))
}

/// Greedy-wrap `items` (joined by two spaces) into rows no wider than `cells`.
pub(crate) fn wrap_items(items: &[String], cells: usize) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    for item in items {
        match rows.last_mut() {
            Some(row) if presentation::width(row) + 2 + presentation::width(item) <= cells => {
                row.push_str("  ");
                row.push_str(item);
            }
            _ => rows.push(item.clone()),
        }
    }
    rows
}
