//! Hand-rolled subsequence fuzzy matching over command ids, titles and descriptions
//! (Task 3.4).
//!
//! Deliberately no third-party fuzzy-matcher dependency: subsequence
//! matching plus a documented ranking rule is a few dozen lines, and a real
//! matcher would be its own tech-stack decision the palette's modest needs
//! don't justify (see the group-3 brief).
//!
//! # Ranking rule
//! `query` is matched case-insensitively (ASCII-folded — every command id
//! and title in this codebase is plain ASCII) as a subsequence against a
//! candidate's `id`, then its `title`, then its optional description.
//! A candidate with no subsequence match in any field is dropped. Where
//! a match exists, results are ranked ascending by the tuple:
//!
//! 1. **field** — `0` for a match in `id`, `1` for a match found only in
//!    `title`, and `2` for a description-only match. A palette user typing an
//!    id-like fragment (`nav.`, `parent`) sees id hits first.
//! 2. **start** — the index of the first matched character; an earlier
//!    match ranks higher.
//! 3. **gaps** — the total number of skipped characters between
//!    consecutive matched characters; a contiguous run outranks a
//!    scattered one.
//! 4. **id** — a final, purely lexical tie-break ([`CommandId`]'s `Ord`,
//!    byte-lexicographic) so equal-ranked results are always in the same
//!    order — never insertion-order- or hash-order-dependent — which is
//!    what keeps this deterministic enough for tests (and, eventually, a
//!    snapshot).
//!
//! An empty `query` matches every candidate (trivially, at `(0, 0)`), which
//! falls out of the algorithm below rather than being special-cased —
//! ranking then degenerates to a plain alphabetical-by-id ordering.

use super::meta::CommandMeta;

/// `(start, gaps)` if `query` is a subsequence of `candidate`
/// (case-insensitive, ASCII-folded), else `None`.
fn subsequence_rank(query: &str, candidate: &str) -> Option<(usize, usize)> {
    let candidate_chars: Vec<char> = candidate.chars().collect();
    let mut positions: Vec<usize> = Vec::with_capacity(query.len());
    let mut cursor = 0usize;

    for qc in query.chars() {
        let qc = qc.to_ascii_lowercase();
        let mut found = None;
        while cursor < candidate_chars.len() {
            let at = cursor;
            cursor += 1;
            if candidate_chars[at].to_ascii_lowercase() == qc {
                found = Some(at);
                break;
            }
        }
        positions.push(found?);
    }

    let start = positions.first().copied().unwrap_or(0);
    let gaps: usize = positions.windows(2).map(|w| w[1] - w[0] - 1).sum();
    Some((start, gaps))
}

/// Best `(field, start, gaps)` for one candidate — id, title, then description
/// (see module docs).
fn best_rank(query: &str, meta: &CommandMeta) -> Option<(u8, usize, usize)> {
    if let Some((start, gaps)) = subsequence_rank(query, meta.id.as_str()) {
        return Some((0, start, gaps));
    }
    if let Some((start, gaps)) = subsequence_rank(query, meta.title) {
        return Some((1, start, gaps));
    }
    let (start, gaps) = subsequence_rank(query, meta.description?)?;
    Some((2, start, gaps))
}

/// Rank `candidates` against `query`, per this module's ranking rule.
/// Non-matching candidates are dropped, never erroring — an empty result is
/// the correct answer for a query matching nothing.
pub(crate) fn rank<'a>(
    query: &str,
    candidates: impl Iterator<Item = &'a CommandMeta>,
) -> Vec<&'a CommandMeta> {
    let mut scored: Vec<((u8, usize, usize), &'a CommandMeta)> = candidates
        .filter_map(|meta| best_rank(query, meta).map(|score| (score, meta)))
        .collect();
    scored.sort_by(|(a_score, a_meta), (b_score, b_meta)| {
        a_score.cmp(b_score).then_with(|| a_meta.id.cmp(&b_meta.id))
    });
    scored.into_iter().map(|(_, meta)| meta).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::args::NoArgs;
    use crate::command::meta::{Category, CommandId};

    fn meta(id: &'static str, title: &'static str) -> CommandMeta {
        CommandMeta::new::<NoArgs>(CommandId::new(id), title, Category::Navigation, None)
    }

    #[test]
    fn subsequence_of_title_matches() {
        let commands = [meta("nav.parent", "Go to Parent Directory")];
        let results = rank("gpd", commands.iter());
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id.as_str(), "nav.parent");
    }

    #[test]
    fn descriptive_discovery_terms_match_after_ids_and_titles() {
        let commands = [
            meta("hotlist.go", "Go to Favorite")
                .with_description("Favorites, bookmarks and folder navigation"),
            meta("test.bookmarks", "Bookmarks"),
        ];
        let matches = rank("bookmarks", commands.iter());
        assert_eq!(
            matches
                .iter()
                .map(|meta| meta.id.as_str())
                .collect::<Vec<_>>(),
            ["test.bookmarks", "hotlist.go"]
        );
    }

    #[test]
    fn non_matching_query_returns_empty_not_an_error() {
        let commands = [meta("nav.parent", "Go to Parent Directory")];
        let results = rank("zzz-nomatch-zzz", commands.iter());
        assert!(
            results.is_empty(),
            "a query matching nothing must return an empty Vec"
        );
    }

    #[test]
    fn id_match_ranks_above_title_only_match() {
        let commands = [
            // "switch" is a literal substring of the id, not the title.
            meta("panel.switch", "Change Active Pane"),
            // "switch" only appears in the title here.
            meta("panel.other", "Switch Focus"),
        ];
        let results = rank("switch", commands.iter());
        let ids: Vec<&str> = results.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["panel.switch", "panel.other"],
            "a match in the id must outrank a match confined to the title"
        );
    }

    #[test]
    fn earlier_and_more_contiguous_matches_rank_higher() {
        let commands = [
            meta("b.late", "xxab"),      // "ab" starts late (index 2)
            meta("a.early", "abxx"),     // "ab" starts at 0, contiguous
            meta("c.scattered", "axxb"), // "ab" starts at 0, scattered
        ];
        let results = rank("ab", commands.iter());
        let ids: Vec<&str> = results.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["a.early", "c.scattered", "b.late"]);
    }

    #[test]
    fn ties_break_by_id_ascending() {
        let commands = [meta("z.same", "match"), meta("a.same", "match")];
        let results = rank("match", commands.iter());
        let ids: Vec<&str> = results.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["a.same", "z.same"],
            "equal-ranked results must break ties by id, deterministically"
        );
    }

    #[test]
    fn matching_is_case_insensitive() {
        let commands = [meta("nav.parent", "Go to Parent Directory")];
        let results = rank("PARENT", commands.iter());
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id.as_str(), "nav.parent");
    }
}
