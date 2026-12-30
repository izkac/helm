//! Cached folder search and session-only navigation history.
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use quickthorn_api::{
    FavoriteQuickKey, FavoriteTarget, FolderExistingTab, FolderOutlineItem, FolderSearchArgs,
    FolderSearchMode, FolderSearchRow, FolderSearchSource, FolderSearchWindow, PaneSide, TabId,
};

use super::folder_outline::{self, Entry, Position, Section};
use super::{Tab, Workspace};
use crate::error::Result;
use crate::favorites::{favorite_local_target, favorite_target_display, limit};
use crate::suggestions::{SuggestionPath, EMPTY_VIEW_SECTION_SIZE};

pub(crate) const MAX_RECENT_FOLDERS: usize = 200;

#[cfg(test)]
#[path = "folder_quick_menu_tests.rs"]
mod quick_menu_tests;

#[cfg(test)]
#[path = "alias_query_tests.rs"]
mod alias_query_tests;

#[cfg(test)]
std::thread_local! {
    static SEARCH_CANDIDATE_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) struct FolderState {
    visits: Mutex<FolderVisits>,
}

struct FolderVisits {
    enabled: bool,
    revision: u64,
    recent: VecDeque<FavoriteTarget>,
    pending: Vec<PendingVisit>,
    /// Entries of `recent` that belong in the recent-folders file: restored
    /// from it, or eligible visits queued for it. The rest are session-only.
    durable: HashSet<FavoriteTarget>,
    /// Changes the recent-folders writer has not taken yet.
    unsaved: Vec<super::recent_store::RecentOp>,
    /// Bumped by clear, off, forget and a reset, so a promotion that
    /// started before one of them adds nothing.
    epoch: u64,
}

struct PendingVisit {
    admission: Arc<super::suggestions::VisitAdmission>,
    tab: TabId,
    completion: crate::session::EnumerationObserver,
    target: FavoriteTarget,
    origin: crate::suggestions::VisitOrigin,
    kind: quickthorn_vfs::ProviderKind,
    favorite: bool,
}

impl Default for FolderState {
    fn default() -> Self {
        Self::new(true)
    }
}

impl FolderState {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            visits: Mutex::new(FolderVisits {
                enabled,
                revision: 0,
                recent: VecDeque::new(),
                pending: Vec::new(),
                durable: HashSet::new(),
                unsaved: Vec::new(),
                epoch: 0,
            }),
        }
    }
    fn visits(&self) -> MutexGuard<'_, FolderVisits> {
        self.visits.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn recording_enabled(&self) -> bool {
        self.visits().enabled
    }

    /// Stored recents, newest first, go after this session's own visits.
    pub(super) fn seed_recents(&self, restored: Vec<FavoriteTarget>) {
        let mut visits = self.visits();
        if !visits.enabled || restored.is_empty() {
            return;
        }
        for target in restored {
            if !visits.recent.contains(&target) {
                visits.recent.push_back(target.clone());
            }
            visits.durable.insert(target);
        }
        visits.recent.truncate(MAX_RECENT_FOLDERS);
        visits.revision = visits.revision.wrapping_add(1);
    }

    pub(super) fn take_recent_ops(&self) -> Vec<super::recent_store::RecentOp> {
        std::mem::take(&mut self.visits().unsaved)
    }

    /// Make the durable part of the list match `stored` (newest first), the
    /// file after a save. Session-only entries and changes still waiting for
    /// the writer stay as they are.
    // ponytail: O(n²) over at most 200 entries per save.
    /// `reset`: another process deleted or replaced the file. Visits queued
    /// while the save ran are discarded too, so a cleared folder cannot be
    /// written back by the next save.
    pub(super) fn rebuild_recents(&self, stored: Vec<FavoriteTarget>, reset: bool) {
        use super::recent_store::{target_of, RecentOp};
        let mut visits = self.visits();
        if !visits.enabled {
            return;
        }
        if reset {
            visits.unsaved.clear();
            visits.epoch = visits.epoch.wrapping_add(1);
        }
        let mut waiting = HashSet::new();
        let mut forgotten = HashSet::new();
        for op in &visits.unsaved {
            match op {
                RecentOp::Record(path) => waiting.insert(target_of(path.clone())),
                RecentOp::Forget(path) => forgotten.insert(target_of(path.clone())),
            };
        }
        let stored: Vec<FavoriteTarget> = stored
            .into_iter()
            .filter(|target| !forgotten.contains(target))
            .collect();
        let durable = std::mem::take(&mut visits.durable);
        visits.recent.retain(|target| {
            !durable.contains(target) || waiting.contains(target) || stored.contains(target)
        });
        let mut anchor: Option<usize> = None;
        for target in &stored {
            let at = match visits.recent.iter().position(|saved| saved == target) {
                Some(found) => found,
                None => {
                    let at = anchor.map_or(0, |previous| previous + 1);
                    visits.recent.insert(at, target.clone());
                    at
                }
            };
            anchor = Some(at);
        }
        visits.recent.truncate(MAX_RECENT_FOLDERS);
        let kept: HashSet<FavoriteTarget> = visits.recent.iter().cloned().collect();
        visits.durable = stored
            .into_iter()
            .chain(waiting)
            .filter(|target| kept.contains(target))
            .collect();
        visits.revision = visits.revision.wrapping_add(1);
    }

    pub(super) fn clear_recents(&self) {
        let mut visits = self.visits();
        visits.recent.clear();
        visits.durable.clear();
        visits.unsaved.clear();
        visits.epoch = visits.epoch.wrapping_add(1);
        visits.revision = visits.revision.wrapping_add(1);
    }
}

impl FolderState {
    /// Both the frontend and the idle timer consume the same pending entries.
    /// The lifecycle handle reads atomics only; no provider work runs here.
    pub(super) fn promote_successful_visits(
        &self,
        suggestions: &super::suggestions::SuggestionsState,
    ) {
        let mut learned = Vec::new();
        let epoch = {
            let mut visits = self.visits();
            for pending in std::mem::take(&mut visits.pending) {
                match pending.completion.phase() {
                    crate::EnumerationPhase::Complete if visits.enabled => learned.push(pending),
                    crate::EnumerationPhase::Streaming
                    | crate::EnumerationPhase::Slow
                    | crate::EnumerationPhase::Stalled => visits.pending.push(pending),
                    _ => {}
                }
            }
            visits.epoch
        };
        if learned.is_empty() {
            return;
        }
        let mut promoted = Vec::with_capacity(learned.len());
        for pending in learned {
            let path = super::suggestions::learn_successful_folder_visit(
                suggestions,
                pending.admission,
                &pending.target,
                pending.origin,
                pending.tab.get(),
                pending.kind,
                pending.favorite,
            );
            promoted.push((pending.target, path));
        }
        // The list entry and its queued save land in one hold, after
        // learning: a clear, off, forget or reset since the visits were
        // taken drops them, so a cleared folder cannot be written back.
        // ponytail: an unrelated forget in that gap drops these visits too.
        let mut visits = self.visits();
        if !visits.enabled || visits.epoch != epoch {
            return;
        }
        for (target, path) in promoted {
            visits.recent.retain(|saved| saved != &target);
            visits.recent.push_front(target.clone());
            if let Some(path) = path {
                visits.durable.insert(target);
                visits
                    .unsaved
                    .push(super::recent_store::RecentOp::Record(path));
            }
        }
        visits.recent.truncate(MAX_RECENT_FOLDERS);
        visits.revision = visits.revision.wrapping_add(1);
    }
}

#[derive(Clone)]
struct Candidate {
    row: FolderSearchRow,
    fields: Vec<String>,
    exact: Vec<String>,
    order: usize,
    favorite_order: Option<usize>,
    /// File order of a project place. `None` when this row is not one.
    project_order: Option<usize>,
    /// Rank among live suggestions, best first. `None` when this folder is not suggested.
    suggestion_rank: Option<u32>,
}

impl Candidate {
    fn new(id: String, name: String, target: FavoriteTarget, order: usize) -> Self {
        #[cfg(test)]
        SEARCH_CANDIDATE_WORK.with(|work| work.set(work.get() + 1));
        let path = favorite_target_display(&target);
        Self {
            exact: vec![name.to_lowercase()],
            fields: vec![name.to_lowercase(), path.to_lowercase()],
            order,
            favorite_order: None,
            project_order: None,
            suggestion_rank: None,
            row: FolderSearchRow {
                health: None,
                identity: None,
                project: None,
                dynamic: None,
                alias: None,
                alias_token: None,
                bindings: Vec::new(),
                destination: None,
                availability: quickthorn_api::FolderAvailability::Ready,
                id,
                name,
                path: path.into(),
                target,
                favorite_id: None,
                group: None,
                quick_key: None,
                recent: false,
                suggested: false,
                existing_tabs: Vec::new(),
                switch_tab: None,
                view: None,
                connection: None,
            },
        }
    }
}

/// A pair record's search words: label, alias, group and both sides' paths.
struct PairCandidate {
    order: usize,
    fields: Vec<String>,
    exact: Vec<String>,
}

impl Workspace {
    /// One row per cached saved connection at its saved root, matched by
    /// nickname, host and share. A favorite or recent of the same root keeps
    /// its row and gains the observation. Never connects or lists.
    fn push_connection_candidates(
        &self,
        candidates: &mut Vec<Candidate>,
        identities: &mut HashMap<FavoriteTarget, usize>,
    ) {
        let saved = self
            .folder_work
            .connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if saved.is_empty() {
            return;
        }
        let locations: Vec<_> = self
            .cached_locations_with_access()
            .into_iter()
            .map(|(location, _)| location)
            .collect();
        for connection in saved {
            let target = FavoriteTarget::SavedConnection {
                connection_id: connection.id.clone(),
                relative_path: String::new(),
            };
            let index = *identities.entry(target.clone()).or_insert_with(|| {
                candidates.push(Candidate::new(
                    target_id("connection", &target),
                    connection.nickname.clone(),
                    target,
                    usize::MAX,
                ));
                candidates.len() - 1
            });
            let candidate = &mut candidates[index];
            // A recent or open tab at the root carries an internal label; a
            // favorite keeps the name its owner gave it.
            if candidate.row.favorite_id.is_none() {
                candidate.row.name = connection.nickname.clone();
                candidate.exact.push(connection.nickname.to_lowercase());
            }
            candidate.row.connection = Some(quickthorn_api::FolderConnectionObservation {
                kind: match connection.kind {
                    crate::ConnectionKind::Transfer(p) => p.kind(),
                    crate::ConnectionKind::Sftp => quickthorn_api::ConnectionKind::Sftp,
                    crate::ConnectionKind::Smb => quickthorn_api::ConnectionKind::Smb,
                },
                connected: crate::locations::saved_connection_connected(&connection, &locations),
            });
            candidate.fields.push(connection.nickname.to_lowercase());
            candidate.fields.push(connection.host.to_lowercase());
            if let Some(share) = &connection.share {
                candidate.fields.push(share.to_lowercase());
            }
        }
    }

    /// Lowercase search words of one target from the cache: its display path
    /// and, for a saved connection, its nickname.
    fn cached_target_search_fields(&self, target: &FavoriteTarget) -> Vec<String> {
        let mut fields = vec![self.folder_target_display(target).to_lowercase()];
        if let FavoriteTarget::SavedConnection { connection_id, .. } = target {
            if let Ok(saved) = self.cached_saved_folder_connection(connection_id) {
                fields.push(saved.nickname.to_lowercase());
            }
        }
        fields
    }

    /// Observe saved favorites and completed visits from the workspace cache.
    /// Grouping belongs to this view; Browse retains its global-first winner.
    pub fn folder_quick_menu(
        &self,
        context: quickthorn_api::FolderOpenContext,
        keymap: &crate::Keymap,
    ) -> Result<quickthorn_api::FolderQuickMenu> {
        use quickthorn_api::{FavoriteStoreState, FolderQuickMenuRow, FolderQuickMenuSection};

        let source_index = self.captured_folder_context_index(&context)?;
        let current = self
            .column(context.source.pane)
            .tab(source_index)
            .and_then(|tab| self.cached_folder_target(tab));
        // The effective keymap is supplied by dispatch, rather than recomposed
        // from settings or disk on every observation.
        let bindings = crate::keymap::favorite_bindings(keymap);

        let diagnostic = self.favorite_diagnostic();
        let store = match diagnostic {
            Some(diagnostic) => FavoriteStoreState::Unavailable { diagnostic },
            None if self.hotlist.entries().is_empty() => FavoriteStoreState::Empty,
            None => FavoriteStoreState::Loaded,
        };
        let mut sections = Vec::new();
        let mut quick_keys = Vec::new();
        let mut seen = HashSet::new();
        let mut displayed = HashSet::new();
        if !matches!(store, FavoriteStoreState::Unavailable { .. }) {
            let mut ungrouped = Vec::new();
            let mut grouped: HashMap<&str, Vec<_>> = HashMap::new();
            // One record pass, then one pass over each saved group. Do not
            // rescan the complete record vector once for every group.
            for record in self.hotlist.entries() {
                if let Some(id) = record.group_id.as_deref() {
                    grouped.entry(id).or_default().push(record);
                } else {
                    ungrouped.push(record);
                }
                if let Some(slot) = record.quick_key {
                    quick_keys.push(FavoriteQuickKey {
                        slot,
                        id: record.id.clone(),
                        name: record.name.clone(),
                    });
                }
            }
            let groups = std::iter::once((None, ungrouped)).chain(
                self.hotlist.groups().iter().map(|group| {
                    (
                        Some(group),
                        grouped.remove(group.id.as_str()).unwrap_or_default(),
                    )
                }),
            );
            for (group, records) in groups {
                let mut rows = Vec::new();
                for record in records {
                    // Quick-menu rows are folders; pair rows there are the
                    // picker tasks (favorite-places 5.1, 6.1).
                    let Some(target) = record.folder_target() else {
                        continue;
                    };
                    if !seen.insert(target.clone()) || displayed.len() == 12 {
                        continue;
                    }
                    displayed.insert(target.clone());
                    let entry = self.cached_favorite_row(record, target, None);
                    rows.push(FolderQuickMenuRow {
                        health: entry.health,
                        identity: entry.identity,
                        project: None,
                        group: None,
                        dynamic: entry.dynamic,
                        availability: self.cached_folder_availability(&entry.target),
                        bindings: bindings.get(entry.id.as_str()).cloned().unwrap_or_default(),
                        favorite_id: Some(entry.id.clone()),
                        id: entry.id,
                        name: entry.name,
                        path: entry.path,
                        target: entry.target,
                        source: FolderSearchSource::Favorites,
                        quick_key: entry.quick_key,
                    });
                }
                if !rows.is_empty() {
                    sections.push(match group {
                        Some(group) => FolderQuickMenuSection::Group {
                            id: group.id.clone(),
                            name: group.name.clone(),
                            rows,
                        },
                        None => FolderQuickMenuSection::Ungrouped { rows },
                    });
                }
            }
            quick_keys.sort_by_key(|key| key.slot);
        }
        let project_cache = self.project_places.search_cache(context.source.pane);
        let project = matches!(
            project_cache.state.status,
            quickthorn_api::ProjectPlacesStatus::Active
                | quickthorn_api::ProjectPlacesStatus::Invalid
                | quickthorn_api::ProjectPlacesStatus::Unavailable
        )
        .then(|| project_cache.state.clone());
        if project_cache.state.status == quickthorn_api::ProjectPlacesStatus::Active {
            let name = project_cache
                .places
                .first()
                .and_then(|place| {
                    place
                        .root
                        .segments()
                        .last()
                        .map(|segment| segment.display())
                })
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Project".to_owned());
            let eligible: Vec<_> = project_cache
                .places
                .iter()
                .filter_map(|place| {
                    let target = favorite_local_target(&place.destination);
                    (!seen.contains(&target)).then_some((place, target))
                })
                .collect();
            let total = eligible.len() as u64;
            let rows: Vec<_> = eligible
                .into_iter()
                .take(12)
                .map(|(place, target)| FolderQuickMenuRow {
                    health: None,
                    identity: None,
                    project: Some(quickthorn_api::ProjectPlaceProvenance {
                        project_root: quickthorn_api::VPathRepr::new(place.root.display()),
                        relative_target: place.relative_target.clone(),
                    }),
                    group: place.group.clone(),
                    dynamic: None,
                    availability: self.cached_folder_availability(&target),
                    bindings: Vec::new(),
                    favorite_id: None,
                    id: project_result_id(&place.root, &place.relative_target),
                    name: place.label.clone(),
                    path: self.folder_target_display(&target).into(),
                    target,
                    source: FolderSearchSource::Project,
                    quick_key: None,
                })
                .collect();
            if !rows.is_empty() {
                let shown = rows.len() as u64;
                sections.push(FolderQuickMenuSection::Project {
                    name,
                    rows,
                    total,
                    omitted: total - shown,
                });
            }
        }
        let visits = self.folder_state.visits();
        if visits.enabled {
            let mut recent_seen = displayed.clone();
            if let Some(current) = &current {
                recent_seen.insert(current.clone());
            }
            let rows: Vec<_> = visits
                .recent
                .iter()
                .filter(|target| recent_seen.insert((*target).clone()))
                .take(5)
                .map(|target| FolderQuickMenuRow {
                    health: None,
                    identity: None,
                    project: None,
                    group: None,
                    dynamic: None,
                    id: target_id("recent", target),
                    name: folder_label(target),
                    path: self.folder_target_display(target).into(),
                    target: target.clone(),
                    favorite_id: None,
                    source: FolderSearchSource::Recent,
                    quick_key: None,
                    bindings: Vec::new(),
                    availability: self.cached_folder_availability(target),
                })
                .collect();
            if !rows.is_empty() {
                sections.push(FolderQuickMenuSection::Recent { rows });
            }
        }
        let (suggestions, _) = self.ranked_suggestion_records();
        if !suggestions.is_empty() {
            // Every favorite target, including any past the 12-row cap, is
            // only ever a favorite (folder-navigation: no second appearance).
            let mut taken = seen.clone();
            if let Some(current) = current {
                taken.insert(current);
            }
            for section in &sections {
                let FolderQuickMenuSection::Recent { rows } = section else {
                    continue;
                };
                for row in rows {
                    taken.insert(row.target.clone());
                }
            }
            let mut rows = Vec::new();
            for record in &suggestions {
                if rows.len() == EMPTY_VIEW_SECTION_SIZE {
                    break;
                }
                let target = suggestion_target(&record.path);
                if !taken.insert(target.clone()) {
                    continue;
                }
                let availability = self.cached_folder_availability(&target);
                rows.push(FolderQuickMenuRow {
                    health: None,
                    identity: None,
                    project: None,
                    group: None,
                    dynamic: None,
                    id: target_id("recent", &target),
                    name: folder_label(&target),
                    path: self.folder_target_display(&target).into(),
                    target,
                    favorite_id: None,
                    source: FolderSearchSource::Suggested,
                    quick_key: None,
                    bindings: Vec::new(),
                    availability,
                });
            }
            if !rows.is_empty() {
                sections.push(FolderQuickMenuSection::Suggested { rows });
            }
        }
        let favorites_total = seen.len() as u64;
        let favorites_shown = displayed.len() as u64;
        Ok(quickthorn_api::FolderQuickMenu {
            project,
            store_revision: self.hotlist.revision(),
            store,
            bindings: self.folder_picker_bindings().clone(),
            sections,
            quick_keys,
            favorites_total,
            favorites_shown,
            favorites_omitted: favorites_total - favorites_shown,
        })
    }

    /// Reads only cached routes/provider identity. Remote saved-ID lookup is
    /// supplied by the connection cache, never by opening a connection here.
    pub(super) fn cached_folder_target(&self, tab: &Tab) -> Option<FavoriteTarget> {
        let file = tab.file().ok()?;
        if let Some(target) = self.saved_folder_target_at(file.path()) {
            return Some(target);
        }
        let (provider, _) = self.mounts.resolve(file.path()).ok()?;
        (matches!(provider.kind(), quickthorn_vfs::ProviderKind::Local)
            && self.remote_identity_at(file.path()).is_none())
        .then(|| favorite_local_target(file.path()))
    }

    /// Match typed cached folder identities without search candidates or I/O.
    pub(super) fn existing_folder_tabs(&self, target: &FavoriteTarget) -> Vec<FolderExistingTab> {
        let mut matches = Vec::new();
        for pane in [PaneSide::Left, PaneSide::Right] {
            for tab in self.column(pane).tabs() {
                if self.cached_folder_target(tab).as_ref() == Some(target) {
                    matches.push(FolderExistingTab {
                        pane,
                        tab: tab.id(),
                        route_generation: tab.route_generation(),
                    });
                }
            }
        }
        matches
    }

    /// Observe terminal success, never listing batches, cancellation or failure.
    /// Callers also observe before replacing/closing a route so a completed
    /// generation cannot be lost when its tab moves on.
    pub fn record_successful_folder_visits(&self) {
        self.folder_state
            .promote_successful_visits(&self.suggestions);
    }

    pub(super) fn note_folder_navigation(&self, side: PaneSide, index: usize) {
        self.note_folder_navigation_with_origin(side, index, crate::suggestions::VisitOrigin::Jump);
    }

    pub(super) fn note_folder_navigation_with_origin(
        &self,
        side: PaneSide,
        index: usize,
        origin: crate::suggestions::VisitOrigin,
    ) {
        self.note_project_places(side);
        let Some(tab) = self.column(side).tab(index) else {
            return;
        };
        let Some(target) = self.cached_folder_target(tab) else {
            return;
        };
        let Ok(file) = tab.file() else {
            return;
        };
        let Ok(kind) = self.mounts.provider_kind_at(file.path()) else {
            return;
        };
        let favorite = self
            .hotlist
            .entries()
            .iter()
            .any(|record| record.place.targets().any(|place| place.target == target));
        let mut visits = self.folder_state.visits();
        visits.pending.retain(|pending| pending.tab != tab.id());
        if visits.enabled {
            visits.pending.push(PendingVisit {
                admission: self.suggestions.begin_visit(&target),
                tab: tab.id(),
                completion: file.session().enumeration_observer(),
                target,
                origin,
                kind,
                favorite,
            });
        }
    }

    /// Drop one folder from session recents and from visits still waiting to
    /// be promoted, so a forgotten suggestion cannot reappear on the next
    /// successful navigation.
    pub(super) fn forget_recent_folder(&self, target: &FavoriteTarget) {
        let mut visits = self.folder_state.visits();
        let before = visits.recent.len();
        visits.recent.retain(|saved| saved != target);
        visits.pending.retain(|pending| pending.target != *target);
        visits.durable.remove(target);
        visits.epoch = visits.epoch.wrapping_add(1);
        if let Some(path) = super::recent_store::path_of(target) {
            visits.unsaved.retain(|op| {
                !matches!(op, super::recent_store::RecentOp::Record(queued) if *queued == path)
            });
            visits
                .unsaved
                .push(super::recent_store::RecentOp::Forget(path));
        }
        if visits.recent.len() != before {
            visits.revision = visits.revision.wrapping_add(1);
        }
    }

    /// Empty recents in memory and delete the recent-folders file.
    pub fn clear_recent_folders(&self) -> quickthorn_api::SuggestionSettingsTransition {
        self.record_successful_folder_visits();
        super::recent_store::clear(&self.suggestions, &self.folder_state)
    }

    /// The recent-folders file as this process last saw it; `None` while no
    /// store is attached.
    pub fn recent_folders_status(&self) -> Option<crate::recent_folders::RecentStatus> {
        super::recent_store::status(&self.suggestions)
    }

    pub(super) fn set_record_recent_folders(&self, enabled: bool) {
        if self.folder_state.visits().enabled == enabled {
            return;
        }
        self.record_successful_folder_visits();
        let mut visits = self.folder_state.visits();
        visits.enabled = enabled;
        if !enabled {
            visits.recent.clear();
            visits.pending.clear();
            visits.durable.clear();
            visits.unsaved.clear();
            visits.epoch = visits.epoch.wrapping_add(1);
        }
        visits.revision = visits.revision.wrapping_add(1);
    }

    pub fn folder_search(&self, query: FolderSearchArgs) -> Result<FolderSearchWindow> {
        validate_search_args(&query)?;
        if query.mode == FolderSearchMode::Browse && !query.text.starts_with('@') {
            self.record_successful_folder_visits();
        }
        self.cached_folder_search(query)
    }

    /// Pure cached calculation, shared with result resolution without observing visits.
    pub(super) fn cached_folder_search(
        &self,
        query: FolderSearchArgs,
    ) -> Result<FolderSearchWindow> {
        self.cached_folder_search_result(query, None)
            .map(|(window, _)| window)
    }

    /// Rank once, resolving an optional ID before applying the caller's page.
    pub(super) fn cached_folder_search_result(
        &self,
        query: FolderSearchArgs,
        result_id: Option<&str>,
    ) -> Result<(FolderSearchWindow, Option<FolderSearchRow>)> {
        let captured = if let Some(captured) = &query.context {
            Some((captured.pane, self.captured_folder_index(captured)?))
        } else {
            None
        };
        if query.text.starts_with('@') {
            let entry = self.folder_entry_observation(&query.text, query.alias_len)?;
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            entry.hash(&mut hash);
            query.text.hash(&mut hash);
            (query.mode as u8).hash(&mut hash);
            (query.source as u8).hash(&mut hash);
            if query.outline {
                "outline".hash(&mut hash);
            }
            let revision = format!("aliases:{:016x}", hash.finish());
            if query
                .expected_revision
                .as_ref()
                .is_some_and(|expected| *expected != revision)
            {
                return Err(crate::FavoriteError::Conflict.into());
            }
            return Ok((
                FolderSearchWindow {
                    project: None,
                    entry: Some(entry),
                    mode: query.mode,
                    generation: query.generation,
                    path_input: true,
                    bindings: self.folder_picker_bindings().clone(),
                    revision,
                    store_revision: self.favorite_state.aliases.revision().into(),
                    offset: query.offset,
                    total: 0,
                    rows: Vec::new(),
                    diagnostic: self.favorite_diagnostic(),
                    more: false,
                    text: query.text,
                    source: query.source,
                    quick_keys: self.favorite_state.alias_quick_keys.clone(),
                    pairs: Vec::new(),
                    pairs_total: 0,
                    groups: self.favorite_state.alias_groups.clone(),
                    outline: query.outline.then(|| quickthorn_api::FolderOutline {
                        total: 0,
                        initial: None,
                        sections: Vec::new(),
                        items: Vec::new(),
                        fold_diagnostic: self.fold_diagnostic(),
                    }),
                },
                None,
            ));
        }
        let destination = query.mode == FolderSearchMode::Destination;
        let path_input = query.text.starts_with('@')
            || (destination
                && !query.text.trim().starts_with('@')
                && super::folder_navigation::is_explicit_folder_path(query.text.trim()));
        let visits = self.folder_state.visits();
        let recent = if destination {
            VecDeque::new()
        } else {
            visits.recent.clone()
        };
        let recent_revision = visits.revision;
        drop(visits);
        let groups: HashMap<_, _> = self
            .hotlist
            .groups()
            .iter()
            .map(|group| (group.id.as_str(), group.name.as_str()))
            .collect();
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut identities = HashMap::new();
        let mut quick_keys = Vec::new();
        // Pairs rank on their own and never join a folder candidate.
        let mut pairs: Vec<PairCandidate> = Vec::new();
        let mut group_counts: HashMap<&str, (u64, u64)> = HashMap::new();
        for (order, record) in self.hotlist.entries().iter().enumerate() {
            let group = record
                .group_id
                .as_deref()
                .and_then(|id| groups.get(id))
                .copied();
            if let Some(id) = record.group_id.as_deref() {
                let counts = group_counts.entry(id).or_default();
                match record.folder_target() {
                    Some(_) => counts.0 += 1,
                    None => counts.1 += 1,
                }
            }
            // A pair's quick key stays out of `quick_keys`: those slots open a
            // folder through the picker's folder path.
            let Some(target) = record.folder_target() else {
                let mut fields = vec![record.name.to_lowercase()];
                let mut exact = vec![record.name.to_lowercase()];
                if let Some(alias) = &record.alias {
                    fields.push(alias.to_lowercase());
                    exact.push(alias.to_lowercase());
                }
                if let Some(group) = group {
                    fields.push(group.to_lowercase());
                }
                for place in record.place.targets() {
                    fields.extend(self.cached_target_search_fields(&place.target));
                }
                pairs.push(PairCandidate {
                    order,
                    fields,
                    exact,
                });
                continue;
            };
            let index = *identities.entry(target.clone()).or_insert_with(|| {
                let index = candidates.len();
                let mut candidate = Candidate::new(
                    record.id.clone(),
                    record.name.clone(),
                    target.clone(),
                    order,
                );
                candidate.row.favorite_id = Some(record.id.clone());
                candidate.row.dynamic = self.cached_dynamic_target_observation(target);
                candidate.row.group = group.map(str::to_owned);
                candidate.row.quick_key = record.quick_key;
                candidate.favorite_order = Some(order);
                candidates.push(candidate);
                index
            });
            let candidate = &mut candidates[index];
            candidate.fields.push(record.name.to_lowercase());
            candidate.exact.push(record.name.to_lowercase());
            if let Some(alias) = &record.alias {
                candidate.fields.push(alias.to_lowercase());
                candidate.exact.push(alias.to_lowercase());
            }
            if let Some(group) = group {
                candidate.fields.push(group.to_lowercase());
            }
            if let Some(slot) = record.quick_key {
                quick_keys.push(FavoriteQuickKey {
                    slot,
                    id: record.id.clone(),
                    name: record.name.clone(),
                });
            }
        }
        quick_keys.sort_by_key(|key| key.slot);
        let project_pane = captured
            .map(|(pane, _)| pane)
            .unwrap_or_else(|| self.active_side());
        let project_cache = if destination {
            super::project_places_runtime::ProjectSearchCache {
                state: self.project_places_state(project_pane),
                places: Vec::new(),
            }
        } else {
            self.project_places.search_cache(project_pane)
        };
        for place in &project_cache.places {
            let target = favorite_local_target(&place.destination);
            let provenance = quickthorn_api::ProjectPlaceProvenance {
                project_root: quickthorn_api::VPathRepr::new(place.root.display()),
                relative_target: place.relative_target.clone(),
            };
            if let Some(&index) = identities.get(&target) {
                let candidate = &mut candidates[index];
                if candidate.row.favorite_id.is_some() && candidate.row.project.is_none() {
                    candidate.row.project = Some(provenance);
                    candidate.project_order = Some(place.order);
                    push_project_fields(candidate, place);
                }
                continue;
            }
            let index = candidates.len();
            let mut candidate = Candidate::new(
                project_result_id(&place.root, &place.relative_target),
                place.label.clone(),
                target.clone(),
                place.order,
            );
            candidate.project_order = Some(place.order);
            candidate.row.group = place.group.clone();
            candidate.row.project = Some(provenance);
            push_project_fields(&mut candidate, place);
            identities.insert(target, index);
            candidates.push(candidate);
        }
        for (order, target) in recent.iter().enumerate() {
            let index = *identities.entry(target.clone()).or_insert_with(|| {
                let index = candidates.len();
                let name = folder_label(target);
                candidates.push(Candidate::new(
                    target_id("recent", target),
                    name,
                    target.clone(),
                    order,
                ));
                index
            });
            candidates[index].row.recent = true;
        }
        let (suggestions, suggestion_today) = if destination {
            (Vec::new(), 0)
        } else {
            self.ranked_suggestion_records()
        };
        let invoking = if destination {
            None
        } else if let Some((pane, index)) = captured {
            self.column(pane)
                .tab(index)
                .and_then(|tab| self.cached_folder_target(tab))
        } else {
            self.cached_folder_target(self.column(self.active_side()).active())
        };
        for (rank, record) in suggestions.iter().enumerate() {
            let target = suggestion_target(&record.path);
            let rank = u32::try_from(rank).unwrap_or(u32::MAX);
            let index = *identities.entry(target.clone()).or_insert_with(|| {
                let index = candidates.len();
                candidates.push(Candidate::new(
                    target_id("recent", &target),
                    folder_label(&target),
                    target.clone(),
                    usize::MAX,
                ));
                index
            });
            candidates[index].row.suggested = true;
            candidates[index].suggestion_rank = Some(rank);
        }
        let mut tabs = Vec::new();
        for side in [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .filter(|_| !destination)
        {
            for tab in self.column(side).tabs() {
                let Some(target) = self.cached_folder_target(tab) else {
                    continue;
                };
                let existing = FolderExistingTab {
                    pane: side,
                    tab: tab.id(),
                    route_generation: tab.route_generation(),
                };
                tabs.push((target.clone(), existing.clone()));
                let index = *identities.entry(target.clone()).or_insert_with(|| {
                    let index = candidates.len();
                    candidates.push(Candidate::new(
                        target_id("folder", &target),
                        folder_label(&target),
                        target,
                        index,
                    ));
                    index
                });
                candidates[index].row.existing_tabs.push(existing);
            }
        }
        // Typing in the Favorites outline also finds every other folder, in the
        // order All gives them; the outline keeps the two apart.
        let ranking_source = if query.outline
            && query.source == FolderSearchSource::Favorites
            && !query.text.trim().is_empty()
        {
            FolderSearchSource::All
        } else {
            query.source
        };
        if !destination
            && ranking_source == FolderSearchSource::All
            && !query.text.trim().is_empty()
        {
            self.push_connection_candidates(&mut candidates, &mut identities);
        }
        let store_revision = self.hotlist.revision();
        for candidate in &mut candidates {
            let display = self.folder_target_display(&candidate.row.target);
            candidate.row.path = display.into();
            candidate
                .fields
                .extend(self.cached_target_search_fields(&candidate.row.target));
        }
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        store_revision.hash(&mut hash);
        if !destination {
            recent_revision.hash(&mut hash);
        }
        if destination {
            (query.mode as u8).hash(&mut hash);
        }
        self.mounts.routing_revision().hash(&mut hash);
        query.text.hash(&mut hash);
        (query.source as u8).hash(&mut hash);
        for saved in self
            .folder_work
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
        {
            saved.id.hash(&mut hash);
            saved.kind.hash(&mut hash);
            saved.nickname.hash(&mut hash);
            saved.host.hash(&mut hash);
            saved.port.hash(&mut hash);
            saved.username.hash(&mut hash);
            saved.remote_root.hash(&mut hash);
            saved.share.hash(&mut hash);
        }
        let mut locations = self.cached_locations_with_access();
        // Rows only depend on where saved connections are mounted. A local drive,
        // managed folder or Git worktree that appears must not outdate them.
        locations.retain(|(location, _)| {
            location.smb_identity.is_some()
                || matches!(
                    location.kind,
                    crate::LocationKind::Network | crate::LocationKind::Remote
                )
        });
        locations.sort_by(|a, b| a.0.id.cmp(&b.0.id));
        for (location, access) in locations {
            location.id.hash(&mut hash);
            location.root.hash(&mut hash);
            access.hash(&mut hash);
            location
                .smb_identity
                .as_ref()
                .map(|smb| (&smb.host, &smb.share))
                .hash(&mut hash);
            if let Ok(path) = quickthorn_vfs::VPath::from_os_path(&location.root) {
                self.mounts.provider_kind_at(&path).ok().hash(&mut hash);
            }
        }
        for (target, existing) in &tabs {
            target.hash(&mut hash);
            existing.tab.hash(&mut hash);
            existing.route_generation.hash(&mut hash);
            (existing.pane as u8).hash(&mut hash);
        }
        // An empty snapshot hashes nothing, so disabled, inactive, and empty
        // stores keep the revision bytes the query had without suggestions.
        if !suggestions.is_empty() {
            for record in &suggestions {
                suggestion_target(&record.path).hash(&mut hash);
                record.visits.to_bits().hash(&mut hash);
                record.last_visit.hash(&mut hash);
            }
            suggestion_today.hash(&mut hash);
        }
        // An outline is read in pages, so its revision covers every input. Other
        // replies keep the revision bytes they always had.
        if query.outline {
            "outline".hash(&mut hash);
            self.favorite_state.folded.hash(&mut hash);
            invoking.hash(&mut hash);
            (project_cache.state.status as u8).hash(&mut hash);
            project_cache.state.revision.hash(&mut hash);
            for place in &project_cache.places {
                (&place.root, &place.relative_target).hash(&mut hash);
                (&place.label, &place.group).hash(&mut hash);
                (&place.destination, place.order).hash(&mut hash);
            }
        }
        let revision = format!("folders:{:016x}", hash.finish());
        if query
            .expected_revision
            .as_ref()
            .is_some_and(|expected| *expected != revision)
        {
            return Err(crate::FavoriteError::Conflict.into());
        }
        let (ranked, ranked_pairs) = order_folder_candidates(
            candidates,
            pairs,
            &recent,
            invoking.as_ref(),
            &FolderSearchArgs {
                source: ranking_source,
                ..query.clone()
            },
            tabs,
            &identities,
            destination,
            path_input,
            false,
        );
        let total = ranked.len() as u64;
        // Ranking/search enrichment still sees all duplicate aliases and paths.
        // Only emitted rows (or the single requested resolution) project the
        // canonical record, by its retained ordinal rather than an ID scan.
        let project = |mut row: FolderSearchRow, ordinal: Option<usize>| {
            if let Some((record, target)) = ordinal
                .and_then(|order| self.hotlist.entries().get(order))
                .and_then(|record| Some((record, record.folder_target()?)))
            {
                let entry =
                    self.cached_favorite_row(record, target, Some(row.path.as_str().to_owned()));
                row.name = entry.name;
                row.health = entry.health;
                row.identity = entry.identity;
                row.path = entry.path;
                row.target = entry.target;
                row.dynamic = entry.dynamic;
                row.favorite_id = Some(entry.id);
                row.alias_token = entry.alias_token;
                if query.outline {
                    row.alias = record.alias.clone();
                }
                row.view = entry.view;
                if row.switch_tab.is_none() {
                    row.quick_key = entry.quick_key;
                }
            }
            row
        };
        let resolved = result_id.and_then(|id| {
            ranked
                .iter()
                .find(|row| row.4.id == id)
                .map(|row| project(row.4.clone(), row.5))
        });
        let emit_row = |ranked: RankedFolder| {
            let mut row = project(ranked.4, ranked.5);
            row.availability = self.cached_folder_availability(&row.target);
            if destination {
                row.destination = Some(self.cached_transfer_destination(&row.target));
            }
            row
        };
        let emit_pair = |order: usize| {
            let record = self.hotlist.entries().get(order)?;
            let quickthorn_api::FavoritePlace::Pair { left, right } = &record.place else {
                return None;
            };
            let (health, identity) = self.cached_favorite_observations(record);
            Some(quickthorn_api::FolderSearchPairRow {
                health,
                identity: Some(identity),
                alias_token: crate::alias_paths::alias_token_observation(record.alias.as_deref()),
                id: record.id.clone(),
                name: record.name.clone(),
                alias: record.alias.clone(),
                group: record
                    .group_id
                    .as_deref()
                    .and_then(|id| groups.get(id))
                    .map(|name| (*name).to_owned()),
                quick_key: record.quick_key,
                bindings: Vec::new(),
                left: self.cached_pair_side_row(quickthorn_api::PairSide::Left, left),
                right: self.cached_pair_side_row(quickthorn_api::PairSide::Right, right),
            })
        };
        let pairs_total = ranked_pairs.len() as u64;
        let (rows, pairs, outline, more) = if query.outline {
            let sections =
                self.outline_sections(query.source, &query.text, &ranked, &ranked_pairs, |id| {
                    group_counts.get(id).map_or(0, |counts| counts.0)
                });
            let laid_out =
                folder_outline::lay_out(sections, LAST_DIRECT_CLASS, query.offset, query.len);
            let mut ranked: Vec<_> = ranked.into_iter().map(Some).collect();
            let (mut rows, mut pairs, mut items) = (Vec::new(), Vec::new(), Vec::new());
            for position in laid_out.page {
                items.push(match position {
                    Position::Heading(section) => FolderOutlineItem::Heading { section },
                    Position::Entry(Entry::Folder(index)) => {
                        let Some(found) = ranked.get_mut(index).and_then(Option::take) else {
                            continue;
                        };
                        rows.push(emit_row(found));
                        FolderOutlineItem::Folder {
                            row: rows.len() as u32 - 1,
                        }
                    }
                    Position::Entry(Entry::Pair(order)) => {
                        let Some(found) = emit_pair(order) else {
                            continue;
                        };
                        pairs.push(found);
                        FolderOutlineItem::Pair {
                            pair: pairs.len() as u32 - 1,
                        }
                    }
                });
            }
            let more = query.offset.saturating_add(items.len() as u64) < laid_out.total;
            let outline = quickthorn_api::FolderOutline {
                total: laid_out.total,
                initial: laid_out.initial,
                sections: laid_out.sections,
                items,
                fold_diagnostic: self.fold_diagnostic(),
            };
            (rows, pairs, Some(outline), more)
        } else {
            let skip = usize::try_from(query.offset).unwrap_or(usize::MAX);
            let take = query.len as usize;
            let rows: Vec<_> = ranked
                .into_iter()
                .skip(skip)
                .take(take)
                .map(emit_row)
                .collect();
            let pairs = ranked_pairs
                .into_iter()
                .skip(skip)
                .take(take)
                .filter_map(|(_, order)| emit_pair(order))
                .collect();
            let more = query.offset.saturating_add(rows.len() as u64) < total;
            (rows, pairs, None, more)
        };
        let group_summaries = self
            .hotlist
            .groups()
            .iter()
            .map(|group| {
                let (eligible, pairs) = group_counts
                    .get(group.id.as_str())
                    .copied()
                    .unwrap_or_default();
                quickthorn_api::FavoriteGroupSummary {
                    id: group.id.clone(),
                    name: group.name.clone(),
                    eligible,
                    pairs,
                }
            })
            .collect();
        Ok((
            FolderSearchWindow {
                project: Some(project_cache.state),
                entry: Some(self.folder_entry_observation(&query.text, query.alias_len)?),
                pairs,
                pairs_total,
                groups: group_summaries,
                outline,
                mode: query.mode,
                generation: query.generation,
                path_input,
                bindings: self.folder_picker_bindings().clone(),
                revision,
                store_revision,
                offset: query.offset,
                total,
                more,
                rows,
                text: query.text,
                source: query.source,
                quick_keys,
                diagnostic: self.favorite_diagnostic(),
            },
            resolved,
        ))
    }

    /// Which results belong under which heading, in saved or ranked order.
    fn outline_sections(
        &self,
        source: FolderSearchSource,
        text: &str,
        ranked: &[RankedFolder],
        pairs: &[(u8, usize)],
        eligible: impl Fn(&str) -> u64,
    ) -> Vec<Section> {
        use quickthorn_api::FolderOutlineSectionKind as Kind;
        let folders = ranked
            .iter()
            .enumerate()
            .map(|(index, row)| (row.0, row.5, Entry::Folder(index)));
        let pairs = pairs
            .iter()
            .map(|(class, order)| (*class, Some(*order), Entry::Pair(*order)));
        if source != FolderSearchSource::Favorites {
            let entries = folders.chain(pairs).map(|(class, _, entry)| (class, entry));
            return vec![Section::new(Kind::Results, entries.collect())];
        }
        let (mut saved, mut elsewhere) = (Vec::new(), Vec::new());
        for (class, order, entry) in folders.chain(pairs) {
            match order {
                Some(order) => saved.push((class, order, entry)),
                None => elsewhere.push((class, entry)),
            }
        }
        // Without text every class is equal, so this is saved order.
        saved.sort_unstable_by_key(|(class, order, _)| (*class, *order));
        if !text.trim().is_empty() {
            let saved = saved.into_iter().map(|(class, _, entry)| (class, entry));
            return vec![
                Section::new(Kind::Matches, saved.collect()),
                Section::new(Kind::Elsewhere, elsewhere),
            ];
        }
        let mut ungrouped = Section::new(Kind::Ungrouped, Vec::new());
        let mut grouped: HashMap<&str, Vec<(u8, Entry)>> = HashMap::new();
        for (class, order, entry) in saved {
            let group = self.hotlist.entries().get(order);
            match group.and_then(|record| record.group_id.as_deref()) {
                Some(id) => grouped.entry(id).or_default().push((class, entry)),
                None => ungrouped.entries.push((class, entry)),
            }
        }
        std::iter::once(ungrouped)
            .chain(self.hotlist.groups().iter().map(|group| Section {
                group: Some((group.id.clone(), group.name.clone())),
                eligible: eligible(&group.id),
                folded: self.favorite_state.folded.contains(&group.id),
                ..Section::new(
                    Kind::Group,
                    grouped.remove(group.id.as_str()).unwrap_or_default(),
                )
            }))
            .collect()
    }
}

pub(super) fn validate_search_args(query: &FolderSearchArgs) -> Result<()> {
    if !(1..=50).contains(&query.alias_len) {
        return Err(limit("alias_window", 50).into());
    }
    if query.text.len() > 1024 {
        return Err(limit("query", 1024).into());
    }
    let max = if query.mode == FolderSearchMode::Destination {
        20
    } else {
        200
    };
    if query.len > max {
        return Err(limit("window", max as usize).into());
    }
    if query.mode == FolderSearchMode::Destination && query.source != FolderSearchSource::Favorites
    {
        return Err(
            crate::favorites::invalid("source", "Destination search requires favorites").into(),
        );
    }
    if query.mode == FolderSearchMode::Destination && query.outline {
        return Err(
            crate::favorites::invalid("outline", "Destination search has no outline").into(),
        );
    }
    Ok(())
}

fn suggestion_target(path: &SuggestionPath) -> FavoriteTarget {
    let SuggestionPath::Local { segments } = path;
    FavoriteTarget::Local {
        segments: segments.clone(),
    }
}

type RankedFolder = (u8, u8, u32, usize, FolderSearchRow, Option<usize>);

/// Shared production sections, matcher, and ordering.
#[allow(clippy::too_many_arguments)]
fn order_folder_candidates(
    mut candidates: Vec<Candidate>,
    pairs: Vec<PairCandidate>,
    recent: &VecDeque<FavoriteTarget>,
    invoking: Option<&FavoriteTarget>,
    query: &FolderSearchArgs,
    tabs: Vec<(FavoriteTarget, FolderExistingTab)>,
    identities: &HashMap<FavoriteTarget, usize>,
    destination: bool,
    path_input: bool,
    recency_only: bool,
) -> (Vec<RankedFolder>, Vec<(u8, usize)>) {
    if query.source == FolderSearchSource::OpenTabs {
        candidates = tabs
            .into_iter()
            .filter_map(|(target, tab)| {
                let index = *identities.get(&target)?;
                let source = &candidates[index];
                let mut candidate = Candidate::new(
                    format!("tab:{}", tab.tab.get()),
                    source.row.name.clone(),
                    target,
                    index,
                );
                candidate.fields = source.fields.clone();
                candidate.exact = source.exact.clone();
                candidate.row.path = source.row.path.clone();
                candidate.row.favorite_id = source.row.favorite_id.clone();
                candidate.row.dynamic = source.row.dynamic.clone();
                candidate.favorite_order = source.favorite_order;
                candidate.row.group = source.row.group.clone();
                candidate.row.recent = source.row.recent;
                candidate.row.suggested = source.row.suggested;
                candidate.suggestion_rank = source.suggestion_rank;
                candidate.row.existing_tabs = vec![tab.clone()];
                candidate.row.switch_tab = Some(tab);
                Some(candidate)
            })
            .collect();
    }
    let (ranked, ranked_pairs) = rank_folder_candidates(
        &candidates,
        &pairs,
        recent,
        invoking,
        query,
        destination,
        path_input,
        recency_only,
    );
    // The `suggested` flag is what frontends draw as a suggestion: a favorite
    // never is one, and in the empty All view only the Suggested band is (a
    // learned folder in the Recent band, such as the invoking folder or a
    // rank past the band, is drawn as Recent).
    let empty_all = query.source == FolderSearchSource::All && query.text.trim().is_empty();
    let band = if empty_all {
        let refs: Vec<_> = candidates.iter().collect();
        empty_suggested_section_refs(&refs, invoking)
    } else {
        HashSet::new()
    };
    let mut rows: Vec<_> = candidates
        .into_iter()
        .map(|mut candidate| {
            if candidate.row.favorite_id.is_some()
                || (empty_all && !band.contains(&candidate.row.target))
            {
                candidate.row.suggested = false;
            }
            Some(candidate.row)
        })
        .collect();
    (
        ranked
            .into_iter()
            .filter_map(|(a, b, c, d, index, f)| {
                Some((a, b, c, d, rows.get_mut(index)?.take()?, f))
            })
            .collect(),
        ranked_pairs,
    )
}

type RankedCandidate = (u8, u8, u32, usize, usize, Option<usize>);

#[cfg(feature = "test-support")]
std::thread_local! {
    static REVERSE_FOLDER_ORDER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run a downstream regression with a perturbed shared folder ordering.
/// Available only to builds that explicitly enable test support.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn with_reversed_folder_order_for_test<T>(run: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            REVERSE_FOLDER_ORDER.with(|flag| flag.set(self.0));
        }
    }
    let _reset = Reset(REVERSE_FOLDER_ORDER.with(|flag| flag.replace(true)));
    run()
}

#[allow(clippy::too_many_arguments)]
fn rank_folder_candidates(
    candidates: &[Candidate],
    mut pairs: &[PairCandidate],
    recent: &VecDeque<FavoriteTarget>,
    invoking: Option<&FavoriteTarget>,
    query: &FolderSearchArgs,
    destination: bool,
    path_input: bool,
    recency_only: bool,
) -> (Vec<RankedCandidate>, Vec<(u8, usize)>) {
    // The empty-All Suggested band; empty for every other query.
    let mut indices: Vec<_> = (0..candidates.len()).collect();
    let candidate_refs: Vec<_> = candidates.iter().collect();
    let empty_all = query.source == FolderSearchSource::All && query.text.trim().is_empty();
    let suggested_kept = if empty_all {
        empty_suggested_section_refs(&candidate_refs, invoking)
    } else {
        HashSet::new()
    };
    {
        let recent_kept = if empty_all {
            empty_recent_section(&candidate_refs, recent, &suggested_kept)
        } else {
            HashSet::new()
        };
        indices.retain(|index| {
            let candidate = &candidates[*index];
            match query.source {
                FolderSearchSource::Favorites => candidate.row.favorite_id.is_some(),
                FolderSearchSource::Recent => candidate.row.recent,
                FolderSearchSource::Suggested => candidate.suggestion_rank.is_some(),
                FolderSearchSource::Project => candidate.row.project.is_some(),
                FolderSearchSource::All if query.text.trim().is_empty() => {
                    candidate.row.favorite_id.is_some()
                        || candidate.row.project.is_some()
                        || suggested_kept.contains(&candidate.row.target)
                        || recent_kept.contains(&candidate.row.target)
                }
                _ => true,
            }
        });
    }
    if !matches!(
        query.source,
        FolderSearchSource::All | FolderSearchSource::Favorites
    ) {
        pairs = &[];
    }
    let text = query.text.trim().to_lowercase();
    let words: Vec<_> = text.split_whitespace().collect();
    let rank = |fields: &[String], exact: &[String]| {
        if destination && (words.is_empty() || path_input) {
            None
        } else if words.is_empty() {
            Some(0)
        } else if destination {
            direct_rank(fields, exact, &text, &words)
        } else {
            direct_rank(fields, exact, &text, &words).or_else(|| loose_rank(fields, &words))
        }
    };
    let mut ranked_pairs: Vec<_> = pairs
        .iter()
        .filter_map(|pair| Some((rank(&pair.fields, &pair.exact)?, pair.order)))
        .collect();
    ranked_pairs.sort_unstable();
    let mut ranked: Vec<_> = indices
        .into_iter()
        .filter_map(|index| {
            let candidate = &candidates[index];
            let rank = rank(&candidate.fields, &candidate.exact)?;
            let suggested_source = query.source == FolderSearchSource::Suggested;
            let favorite = candidate.row.favorite_id.is_some()
                && !(words.is_empty()
                    && matches!(
                        query.source,
                        FolderSearchSource::Recent | FolderSearchSource::Suggested
                    ));
            // Match class and favorite status stay ahead of this key
            // (Decision 10). Favorites keep saved order.
            // - Empty All: only the Suggested band orders by rank; the
            //   recent band after it keeps 8b's visit order, even for a
            //   recent that is also a lower-ranked suggestion.
            // - Empty Recent filter: visit order.
            // - Any search (and the Suggested filter): non-favorites with
            //   a live rank precede those without, then visit order.
            let empty_all = words.is_empty() && query.source == FolderSearchSource::All;
            let empty_recent = words.is_empty() && query.source == FolderSearchSource::Recent;
            let in_suggested_band = empty_all && suggested_kept.contains(&candidate.row.target);
            let project_only = candidate.row.project.is_some() && !favorite;
            // Favorite, then Project, then Recent (and a learned suggestion),
            // then an open tab. Suggestions stay beside recents so a learned
            // folder still outranks a newer visit.
            let source_rank = if favorite {
                0
            } else if candidate.row.project.is_some() {
                1
            } else if candidate.row.recent || candidate.suggestion_rank.is_some() {
                2
            } else if candidate.row.existing_tabs.is_empty() && candidate.row.connection.is_some() {
                // A saved connection that is nothing else ranks after open tabs.
                4
            } else {
                3
            };
            // Empty All: favorites, then project file order, then the existing
            // Suggested band, then the recent band. Suggested keys stay in rank
            // order and remain ahead of recents.
            let suggestion_key = if favorite
                || empty_recent
                || (recency_only && !words.is_empty())
                || (empty_all && project_only)
            {
                0
            } else if empty_all && in_suggested_band {
                candidate
                    .suggestion_rank
                    .unwrap_or(u32::MAX)
                    .saturating_add(1)
            } else if empty_all {
                u32::MAX
            } else {
                candidate.suggestion_rank.unwrap_or(u32::MAX)
            };
            let order = if suggested_source {
                usize::try_from(candidate.suggestion_rank.unwrap_or(u32::MAX)).unwrap_or(usize::MAX)
            } else if empty_all && project_only {
                candidate.project_order.unwrap_or(usize::MAX)
            } else if query.source == FolderSearchSource::Recent
                || (empty_all && !favorite && !in_suggested_band)
            {
                recent
                    .iter()
                    .position(|target| *target == candidate.row.target)
                    .unwrap_or(usize::MAX)
            } else {
                candidate.order
            };
            Some((
                rank,
                source_rank,
                suggestion_key,
                order,
                index,
                candidate.favorite_order,
            ))
        })
        .collect();
    ranked.sort_by(|a, b| {
        let order = (a.0, a.1, a.2, a.3, &candidates[a.4].row.id).cmp(&(
            b.0,
            b.1,
            b.2,
            b.3,
            &candidates[b.4].row.id,
        ));
        #[cfg(feature = "test-support")]
        if a.0 == b.0 && a.1 > 0 && b.1 > 0 && REVERSE_FOLDER_ORDER.with(|flag| flag.get()) {
            return order.reverse();
        }
        order
    });
    (ranked, ranked_pairs)
}

#[derive(Default)]
pub(crate) struct ReplayCandidateCache(HashMap<FavoriteTarget, Candidate>);

/// Replay adapter: same candidates, sections and search as the workspace.
pub(crate) fn prepare_replay_rows(
    favorites: &[FavoriteTarget],
    suggestions: &[FavoriteTarget],
    recent: &VecDeque<FavoriteTarget>,
    invoking: Option<&FavoriteTarget>,
    recency: Option<&HashMap<FavoriteTarget, u64>>,
    cache: &mut ReplayCandidateCache,
) -> ReplayRows {
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut identities = HashMap::new();
    let favorite_orders: HashMap<_, _> =
        favorites.iter().enumerate().map(|(i, t)| (t, i)).collect();
    let recent_orders: HashMap<_, _> = recent.iter().enumerate().map(|(i, t)| (t, i)).collect();
    let suggestion_ranks: HashMap<_, _> = suggestions
        .iter()
        .enumerate()
        .map(|(i, t)| (t, i as u32))
        .collect();
    for target in favorites
        .iter()
        .chain(recent.iter())
        .chain(suggestions.iter())
        .chain(invoking)
    {
        if identities.contains_key(target) {
            continue;
        }
        identities.insert(target.clone(), candidates.len());
        let favorite_order = favorite_orders.get(target).copied();
        let recent_order = recent_orders.get(target).copied();
        let order = favorite_order.or(recent_order).unwrap_or(usize::MAX);
        let id = favorite_order
            .map(|index| format!("favorite:{index}"))
            .unwrap_or_else(|| target_id("recent", target));
        let mut candidate = cache
            .0
            .entry(target.clone())
            .or_insert_with(|| Candidate::new(id, folder_label(target), target.clone(), order))
            .clone();
        candidate.order = order;
        candidate.favorite_order = favorite_order;
        candidate.row.favorite_id = favorite_order.map(|index| format!("favorite:{index}"));
        candidate.row.recent = recent_order.is_some();
        candidate.suggestion_rank = suggestion_ranks.get(target).copied();
        candidate.row.suggested = candidate.suggestion_rank.is_some();
        if favorite_order.is_none() {
            if let Some(recency) = recency {
                candidate.order = recency
                    .get(target)
                    .map(|seq| usize::MAX.saturating_sub(*seq as usize))
                    .unwrap_or(usize::MAX);
            }
        }
        candidates.push(candidate);
    }
    ReplayRows {
        candidates,
        recent: recent.clone(),
        invoking: invoking.cloned(),
        recency_only: recency.is_some(),
    }
}

pub(crate) struct ReplayRows {
    candidates: Vec<Candidate>,
    recent: VecDeque<FavoriteTarget>,
    invoking: Option<FavoriteTarget>,
    recency_only: bool,
}
impl ReplayRows {
    pub(crate) fn suggested_targets(&self) -> HashSet<FavoriteTarget> {
        empty_suggested_section(&self.candidates, self.invoking.as_ref())
    }
    pub(crate) fn target_position(
        &self,
        text: &str,
        target: &FavoriteTarget,
        limit: usize,
    ) -> Option<usize> {
        let query = FolderSearchArgs {
            text: text.into(),
            ..Default::default()
        };
        rank_folder_candidates(
            &self.candidates,
            &[],
            &self.recent,
            self.invoking.as_ref(),
            &query,
            false,
            false,
            self.recency_only,
        )
        .0
        .iter()
        .take(limit)
        .position(|value| self.candidates[value.4].row.target == *target)
    }
    pub(crate) fn rows(&self, text: &str) -> Vec<FolderSearchRow> {
        let query = FolderSearchArgs {
            text: text.into(),
            ..Default::default()
        };
        rank_folder_candidates(
            &self.candidates,
            &[],
            &self.recent,
            self.invoking.as_ref(),
            &query,
            false,
            false,
            self.recency_only,
        )
        .0
        .into_iter()
        .map(|value| self.candidates[value.4].row.clone())
        .collect()
    }
}

/// Top non-favorite suggestions for an empty All view, other than the invoking folder.
fn empty_suggested_section(
    candidates: &[Candidate],
    invoking: Option<&FavoriteTarget>,
) -> HashSet<FavoriteTarget> {
    empty_suggested_section_refs(&candidates.iter().collect::<Vec<_>>(), invoking)
}

fn empty_suggested_section_refs(
    candidates: &[&Candidate],
    invoking: Option<&FavoriteTarget>,
) -> HashSet<FavoriteTarget> {
    let mut eligible: Vec<&Candidate> = candidates
        .iter()
        .copied()
        .filter(|candidate| {
            candidate.suggestion_rank.is_some()
                && candidate.row.favorite_id.is_none()
                && candidate.row.project.is_none()
                && invoking != Some(&candidate.row.target)
        })
        .collect();
    eligible.sort_by_key(|candidate| candidate.suggestion_rank.unwrap_or(u32::MAX));
    eligible
        .into_iter()
        .take(EMPTY_VIEW_SECTION_SIZE)
        .map(|candidate| candidate.row.target.clone())
        .collect()
}

/// Session recents that are not already a favorite or a Suggested row.
fn empty_recent_section(
    candidates: &[&Candidate],
    recent: &VecDeque<FavoriteTarget>,
    suggested_kept: &HashSet<FavoriteTarget>,
) -> HashSet<FavoriteTarget> {
    let mut kept = HashSet::new();
    for target in recent {
        if kept.len() == EMPTY_VIEW_SECTION_SIZE {
            break;
        }
        if suggested_kept.contains(target) {
            continue;
        }
        let represented = candidates.iter().any(|candidate| {
            candidate.row.target == *target
                && (candidate.row.favorite_id.is_some() || candidate.row.project.is_some())
        });
        if represented {
            continue;
        }
        kept.insert(target.clone());
    }
    kept
}

pub(crate) fn suggestion_result_id(target: &FavoriteTarget) -> String {
    target_id("recent", target)
}

fn push_project_fields(
    candidate: &mut Candidate,
    place: &super::project_places_runtime::ProjectSearchPlace,
) {
    candidate.fields.push(place.label.to_lowercase());
    if let Some(group) = &place.group {
        candidate.fields.push(group.to_lowercase());
    }
    if let Some(name) = place.root.segments().last() {
        candidate.fields.push(name.display().to_lowercase());
    }
    for segment in place.relative_target.split('/') {
        if !segment.is_empty() && segment != "." {
            candidate.fields.push(segment.to_lowercase());
        }
    }
}

pub(super) fn project_result_id(root: &quickthorn_vfs::VPath, relative: &str) -> String {
    crate::project_places::place_identity(root, relative)
}

fn target_id(prefix: &str, target: &FavoriteTarget) -> String {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    target.hash(&mut hash);
    format!("{prefix}:{:016x}", hash.finish())
}

fn folder_label(target: &FavoriteTarget) -> String {
    favorite_target_display(target)
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("/")
        .to_owned()
}

fn direct_rank(fields: &[String], exact: &[String], text: &str, words: &[&str]) -> Option<u8> {
    if !words
        .iter()
        .all(|word| fields.iter().any(|field| field.contains(word)))
    {
        return None;
    }
    if exact.iter().any(|field| field == text) {
        return Some(0);
    }
    if words.iter().all(|word| {
        fields.iter().any(|field| {
            field.starts_with(word)
                || field
                    .split(['/', '\\', ' ', '-', '_'])
                    .any(|part| part.starts_with(word))
        })
    }) {
        Some(1)
    } else {
        Some(2)
    }
}

/// The last class [`direct_rank`] gives; [`loose_rank`] starts after it.
const LAST_DIRECT_CLASS: u8 = 2;

/// 3 when every word is a subsequence of some field starting at a word
/// start, 4 when every word is only a subsequence somewhere.
fn loose_rank(fields: &[String], words: &[&str]) -> Option<u8> {
    let mut class = 3;
    for word in words {
        if fields
            .iter()
            .any(|field| word_start_subsequence(word, field))
        {
            continue;
        }
        if !fields.iter().any(|field| subsequence(word, field)) {
            return None;
        }
        class = 4;
    }
    Some(class)
}

fn word_start_subsequence(needle: &str, haystack: &str) -> bool {
    let Some(first) = needle.chars().next() else {
        return true;
    };
    let rest = &needle[first.len_utf8()..];
    let mut previous: Option<char> = None;
    haystack.char_indices().any(|(at, found)| {
        let starts = previous.is_none_or(|before| matches!(before, '/' | '\\' | ' ' | '-' | '_'));
        previous = Some(found);
        starts && found == first && subsequence(rest, &haystack[at + found.len_utf8()..])
    })
}

fn subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle
        .chars()
        .all(|wanted| chars.by_ref().any(|found| found == wanted))
}

#[cfg(test)]
mod loose_rank_tests {
    use super::*;

    /// Review nit 02-4: one word off a word start drops the row to class 4;
    /// a multi-byte first character slices on a character boundary.
    #[test]
    fn every_word_must_start_a_word_for_class_3() {
        let fields = ["/work/project-notes".to_owned()];
        assert_eq!(loose_rank(&fields, &["pn", "wk"]), Some(3));
        assert_eq!(loose_rank(&fields, &["pn", "ork"]), Some(4));
        assert_eq!(loose_rank(&fields, &["pn", "zz"]), None);
        let fields = ["/données/éte-ü".to_owned()];
        assert_eq!(loose_rank(&fields, &["éü"]), Some(3));
        assert_eq!(loose_rank(&fields, &["on"]), Some(4));
    }
}

#[cfg(test)]
mod recent_rebuild_tests {
    use super::super::recent_store::{path_of, RecentOp};
    use super::*;

    fn local(path: &str) -> FavoriteTarget {
        crate::favorite_local_target(&quickthorn_vfs::VPath::parse(path).expect("path"))
    }

    /// Review finding 01-2: a visit promoted while a save waited on the file
    /// lock must not survive another process's clear.
    #[test]
    fn a_reset_discards_visits_queued_while_the_save_ran() {
        let state = FolderState::new(true);
        state.seed_recents(vec![local("/old")]);
        {
            let mut visits = state.visits();
            visits.recent.push_front(local("/new"));
            visits.durable.insert(local("/new"));
            let path = path_of(&local("/new")).expect("local");
            visits.unsaved.push(RecentOp::Record(path));
        }
        state.rebuild_recents(Vec::new(), true);
        let visits = state.visits();
        assert!(visits.recent.is_empty(), "{:?}", visits.recent);
        assert!(visits.unsaved.is_empty());
        assert!(visits.durable.is_empty());
    }
}

#[cfg(test)]
mod destination_tests {
    use super::*;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, VPath};
    use std::sync::Arc;

    fn resolution(
        workspace: &mut Workspace,
        input: serde_json::Value,
    ) -> std::result::Result<quickthorn_api::QueryResult, quickthorn_api::ApiError> {
        let query = serde_json::from_value(serde_json::json!({"ResolveTransferDestination":{"query":{"input":input,"context":null,"generation":7}}})).expect("runtime decoder");
        crate::handle_query(
            Some(workspace),
            &crate::build_registry().expect("registry"),
            &crate::default_keymap().expect("keymap"),
            query,
        )
    }

    fn smb_workspace() -> (Workspace, crate::SavedConnection, Arc<FakeVfs>) {
        let local = Arc::new(
            FakeVfs::builder()
                .dir("/active")
                .dir("/team")
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Local),
        );
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), local.clone());
        let workspace = Workspace::new(
            mounts,
            VPath::parse("/active").expect("path"),
            VPath::root(),
        )
        .expect("workspace");
        let saved = crate::SavedConnection {
            id: "saved".into(),
            nickname: "Team".into(),
            kind: crate::ConnectionKind::Smb,
            host: "nas.example".into(),
            port: 22,
            username: String::new(),
            remote_root: None,
            share: Some("Team".into()),
            auto_reconnect: false,
            auth: Default::default(),
        };
        workspace
            .folder_work
            .connections
            .lock()
            .expect("cache")
            .push(saved.clone());
        for side in [PaneSide::Left, PaneSide::Right] {
            let session = workspace
                .column(side)
                .active()
                .file()
                .expect("file")
                .session();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !session.is_complete() && std::time::Instant::now() < until {
                std::thread::yield_now();
            }
            assert!(session.is_complete());
        }
        for op in [
            quickthorn_testkit::OpKind::List,
            quickthorn_testkit::OpKind::Metadata,
            quickthorn_testkit::OpKind::Read,
        ] {
            local.schedule(quickthorn_testkit::FaultRule::delay(
                op,
                std::time::Duration::ZERO,
            ));
        }
        (workspace, saved, local)
    }

    fn connection_row(workspace: &Workspace, text: &str) -> FolderSearchRow {
        let rows = workspace
            .folder_search(FolderSearchArgs {
                text: text.into(),
                ..Default::default()
            })
            .expect("search")
            .rows;
        rows.iter()
            .find(|row| row.connection.is_some())
            .cloned()
            .unwrap_or_else(|| panic!("no connection row: {rows:?}"))
    }

    /// Review finding 02-1: a share Quickthorn mounted itself (no drive letter) is a
    /// Remote location, and the row must still read connected.
    #[test]
    fn a_connection_row_reports_an_in_app_smb_mount_as_connected() {
        let (mut workspace, _, local) = smb_workspace();
        assert!(
            !connection_row(&workspace, "nas.example")
                .connection
                .expect("row")
                .connected
        );
        let mount = crate::Location::smb_unc("nas.example", "Team").expect("unc");
        workspace.remote_locations.insert(mount.id.clone(), mount);
        let before = local.call_count(quickthorn_testkit::OpKind::List)
            + local.call_count(quickthorn_testkit::OpKind::Metadata);
        let row = connection_row(&workspace, "nas.example");
        assert!(row.connection.expect("row").connected);
        assert_eq!(
            local.call_count(quickthorn_testkit::OpKind::List)
                + local.call_count(quickthorn_testkit::OpKind::Metadata),
            before,
            "no provider call"
        );
    }

    /// Review finding 02-2: a recent or open tab at a server's root is named
    /// with the server's nickname, not its internal label.
    #[test]
    fn a_recent_server_root_is_named_with_the_nickname() {
        let (workspace, saved, _) = smb_workspace();
        let root = FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: String::new(),
        };
        workspace
            .folder_state
            .visits()
            .recent
            .push_front(root.clone());
        let row = connection_row(&workspace, "nas.example");
        assert_eq!(row.target, root);
        assert!(row.recent);
        assert_eq!(row.name, saved.nickname);
    }

    /// Review recheck 02-1: the nickname a recent root takes over is also its
    /// exact name, so it ties a folder of that name instead of ranking below.
    #[test]
    fn an_exact_nickname_ranks_a_recent_server_root_as_exact() {
        let (workspace, saved, _) = smb_workspace();
        let root = FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: String::new(),
        };
        let folder = crate::favorite_local_target(&VPath::parse("/team").expect("path"));
        {
            let mut visits = workspace.folder_state.visits();
            visits.recent.push_front(folder.clone());
            visits.recent.push_front(root.clone());
        }
        let rows = workspace
            .folder_search(FolderSearchArgs {
                text: "team".into(),
                ..Default::default()
            })
            .expect("search")
            .rows;
        let at = |target: &FavoriteTarget| rows.iter().position(|row| &row.target == target);
        assert!(
            at(&root).expect("server") < at(&folder).expect("folder"),
            "{rows:?}"
        );
    }

    /// Review finding 02-3: replaying the query resolves a server row's id to
    /// its saved root, the target the shared open path receives.
    #[test]
    fn a_server_row_id_resolves_to_its_saved_root() {
        let (workspace, saved, _) = smb_workspace();
        let row = connection_row(&workspace, "nas.example");
        let query = FolderSearchArgs {
            text: "nas.example".into(),
            ..Default::default()
        };
        let (_, resolved) = workspace
            .cached_folder_search_result(query, Some(&row.id))
            .expect("resolve");
        assert_eq!(
            resolved.expect("row").target,
            FavoriteTarget::SavedConnection {
                connection_id: saved.id,
                relative_path: String::new(),
            }
        );
    }

    fn seed_destination(workspace: &mut Workspace, target: FavoriteTarget) {
        workspace
            .hotlist
            .favorite
            .push(quickthorn_api::FavoriteRecord::folder(
                "favorite", "Team", target,
            ));
    }

    #[test]
    fn destination_resolution_rejects_same_kind_shadowing_of_saved_remote_folder() {
        let (mut workspace, mut saved, _) = smb_workspace();
        saved.kind = crate::ConnectionKind::Sftp;
        saved.username = "user".into();
        saved.remote_root = Some("/".into());
        workspace.folder_work.connections.lock().expect("cache")[0] = saved.clone();
        let target = FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: "deep".into(),
        };
        let original = Arc::new(
            FakeVfs::builder()
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Sftp),
        );
        let shadow = Arc::new(
            FakeVfs::builder()
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Sftp),
        );
        let mut other = saved.clone();
        other.host = "different.example".into();
        for (id, root, identity, provider) in [
            ("original", "/r", &saved, &original),
            ("shadow", "/r/deep", &other, &shadow),
        ] {
            workspace
                .register_remote(
                    crate::Location {
                        id: id.into(),
                        label: "Team".into(),
                        kind: crate::LocationKind::Remote,
                        root: root.into(),
                        total_bytes: None,
                        available_bytes: None,
                        smb_identity: None,
                    },
                    provider.clone(),
                )
                .expect("register");
            workspace.remote_route_identities.insert(
                id.into(),
                super::super::folder_remotes::saved_identity(identity, String::new()),
            );
            for op in [
                quickthorn_testkit::OpKind::List,
                quickthorn_testkit::OpKind::Metadata,
                quickthorn_testkit::OpKind::Read,
            ] {
                provider.schedule(quickthorn_testkit::FaultRule::delay(
                    op,
                    std::time::Duration::ZERO,
                ));
            }
        }
        let result = serde_json::to_value(
            resolution(
                &mut workspace,
                serde_json::json!({"kind":"target","target":target,"source":"favorites"}),
            )
            .expect("resolution"),
        )
        .expect("wire");
        let destination = &result["TransferDestination"]["destination"];
        assert_eq!(
            destination["availability"]["kind"], "needs_repair",
            "the text must not send this favorite to the different endpoint under /r/deep"
        );
        assert_eq!(
            destination["target"],
            serde_json::to_value(&target).expect("target")
        );
        assert!(destination["editable_text"].is_null());
        assert!(original
            .fault_reports()
            .iter()
            .chain(shadow.fault_reports().iter())
            .all(|report| report.calls_seen == 0));
        assert_eq!(workspace.connection_attempts().retained_count(), 0);
    }

    #[test]
    fn destination_resolution_current_sftp_mount_survives_reconnect_but_rejects_archives() {
        let (mut workspace, mut saved, local) = smb_workspace();
        saved.kind = crate::ConnectionKind::Sftp;
        saved.username = "user".into();
        saved.remote_root = Some("/".into());
        workspace.folder_work.connections.lock().expect("cache")[0] = saved.clone();
        let target = FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: "deep".into(),
        };
        seed_destination(&mut workspace, target.clone());
        let remote = Arc::new(
            FakeVfs::builder()
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Sftp),
        );
        for op in [
            quickthorn_testkit::OpKind::List,
            quickthorn_testkit::OpKind::Metadata,
            quickthorn_testkit::OpKind::Read,
        ] {
            remote.schedule(quickthorn_testkit::FaultRule::delay(
                op,
                std::time::Duration::ZERO,
            ));
        }
        let query = FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            text: "Team".into(),
            generation: 7,
            ..Default::default()
        };
        for root in ["/r", "/reconnected"] {
            let before = workspace
                .cached_folder_search(query.clone())
                .expect("before");
            if let Some(previous) = workspace.remote_locations.remove("live") {
                workspace
                    .mounts
                    .unmount(&VPath::from_os_path(&previous.root).expect("root"));
            }
            workspace
                .register_remote(
                    crate::Location {
                        id: "live".into(),
                        label: "Team".into(),
                        kind: crate::LocationKind::Remote,
                        root: root.into(),
                        total_bytes: None,
                        available_bytes: None,
                        smb_identity: None,
                    },
                    remote.clone(),
                )
                .expect("register");
            workspace.remote_route_identities.insert(
                "live".into(),
                super::super::folder_remotes::saved_identity(&saved, String::new()),
            );
            // 11.2: the same saved-order page must observe the current mount,
            // including a reconnect, without a per-row bridge query.
            let page = workspace.hotlist_window(0, 50, None).expect("hotlist page");
            let inline = serde_json::to_value(&page.entries[0]).expect("wire row");
            assert_eq!(
                inline["destination"]["target"],
                serde_json::to_value(&target).expect("target")
            );
            assert_eq!(
                inline["destination"]["editable_text"],
                format!("{root}/deep{}", std::path::MAIN_SEPARATOR)
            );
            assert_eq!(inline["destination"]["availability"]["kind"], "available");
            assert!(matches!(
                workspace.resolve_transfer_destination(quickthorn_api::FolderDestinationArgs {
                    input: quickthorn_api::FolderDestinationInput::SearchResult {
                        id: "favorite".into(),
                        query: query.clone(),
                        revision: before.revision
                    },
                    context: None,
                    generation: 7
                }),
                Err(crate::CoreError::FolderTargetStale)
            ));
            for input in [
                serde_json::json!({"kind":"favorite","id":"favorite"}),
                serde_json::json!({"kind":"path","text":format!("{root}/deep")}),
            ] {
                let result =
                    serde_json::to_value(resolution(&mut workspace, input).expect("resolve"))
                        .expect("wire");
                let destination = &result["TransferDestination"]["destination"];
                assert_eq!(
                    destination["target"],
                    serde_json::to_value(&target).expect("target")
                );
                let text = destination["editable_text"].as_str().expect("editable");
                assert_eq!(text, format!("{root}/deep{}", std::path::MAIN_SEPARATOR));
                assert_eq!(
                    super::super::transfer::parse_destination(text)
                        .expect("inverse")
                        .0,
                    VPath::parse(&format!("{root}/deep")).expect("path")
                );
            }
        }
        workspace.mounts.mount(
            VPath::parse("/reconnected/deep").expect("path"),
            Arc::new(
                FakeVfs::builder()
                    .build()
                    .with_kind(quickthorn_vfs::ProviderKind::Archive),
            ),
        );
        for input in [
            serde_json::json!({"kind":"favorite","id":"favorite"}),
            serde_json::json!({"kind":"path","text":"/reconnected/deep"}),
        ] {
            let result = serde_json::to_value(resolution(&mut workspace, input).expect("resolve"))
                .expect("wire");
            assert_eq!(
                result["TransferDestination"]["destination"]["availability"]["kind"], "unsupported",
                "an archive under a saved remote is still an unsupported transfer folder"
            );
        }
        assert!(local
            .fault_reports()
            .iter()
            .all(|report| report.calls_seen == 0));
        assert!(remote
            .fault_reports()
            .iter()
            .all(|report| report.calls_seen == 0));
        assert_eq!(workspace.connection_attempts().retained_count(), 0);
    }

    #[test]
    fn destination_resolution_smb_ambiguous_or_unrouted_mounts_fail_closed() {
        use quickthorn_api::FolderDestinationAvailability as Availability;
        use quickthorn_platform::drives::{DriveAccess, DriveCache, DriveProbe, DriveSnapshot};
        let (mut workspace, saved, _) = smb_workspace();
        let target = FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: "deep".into(),
        };
        cache_smb(
            &mut workspace,
            "/mounted",
            &saved.host,
            DriveAccess::Reachable,
        );
        let mut snapshot = workspace.drives.read_cached().expect("snapshot");
        let mut second = snapshot.entries[0].clone();
        second.root = "/other-mount".into();
        snapshot.entries.push(second);
        struct Fixed(DriveSnapshot);
        impl DriveProbe for Fixed {
            fn probe(&self) -> DriveSnapshot {
                self.0.clone()
            }
        }
        let cache = DriveCache::new(Box::new(Fixed(snapshot)));
        cache.read();
        workspace.set_drive_cache(cache);
        assert!(
            matches!(workspace.cached_transfer_destination(&target).availability,Availability::NeedsRepair {reason} if reason.contains("multiple mounts"))
        );
        workspace.mounts.unmount(&VPath::root());
        assert!(matches!(
            workspace.cached_transfer_destination(&target).availability,
            Availability::NotConnected { .. }
        ));
        assert_eq!(workspace.connection_attempts().retained_count(), 0);
    }

    #[test]
    fn destination_resolution_native_local_text_round_trips_without_display_substitution() {
        let (mut workspace, _, _) = smb_workspace();
        let text = if cfg!(windows) {
            "C:\\exact %25\\Archive"
        } else {
            "/exact %25/Archive"
        };
        let path = VPath::from_os_path(std::path::Path::new(text)).expect("native path");
        let target = favorite_local_target(&path);
        let result = serde_json::to_value(
            resolution(
                &mut workspace,
                serde_json::json!({"kind":"target","target":target,"source":"favorites"}),
            )
            .expect("resolve"),
        )
        .expect("wire");
        let editable = result["TransferDestination"]["destination"]["editable_text"]
            .as_str()
            .expect("editable");
        assert_eq!(editable, format!("{text}{}", std::path::MAIN_SEPARATOR));
        assert_eq!(
            super::super::transfer::parse_destination(editable)
                .expect("inverse")
                .0,
            path
        );
    }

    fn cache_smb(
        workspace: &mut Workspace,
        root: &str,
        host: &str,
        access: quickthorn_platform::drives::DriveAccess,
    ) {
        use quickthorn_platform::drives::{SmbIdentity, VolumeKind};
        cache_drive(
            workspace,
            root,
            VolumeKind::Network,
            access,
            SmbIdentity::new(host, "Team"),
        );
    }

    fn cache_drive(
        workspace: &mut Workspace,
        root: &str,
        kind: quickthorn_platform::drives::VolumeKind,
        access: quickthorn_platform::drives::DriveAccess,
        smb_identity: Option<quickthorn_platform::drives::SmbIdentity>,
    ) {
        use quickthorn_platform::drives::{DriveCache, DriveEntry, DriveProbe, DriveSnapshot};
        struct Fixed(DriveSnapshot);
        impl DriveProbe for Fixed {
            fn probe(&self) -> DriveSnapshot {
                self.0.clone()
            }
        }
        let drives = DriveCache::new(Box::new(Fixed(DriveSnapshot {
            entries: vec![DriveEntry {
                root: root.into(),
                label: "Team".into(),
                kind,
                media: quickthorn_platform::drives::MediaKind::Unknown,
                access,
                total_bytes: None,
                available_bytes: None,
                smb_identity,
            }],
            errors: vec![],
        })));
        drives.read();
        workspace.set_drive_cache(drives);
    }

    /// F136: a USB stick, or the drive list landing after startup, made the
    /// shown rows out of date, so Copy to a favorite was refused with "The
    /// captured folder tab closed, moved, or navigated".
    #[test]
    fn a_local_drive_appearing_does_not_outdate_the_shown_favorites() {
        use quickthorn_platform::drives::{DriveAccess, VolumeKind};
        let (mut workspace, _, _) = smb_workspace();
        seed_destination(
            &mut workspace,
            crate::favorite_local_target(&VPath::parse("/team").expect("path")),
        );
        let query = FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            text: "Team".into(),
            generation: 7,
            ..Default::default()
        };
        let shown = workspace
            .cached_folder_search(query.clone())
            .expect("shown rows");
        cache_drive(
            &mut workspace,
            "/usb",
            VolumeKind::Local,
            DriveAccess::Reachable,
            None,
        );
        workspace
            .resolve_transfer_destination(quickthorn_api::FolderDestinationArgs {
                input: quickthorn_api::FolderDestinationInput::SearchResult {
                    id: shown.rows[0].id.clone(),
                    query,
                    revision: shown.revision,
                },
                context: None,
                generation: 7,
            })
            .expect("the shown row is still current");
    }

    #[test]
    fn destination_resolution_smb_uses_current_os_mount_and_rejects_unavailable_cache() {
        use quickthorn_api::FolderDestinationAvailability as Availability;
        use quickthorn_platform::drives::DriveAccess;
        let (mut workspace, saved, local) = smb_workspace();
        let target = FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: "deep".into(),
        };
        for (root, access, available) in [
            ("/mounted", DriveAccess::Reachable, true),
            ("/mounted", DriveAccess::Unavailable, false),
            ("/reconnected", DriveAccess::Reachable, true),
            ("/reconnected", DriveAccess::Unknown, true),
        ] {
            cache_smb(&mut workspace, root, &saved.host, access);
            let result = resolution(
                &mut workspace,
                serde_json::json!({"kind":"target","target":target,"source":"favorites"}),
            )
            .expect("resolution");
            let result = serde_json::to_value(result).expect("wire");
            let destination: quickthorn_api::FolderTransferDestination =
                serde_json::from_value(result["TransferDestination"]["destination"].clone())
                    .expect("typed destination");
            assert_eq!(destination.target, target);
            if available {
                assert_eq!(destination.availability, Availability::Available);
                let text = destination.editable_text.expect("text");
                assert_eq!(text, format!("{root}/deep{}", std::path::MAIN_SEPARATOR));
                assert_eq!(
                    super::super::transfer::parse_destination(&text)
                        .expect("inverse")
                        .0,
                    VPath::parse(&format!("{root}/deep")).expect("path")
                );
            } else {
                assert_eq!(
                    destination.availability,
                    Availability::NotConnected {
                        connection_id: saved.id.clone(),
                        label: saved.nickname.clone()
                    }
                );
                assert_eq!(destination.editable_text, None);
            }
        }
        assert!(local
            .fault_reports()
            .iter()
            .all(|report| report.calls_seen == 0));
        assert_eq!(workspace.connection_attempts().retained_count(), 0);
    }

    #[test]
    fn destination_resolution_smb_endpoint_and_access_changes_stale_both_search_modes() {
        use quickthorn_platform::drives::DriveAccess;
        let (mut workspace, saved, _) = smb_workspace();
        seed_destination(
            &mut workspace,
            FavoriteTarget::SavedConnection {
                connection_id: saved.id.clone(),
                relative_path: "deep".into(),
            },
        );
        for mode in [FolderSearchMode::Browse, FolderSearchMode::Destination] {
            cache_smb(
                &mut workspace,
                "/mounted",
                &saved.host,
                DriveAccess::Reachable,
            );
            let query = FolderSearchArgs {
                mode,
                source: FolderSearchSource::Favorites,
                text: "Team".into(),
                len: 20,
                generation: 7,
                ..Default::default()
            };
            let before = workspace
                .cached_folder_search(query.clone())
                .expect("before");
            let routing = workspace.mounts.routing_revision();
            cache_smb(
                &mut workspace,
                "/mounted",
                "other.example",
                DriveAccess::Reachable,
            );
            assert_eq!(routing, workspace.mounts.routing_revision());
            assert_ne!(
                before.revision,
                workspace
                    .cached_folder_search(query.clone())
                    .expect("changed endpoint")
                    .revision,
                "cached SMB endpoint is part of result identity"
            );
            let request = quickthorn_api::FolderDestinationArgs {
                input: quickthorn_api::FolderDestinationInput::SearchResult {
                    id: before.rows[0].id.clone(),
                    query: query.clone(),
                    revision: before.revision.clone(),
                },
                context: None,
                generation: query.generation,
            };
            assert!(matches!(
                workspace.resolve_transfer_destination(request.clone()),
                Err(crate::CoreError::FolderTargetStale)
            ));
            cache_smb(
                &mut workspace,
                "/mounted",
                &saved.host,
                DriveAccess::Unavailable,
            );
            assert_ne!(
                before.revision,
                workspace
                    .cached_folder_search(query)
                    .expect("changed availability")
                    .revision,
                "retained unavailable entries cannot retain an available result token"
            );
            assert!(matches!(
                workspace.resolve_transfer_destination(request),
                Err(crate::CoreError::FolderTargetStale)
            ));
        }
    }

    #[test]
    fn destination_resolution_keeps_pending_recents_and_rejects_archive_and_raw_names() {
        let (mut workspace, _, _) = smb_workspace();
        let session = workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .session();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !session.is_complete() && std::time::Instant::now() < until {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
        workspace.note_folder_navigation(PaneSide::Left, 0);
        let visits = workspace.folder_state.visits();
        let pending = visits.pending.len();
        let revision = visits.revision;
        let recent = visits.recent.clone();
        assert!(pending > 0);
        drop(visits);
        workspace.mounts.mount(
            VPath::parse("/archive").expect("path"),
            Arc::new(
                FakeVfs::builder()
                    .build()
                    .with_kind(quickthorn_vfs::ProviderKind::Archive),
            ),
        );
        seed_destination(
            &mut workspace,
            favorite_local_target(&VPath::parse("/active").expect("path")),
        );
        let state = workspace.session_snapshot();
        let connections = workspace
            .folder_work
            .connections
            .lock()
            .expect("cache")
            .clone();
        for mode in [FolderSearchMode::Browse, FolderSearchMode::Destination] {
            let query = FolderSearchArgs {
                mode,
                source: FolderSearchSource::Favorites,
                text: "Team".into(),
                generation: 7,
                offset: u64::MAX,
                len: 0,
                ..Default::default()
            };
            let page = workspace
                .cached_folder_search(query.clone())
                .expect("cached revision");
            let result=resolution(&mut workspace, serde_json::json!({"kind":"search_result","id":"favorite","query":query,"revision":page.revision})).expect("pure result resolution");
            let result = serde_json::to_value(result).expect("wire");
            assert_eq!(result["TransferDestination"]["favorite_id"], "favorite");
        }
        let result = resolution(
            &mut workspace,
            serde_json::json!({"kind":"path","text":"/archive/folder"}),
        )
        .expect("unsupported data");
        let result = serde_json::to_value(result).expect("wire");
        assert_eq!(
            result["TransferDestination"]["destination"]["availability"]["kind"],
            "unsupported"
        );
        let raw = if cfg!(windows) {
            quickthorn_api::FavoritePathSegment::Native {
                encoding: "windows-utf16le".into(),
                hex: "00d8".into(),
            }
        } else {
            quickthorn_api::FavoritePathSegment::Native {
                encoding: "unix-bytes".into(),
                hex: "ff".into(),
            }
        };
        let target = FavoriteTarget::Local {
            segments: vec![raw],
        };
        let result = resolution(
            &mut workspace,
            serde_json::json!({"kind":"target","target":target,"source":"favorites"}),
        )
        .expect("native target");
        let result = serde_json::to_value(result).expect("wire");
        assert_eq!(
            result["TransferDestination"]["destination"]["availability"]["kind"],
            "not_representable"
        );
        assert_eq!(
            result["TransferDestination"]["destination"]["target"],
            serde_json::to_value(&target).expect("native identity")
        );
        assert!(result["TransferDestination"]["destination"]["editable_text"].is_null());
        assert_eq!(workspace.session_snapshot(), state);
        assert_eq!(
            *workspace.folder_work.connections.lock().expect("cache"),
            connections
        );
        let visits = workspace.folder_state.visits();
        assert_eq!(visits.pending.len(), pending);
        assert_eq!(visits.revision, revision);
        assert_eq!(visits.recent, recent);
    }

    #[test]
    fn destination_search_does_not_observe_pending_visits() {
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(
                FakeVfs::builder()
                    .dir("/active")
                    .build()
                    .with_kind(quickthorn_vfs::ProviderKind::Local),
            ),
        );
        let workspace = Workspace::new(
            mounts,
            VPath::parse("/active").expect("path"),
            VPath::root(),
        )
        .expect("workspace");
        let tab = workspace.column(PaneSide::Left).active();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !tab.file().expect("file").session().is_complete()
            && std::time::Instant::now() < until
        {
            std::thread::yield_now();
        }
        assert!(tab.file().expect("file").session().is_complete());
        workspace.note_folder_navigation(PaneSide::Left, 0);
        let before = workspace.folder_state.visits();
        let pending = before.pending.len();
        let revision = before.revision;
        assert!(pending > 0);
        assert!(before.recent.is_empty());
        drop(before);
        workspace
            .folder_search(FolderSearchArgs {
                mode: FolderSearchMode::Destination,
                source: FolderSearchSource::Favorites,
                text: "active".into(),
                len: 20,
                ..Default::default()
            })
            .expect("destination observation");
        let after = workspace.folder_state.visits();
        assert_eq!(
            after.pending.len(),
            pending,
            "completed visit must remain unobserved"
        );
        assert_eq!(after.revision, revision);
        assert!(after.recent.is_empty());
    }

    #[test]
    fn destination_remote_logical_mount_stays_absolute_and_uses_current_cached_mount() {
        use crate::{ConnectionKind, Location, LocationKind, SavedConnection};
        use quickthorn_api::FolderDestinationAvailability as Availability;
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(
                FakeVfs::builder()
                    .dir("/active")
                    .build()
                    .with_kind(quickthorn_vfs::ProviderKind::Local),
            ),
        );
        let mut workspace = Workspace::new(
            mounts,
            VPath::parse("/active").expect("path"),
            VPath::root(),
        )
        .expect("workspace");
        let saved = SavedConnection {
            id: "saved".into(),
            nickname: "Team".into(),
            kind: ConnectionKind::Sftp,
            host: "server.example".into(),
            port: 22,
            username: "user".into(),
            remote_root: Some("/".into()),
            share: Some("Team".into()),
            auto_reconnect: false,
            auth: Default::default(),
        };
        workspace
            .folder_work
            .connections
            .lock()
            .expect("cache")
            .push(saved.clone());
        let target = FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: "deep".into(),
        };
        let disconnected = workspace.cached_transfer_destination(&target);
        assert_eq!(
            disconnected.availability,
            Availability::NotConnected {
                connection_id: saved.id.clone(),
                label: saved.nickname.clone()
            }
        );
        assert_eq!(disconnected.editable_text, None);
        let remote = Arc::new(
            FakeVfs::builder()
                .dir("/deep")
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Sftp),
        );
        for root in ["/r", "/reconnected"] {
            if let Some(previous) = workspace.remote_locations.remove("live") {
                workspace
                    .mounts
                    .unmount(&VPath::from_os_path(&previous.root).expect("old root"));
            }
            workspace
                .register_remote(
                    Location {
                        id: "live".into(),
                        label: "Team".into(),
                        kind: LocationKind::Remote,
                        root: root.into(),
                        total_bytes: None,
                        available_bytes: None,
                        smb_identity: None,
                    },
                    remote.clone(),
                )
                .expect("register cached fixture");
            workspace.remote_route_identities.insert(
                "live".into(),
                super::super::folder_remotes::saved_identity(&saved, String::new()),
            );
            let destination = workspace.cached_transfer_destination(&target);
            assert_eq!(destination.availability, Availability::Available);
            let text = destination.editable_text.expect("editable mounted path");
            assert_eq!(text, format!("{root}/deep{}", std::path::MAIN_SEPARATOR));
            assert_eq!(
                super::super::transfer::parse_destination(&text)
                    .expect("transfer parser")
                    .0,
                VPath::parse(&format!("{root}/deep")).expect("expected mount")
            );
            assert_eq!(destination.target, target);
        }
        let destination_query = || FolderSearchArgs {
            mode: FolderSearchMode::Destination,
            source: FolderSearchSource::Favorites,
            text: "Team".into(),
            len: 20,
            ..Default::default()
        };
        let before = workspace
            .folder_search(destination_query())
            .expect("destination revision");
        let browse_before = workspace
            .folder_search(FolderSearchArgs::default())
            .expect("browse revision");
        // Both records are valid: SFTP allows an optional share, SMB requires it.
        workspace.folder_work.connections.lock().expect("cache")[0].kind = ConnectionKind::Smb;
        let after = workspace
            .folder_search(destination_query())
            .expect("changed kind");
        assert_ne!(
            browse_before.revision,
            workspace
                .folder_search(FolderSearchArgs::default())
                .expect("changed browse identity")
                .revision,
            "Browse result tokens also contain destination identity"
        );
        assert_ne!(
            before.revision, after.revision,
            "connection kind changes destination identity"
        );
        assert_eq!(workspace.connection_attempts().retained_count(), 0);
    }
}
