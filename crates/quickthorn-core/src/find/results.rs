//! The find session's refined result view (workspace-find-redesign 7.4).
//!
//! A [`ResultView`] orders hit ids — each hit's discovery number, its index
//! in the session's append-only hit list — over the COMPLETE collected set:
//! a text filter keeps some, a sort key orders them, and every key breaks
//! ties by ascending hit id so equal keys never trade places. Nothing here
//! touches a provider; the walk is never repeated or resumed.
//!
//! Hits are absorbed lazily: a live read ([`ResultView::absorb`]) folds in
//! whatever the walk published since the last one — appended in discovery
//! order, merged into place under an explicit sort — and moves the view
//! generation on. A page pinned to a generation is cut from the view as it
//! stands, so a caller paging a snapshot is not disturbed by the walk; once
//! a refine or a live read has moved the view on, the pin is refused. The
//! cursor is a hit id, so no reordering can move it onto another hit.

use std::cmp::Ordering;

use quickthorn_api::{FindResultCursor, FindResultHit, FindResultSort};

use super::engine::FindHit;
use crate::error::{CoreError, Result};
use crate::listing::natural_cmp;
use crate::name_filter::FindNameMatcher;

/// One hit's sort value, computed once per comparison side.
enum SortValue {
    Id,
    Name(String),
    Size(u64),
    Modified(Option<i64>),
}

impl SortValue {
    fn of(sort: FindResultSort, hit: &FindHit) -> Self {
        match sort {
            FindResultSort::Discovery => Self::Id,
            FindResultSort::Name => Self::Name(hit.display_name.to_lowercase()),
            FindResultSort::Size => Self::Size(hit.size),
            FindResultSort::Modified => Self::Modified(hit.mtime),
        }
    }

    /// Key order alone (both sides come from one sort key).
    fn cmp_key(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Name(a), Self::Name(b)) => natural_cmp(a, b),
            (Self::Size(a), Self::Size(b)) => a.cmp(b),
            // `None` (no modified time) before every dated hit.
            (Self::Modified(a), Self::Modified(b)) => a.cmp(b),
            _ => Ordering::Equal,
        }
    }
}

/// See the module docs.
pub(crate) struct ResultView {
    filter_text: String,
    /// `None` = no filter (every hit).
    filter: Option<FindNameMatcher>,
    sort: FindResultSort,
    descending: bool,
    /// Hit ids in view order.
    order: Vec<usize>,
    /// Hits `0..absorbed` have been considered by this view.
    absorbed: usize,
    generation: u64,
    /// The result cursor, by hit id.
    cursor: Option<usize>,
}

impl ResultView {
    /// Discovery order, no filter, no cursor, nothing absorbed yet.
    pub(crate) fn new() -> Self {
        Self {
            filter_text: String::new(),
            filter: None,
            sort: FindResultSort::Discovery,
            descending: false,
            order: Vec::new(),
            absorbed: 0,
            generation: 0,
            cursor: None,
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn absorbed(&self) -> usize {
        self.absorbed
    }

    pub(crate) fn filtered(&self) -> usize {
        self.order.len()
    }

    pub(crate) fn filter_text(&self) -> &str {
        &self.filter_text
    }

    pub(crate) fn sort(&self) -> FindResultSort {
        self.sort
    }

    pub(crate) fn descending(&self) -> bool {
        self.descending
    }

    pub(crate) fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    /// Place the cursor on hit `hit` (callers check it exists).
    pub(crate) fn set_cursor(&mut self, hit: usize) {
        self.cursor = Some(hit);
    }

    /// The cursor's hit and its position in the view (`None` while the
    /// filter hides it).
    pub(crate) fn cursor_info(&self) -> Option<FindResultCursor> {
        let hit = self.cursor?;
        Some(FindResultCursor {
            hit: hit as u64,
            position: self
                .order
                .iter()
                .position(|&id| id == hit)
                .map(|position| position as u64),
        })
    }

    /// Replace the whole view spec and rebuild it over every hit in `hits`
    /// (the complete collected set). `filter` is case-insensitive text read
    /// the way `find.start`'s `text` name mode reads a pattern (`;`
    /// alternatives, a part with `*`/`?` is a wildcard) and matched against
    /// each hit's name and its full path; empty = no filter.
    pub(crate) fn refine(
        &mut self,
        hits: &[FindHit],
        filter: String,
        sort: FindResultSort,
        descending: bool,
    ) -> Result<()> {
        if filter.len() > quickthorn_api::FIND_QUERY_TEXT_MAX_BYTES {
            return Err(CoreError::InvalidArguments {
                id: "find.refine".into(),
                message: format!(
                    "the filter is {} bytes; at most {} are allowed",
                    filter.len(),
                    quickthorn_api::FIND_QUERY_TEXT_MAX_BYTES
                ),
            });
        }
        let matcher = if filter.trim().is_empty() {
            None
        } else {
            Some(FindNameMatcher::with_mode(
                &filter,
                false,
                quickthorn_api::FindNameMode::Text,
            )?)
        };
        self.filter_text = filter;
        self.filter = matcher;
        self.sort = sort;
        self.descending = descending;
        let mut kept = self.matching(hits, 0);
        kept.sort_by(|a, b| self.cmp_values(&a.0, a.1, &b.0, b.1));
        self.order = kept.into_iter().map(|(_, id)| id).collect();
        self.absorbed = hits.len();
        self.generation += 1;
        Ok(())
    }

    /// Fold in the hits published since the last absorb: appended in
    /// discovery order, merged into place under any other order. Moves the
    /// generation on when there was anything to absorb.
    pub(crate) fn absorb(&mut self, hits: &[FindHit]) {
        if hits.len() <= self.absorbed {
            return;
        }
        let mut incoming = self.matching(hits, self.absorbed);
        incoming.sort_by(|a, b| self.cmp_values(&a.0, a.1, &b.0, b.1));
        let mut merged = Vec::with_capacity(self.order.len() + incoming.len());
        let mut start = 0;
        for (value, id) in &incoming {
            let rest = self.order.get(start..).unwrap_or(&[]);
            let before = rest.partition_point(|&existing| {
                let existing_value = hits
                    .get(existing)
                    .map_or(SortValue::Id, |hit| SortValue::of(self.sort, hit));
                self.cmp_values(&existing_value, existing, value, *id) == Ordering::Less
            });
            merged.extend_from_slice(rest.get(..before).unwrap_or(&[]));
            merged.push(*id);
            start += before;
        }
        merged.extend_from_slice(self.order.get(start..).unwrap_or(&[]));
        self.order = merged;
        self.absorbed = hits.len();
        self.generation += 1;
    }

    /// One page of the view: `offset` clamped to the filtered count, `len`
    /// already bounded by the caller.
    pub(crate) fn page(
        &self,
        hits: &[FindHit],
        offset: u64,
        len: usize,
    ) -> (u64, Vec<FindResultHit>) {
        let start = usize::try_from(offset).map_or(self.order.len(), |o| o.min(self.order.len()));
        let end = start.saturating_add(len).min(self.order.len());
        let rows = self
            .order
            .get(start..end)
            .unwrap_or(&[])
            .iter()
            .filter_map(|&id| hits.get(id).map(|hit| to_result_hit(id, hit)))
            .collect();
        (start as u64, rows)
    }

    /// `hits[from..]` the filter keeps, with their sort values.
    fn matching(&mut self, hits: &[FindHit], from: usize) -> Vec<(SortValue, usize)> {
        let sort = self.sort;
        let mut kept = Vec::new();
        for (id, hit) in hits.iter().enumerate().skip(from) {
            let keep = match self.filter.as_mut() {
                None => true,
                Some(matcher) => {
                    matcher.matches(&hit.display_name) || matcher.matches(&hit.path.display())
                }
            };
            if keep {
                kept.push((SortValue::of(sort, hit), id));
            }
        }
        kept
    }

    /// View order: the key (reversed when descending), then ascending id.
    fn cmp_values(&self, a: &SortValue, a_id: usize, b: &SortValue, b_id: usize) -> Ordering {
        let key = match self.sort {
            FindResultSort::Discovery => a_id.cmp(&b_id),
            _ => a.cmp_key(b),
        };
        let key = if self.descending { key.reverse() } else { key };
        key.then(a_id.cmp(&b_id))
    }
}

fn to_result_hit(id: usize, hit: &FindHit) -> FindResultHit {
    FindResultHit {
        hit: id as u64,
        path: hit.path.display(),
        name: hit.display_name.clone(),
        size: hit.size,
        is_dir: hit.is_dir,
        is_symlink: hit.is_symlink,
        is_hidden: hit.is_hidden,
        mtime: hit.mtime,
        match_line: hit.match_line,
        match_column: hit.match_column,
        match_excerpt: hit.match_excerpt.clone(),
    }
}

#[cfg(test)]
mod tests {
    use quickthorn_api::FindResultSort;
    use quickthorn_vfs::VPath;

    use super::{FindHit, ResultView};

    fn hit(path: &str, size: u64, mtime: Option<i64>) -> FindHit {
        let path = VPath::parse(path).expect("valid test path");
        let display_name = path
            .segments()
            .last()
            .map(|name| name.display())
            .unwrap_or_default();
        FindHit {
            path,
            display_name,
            size,
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            attributes: Default::default(),
            mtime,
            match_line: None,
            match_column: None,
            match_excerpt: None,
        }
    }

    fn ids(view: &ResultView, hits: &[FindHit]) -> Vec<u64> {
        view.page(hits, 0, usize::MAX)
            .1
            .into_iter()
            .map(|row| row.hit)
            .collect()
    }

    /// Modified order: an undated hit sorts before every dated one
    /// ascending and after them descending; equal times stay in id order.
    #[test]
    fn modified_sort_puts_undated_hits_first_ascending_and_last_descending() {
        let hits = vec![
            hit("/a", 0, Some(20)),
            hit("/b", 0, None),
            hit("/c", 0, Some(10)),
            hit("/d", 0, Some(20)),
            hit("/e", 0, None),
        ];
        let mut view = ResultView::new();
        view.refine(&hits, String::new(), FindResultSort::Modified, false)
            .expect("refine");
        assert_eq!(ids(&view, &hits), vec![1, 4, 2, 0, 3]);
        view.refine(&hits, String::new(), FindResultSort::Modified, true)
            .expect("refine");
        assert_eq!(ids(&view, &hits), vec![0, 3, 2, 1, 4]);
    }

    /// Name order is natural and case-insensitive (`file2` < `File10`).
    #[test]
    fn name_sort_is_natural_and_case_insensitive() {
        let hits = vec![
            hit("/x/File10.txt", 0, None),
            hit("/y/file2.txt", 0, None),
            hit("/z/FILE1.txt", 0, None),
        ];
        let mut view = ResultView::new();
        view.refine(&hits, String::new(), FindResultSort::Name, false)
            .expect("refine");
        assert_eq!(ids(&view, &hits), vec![2, 1, 0]);
    }

    /// The filter matches a hit's name (a wildcard part is read against the
    /// whole name) or its full path (substring), case-insensitively.
    #[test]
    fn filter_matches_name_wildcards_and_path_text() {
        let hits = vec![
            hit("/src/Main.rs", 0, None),
            hit("/docs/main.md", 0, None),
            hit("/SRC/lib.rs", 0, None),
            hit("/other/readme", 0, None),
        ];
        let mut view = ResultView::new();
        view.refine(&hits, "main*".into(), FindResultSort::Discovery, false)
            .expect("refine");
        assert_eq!(ids(&view, &hits), vec![0, 1], "name wildcard");
        view.refine(&hits, "src/".into(), FindResultSort::Discovery, false)
            .expect("refine");
        assert_eq!(ids(&view, &hits), vec![0, 2], "path substring");
        view.refine(
            &hits,
            "*.md; readme".into(),
            FindResultSort::Discovery,
            false,
        )
        .expect("refine");
        assert_eq!(ids(&view, &hits), vec![1, 3], "alternatives");
    }

    /// A filter longer than the find text bound is refused and leaves the
    /// view as it was.
    #[test]
    fn an_oversized_filter_is_refused_without_changing_the_view() {
        let hits = vec![hit("/a", 0, None)];
        let mut view = ResultView::new();
        view.refine(&hits, "a".into(), FindResultSort::Discovery, false)
            .expect("refine");
        let generation = view.generation();
        let oversized = "x".repeat(quickthorn_api::FIND_QUERY_TEXT_MAX_BYTES + 1);
        assert!(view
            .refine(&hits, oversized, FindResultSort::Size, true)
            .is_err());
        assert_eq!(view.generation(), generation);
        assert_eq!(view.filter_text(), "a");
        assert_eq!(view.sort(), FindResultSort::Discovery);
    }
}
