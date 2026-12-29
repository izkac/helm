//! Cursor movement (workspace-session follow-up): `cursor.up`/`down`/
//! `first`/`last`/`page_up`/`page_down`/`to`, operating on the active tab's
//! ACTIVE view (post sort and filter).
//!
//! Without this, the cursor exists as state ([`super::tab::Tab::cursor`])
//! but nothing can ever move it — and `nav.enter` (enters the directory
//! UNDER the cursor) and `select.toggle` (toggle-then-advance, group 6)
//! both presuppose it can be positioned. This is what makes "navigate
//! blind" (MVP-PLAN.md's Phase 2 exit criterion) reachable.
//!
//! # Movement semantics (deliberate, not incidental — pinned here because
//! nothing in the spec settled them)
//! - **View order, not insertion/table order.** Every movement here goes
//!   through [`crate::ListingSession::position_of`]/
//!   [`crate::ListingSession::resolve_id_at`],
//!   which read the current sorted-and-filtered view — never a raw
//!   [`crate::EntryId`] increment/decrement. A filtered-out entry is
//!   therefore never reachable by stepping, and a re-sort is transparent
//!   to "the next row" (it just means a different entry).
//! - **Stops at the ends.** Compact arrows visit entries down each column
//!   in turn. Other relative movement follows listing order.
//! - **Absent cursor (unset, or its entry filtered out) + ANY relative
//!   movement -> lands on the first row of the view**, regardless of
//!   direction. Deliberately uniform rather than direction-specific
//!   (`cursor.up` on an absent cursor does NOT jump to the last row): one
//!   rule to document, test, and reason about, and it is exactly the
//!   "obvious" behavior for `cursor.down` on a freshly opened tab.
//!   `cursor.first`/`cursor.last` are unaffected by this rule — they are
//!   already absolute, not relative, so "absent" isn't a distinct case for
//!   them.
//! - **Empty view -> every relative movement (`up`/`down`/`first`/`last`/
//!   `page_up`/`page_down`) is a no-op**, never an error or a panic —
//!   there is nothing to land on, but nothing wrong with the command
//!   either. `cursor.to` is the one exception: on an empty view, EVERY
//!   index (including `0`) is out of range, so it goes through the exact
//!   same [`crate::CoreError::CursorIndexOutOfRange`] check as any other
//!   out-of-range call rather than getting a silent empty-view carve-out
//!   — the caller asserted a specific row exists, and on an empty view
//!   that's simply false.

use crate::error::{CoreError, Result};
use crate::view_shape::ViewShape;

use super::tab::Tab;
use super::Workspace;

/// The active tab's cursor position in ITS OWN active view, or `None` if
/// absent (unset, or its entry no longer matches the active filter).
fn view_index(tab: &Tab) -> Option<u64> {
    tab.file().ok()?.cursor_view_index()
}

fn view_shape(tab: &Tab) -> Result<ViewShape> {
    Ok(ViewShape {
        has_parent: tab.file()?.has_parent(),
    })
}

fn view_len(tab: &Tab) -> Result<u64> {
    let file = tab.file()?;
    let content = file.session().query_window(0, 0).total;
    Ok(view_shape(tab)?.view_len(content))
}

/// Convert a row-major slot to its position in a walk down successive
/// columns, move there, then convert back. Only the first `extra` columns
/// contain the partial last row. The walk is bounded by the grid width.
fn compact_target(current: u64, total: u64, width: u64, rows: i64) -> u64 {
    let (full, extra) = (total / width, total % width);
    let column = current % width;
    let position = column * full + column.min(extra) + current / width;
    let mut target = position.saturating_add_signed(rows).min(total - 1);
    for col in 0..width {
        let height = full + u64::from(col < extra);
        if target < height {
            return target * width + col;
        }
        target -= height;
    }
    current
}

impl Workspace {
    /// The active side's active tab. `pub(super)` so `workspace::selection`
    /// (group 6) can share the same choke point rather than re-deriving
    /// `self.column(self.active_side()).active()` on its own.
    pub(super) fn active_tab(&self) -> &Tab {
        self.column(self.active_side()).active()
    }

    /// The active side's active tab, reconciled against its session's
    /// enumeration epoch first (see [`Tab::sync_enumeration_epoch`]) so a
    /// stale `Rescan`-superseded cursor/selection can never be read or
    /// built upon by whatever runs next. Every cursor and selection command
    /// goes through this rather than `column_mut(..).active_mut()` directly.
    ///
    /// A reset also cancels any outstanding `select.toggle_size` job for
    /// this tab (see [`super::selection::SizeJobHandle`]): its captured
    /// `EntryId` and target directory both belong to the superseded
    /// enumeration, so a size total landing against the new one would be
    /// exactly the stale-alias hazard the epoch check exists to prevent.
    /// This is lazy, on next access, same as the cursor/selection
    /// reconciliation itself — a job that finishes and reports in the
    /// window between the `Rescan` landing and the next command touching
    /// this tab is not caught by this path — see
    /// [`super::selection`]'s module docs, "Rescan and the directory-size
    /// job", for why a fully synchronous fix is out of scope here.
    pub(super) fn active_tab_mut(&mut self) -> &mut Tab {
        let side = self.active_side();
        let tab_id = self.column(side).active().id();
        let rescanned = self.column_mut(side).active_mut().sync_enumeration_epoch();
        if rescanned {
            self.size_jobs.remove(&tab_id);
        }
        self.column_mut(side).active_mut()
    }

    /// Move the active tab's cursor to `target`. Callers are responsible
    /// for having already checked `target < total`; if the view no longer
    /// has an entry there by the time this runs (a narrow race against
    /// background enumeration/watch patches — this crate never holds a
    /// lock across that gap), it's a no-op rather than a panic or a stale
    /// cursor.
    ///
    /// After landing, refreshes the quick-view session when that overlay is
    /// enabled (and clears any leftover when disabled — see
    /// [`Self::sync_quick_view`]). Relative moves, absolute jumps, and
    /// `select.toggle`'s advance all share this choke point.
    ///
    /// The id and the enumeration epoch it belongs to come from ONE lock hold
    /// ([`crate::session::ListingSession::resolve_id_at`]) and are filed
    /// together through [`Tab::adopt_epoch_of`]. Reading the tab's cached epoch
    /// (which [`Self::active_tab_mut`] does, unlocked) and resolving the index
    /// under a *separate* lock let a `Rescan` commit in between, filing a
    /// CURRENT id under a STALE epoch — after which `cursor_path` refused a
    /// cursor the user had just watched move (finding F65).
    ///
    /// **The epoch is adopted even when the index no longer resolves.** It is a
    /// true statement — the tab did observe that enumeration — and `Rescan`ing
    /// the view out from under a landing is precisely when the old cursor must
    /// not survive. `adopt_epoch_of` is not "mark this tab current": on a moved
    /// epoch it CLEARS cursor and selection first, so adopting can only ever
    /// discard ids from the superseded enumeration, never bless one. The
    /// alternative — leave the tab as it was — would keep a cursor whose id
    /// belongs to an enumeration the tab has now provably passed, readable only
    /// as a refusal until the next command reconciles: the false refusal this
    /// change exists to remove. Either way the documented contract holds, since
    /// no stale cursor survives and nothing panics.
    pub(super) fn land_cursor_at(&mut self, target: u64) {
        let Ok(file) = self.active_tab().file() else {
            return;
        };
        let shape = ViewShape {
            has_parent: file.has_parent(),
        };
        let Some(content) = shape.to_content(target) else {
            let epoch = file.session().enumeration_epoch();
            self.land_parent_cursor(epoch);
            return;
        };
        let (id, epoch) = file.session().resolve_id_at(content);
        self.land_resolved_cursor(id, epoch);
    }

    /// Rest the cursor on the parent entry under the enumeration just observed.
    fn land_parent_cursor(&mut self, epoch: u64) {
        let tab = self.active_tab_mut();
        let Ok(tab) = tab.file_mut() else {
            return;
        };
        tab.adopt_epoch_of(epoch);
        tab.set_parent_cursor();
        self.sync_quick_view();
        self.mark_session_dirty();
    }

    /// File one already-resolved id under the enumeration observed with it.
    fn land_resolved_cursor(&mut self, id: Option<crate::EntryId>, epoch: u64) {
        let tab = self.active_tab_mut();
        let Ok(tab) = tab.file_mut() else {
            return;
        };
        tab.adopt_epoch_of(epoch);
        if let Some(id) = id {
            tab.set_cursor(Some(id));
        }
        self.sync_quick_view();
        self.mark_session_dirty();
    }

    /// Shared engine for linear relative movement. `delta` is signed, positive
    /// toward higher indices ("down"). See module docs for the absent-
    /// cursor-lands-at-zero and stop-at-the-ends rules.
    ///
    /// In find-results mode the tab's find cursor moves instead: index-
    /// based, clamped to the hit count, and never absent — the
    /// absent-cursor rule does not apply there.
    pub(super) fn move_cursor_relative(&mut self, delta: i64) -> Result<()> {
        if let Some(session) = self.active_tab().trash_session() {
            session.move_cursor_delta(isize::try_from(delta).unwrap_or(if delta < 0 {
                isize::MIN
            } else {
                isize::MAX
            }));
            return Ok(());
        }
        self.clear_keyboard_range_session();
        if let Some(view) = self.active_fed_view() {
            let (cursor, total) = (view.cursor(), view.total());
            if total == 0 {
                return Ok(());
            }
            let target = if delta >= 0 {
                (cursor as u64).saturating_add(delta as u64).min(total - 1)
            } else {
                (cursor as u64).saturating_sub(delta.unsigned_abs())
            };
            self.land_find_cursor(target as usize);
            return Ok(());
        }
        let total = view_len(self.active_tab())?;
        if total == 0 {
            return Ok(());
        }
        let target = match view_index(self.active_tab()) {
            None => 0,
            Some(current) => {
                if delta >= 0 {
                    current.saturating_add(delta as u64).min(total - 1)
                } else {
                    current.saturating_sub(delta.unsigned_abs())
                }
            }
        };
        self.land_cursor_at(target);
        Ok(())
    }

    /// A held arrow can cross several columns in one dispatch. Page keys
    /// and Shift ranges still address contiguous slots in listing order.
    pub(super) fn move_vertical(&mut self, rows: i64) -> Result<()> {
        if self.pane_layout(self.active_tab()) != quickthorn_api::PaneViewMode::Compact {
            return self.move_cursor_relative(rows * self.vertical_step());
        }
        self.clear_keyboard_range_session();
        let tab = self.active_tab();
        let total = view_len(tab)?;
        if total > 0 {
            let width = u64::from(tab.grid_columns());
            let target =
                view_index(tab).map_or(0, |index| compact_target(index, total, width, rows));
            self.land_cursor_at(target);
        }
        Ok(())
    }

    /// `cursor.up`: move the cursor one row toward the start of the view.
    pub fn cursor_up(&mut self) -> Result<()> {
        self.move_vertical(-1)
    }

    /// `cursor.down`: move the cursor one row toward the end of the view.
    pub fn cursor_down(&mut self) -> Result<()> {
        self.move_vertical(1)
    }

    /// `cursor.page_up`: move the cursor `rows` rows toward the start.
    pub fn cursor_page_up(&mut self, rows: u32) -> Result<()> {
        self.move_cursor_relative(-i64::from(rows))
    }

    /// `cursor.page_down`: move the cursor `rows` rows toward the end.
    pub fn cursor_page_down(&mut self, rows: u32) -> Result<()> {
        self.move_cursor_relative(i64::from(rows))
    }

    /// `cursor.first`: move the cursor to the view's first row. A no-op on
    /// an empty view.
    pub fn cursor_first(&mut self) -> Result<()> {
        if let Some(session) = self.active_tab().trash_session() {
            session.move_cursor_edge(false);
            return Ok(());
        }
        self.clear_keyboard_range_session();
        if let Some(view) = self.active_fed_view() {
            if view.total() == 0 {
                return Ok(());
            }
            self.land_find_cursor(0);
            return Ok(());
        }
        let total = view_len(self.active_tab())?;
        if total == 0 {
            return Ok(());
        }
        self.land_cursor_at(0);
        Ok(())
    }

    /// `cursor.last`: move the cursor to the view's last row. A no-op on an
    /// empty view.
    pub fn cursor_last(&mut self) -> Result<()> {
        if let Some(session) = self.active_tab().trash_session() {
            session.move_cursor_edge(true);
            return Ok(());
        }
        self.clear_keyboard_range_session();
        if let Some(view) = self.active_fed_view() {
            let total = view.total();
            if total == 0 {
                return Ok(());
            }
            self.land_find_cursor(total as usize - 1);
            return Ok(());
        }
        let total = view_len(self.active_tab())?;
        if total == 0 {
            return Ok(());
        }
        self.land_cursor_at(total - 1);
        Ok(())
    }

    /// `cursor.to`: move the cursor to `index` in the active view — what a
    /// mouse click on a rendered row becomes.
    ///
    /// # Errors
    /// [`CoreError::CursorIndexOutOfRange`] if `index >= total` (including
    /// every index on an empty view — see module docs). Never clamped.
    pub fn cursor_to(&mut self, index: u64) -> Result<()> {
        self.cursor_to_with_generation(index, None)
    }

    /// Place the cursor at a rendered index when the optional listing
    /// generation still matches the active tab.
    ///
    /// The generation check happens before the index is resolved or any tab
    /// state is mutated. Omitting it keeps [`Self::cursor_to`] semantics.
    ///
    /// In find-results mode this is the click-to-set path and stays
    /// index-based: find windows have no [`crate::EntryId`]s, but the hit
    /// table IS index-addressable, so a rendered-row click lands the find
    /// cursor directly (same reject-not-clamp rule, generation checked
    /// against the find session).
    pub fn cursor_to_with_generation(
        &mut self,
        index: u64,
        expected_generation: Option<u64>,
    ) -> Result<()> {
        if let Some(session) = self.active_tab().trash_session() {
            let side = self.active_side;
            let tab_id = self.active_tab().id();
            if let Some(expected) = expected_generation {
                let actual = session.capture(side, tab_id).inventory_generation;
                if expected != actual {
                    return Err(CoreError::CursorGenerationMismatch { expected, actual });
                }
            }
            let idx = usize::try_from(index).map_err(|_| CoreError::InvalidArguments {
                id: "cursor.to".into(),
                message: format!("row index {index} is out of range"),
            })?;
            return session.move_cursor_to_index(idx);
        }
        self.clear_keyboard_range_session();
        if let Some(view) = self.active_fed_view() {
            let actual = view.generation();
            if let Some(expected) = expected_generation {
                if expected != actual {
                    return Err(CoreError::CursorGenerationMismatch { expected, actual });
                }
            }
            let total = view.total();
            if index >= total {
                return Err(CoreError::CursorIndexOutOfRange { index, total });
            }
            self.land_find_cursor(index as usize);
            return Ok(());
        }
        let file = self.active_tab().file()?;
        let shape = ViewShape {
            has_parent: file.has_parent(),
        };
        // Generation is checked under the table lock. A parent landing still
        // goes through that check, then ignores the content id at slot 0.
        let content = shape.to_content(index).unwrap_or(0);
        let (id, content_total, epoch) = file
            .session()
            .resolve_id_at_with_generation(content, expected_generation)?;
        let total = shape.view_len(content_total);
        if !shape.in_view(index, content_total) {
            return Err(CoreError::CursorIndexOutOfRange { index, total });
        }
        if shape.to_content(index).is_none() {
            self.land_parent_cursor(epoch);
            return Ok(());
        }
        if id.is_none() {
            return Err(CoreError::CursorIndexOutOfRange { index, total });
        }
        self.land_resolved_cursor(id, epoch);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::PaneSide;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, VPath};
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

    fn wait_complete(session: &crate::session::ListingSession) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "enumeration never completed");
    }

    fn workspace(vfs: FakeVfs, left: &str, right: &str) -> Workspace {
        let ws = Workspace::new(mounts(vfs), vp(left), vp(right)).expect("workspace must open");
        wait_complete(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_complete(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        ws
    }

    /// Names, in the active tab's CURRENT view order.
    fn view_names(ws: &Workspace) -> Vec<String> {
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .query_window(0, u32::MAX)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect()
    }

    fn cursor_name(ws: &Workspace) -> Option<String> {
        let file = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture");
        if file.on_parent() {
            return Some("..".to_owned());
        }
        let id = file.cursor()?;
        file.session().entry(id).map(|r| r.name)
    }

    #[test]
    fn a_fresh_tab_starts_on_parent_and_down_reaches_the_first_file() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/aaa.txt", 1)
            .file("/a/bbb.txt", 1)
            .file("/a/ccc.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .cursor_view_index(),
            Some(0)
        );

        ws.cursor_down().expect("cursor_down must succeed");
        assert_eq!(cursor_name(&ws).as_deref(), Some("aaa.txt"));
    }

    /// The other half of the deliberately uniform absent-cursor rule:
    /// `cursor.up` on an absent cursor ALSO lands on the first row, not the
    /// last — see module docs for why this was chosen over a
    /// direction-specific rule.
    #[test]
    fn an_absent_cursor_plus_up_also_lands_on_the_first_row() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/aaa.txt", 1)
            .file("/a/bbb.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");
        ws.active_tab_mut()
            .file_mut()
            .expect("file")
            .set_cursor(None);

        ws.cursor_up().expect("cursor_up must succeed");
        assert_eq!(cursor_name(&ws).as_deref(), Some(".."));
    }

    #[test]
    fn cursor_down_then_up_moves_by_exactly_one_row_in_view_order() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/aaa.txt", 1)
            .file("/a/bbb.txt", 1)
            .file("/a/ccc.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");
        assert_eq!(view_names(&ws), vec!["aaa.txt", "bbb.txt", "ccc.txt"]);

        ws.cursor_down().expect("first down"); // parent -> aaa.txt
        ws.cursor_down().expect("second down"); // aaa.txt -> bbb.txt
        assert_eq!(cursor_name(&ws).as_deref(), Some("bbb.txt"));

        ws.cursor_up().expect("up"); // bbb.txt -> aaa.txt
        assert_eq!(cursor_name(&ws).as_deref(), Some("aaa.txt"));
    }

    /// The mutation-testing guard the group brief calls out by name:
    /// `cursor.down` must step in VIEW order, not table/insertion order.
    /// Insertion order here is aaa/bbb/ccc; sorting descending by name puts
    /// ccc first, so if the movement ever stepped raw `EntryId`s instead of
    /// the active view, this would land on the wrong entry.
    #[test]
    fn cursor_down_moves_in_view_order_not_insertion_order_under_a_sort() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/aaa.txt", 1)
            .file("/a/bbb.txt", 1)
            .file("/a/ccc.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");
        ws.apply_sort(
            quickthorn_api::SortKey::Name,
            Some(quickthorn_api::SortDirection::Desc),
        )
        .expect("sort desc");
        assert_eq!(
            view_names(&ws),
            vec!["ccc.txt", "bbb.txt", "aaa.txt"],
            "test assumption: name-desc reverses insertion order"
        );

        ws.cursor_down().expect("first down"); // parent -> row 0 = ccc.txt
        assert_eq!(cursor_name(&ws).as_deref(), Some("ccc.txt"));
        ws.cursor_down().expect("second down"); // ccc.txt -> bbb.txt
        assert_eq!(
            cursor_name(&ws).as_deref(),
            Some("bbb.txt"),
            "must step to the next entry in VIEW order (bbb.txt), not the \
             next EntryId by insertion order (which would be bbb.txt here \
             too by coincidence — see the filter-based guard below for a \
             case where table order and view order actually disagree)"
        );
    }

    /// A second, stronger view-order guard where table (insertion) order
    /// and view order give DIFFERENT next-entries, so a table-order bug
    /// can't hide behind a coincidence the way name-desc above still could
    /// for a 3-entry fixture.
    #[test]
    fn cursor_down_skips_filtered_out_entries_entirely() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/keep1.txt", 1)
            .file("/a/dropped.txt", 1)
            .file("/a/keep2.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");
        ws.quick_filter("keep").expect("filter");
        assert_eq!(view_names(&ws), vec!["keep1.txt", "keep2.txt"]);

        assert_eq!(cursor_name(&ws).as_deref(), Some("keep1.txt"));
        ws.cursor_down().expect("down from first matching file");
        assert_eq!(
            cursor_name(&ws).as_deref(),
            Some("keep2.txt"),
            "must skip straight over the filtered-out entry, never land on it"
        );
    }

    #[test]
    fn cursor_down_stops_at_the_last_row_and_does_not_wrap() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/aaa.txt", 1)
            .file("/a/bbb.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");
        ws.cursor_last().expect("cursor_last");
        assert_eq!(cursor_name(&ws).as_deref(), Some("bbb.txt"));

        ws.cursor_down().expect("down at the last row");
        assert_eq!(
            cursor_name(&ws).as_deref(),
            Some("bbb.txt"),
            "cursor.down at the last row must stop, not wrap to the first"
        );
    }

    #[test]
    fn cursor_up_stops_at_the_first_row_and_does_not_wrap() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/aaa.txt", 1)
            .file("/a/bbb.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");
        ws.cursor_first().expect("cursor_first");
        assert_eq!(cursor_name(&ws).as_deref(), Some(".."));

        ws.cursor_up().expect("up at the first row");
        assert_eq!(
            cursor_name(&ws).as_deref(),
            Some(".."),
            "cursor.up at the first row must stop, not wrap to the last"
        );
    }

    #[test]
    fn cursor_first_and_last_jump_directly() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/aaa.txt", 1)
            .file("/a/bbb.txt", 1)
            .file("/a/ccc.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");

        ws.cursor_last().expect("cursor_last");
        assert_eq!(cursor_name(&ws).as_deref(), Some("ccc.txt"));
        ws.cursor_first().expect("cursor_first");
        assert_eq!(cursor_name(&ws).as_deref(), Some(".."));
    }

    #[test]
    fn cursor_page_down_and_page_up_move_by_the_given_row_count_and_clamp() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/a.txt", 1)
            .file("/a/b.txt", 1)
            .file("/a/c.txt", 1)
            .file("/a/d.txt", 1)
            .file("/a/e.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");
        ws.cursor_first().expect("start at the first row");

        ws.cursor_page_down(2).expect("page down by 2");
        assert_eq!(cursor_name(&ws).as_deref(), Some("b.txt"));

        ws.cursor_page_down(10)
            .expect("page down past the end clamps");
        assert_eq!(cursor_name(&ws).as_deref(), Some("e.txt"));

        ws.cursor_page_up(2).expect("page up by 2");
        assert_eq!(cursor_name(&ws).as_deref(), Some("c.txt"));

        ws.cursor_page_up(10)
            .expect("page up past the start clamps");
        assert_eq!(cursor_name(&ws).as_deref(), Some(".."));
    }

    #[test]
    fn cursor_to_moves_to_the_given_view_index() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/aaa.txt", 1)
            .file("/a/bbb.txt", 1)
            .file("/a/ccc.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");

        // View index 0 is the parent entry, so the last file sits at 3.
        ws.cursor_to(3).expect("cursor_to 3");
        assert_eq!(cursor_name(&ws).as_deref(), Some("ccc.txt"));
    }

    /// The mutation-testing guard named directly in the brief: an
    /// out-of-range `cursor.to` must be REJECTED, not silently clamped to
    /// the nearest valid row.
    #[test]
    fn cursor_to_out_of_range_is_a_typed_error_and_does_not_move_the_cursor() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/aaa.txt", 1)
            .file("/a/bbb.txt", 1)
            .build();
        let mut ws = workspace(vfs, "/a", "/a");
        ws.cursor_first().expect("start at the first row");

        let err = ws
            .cursor_to(50)
            .expect_err("index 50 is out of range for a 3-row view");
        assert!(matches!(
            err,
            CoreError::CursorIndexOutOfRange {
                index: 50,
                total: 3
            }
        ));
        assert_eq!(
            cursor_name(&ws).as_deref(),
            Some(".."),
            "a rejected cursor.to must leave the cursor exactly where it was"
        );
    }

    #[test]
    fn all_relative_movement_is_a_no_op_on_an_empty_view() {
        let vfs = FakeVfs::builder().build();
        let mut ws = workspace(vfs, "/", "/");

        ws.cursor_down().expect("down on empty");
        ws.cursor_up().expect("up on empty");
        ws.cursor_first().expect("first on empty");
        ws.cursor_last().expect("last on empty");
        ws.cursor_page_down(5).expect("page down on empty");
        ws.cursor_page_up(5).expect("page up on empty");

        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .cursor(),
            None,
            "no relative movement on an empty view may ever set a cursor"
        );
        assert!(
            !ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .on_parent(),
            "the namespace root has no parent entry to land on"
        );
    }

    /// `cursor.to` does NOT get the same empty-view carve-out: index 0 on
    /// an empty view is still out of range (there is no row 0), so it must
    /// error rather than silently no-op.
    #[test]
    fn cursor_to_on_an_empty_view_errors_even_for_index_zero() {
        let vfs = FakeVfs::builder().build();
        let mut ws = workspace(vfs, "/", "/");

        let err = ws
            .cursor_to(0)
            .expect_err("index 0 on an empty view has no row to move to");
        assert!(matches!(
            err,
            CoreError::CursorIndexOutOfRange { index: 0, total: 0 }
        ));
    }

    // --- F65: a rescan committing inside a cursor landing -----------------

    use crate::clock::test_support::LocalTestClock;
    use quickthorn_vfs::VfsProvider;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn wait_for(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if predicate() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
        }
    }

    /// Give the watch worker a real-time head start to drain the just-emitted
    /// scripted event under the CURRENT clock value, then move simulated time
    /// past the (session-private) 50ms debounce. Mirrors `session.rs`'s own
    /// `settle_then_advance_past_debounce`.
    fn settle_then_advance_past_debounce(clock: &LocalTestClock) {
        std::thread::sleep(Duration::from_millis(100));
        clock.advance(Duration::from_millis(100));
    }

    /// The cursor twin of
    /// `workspace::selection::tests::select_all_survives_a_rescan_committing_inside_its_resolution`
    /// — same F65 defect at the other shape.
    ///
    /// `land_cursor_at` is the choke point every relative move, absolute jump
    /// and `select.toggle` advance funnels through. It used to read the tab's
    /// cached enumeration epoch (`active_tab_mut`, an unlocked atomic load) and
    /// then take the table lock SEPARATELY to turn the view index into an id, so
    /// a `Rescan` committing in between left a CURRENT id filed under a STALE
    /// epoch — and `cursor_path` (every one-target file command, and
    /// `Query::CursorPath`) then refused a cursor the user can see move.
    ///
    /// See that test for why the window is opened with
    /// `session::arm_view_resolve_interleave` rather than with `find.rs`'s
    /// gated provider. `newdir` is again the interleaving proof: it exists only
    /// in the post-rescan enumeration, and it sorts ahead of every file, so a
    /// cursor landing on view index 0 names it if and only if the index was
    /// resolved after the commit.
    #[test]
    fn a_landed_cursor_survives_a_rescan_committing_inside_its_resolution() {
        // Guards the epoch path a rescan no longer takes (2026-11-17 reconcile).
        crate::session::use_superseding_rescans_on_this_thread();
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .dir("/a")
                .file("/a/f1.txt", 1)
                .file("/a/f2.txt", 1)
                .build(),
        );
        let script = vfs.watch_script(&vp("/a"));
        let clock = LocalTestClock::new();
        let vfs_for_hook = Arc::clone(&vfs);

        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            vfs as Arc<dyn VfsProvider + Send + Sync>,
        );
        let mut ws = Workspace::new_with_clock(table, vp("/a"), vp("/"), Arc::new(clock.clone()))
            .expect("workspace must open");
        wait_complete(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_complete(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        let fired = Arc::new(AtomicBool::new(false));
        let fired_in_hook = Arc::clone(&fired);
        crate::session::arm_view_resolve_interleave(move |session| {
            fired_in_hook.store(true, Ordering::SeqCst);
            vfs_for_hook.mkdir(&vp("/a/newdir")).expect("mkdir");
            script.emit(quickthorn_vfs::WatchEvent {
                path: vp("/a"),
                kind: quickthorn_vfs::WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&clock);
            assert!(
                wait_for(|| session.enumeration_epoch() > 0, Duration::from_secs(30)),
                "the rescan must commit before the resolution takes the table lock \
                 — without that this test proves nothing about the window"
            );
        });

        // The parent occupies view index 0. The first content row is where
        // `newdir` sorts after the rescan, so the landing has to resolve it.
        ws.cursor_to(1).expect("cursor.to the first content row");

        assert!(
            fired.load(Ordering::SeqCst),
            "the interleave hook never ran"
        );
        assert!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .enumeration_epoch()
                > 0,
            "the rescan never landed"
        );
        assert_eq!(
            ws.cursor_path()
                .expect("a cursor the user can see must be actionable"),
            vp("/a/newdir"),
            "a landed cursor must be recorded against the enumeration its id was \
             resolved from — and that enumeration is the post-rescan one, which \
             is what `newdir` proves"
        );
    }
}
