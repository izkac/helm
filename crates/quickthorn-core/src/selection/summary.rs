//! Bounded whole-selection aggregates. Callers supply already-resolved
//! entry facts; this module never walks a listing or exports identities.

use quickthorn_api::SelectionSummary;

/// One selected identity's facts for [`summarize_selection_entries`].
///
/// The session sets `is_parent` from the view's parent-entry flag. Tests may
/// inject a flagged identity directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionEntryInput {
    pub is_parent: bool,
    pub in_view: bool,
    pub is_dir: bool,
    pub size: u64,
    pub size_known: bool,
}

/// Fold selected-entry facts into bounded aggregates. Parent-flagged
/// identities are omitted; unknown sizes are counted rather than treated
/// as zero bytes.
pub fn summarize_selection_entries(
    entries: impl IntoIterator<Item = SelectionEntryInput>,
    revision: u64,
) -> SelectionSummary {
    let mut selected_count = 0u64;
    let mut hidden_selected_count = 0u64;
    let mut known_bytes = 0u64;
    let mut unknown_size_count = 0u64;
    for entry in entries {
        if entry.is_parent {
            continue;
        }
        selected_count += 1;
        if !entry.in_view {
            hidden_selected_count += 1;
        }
        if entry.size_known {
            known_bytes = known_bytes.saturating_add(entry.size);
        } else {
            unknown_size_count += 1;
        }
    }
    SelectionSummary {
        selected_count,
        hidden_selected_count,
        known_bytes,
        unknown_size_count,
        revision,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_flag_excludes_the_decoy_bytes_and_count() {
        let kept = 17;
        let hidden = 8;
        let decoy = 999;
        let summary = summarize_selection_entries(
            [
                SelectionEntryInput {
                    is_parent: false,
                    in_view: true,
                    is_dir: false,
                    size: kept,
                    size_known: true,
                },
                SelectionEntryInput {
                    is_parent: true,
                    in_view: true,
                    is_dir: true,
                    size: decoy,
                    size_known: true,
                },
                SelectionEntryInput {
                    is_parent: false,
                    in_view: false,
                    is_dir: false,
                    size: hidden,
                    size_known: true,
                },
            ],
            4,
        );
        assert_eq!(summary.selected_count, 2);
        assert_eq!(summary.hidden_selected_count, 1);
        assert_eq!(summary.known_bytes, kept + hidden);
        assert_eq!(summary.unknown_size_count, 0);
        assert_eq!(summary.revision, 4);
    }
}
