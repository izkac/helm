//! favorite-places Decisions 5 and 6: a favorite activation's arrival preset
//! and its `newest-file` landing.
//!
//! A preset belongs to the activation, never to the folder or the tab. Its
//! view fields are applied to the arrival session after any configured
//! `[panel]` defaults and before the tab is installed, so the first window
//! already shows them; the next navigation opens a fresh session, which drops
//! them with no extra code. An activation that reaches a tab already at its
//! target reapplies them to that tab's live session instead. A `newest-file`
//! landing becomes the arrival tab's pending cursor, resolved once its listing
//! completes (`FileTab::try_rebind_pending`); in place it runs on the current
//! listing. Callers: the
//! shared folder open path (`hotlist.go` and `folders.open` on a folder
//! favorite, and remote place intents), pair sides and group entries.
use super::tab::PendingCursor;
use super::Workspace;
use crate::dispatch::{to_core_sort_direction, to_core_sort_key};
use crate::ListingSession;
use quickthorn_api::{
    FavoriteHiddenEntries, FavoriteLanding, FavoritePlace, FavoriteViewPreset, TabId,
};

/// Apply `preset`'s sort, filter and hidden visibility to `session`. Absent
/// fields leave what the session already has. Session setters only: no
/// provider call.
pub(super) fn apply_arrival_view(session: &ListingSession, preset: &FavoriteViewPreset) {
    if let Some(sort) = &preset.sort {
        session.set_sort(
            to_core_sort_key(sort.key.into()),
            to_core_sort_direction(sort.direction.into()),
        );
    }
    if let Some(filter) = &preset.filter {
        session.set_filter(filter);
    }
    if let Some(hidden) = preset.hidden {
        session.set_show_hidden(hidden == FavoriteHiddenEntries::Show);
    }
}

impl Workspace {
    /// The preset an activation of the folder favorite `id` carries. A pair
    /// (picked by side) or an unknown ID carries none.
    pub(super) fn folder_favorite_preset(&self, id: Option<&str>) -> Option<FavoriteViewPreset> {
        match &self.hotlist.get_id(id?)?.place {
            FavoritePlace::Folder(place) => place.view.clone(),
            FavoritePlace::Pair { .. } => None,
        }
    }

    /// Queue `preset`'s landing on the arrival tab `tab`, just installed with
    /// the preset's session. Installing clears any earlier pending cursor, so
    /// this runs after it.
    pub(super) fn queue_arrival_landing(
        &mut self,
        tab: TabId,
        preset: Option<&FavoriteViewPreset>,
    ) {
        if preset.and_then(|preset| preset.landing) != Some(FavoriteLanding::NewestFile) {
            return;
        }
        if let Some(file) = self.find_tab_mut(tab).and_then(|tab| tab.file_mut().ok()) {
            file.set_pending_cursor(PendingCursor::NewestFile);
        }
    }

    /// Reapply `preset` to `tab`, which an activation reached already at its
    /// target: the live session's view changes in place and the landing runs
    /// on the current listing, with no new listing, history entry, selection
    /// change or provider call. No preset, or a tab without a live listing, is
    /// a no-op.
    pub(super) fn reapply_arrival_preset(
        &mut self,
        tab: TabId,
        preset: Option<&FavoriteViewPreset>,
    ) {
        let Some(preset) = preset else {
            return;
        };
        let Some(file) = self.find_tab_mut(tab).and_then(|tab| tab.file_mut().ok()) else {
            return;
        };
        apply_arrival_view(file.session(), preset);
        // A recovery retry still arriving carries this activation's preset.
        file.retarget_recovery_arrival(preset);
        // A re-sort or filter moves the rows a keyboard range was anchored on.
        file.clear_keyboard_range();
        file.touch_context();
        if preset.landing == Some(FavoriteLanding::NewestFile) {
            file.land_newest_file();
        }
        if preset.sort.is_some()
            && self
                .find_tab_mut(tab)
                .is_some_and(|t| t.exit_sections_for_sort())
        {
            self.enrichment.notify(tab);
        }
        self.sync_quick_view();
        self.mark_session_dirty();
    }
}
