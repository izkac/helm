//! The TUI History filter (quickthorn-tui spec "TUI History can be filtered, grouped
//! by day and acted on"): `f` cycles the status group, `t` the operation type,
//! `/` edits the path text. Core does the filtering through the History window
//! query; this module only holds the in-memory choice, turns it into the
//! query's `filter`, and words it for the Jobs title and an empty list.

use quickthorn_api::{HistoryCounts, HistoryFilter, OpKind, StatusGroup};

use crate::presentation;

/// The operation types `t` cycles through, after "All types", in the spec's
/// order, with the desktop type menu's labels.
const KINDS: [(OpKind, &str); 9] = [
    (OpKind::Copy, "Copy"),
    (OpKind::Move, "Move"),
    (OpKind::DeleteAndTrash, "Delete & Trash"),
    (OpKind::Rename, "Rename"),
    (OpKind::NewFolder, "New folder"),
    (OpKind::CreateLinks, "Create links"),
    (OpKind::Attributes, "Attributes"),
    (OpKind::Archive, "Archive"),
    (OpKind::Other, "Other"),
];

/// What narrows History while the app runs. `None` means "All".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HistoryFilterState {
    pub(crate) status: Option<StatusGroup>,
    pub(crate) kind: Option<OpKind>,
    /// As typed; blank means no path filter.
    pub(crate) path: String,
}

impl HistoryFilterState {
    /// `f`: All → Problems → Completed → Cancelled → All.
    pub(crate) fn cycle_status(&mut self) {
        self.status = match self.status {
            None => Some(StatusGroup::Problems),
            Some(StatusGroup::Problems) => Some(StatusGroup::Completed),
            Some(StatusGroup::Completed) => Some(StatusGroup::Cancelled),
            Some(StatusGroup::Cancelled) => None,
        };
    }

    /// `t`: All types → each operation type → All types.
    pub(crate) fn cycle_kind(&mut self) {
        let next = match self.kind {
            None => 0,
            Some(kind) => KINDS
                .iter()
                .position(|(candidate, _)| *candidate == kind)
                .map_or(KINDS.len(), |index| index + 1),
        };
        self.kind = KINDS.get(next).map(|(kind, _)| *kind);
    }

    /// The History window query's `filter`, or `None` when nothing narrows
    /// History. `windows` maps a native path (`C:\x`) to the logical form core
    /// matches (`/C/x`).
    pub(crate) fn query(&self, windows: bool) -> Option<HistoryFilter> {
        let filter = HistoryFilter {
            status: self.status,
            kinds: self.kind.into_iter().collect(),
            path: logical_path_text(&self.path, windows),
        };
        (filter != HistoryFilter::default()).then_some(filter)
    }

    /// Whether anything narrows History (a blank path does not).
    pub(crate) fn is_filtered(&self) -> bool {
        self.query(false).is_some()
    }
}

fn kind_label(kind: OpKind) -> &'static str {
    KINDS
        .iter()
        .find(|(candidate, _)| *candidate == kind)
        .map_or("Other", |(_, label)| label)
}

fn status_label(status: Option<StatusGroup>) -> &'static str {
    match status {
        None => "All",
        Some(StatusGroup::Problems) => "Problems",
        Some(StatusGroup::Completed) => "Completed",
        Some(StatusGroup::Cancelled) => "Cancelled",
    }
}

/// The path text as core matches it: on Windows, `C:\x` becomes `/C/x`,
/// `\\server\share\x` becomes `/:unc/server/share/x` (the form
/// `VPath::from_windows_unc` gives) and other backslashes become `/`. `None`
/// for blank text.
pub(crate) fn logical_path_text(text: &str, windows: bool) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if !windows {
        return Some(text.to_string());
    }
    if let Some(unc) = text.strip_prefix(r"\\") {
        return Some(format!("/:unc/{}", unc.replace('\\', "/")));
    }
    if let [drive, b':', rest @ ..] = text.as_bytes() {
        if drive.is_ascii_alphabetic() && matches!(rest.first(), None | Some(b'\\' | b'/')) {
            let tail = text.get(2..).unwrap_or_default();
            return Some(format!(
                "/{}{}",
                char::from(drive.to_ascii_uppercase()),
                tail.replace('\\', "/")
            ));
        }
    }
    Some(text.replace('\\', "/"))
}

/// The Jobs title while History is shown: `prefix`, the status segments with
/// their counts (the active one in brackets), the type and the path, kept
/// within `max_width` cells by shortening the path first.
pub(crate) fn history_title(
    prefix: &str,
    filter: &HistoryFilterState,
    counts: Option<HistoryCounts>,
    max_width: usize,
) -> String {
    let segment = |status: Option<StatusGroup>, count: Option<u64>| {
        let text = match count {
            Some(count) => format!("{} {count}", status_label(status)),
            None => status_label(status).to_string(),
        };
        if status == filter.status {
            format!("[{text}]")
        } else {
            text
        }
    };
    let mut parts = match counts {
        Some(counts) => {
            let all = counts
                .problems
                .saturating_add(counts.completed)
                .saturating_add(counts.cancelled);
            vec![
                segment(None, Some(all)),
                segment(Some(StatusGroup::Problems), Some(counts.problems)),
                segment(Some(StatusGroup::Completed), Some(counts.completed)),
                segment(Some(StatusGroup::Cancelled), Some(counts.cancelled)),
            ]
        }
        None => vec![segment(filter.status, None)],
    };
    if let Some(kind) = filter.kind {
        parts.push(kind_label(kind).to_string());
    }
    let head = format!("{prefix} · {}", parts.join(" · "));
    let path = filter.path.trim();
    if path.is_empty() {
        return format!("{head} ");
    }
    let full = format!("{head} · path \"{}\" ", presentation::escape(path));
    if presentation::width(&full) <= max_width {
        return full;
    }
    let room =
        max_width.saturating_sub(presentation::width(&head) + presentation::width(" · path \"\" "));
    format!("{head} · path \"{}\" ", presentation::clip(path, room, ""))
}

/// What an empty filtered History says, naming the filter that emptied it:
/// "No problems in History", `No History entries match "lisbon"`.
pub(crate) fn history_empty_text(filter: &HistoryFilterState) -> String {
    let kind = filter.kind.map(|kind| kind_label(kind).to_lowercase());
    let operations = kind.as_ref().map_or_else(
        || "operations".to_string(),
        |kind| format!("{kind} operations"),
    );
    let subject = match filter.status {
        Some(StatusGroup::Problems) if kind.is_none() => "problems".to_string(),
        Some(StatusGroup::Problems) => format!("{operations} with problems"),
        Some(StatusGroup::Completed) => format!("completed {operations}"),
        Some(StatusGroup::Cancelled) => format!("cancelled {operations}"),
        None if kind.is_none() => "History entries".to_string(),
        None => operations,
    };
    let path = filter.path.trim();
    if path.is_empty() {
        format!("No {subject} in History")
    } else {
        format!("No {subject} match \"{}\"", presentation::escape(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(status: Option<StatusGroup>, kind: Option<OpKind>, path: &str) -> HistoryFilterState {
        HistoryFilterState {
            status,
            kind,
            path: path.to_string(),
        }
    }

    #[test]
    fn history_view_f_cycles_status_and_t_cycles_type_in_spec_order() {
        let mut filter = HistoryFilterState::default();
        let mut statuses = Vec::new();
        for _ in 0..4 {
            filter.cycle_status();
            statuses.push(filter.status);
        }
        assert_eq!(
            statuses,
            [
                Some(StatusGroup::Problems),
                Some(StatusGroup::Completed),
                Some(StatusGroup::Cancelled),
                None
            ]
        );

        let mut kinds = Vec::new();
        for _ in 0..=KINDS.len() {
            filter.cycle_kind();
            kinds.push(filter.kind);
        }
        assert_eq!(
            kinds,
            [
                Some(OpKind::Copy),
                Some(OpKind::Move),
                Some(OpKind::DeleteAndTrash),
                Some(OpKind::Rename),
                Some(OpKind::NewFolder),
                Some(OpKind::CreateLinks),
                Some(OpKind::Attributes),
                Some(OpKind::Archive),
                Some(OpKind::Other),
                None
            ]
        );
    }

    #[test]
    fn history_view_query_sends_only_what_narrows_history() {
        assert_eq!(HistoryFilterState::default().query(true), None);
        assert!(!state(None, None, "   ").is_filtered());
        assert_eq!(state(None, None, "   ").query(true), None);
        assert_eq!(
            state(Some(StatusGroup::Problems), Some(OpKind::Move), " photos ").query(false),
            Some(HistoryFilter {
                status: Some(StatusGroup::Problems),
                kinds: vec![OpKind::Move],
                path: Some("photos".into()),
            })
        );
        assert!(state(Some(StatusGroup::Cancelled), None, "").is_filtered());
        assert_eq!(
            state(None, None, r"C:\Users\me").query(true),
            Some(HistoryFilter {
                status: None,
                kinds: Vec::new(),
                path: Some("/C/Users/me".into()),
            })
        );
    }

    #[test]
    fn history_view_path_text_maps_native_windows_paths_to_logical() {
        assert_eq!(
            logical_path_text(r"C:\Users\me", true).as_deref(),
            Some("/C/Users/me")
        );
        assert_eq!(logical_path_text("d:", true).as_deref(), Some("/D"));
        assert_eq!(
            logical_path_text("e:/Backup/x", true).as_deref(),
            Some("/E/Backup/x")
        );
        assert_eq!(
            logical_path_text(r"\\nas\share\x", true).as_deref(),
            Some("/:unc/nas/share/x")
        );
        assert_eq!(
            logical_path_text(r"photos\2024", true).as_deref(),
            Some("photos/2024")
        );
        // A drive-like word that is not a drive stays text.
        assert_eq!(logical_path_text("ab:c", true).as_deref(), Some("ab:c"));
        assert_eq!(logical_path_text(r"C:\x", false).as_deref(), Some(r"C:\x"));
        assert_eq!(logical_path_text("  ", true), None);
    }

    #[test]
    fn history_view_title_shows_the_filter_and_counts() {
        let counts = HistoryCounts {
            problems: 3,
            completed: 12,
            cancelled: 1,
        };
        let prefix = " Jobs: History | Active 0 | History 16";

        assert_eq!(
            history_title(prefix, &HistoryFilterState::default(), Some(counts), 200),
            " Jobs: History | Active 0 | History 16 · [All 16] · Problems 3 · Completed 12 · Cancelled 1 "
        );
        assert_eq!(
            history_title(
                prefix,
                &state(Some(StatusGroup::Problems), Some(OpKind::DeleteAndTrash), "photos"),
                Some(counts),
                200
            ),
            " Jobs: History | Active 0 | History 16 · All 16 · [Problems 3] · Completed 12 · Cancelled 1 · Delete & Trash · path \"photos\" "
        );
        assert_eq!(
            history_title(
                prefix,
                &state(Some(StatusGroup::Cancelled), None, ""),
                None,
                200
            ),
            " Jobs: History | Active 0 | History 16 · [Cancelled] "
        );
    }

    #[test]
    fn history_view_title_shortens_the_path_first() {
        let counts = HistoryCounts {
            problems: 3,
            completed: 12,
            cancelled: 1,
        };
        let prefix = " Jobs: History | Active 0 | History 16";
        let filter = state(None, None, "a-very-long-folder-name/with/many/levels");
        let full = history_title(prefix, &filter, Some(counts), 500);
        let width = crate::presentation::width(&full) - 20;

        let title = history_title(prefix, &filter, Some(counts), width);

        assert!(crate::presentation::width(&title) <= width, "{title}");
        assert!(
            title.contains("Problems 3 · Completed 12 · Cancelled 1 · path \"a-very"),
            "{title}"
        );
        assert!(title.ends_with("...\" "), "{title}");
    }

    #[test]
    fn history_view_empty_text_names_the_filter() {
        assert_eq!(
            history_empty_text(&state(Some(StatusGroup::Problems), None, "")),
            "No problems in History"
        );
        assert_eq!(
            history_empty_text(&state(Some(StatusGroup::Problems), Some(OpKind::Copy), "")),
            "No copy operations with problems in History"
        );
        assert_eq!(
            history_empty_text(&state(
                Some(StatusGroup::Completed),
                Some(OpKind::DeleteAndTrash),
                ""
            )),
            "No completed delete & trash operations in History"
        );
        assert_eq!(
            history_empty_text(&state(None, None, " lisbon ")),
            "No History entries match \"lisbon\""
        );
        assert_eq!(
            history_empty_text(&state(Some(StatusGroup::Cancelled), None, "x")),
            "No cancelled operations match \"x\""
        );
    }
}
