//! Per-tab layout, column set and grid width. Timeline temporarily changes
//! the display order. Cursor and selection stay anchored to entry identity.

use quickthorn_api::{ColumnSetId, PaneSide, PaneViewMode};

use crate::error::Result;
use crate::listing::SectionOrder;

use super::tab::Tab;
use super::Workspace;

/// Grid widths outside this range are clamped.
const MAX_GRID_COLUMNS: u32 = 64;

impl Tab {
    /// Manual layout. Find results and Trash always show Details:
    /// their rows are not one directory the thumbnail reader can resolve.
    pub fn view_mode(&self) -> PaneViewMode {
        if self.can_show_thumbnails() {
            self.view.mode
        } else {
            PaneViewMode::Details
        }
    }

    /// Only a plain directory listing has one folder to read thumbnails
    /// from; Trash, find results, catalogues and unavailable routes do not.
    pub(super) fn can_show_thumbnails(&self) -> bool {
        self.file().is_ok_and(|file| file.find_view().is_none())
    }

    /// A column sort (including a favorite preset) supersedes grouping.
    pub(super) fn exit_sections_for_sort(&mut self) -> bool {
        if !matches!(
            self.view.mode,
            PaneViewMode::Timeline | PaneViewMode::Grouped
        ) {
            return false;
        }
        self.view.mode = PaneViewMode::Details;
        self.view.manual_route = Some(self.route_generation());
        true
    }

    /// The order belongs to the underlying folder even when Find covers it.
    pub(super) fn sync_sections(&mut self, auto: bool, clock: &super::find::FindTime) {
        let mode = if auto && self.view.manual_route != Some(self.route_generation()) {
            None
        } else {
            match self.view.mode {
                PaneViewMode::Timeline => Some(SectionOrder::Timeline(clock.calendar())),
                PaneViewMode::Grouped => Some(SectionOrder::Grouped(self.view.group_by)),
                _ => None,
            }
        };
        if let Ok(file) = self.file_mut() {
            if file.session().set_sections(mode) {
                file.clear_keyboard_range();
                file.touch_context();
            }
        }
    }

    /// Tiles per grid row last reported by the frontend.
    pub fn grid_columns(&self) -> u32 {
        self.view.grid_columns
    }
}

impl Workspace {
    /// Apply the `[ui]` enrichment settings, and tell frontends to re-query
    /// every open tab whose decorations they change: Thumbnails tabs for a
    /// new size, tabs without their own column set for a new default.
    pub(super) fn configure_enrichment(&mut self, ui: &crate::settings::UiSettings) {
        let auto_changed = self.enrichment.auto_view != ui.auto_view;
        let size_changed = self.enrichment.thumbnail_size != ui.thumbnail_size;
        let default_changed = self.enrichment.default_column_set != ui.default_column_set;
        self.enrichment.configure(ui);
        if !auto_changed && !size_changed && !default_changed {
            return;
        }
        let affected: Vec<_> = [&self.left, &self.right]
            .into_iter()
            .flat_map(|column| column.tabs())
            .filter(|tab| {
                auto_changed
                    || (size_changed && self.pane_layout(tab) == PaneViewMode::Thumbnails)
                    || (default_changed && tab.view.column_set.is_none())
            })
            .map(Tab::id)
            .collect();
        let clock = self.find_time.clone();
        for tab in affected {
            if auto_changed {
                if let Some(tab) = self.find_tab_mut(tab) {
                    tab.sync_sections(ui.auto_view, &clock);
                }
            }
            self.enrichment.notify(tab);
        }
    }

    /// The column set a tab shows: its own choice, else `ui.default_column_set`.
    pub(crate) fn tab_column_set(&self, tab: &Tab) -> ColumnSetId {
        tab.view
            .column_set
            .unwrap_or(self.enrichment.default_column_set)
    }

    /// `Query::Thumbnail`: a cached PNG by key, `None` once evicted.
    pub fn thumbnail(&self, key: &str) -> Option<Box<quickthorn_api::ThumbnailImage>> {
        self.enrichment.thumbnail(key)
    }

    /// Terminal frontends use list navigation even if the desktop enables automatic layouts.
    pub fn use_list_layout_only(&mut self) {
        self.enrichment.list_only = true;
    }

    /// The same decision drives the bounded window, workspace and keyboard.
    pub fn pane_layout(&self, tab: &Tab) -> PaneViewMode {
        if self.enrichment.list_only || !tab.can_show_thumbnails() {
            return PaneViewMode::Details;
        }
        let Ok(file) = tab.file() else {
            return PaneViewMode::Details;
        };
        if self.enrichment.auto_view && tab.view.manual_route != Some(tab.route_generation()) {
            let Some(name) = file.path().segments().last() else {
                return PaneViewMode::Details;
            };
            return match name.display().to_ascii_lowercase().as_str() {
                "pictures" | "photos" | "images" | "screenshots" => PaneViewMode::Thumbnails,
                "downloads" => PaneViewMode::Tiles,
                "node_modules" => PaneViewMode::Compact,
                _ => PaneViewMode::Details,
            };
        }
        if tab.view.mode == PaneViewMode::SpaceUsage && !self.usage_covers(file.path()) {
            return PaneViewMode::Details;
        }
        tab.view.mode
    }

    pub(super) fn group_by(&mut self, by: Option<quickthorn_api::GroupBy>) -> Result<()> {
        self.choose_layout(PaneViewMode::Grouped, by)
    }

    pub(super) fn fold_sections(&mut self, group: Option<&str>, collapsed: bool) -> Result<()> {
        if !matches!(
            self.pane_layout(self.active_tab()),
            PaneViewMode::Grouped | PaneViewMode::Timeline
        ) {
            return Ok(());
        }
        // Account for midnight since the last listing query.
        if self.pane_layout(self.active_tab()) == PaneViewMode::Timeline {
            self.active_tab()
                .file()?
                .session()
                .calendar(self.find_time.calendar());
        }
        let file = self.active_tab_mut().file_mut()?;
        let cursor = file.cursor_view_index();
        if !file.session().fold_sections(group, collapsed) {
            return Ok(());
        }
        file.clear_keyboard_range();
        file.touch_context();
        // Keep a visible cursor anchored to its ID. Never leave a hidden
        // cursor as the implicit target of a destructive action.
        if file.cursor().is_some() && file.cursor_view_index().is_none() {
            let parent = u64::from(file.has_parent());
            let total = file.session().query_window(0, 0).total + parent;
            file.set_cursor(None);
            if total == 0 {
                self.sync_quick_view();
                self.mark_session_dirty();
            } else {
                self.land_cursor_at(cursor.unwrap_or(parent).min(total - 1));
            }
        }
        self.enrichment.notify(self.active_tab().id());
        Ok(())
    }

    /// Explicit choices keep the listing, cursor and marks. A refused scan
    /// leaves the previous layout untouched.
    pub fn set_pane_layout(&mut self, mode: PaneViewMode) -> Result<()> {
        self.choose_layout(mode, None)
    }

    fn choose_layout(
        &mut self,
        mode: PaneViewMode,
        by: Option<quickthorn_api::GroupBy>,
    ) -> Result<()> {
        if self.enrichment.list_only || !self.active_tab().can_show_thumbnails() {
            return Ok(());
        }
        if mode == PaneViewMode::SpaceUsage && !self.usage_covers(self.active_tab().file()?.path())
        {
            self.calculate_all_dir_sizes()?;
        }
        let auto = self.enrichment.auto_view;
        let clock = self.find_time.clone();
        let tab = self.active_tab_mut();
        if let Some(by) = by {
            tab.view.group_by = by;
        }
        let sectioned = |m| matches!(m, PaneViewMode::Grouped | PaneViewMode::Timeline);
        let reorder = sectioned(mode) || sectioned(tab.view.mode);
        tab.view.mode = mode;
        tab.view.manual_route = Some(tab.route_generation());
        if reorder {
            tab.sync_sections(auto, &clock);
        }
        self.enrichment.notify(self.active_tab().id());
        Ok(())
    }

    pub fn toggle_thumbnails(&mut self) -> Result<()> {
        self.set_pane_layout(
            if self.pane_layout(self.active_tab()) == PaneViewMode::Thumbnails {
                PaneViewMode::Details
            } else {
                PaneViewMode::Thumbnails
            },
        )
    }

    /// `view.column_set`: choose the active tab's column set.
    pub fn set_column_set(&mut self, set: ColumnSetId) -> Result<()> {
        self.active_tab_mut().view.column_set = Some(set);
        self.enrichment.notify(self.active_tab().id());
        Ok(())
    }

    /// `view.column_set` without an argument: Default → Media → Permissions
    /// → Git → Default.
    pub fn cycle_column_set(&mut self) -> Result<()> {
        let next = match self.tab_column_set(self.active_tab()) {
            ColumnSetId::Default => ColumnSetId::Media,
            ColumnSetId::Media => ColumnSetId::Permissions,
            ColumnSetId::Permissions => ColumnSetId::Git,
            ColumnSetId::Git => ColumnSetId::Default,
        };
        self.set_column_set(next)
    }

    /// `view.grid_columns`: the frontend reports how many tiles fit in one
    /// grid row. Clamped to `1..=64`.
    pub fn set_grid_columns(&mut self, columns: u32, pane: Option<PaneSide>) -> Result<()> {
        let tab = match pane {
            Some(side) => self.column_mut(side).active_mut(),
            None => self.active_tab_mut(),
        };
        tab.view.grid_columns = columns.clamp(1, MAX_GRID_COLUMNS);
        Ok(())
    }

    /// How far `Up`/`Down` move: one row in Details, one grid row in Thumbnails.
    pub(super) fn vertical_step(&self) -> i64 {
        let tab = self.active_tab();
        if self.pane_layout(tab).is_grid() {
            i64::from(tab.view.grid_columns)
        } else {
            1
        }
    }

    fn in_grid(&self) -> bool {
        self.pane_layout(self.active_tab()).is_grid()
    }

    /// `cursor.left`: previous tile in Thumbnails mode; nothing in Details.
    pub fn cursor_left(&mut self) -> Result<()> {
        if self.in_grid() {
            self.move_cursor_relative(-1)?;
        }
        Ok(())
    }

    /// `cursor.right`: next tile in Thumbnails mode; nothing in Details.
    pub fn cursor_right(&mut self) -> Result<()> {
        if self.in_grid() {
            self.move_cursor_relative(1)?;
        }
        Ok(())
    }

    /// `select.range_left`: extend the keyboard range one tile back in
    /// Thumbnails mode; nothing in Details.
    pub fn select_range_left(&mut self, additive: bool) -> Result<()> {
        if self.in_grid() {
            self.select_range_by(-1, additive)?;
        }
        Ok(())
    }

    /// `select.range_right`: extend the keyboard range one tile on.
    pub fn select_range_right(&mut self, additive: bool) -> Result<()> {
        if self.in_grid() {
            self.select_range_by(1, additive)?;
        }
        Ok(())
    }
}
