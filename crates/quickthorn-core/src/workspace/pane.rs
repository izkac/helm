//! [`PaneColumn`]: one side's ordered tab strip plus its active tab index
//! (Task 5.1).

use crate::command::PaneSide;
use crate::error::{CoreError, Result};

use super::side_label;
use super::tab::Tab;

/// One pane column: an ordered, non-empty strip of [`Tab`]s plus which one
/// is active.
///
/// # Invariant
/// `tabs` is never empty and `active < tabs.len()`, always. Every mutator in
/// this type upholds it: [`Self::new`] starts with exactly one tab,
/// [`Self::push_tab`] only grows the strip, and [`Self::close_tab`] refuses
/// outright ([`CoreError::LastTabInColumn`]) rather than ever removing the
/// last tab. This is what makes [`Self::active`]/[`Self::active_mut`] total
/// functions instead of `Option`-returning ones.
pub struct PaneColumn {
    side: PaneSide,
    tabs: Vec<Tab>,
    active: usize,
}

impl PaneColumn {
    /// Build a column containing exactly `first_tab`, active.
    pub(super) fn new(side: PaneSide, first_tab: Tab) -> Self {
        Self {
            side,
            tabs: vec![first_tab],
            active: 0,
        }
    }

    /// Build a column from an already-opened, non-empty tab strip (session
    /// restore). `active` is clamped to `0` when out of range.
    pub(super) fn from_tabs(side: PaneSide, tabs: Vec<Tab>, active: usize) -> Self {
        debug_assert!(!tabs.is_empty(), "PaneColumn invariant: tabs never empty");
        let active = if active >= tabs.len() { 0 } else { active };
        Self { side, tabs, active }
    }

    /// Which side of the workspace this column is.
    pub fn side(&self) -> PaneSide {
        self.side
    }

    /// Every open tab, in strip order.
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    /// Index of the active tab within [`Self::tabs`].
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// The active tab. Total — see the struct's invariant doc.
    pub fn active(&self) -> &Tab {
        &self.tabs[self.active]
    }

    /// Mutable access to the active tab. Total — see the struct's invariant
    /// doc.
    pub fn active_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    /// Borrow the tab at `index`, or `None` if out of range.
    pub fn tab(&self, index: usize) -> Option<&Tab> {
        self.tabs.get(index)
    }

    /// Mutably borrow the tab at `index`, or `None` if out of range.
    pub fn tab_mut(&mut self, index: usize) -> Option<&mut Tab> {
        self.tabs.get_mut(index)
    }

    /// Make the tab at `index` active.
    ///
    /// # Errors
    /// [`CoreError::TabIndexOutOfRange`] if `index >= self.tabs.len()` — the
    /// active index is left unchanged.
    pub fn set_active(&mut self, index: usize) -> Result<()> {
        if index >= self.tabs.len() {
            return Err(CoreError::TabIndexOutOfRange {
                side: side_label(self.side),
                index,
                count: self.tabs.len(),
            });
        }
        self.active = index;
        Ok(())
    }

    /// Append `tab` to the strip and make it active (Task 5.6: "a new tab
    /// becomes active").
    pub(super) fn push_tab(&mut self, tab: Tab) {
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
    }

    /// Insert `tab` directly after `index` and make it active (UX-31: a
    /// locked tab's navigation opens beside it).
    pub(super) fn insert_tab_after(&mut self, index: usize, tab: Tab) -> usize {
        let at = (index + 1).min(self.tabs.len());
        self.tabs.insert(at, tab);
        self.active = at;
        at
    }

    /// Close the tab at `index`.
    ///
    /// # Errors
    /// - [`CoreError::TabIndexOutOfRange`] if `index >= self.tabs.len()`.
    /// - [`CoreError::LastTabInColumn`] if this column has exactly one tab
    ///   — checked AFTER the index-range check (an invalid index is
    ///   rejected as such even on a single-tab column), and the tab is left
    ///   completely untouched either way. This is the workspace-session
    ///   spec's "closing the last tab in a column MUST be refused" scenario.
    ///
    /// On success, the tab is dropped (its `ListingSession` is cancelled —
    /// see [`super::tab::Tab::apply_navigation`]'s sibling note on `Drop`),
    /// and the active index is adjusted to stay valid: it moves left by one
    /// if the closed tab was before it, clamps to the new last tab if the
    /// active tab itself (or something after it) was removed such that the
    /// old index would now be out of range, and is otherwise unchanged.
    pub(super) fn close_tab(&mut self, index: usize) -> Result<()> {
        if index >= self.tabs.len() {
            return Err(CoreError::TabIndexOutOfRange {
                side: side_label(self.side),
                index,
                count: self.tabs.len(),
            });
        }
        if self.tabs.len() <= 1 {
            return Err(CoreError::LastTabInColumn {
                side: side_label(self.side),
            });
        }
        if self.tabs[index].is_locked() {
            return Err(CoreError::TabLocked {
                side: side_label(self.side),
            });
        }

        self.tabs.remove(index);
        if index < self.active {
            self.active -= 1;
        } else if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        Ok(())
    }

    /// Close every tab except the active one and any locked tab
    /// (`tab.close_others`; UX-31: a lock survives it). Returns the closed
    /// tabs, in strip order, so the workspace can remember them.
    ///
    /// Infallible by construction: the active tab is kept, so the column's
    /// never-empty invariant holds no matter how many tabs were open.
    pub(super) fn close_others(&mut self) -> Vec<Tab> {
        let active_id = self.tabs[self.active].id();
        let (kept, closed): (Vec<Tab>, Vec<Tab>) = std::mem::take(&mut self.tabs)
            .into_iter()
            .partition(|tab| tab.id() == active_id || tab.is_locked());
        self.tabs = kept;
        self.active = self
            .tabs
            .iter()
            .position(|tab| tab.id() == active_id)
            .unwrap_or(0);
        closed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::tab::TabId;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::VPath;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    fn tab(id: u64, path: &str) -> Tab {
        let vfs = FakeVfs::builder().dir("/").dir(path).build();
        let session = crate::session::ListingSession::open(Arc::new(vfs), vp(path)).expect("open");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        Tab::new(TabId::new(id), vp(path), session)
    }

    #[test]
    fn a_fresh_column_has_exactly_one_active_tab() {
        let column = PaneColumn::new(PaneSide::Left, tab(1, "/a"));
        assert_eq!(column.tabs().len(), 1);
        assert_eq!(column.active_index(), 0);
        assert_eq!(
            column.active().file().expect("file fixture").path(),
            &vp("/a")
        );
    }

    #[test]
    fn push_tab_appends_and_makes_it_active() {
        let mut column = PaneColumn::new(PaneSide::Left, tab(1, "/a"));
        column.push_tab(tab(2, "/b"));
        assert_eq!(column.tabs().len(), 2);
        assert_eq!(column.active_index(), 1);
        assert_eq!(
            column.active().file().expect("file fixture").path(),
            &vp("/b")
        );
    }

    #[test]
    fn set_active_out_of_range_is_a_typed_error_and_leaves_active_unchanged() {
        let mut column = PaneColumn::new(PaneSide::Left, tab(1, "/a"));
        let err = column.set_active(5).expect_err("index 5 is out of range");
        assert!(matches!(
            err,
            CoreError::TabIndexOutOfRange {
                side: "left",
                index: 5,
                count: 1
            }
        ));
        assert_eq!(column.active_index(), 0, "active index must be unchanged");
    }

    /// The regression guard: closing the only tab in a column must be
    /// refused, and the tab must remain.
    #[test]
    fn closing_the_last_tab_is_refused_and_the_tab_remains() {
        let mut column = PaneColumn::new(PaneSide::Right, tab(1, "/a"));
        let err = column
            .close_tab(0)
            .expect_err("must refuse to empty the column");
        assert!(matches!(err, CoreError::LastTabInColumn { side: "right" }));
        assert_eq!(column.tabs().len(), 1, "the tab must still be there");
        assert_eq!(
            column.active().file().expect("file fixture").path(),
            &vp("/a")
        );
    }

    #[test]
    fn close_tab_out_of_range_is_rejected_before_the_last_tab_check() {
        let mut column = PaneColumn::new(PaneSide::Left, tab(1, "/a"));
        let err = column.close_tab(9).expect_err("index 9 is out of range");
        assert!(matches!(
            err,
            CoreError::TabIndexOutOfRange {
                side: "left",
                index: 9,
                count: 1
            }
        ));
    }

    #[test]
    fn closing_a_tab_before_active_shifts_active_index_left() {
        let mut column = PaneColumn::new(PaneSide::Left, tab(1, "/a"));
        column.push_tab(tab(2, "/b"));
        column.push_tab(tab(3, "/c"));
        assert_eq!(column.active_index(), 2);

        column.close_tab(0).expect("closing index 0 must succeed");
        assert_eq!(column.tabs().len(), 2);
        assert_eq!(
            column.active_index(),
            1,
            "removing a tab before the active one must shift the active index left"
        );
        assert_eq!(
            column.active().file().expect("file fixture").path(),
            &vp("/c")
        );
    }

    #[test]
    fn closing_the_active_last_tab_clamps_active_to_the_new_last_tab() {
        let mut column = PaneColumn::new(PaneSide::Left, tab(1, "/a"));
        column.push_tab(tab(2, "/b"));
        assert_eq!(column.active_index(), 1);

        column
            .close_tab(1)
            .expect("closing the active tab must succeed");
        assert_eq!(column.tabs().len(), 1);
        assert_eq!(column.active_index(), 0);
        assert_eq!(
            column.active().file().expect("file fixture").path(),
            &vp("/a")
        );
    }

    #[test]
    fn closing_a_tab_after_active_leaves_active_index_unchanged() {
        let mut column = PaneColumn::new(PaneSide::Left, tab(1, "/a"));
        column.push_tab(tab(2, "/b"));
        column.push_tab(tab(3, "/c"));
        column.set_active(0).expect("set active to 0");

        column.close_tab(2).expect("closing index 2 must succeed");
        assert_eq!(column.active_index(), 0, "active tab wasn't touched");
        assert_eq!(
            column.active().file().expect("file fixture").path(),
            &vp("/a")
        );
    }

    #[test]
    fn close_others_keeps_only_the_active_tab() {
        let mut column = PaneColumn::new(PaneSide::Left, tab(1, "/a"));
        column.push_tab(tab(2, "/b"));
        column.push_tab(tab(3, "/c"));
        column.set_active(1).expect("set active to 1");

        column.close_others();

        assert_eq!(column.tabs().len(), 1);
        assert_eq!(column.active_index(), 0);
        assert_eq!(
            column.active().file().expect("file fixture").path(),
            &vp("/b")
        );
    }

    /// The never-empty invariant: `close_others` on a single-tab column is a
    /// no-op, not an error and never an empty strip.
    #[test]
    fn close_others_on_a_single_tab_column_is_a_no_op() {
        let mut column = PaneColumn::new(PaneSide::Right, tab(1, "/a"));

        column.close_others();

        assert_eq!(column.tabs().len(), 1);
        assert_eq!(
            column.active().file().expect("file fixture").path(),
            &vp("/a")
        );
    }
}
