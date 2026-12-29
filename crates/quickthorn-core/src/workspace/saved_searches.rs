//! Saved find searches (workspace-find-redesign 7.1): the workspace side of
//! [`crate::SavedSearchStore`], reached through `find.saved.save`,
//! `find.saved.rename`, `find.saved.delete`, `Query::SavedSearches` and
//! `Query::SavedSearch`.
//!
//! None of these touch the find session: they read or write the store only
//! (loading takes `&self`), so a running or finished search and its results
//! stay exactly as they were until a frontend explicitly submits a loaded
//! draft to `find.start`.
//!
//! # Recent searches (7.2)
//!
//! With `[find] record_recent_searches` on (off by default), every
//! successful `find.start` records its criteria in the store's history
//! ([`crate::SavedSearchStore::record_recent`]) — `Workspace::start_find`
//! calls [`Workspace::record_recent_search`] once the new session is in
//! place, so a refused or invalid start is never recorded. The recorded
//! form is the submitted criteria in canonical form: a pane scope stays the
//! scope (it resolves against the panes of the next submission), and each
//! `custom` root carries the remote identity it resolved to — the saved
//! connection's endpoint and path, never a credential. Read through
//! `Query::RecentSearches` / `Query::RecentSearch`, emptied by
//! `find.recent.clear` and by turning the setting off
//! ([`Workspace::update_settings`]).

use quickthorn_api::{
    FindCriteriaDraft, FindScope, RecentSearchDraft, RecentSearchList, RemoteRouteIdentity,
    SavedSearchDraft, SavedSearchInfo, SavedSearchRootState,
};
use quickthorn_vfs::VPath;

use super::Workspace;
use crate::command::{FindCriteria, FindStartArgs};
use crate::error::{CoreError, Result};
use crate::{SavedSearchError, SavedSearchStore};

impl Workspace {
    /// Attach the durable saved-search store. Nothing is read here: the file
    /// is read by every operation, so a malformed or newer file is reported
    /// (typed) where it is used and never blocks the workspace.
    pub fn attach_saved_search_store(&mut self, store: SavedSearchStore) {
        self.saved_search_store = Some(store);
    }

    /// The attached saved-search store, if any.
    pub fn saved_search_store(&self) -> Option<&SavedSearchStore> {
        self.saved_search_store.as_ref()
    }

    fn require_saved_search_store(&self) -> Result<&SavedSearchStore> {
        self.saved_search_store.as_ref().ok_or_else(|| {
            CoreError::from(SavedSearchError::Io {
                path: "<saved-search store>".to_owned(),
                reason: "no saved-search store configured".to_owned(),
            })
        })
    }

    /// `Query::SavedSearches`: every saved search, in saved order, each with
    /// its criteria — one read of the file for the whole list.
    pub fn saved_searches(&self) -> Result<Vec<SavedSearchInfo>> {
        Ok(self
            .require_saved_search_store()?
            .list()?
            .into_iter()
            .map(|saved| SavedSearchInfo {
                name: saved.name,
                scope: saved.criteria.scope,
                criteria: Some(saved.criteria),
            })
            .collect())
    }

    /// `Query::SavedSearch`: load one saved search as a draft, with the
    /// state of each custom root. A remote root is unavailable when this
    /// workspace no longer derives its saved identity for its path — the
    /// rule `find.start` refuses it by — and is returned as saved, never
    /// replaced by another location.
    pub fn load_saved_search(&self, name: &str) -> Result<SavedSearchDraft> {
        let saved = self.require_saved_search_store()?.get(name)?;
        let roots = self.saved_root_states(&saved.criteria);
        Ok(SavedSearchDraft {
            name: saved.name,
            criteria: saved.criteria,
            roots,
        })
    }

    fn saved_root_states(&self, criteria: &FindCriteriaDraft) -> Vec<SavedSearchRootState> {
        criteria
            .roots
            .iter()
            .map(|root| match &root.remote {
                None => SavedSearchRootState::Available,
                Some(saved) => {
                    let current = VPath::parse(&root.path)
                        .ok()
                        .and_then(|path| self.remote_identity_at(&path));
                    if current.as_ref() == Some(saved) {
                        SavedSearchRootState::Available
                    } else {
                        SavedSearchRootState::Unavailable
                    }
                }
            })
            .collect()
    }

    /// `find.saved.save`: validate `criteria` exactly as a saved search is
    /// read back ([`FindStartArgs::saved_criteria`]) and store it under
    /// `name`. Refused before anything is written when the criteria or the
    /// name are invalid, the name is taken without `overwrite`, or the store
    /// is full; the write is atomic and reported only once it is on disk.
    pub fn save_search(&self, name: &str, criteria: &FindStartArgs, overwrite: bool) -> Result<()> {
        let criteria = criteria.saved_criteria()?;
        self.require_saved_search_store()?
            .save(name, &criteria, overwrite)?;
        Ok(())
    }

    /// `find.saved.rename`.
    pub fn rename_saved_search(&self, name: &str, new_name: &str) -> Result<()> {
        self.require_saved_search_store()?.rename(name, new_name)?;
        Ok(())
    }

    /// `find.saved.delete`. Never affects the find session.
    pub fn delete_saved_search(&self, name: &str) -> Result<()> {
        self.require_saved_search_store()?.delete(name)?;
        Ok(())
    }

    /// The persisted `[find] record_recent_searches` value. No settings
    /// store, or one that cannot be read, is `false`: history is opt-in.
    pub(crate) fn recording_recent_searches(&self) -> bool {
        self.settings_store()
            .and_then(|store| store.load().ok())
            .is_some_and(|settings| settings.find.record_recent_searches)
    }

    /// `Query::RecentSearches`: the history, newest first, whether it is
    /// recording, and the last recording failure while it is.
    pub fn recent_searches(&self) -> Result<RecentSearchList> {
        let entries = self.require_saved_search_store()?.recent()?;
        let recording = self.recording_recent_searches();
        Ok(RecentSearchList {
            recording,
            entries,
            record_error: if recording {
                self.recent_record_error.clone()
            } else {
                None
            },
        })
    }

    /// `Query::RecentSearch`: one entry (`0` = newest) as a draft, with the
    /// state of each custom root (see [`Self::load_saved_search`]). Only
    /// reads: the history order and the find session stay as they are.
    pub fn load_recent_search(&self, index: u32) -> Result<RecentSearchDraft> {
        let recent = self.require_saved_search_store()?.recent()?;
        let len = recent.len();
        let criteria = usize::try_from(index)
            .ok()
            .and_then(|position| recent.into_iter().nth(position))
            .ok_or(CoreError::UnknownRecentSearch { index, len })?;
        let roots = self.saved_root_states(&criteria);
        Ok(RecentSearchDraft {
            index,
            criteria,
            roots,
        })
    }

    /// `find.recent.clear`: empty the history. Recording stays as set, and
    /// the find session is not touched.
    pub fn clear_recent_searches(&mut self) -> Result<()> {
        self.require_saved_search_store()?.clear_recent()?;
        self.recent_record_error = None;
        Ok(())
    }

    /// The criteria `find.start` would record for `args` when recording is
    /// on, with each `custom` root's remote identity set to the one it
    /// resolved to (`resolved`, in root order). `None` when recording is
    /// off, or when the criteria are outside what a saved search can hold
    /// (they could not be read back) — such a search is not recorded.
    pub(super) fn recordable_criteria(
        &self,
        args: &FindStartArgs,
        resolved: &[Option<RemoteRouteIdentity>],
    ) -> Option<FindCriteria> {
        if !self.recording_recent_searches() {
            return None;
        }
        let mut criteria = args.saved_criteria().ok()?;
        if criteria.scope == FindScope::Custom {
            for (root, remote) in criteria.roots.iter_mut().zip(resolved) {
                root.remote = remote.clone();
            }
        }
        Some(criteria)
    }

    /// Record a started search's criteria (from
    /// [`Self::recordable_criteria`]). A failure — no store, a history this
    /// build cannot read, a failed write — leaves the history as it was and
    /// is kept for `Query::RecentSearches` instead of failing the search
    /// that already started.
    pub(super) fn record_recent_search(&mut self, criteria: &FindCriteria) {
        let recorded = self
            .require_saved_search_store()
            .and_then(|store| store.record_recent(criteria).map_err(CoreError::from));
        self.recent_record_error = recorded.err().map(|error| error.to_string());
    }

    /// Turning `[find] record_recent_searches` off clears the history first
    /// ([`Self::update_settings`]); with no store attached there is none.
    pub(crate) fn clear_recent_for_disable(&self) -> Result<()> {
        if let Some(store) = self.saved_search_store.as_ref() {
            store.clear_recent()?;
        }
        Ok(())
    }
}
