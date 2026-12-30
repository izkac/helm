//! Stable favorites, cached observations and off-lock persistence jobs.
use quickthorn_api::{
    CapturedFolderPane, FavoriteMutation, FavoriteMutationArgs, FavoriteMutationResult,
    FavoriteRecord, HotlistAddArgs, HotlistAddFields, HotlistGoArgs, HotlistWindow,
};
use quickthorn_vfs::VPath;

use crate::error::{CoreError, Result};
use crate::favorite_fold_store::{FavoriteFoldDiagnostic, FavoriteFoldStore, FavoriteFolds};
use crate::favorites::{favorite_local_path, invalid, validate_place};
use crate::{FavoriteError, FavoriteSnapshot, HotlistStore};

use super::Workspace;

pub use crate::FavoriteSnapshot as Hotlist;
pub use quickthorn_api::FavoriteRecord as HotlistEntry;

#[derive(Default)]
pub(super) struct FavoriteState {
    pub(super) aliases: crate::AliasIndex,
    pub(super) alias_groups: Vec<quickthorn_api::FavoriteGroupSummary>,
    pub(super) alias_quick_keys: Vec<quickthorn_api::FavoriteQuickKey>,
    /// Groups the user folded; every other group is open.
    pub(super) folded: std::collections::BTreeSet<String>,
    /// Folds that could not be saved. They last for this session and go out
    /// with the next change.
    unsaved_folds: std::collections::BTreeMap<String, bool>,
    /// Which read of the fold file `folded` shows.
    fold_order: u64,
    fold_diagnostic: Option<FavoriteFoldDiagnostic>,
    saved_folders:
        std::collections::HashMap<quickthorn_api::FavoriteTarget, quickthorn_api::SavedFolderState>,
    #[cfg(test)]
    pub(super) index_builds: usize,
    diagnostic: Option<FavoriteError>,
    undo: Option<FavoriteUndo>,
    last_result: Option<FavoriteMutationResult>,
    stamp: Option<Option<crate::favorite_store::FavoriteFileStamp>>,
}

impl FavoriteState {
    fn index_snapshot(&mut self, snapshot: &FavoriteSnapshot) {
        self.aliases = crate::AliasIndex::new(snapshot);
        #[cfg(test)]
        {
            self.index_builds += 1;
        }
        let groups: std::collections::HashMap<_, _> = snapshot
            .groups()
            .iter()
            .map(|group| (group.id.as_str(), group.name.as_str()))
            .collect();
        self.saved_folders.clear();
        self.alias_quick_keys.clear();
        let mut counts = std::collections::HashMap::<&str, (u64, u64)>::new();
        for record in snapshot.entries() {
            if let Some(group) = record.group_id.as_deref() {
                let count = counts.entry(group).or_default();
                if record.folder_target().is_some() {
                    count.0 += 1;
                } else {
                    count.1 += 1;
                }
            }
            // A pair side never marks the pane's saved-folder star.
            let Some(target) = record.folder_target() else {
                continue;
            };
            if let Some(slot) = record.quick_key {
                self.alias_quick_keys
                    .push(quickthorn_api::FavoriteQuickKey {
                        slot,
                        id: record.id.clone(),
                        name: record.name.clone(),
                    });
            }
            match self.saved_folders.entry(target.clone()) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(quickthorn_api::SavedFolderState::Saved {
                        id: record.id.clone(),
                        name: record.name.clone(),
                        group: record
                            .group_id
                            .as_deref()
                            .and_then(|id| groups.get(id))
                            .map(|name| (*name).to_owned()),
                        other_names: Vec::new(),
                        other_count: 0,
                    });
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    if let quickthorn_api::SavedFolderState::Saved {
                        other_names,
                        other_count,
                        ..
                    } = entry.get_mut()
                    {
                        *other_count += 1;
                        if other_names.len() < 3 {
                            other_names.push(record.name.clone());
                        }
                    }
                }
            }
        }
        self.alias_quick_keys.sort_by_key(|key| key.slot);
        self.alias_groups = snapshot
            .groups()
            .iter()
            .map(|group| {
                let (eligible, pairs) = counts.get(group.id.as_str()).copied().unwrap_or_default();
                quickthorn_api::FavoriteGroupSummary {
                    id: group.id.clone(),
                    name: group.name.clone(),
                    eligible,
                    pairs,
                }
            })
            .collect();
    }
}

impl FavoriteState {
    /// Take the folds read from disk, with this session's unsaved ones on top.
    fn adopt_folds(&mut self, folds: FavoriteFolds) {
        let newest = folds.order >= self.fold_order;
        // An unreadable file says nothing about which groups are folded.
        if matches!(
            folds.diagnostic,
            None | Some(FavoriteFoldDiagnostic::Corrupt { .. })
        ) {
            self.show_folds(folds.folded, folds.order);
        }
        if folds.diagnostic.is_some() || (newest && self.unsaved_folds.is_empty()) {
            self.fold_diagnostic = folds.diagnostic;
        }
    }

    /// Show folds from disk unless newer ones are already shown: reads and
    /// writes happen off the workspace lock and can finish in any order.
    fn show_folds(&mut self, folded: std::collections::BTreeSet<String>, order: u64) {
        if order > self.fold_order {
            self.fold_order = order;
            self.folded = folded;
        }
        crate::favorite_fold_store::apply(&mut self.folded, &self.unsaved_folds);
    }

    /// `asked` is what the user changed; `changes` also has the earlier unsaved
    /// folds that went along. Returns whether any group changed on screen.
    fn finish_fold(
        &mut self,
        asked: std::collections::BTreeMap<String, bool>,
        changes: std::collections::BTreeMap<String, bool>,
        saved: std::result::Result<FavoriteFolds, FavoriteFoldDiagnostic>,
    ) -> bool {
        let before = self.folded.clone();
        match saved {
            Ok(folds) => {
                self.unsaved_folds
                    .retain(|id, folded| changes.get(id) != Some(folded));
                self.show_folds(folds.folded, folds.order);
                if folds.diagnostic.is_some() || self.unsaved_folds.is_empty() {
                    self.fold_diagnostic = folds.diagnostic;
                }
            }
            Err(diagnostic) => {
                self.unsaved_folds.extend(asked);
                crate::favorite_fold_store::apply(&mut self.folded, &self.unsaved_folds);
                self.fold_diagnostic = Some(diagnostic);
            }
        }
        self.folded != before
    }
}

struct FavoriteUndo {
    token: String,
    revision: String,
    previous: std::sync::Arc<FavoriteSnapshot>,
}

/// Prepare under the workspace mutex, run outside it, then publish the result.
pub struct FavoriteWrite {
    store: HotlistStore,
    state_reader: Option<crate::favorite_health_recorder::FavoriteHealthFlushHandle>,
    capture_route: std::sync::Arc<crate::favorite_capture::CaptureRoute>,
    action: FavoriteWriteAction,
}

enum FavoriteWriteAction {
    Mutate {
        expected: Option<String>,
        /// Boxed: a pair record with two preset-bearing sides is large.
        mutation: Box<FavoriteMutation>,
    },
    Undo {
        expected: String,
        previous: std::sync::Arc<FavoriteSnapshot>,
    },
    Refresh {
        live_revision: String,
        stamp: Option<Option<crate::favorite_store::FavoriteFileStamp>>,
        force: bool,
    },
    Fold {
        asked: std::collections::BTreeMap<String, bool>,
        changes: std::collections::BTreeMap<String, bool>,
        /// Group IDs of the live cache.
        known: std::collections::HashSet<String>,
        live_revision: String,
    },
}

enum FoldOutcome {
    Loaded(FavoriteFolds),
    Changed {
        asked: std::collections::BTreeMap<String, bool>,
        changes: std::collections::BTreeMap<String, bool>,
        saved: std::result::Result<FavoriteFolds, FavoriteFoldDiagnostic>,
    },
}

pub struct FavoriteWriteOutcome {
    folds: Option<FoldOutcome>,
    state: Option<
        std::result::Result<
            crate::favorite_health_recorder::Completion,
            crate::favorite_state_store::FavoriteStateDiagnostic,
        >,
    >,
    snapshot: Option<FavoriteSnapshot>,
    previous: Option<std::sync::Arc<FavoriteSnapshot>>,
    result: FavoriteMutationResult,
    refresh_base: Option<String>,
    stamp: Option<Option<crate::favorite_store::FavoriteFileStamp>>,
}

impl FavoriteWriteOutcome {
    pub(super) fn imported(snapshot: FavoriteSnapshot, previous: FavoriteSnapshot) -> Self {
        let result = FavoriteMutationResult {
            revision: snapshot.revision(),
            record_id: None,
            changed: true,
            undo_token: None,
        };
        Self {
            folds: None,
            // Import does no target I/O; identity is captured on first open.
            state: None,
            snapshot: Some(snapshot),
            previous: Some(std::sync::Arc::new(previous)),
            result,
            refresh_base: None,
            stamp: None,
        }
    }
}

pub struct FavoriteWriteFailure {
    error: FavoriteError,
    store_invalid: bool,
}

impl FavoriteWriteOutcome {
    pub(super) fn relocation_snapshot(snapshot: FavoriteSnapshot) -> Self {
        let result = FavoriteMutationResult {
            revision: snapshot.revision(),
            record_id: None,
            changed: false,
            undo_token: None,
        };
        Self {
            folds: None,
            state: None,
            snapshot: Some(snapshot),
            previous: None,
            result,
            refresh_base: None,
            stamp: None,
        }
    }
    pub(super) fn relocation(
        snapshot: FavoriteSnapshot,
        previous: FavoriteSnapshot,
        result: FavoriteMutationResult,
        reader: Option<crate::favorite_health_recorder::FavoriteHealthFlushHandle>,
        route: std::sync::Arc<crate::favorite_capture::CaptureRoute>,
    ) -> Self {
        let capture_error = capture_changed_targets(reader.as_ref(), &route, &previous, &snapshot);
        let state = reader.map(|reader| {
            let loaded = reader.refresh(std::time::Duration::from_secs(3));
            capture_error.map_or(loaded, Err)
        });
        Self {
            folds: None,
            state,
            snapshot: Some(snapshot),
            previous: Some(std::sync::Arc::new(previous)),
            result,
            refresh_base: None,
            stamp: None,
        }
    }
}

impl FavoriteWrite {
    pub fn perform(self) -> std::result::Result<FavoriteWriteOutcome, FavoriteWriteFailure> {
        let reader = self.state_reader;
        let route = self.capture_route;
        let mut capture_error = None;
        let mut outcome: std::result::Result<FavoriteWriteOutcome, FavoriteWriteFailure> =
            match self.action {
                FavoriteWriteAction::Mutate { expected, mutation } => {
                    let (snapshot, previous, result) = self
                        .store
                        .transaction(expected.as_deref(), *mutation)
                        .map_err(|failure| FavoriteWriteFailure {
                            error: failure.error,
                            store_invalid: failure.store_invalid,
                        })?;
                    if result.changed {
                        capture_error =
                            capture_changed_targets(reader.as_ref(), &route, &previous, &snapshot);
                    }
                    Ok(FavoriteWriteOutcome {
                        folds: None,
                        state: None,
                        snapshot: Some(snapshot),
                        previous: result.changed.then(|| std::sync::Arc::new(previous)),
                        result,
                        refresh_base: None,
                        stamp: None,
                    })
                }
                FavoriteWriteAction::Undo { expected, previous } => {
                    let (snapshot, before) = self
                        .store
                        .restore_transaction_observed(&expected, &previous)
                        .map_err(|failure| FavoriteWriteFailure {
                            error: failure.error,
                            store_invalid: failure.store_invalid,
                        })?;
                    capture_error =
                        capture_changed_targets(reader.as_ref(), &route, &before, &snapshot);
                    let result = FavoriteMutationResult {
                        revision: snapshot.revision(),
                        record_id: None,
                        changed: true,
                        undo_token: None,
                    };
                    Ok(FavoriteWriteOutcome {
                        folds: None,
                        state: None,
                        snapshot: Some(snapshot),
                        previous: None,
                        result,
                        refresh_base: None,
                        stamp: None,
                    })
                }
                FavoriteWriteAction::Refresh {
                    live_revision,
                    stamp,
                    force,
                } => {
                    let (snapshot, stamp, revision) = if !force
                        && stamp.as_ref().is_some_and(|stamp| {
                            self.store.stamp().is_ok_and(|current| current == *stamp)
                        }) {
                        (None, stamp.flatten(), live_revision.clone())
                    } else {
                        let (snapshot, stamp) = self
                            .store
                            .load_observed()
                            .map_err(|error| FavoriteWriteFailure::new(error, true))?;
                        let revision = snapshot.revision();
                        (Some(snapshot), stamp, revision)
                    };
                    let result = FavoriteMutationResult {
                        revision,
                        record_id: None,
                        changed: false,
                        undo_token: None,
                    };
                    Ok(FavoriteWriteOutcome {
                        folds: Some(FoldOutcome::Loaded(
                            FavoriteFoldStore::for_favorites(&self.store).load(),
                        )),
                        state: None,
                        snapshot,
                        previous: None,
                        result,
                        refresh_base: Some(live_revision),
                        stamp: Some(stamp),
                    })
                }
                FavoriteWriteAction::Fold {
                    asked,
                    changes,
                    known,
                    live_revision,
                } => {
                    let result = FavoriteMutationResult {
                        revision: live_revision,
                        record_id: None,
                        changed: true,
                        undo_token: None,
                    };
                    let saved = save_folds(&self.store, &changes, &known);
                    // Favorites did not change, so nothing else is refreshed.
                    return Ok(FavoriteWriteOutcome {
                        folds: Some(FoldOutcome::Changed {
                            asked,
                            changes,
                            saved,
                        }),
                        state: None,
                        snapshot: None,
                        previous: None,
                        result,
                        refresh_base: None,
                        stamp: None,
                    });
                }
            };
        if let Ok(outcome) = &mut outcome {
            outcome.state = reader.map(|reader| {
                let loaded = reader.refresh(std::time::Duration::from_secs(3));
                capture_error.map_or(loaded, Err)
            });
        }
        outcome
    }
}

/// Drops IDs of removed groups. The live cache can be older than the file, so
/// an ID it does not know is checked against the saved favorites first.
fn save_folds(
    favorites: &HotlistStore,
    changes: &std::collections::BTreeMap<String, bool>,
    known: &std::collections::HashSet<String>,
) -> std::result::Result<FavoriteFolds, FavoriteFoldDiagnostic> {
    FavoriteFoldStore::for_favorites(favorites).update(changes, |merged| {
        if merged.iter().all(|id| known.contains(id)) {
            return None;
        }
        let (snapshot, _) = favorites.load_observed().ok()?;
        Some(group_ids(&snapshot))
    })
}

fn group_ids(snapshot: &FavoriteSnapshot) -> std::collections::HashSet<String> {
    snapshot
        .groups()
        .iter()
        .map(|group| group.id.clone())
        .collect()
}

fn capture_changed_targets(
    writer: Option<&crate::favorite_health_recorder::FavoriteHealthFlushHandle>,
    route: &std::sync::Arc<crate::favorite_capture::CaptureRoute>,
    before: &FavoriteSnapshot,
    after: &FavoriteSnapshot,
) -> Option<crate::favorite_state_store::FavoriteStateDiagnostic> {
    let writer = writer?;
    let before: std::collections::HashMap<_, _> = before
        .entries()
        .iter()
        .map(|record| {
            (
                record.id.as_str(),
                crate::favorite_identity::FavoriteHealthTargetGuard::for_record(record),
            )
        })
        .collect();
    for record in after.entries() {
        let guard = crate::favorite_identity::FavoriteHealthTargetGuard::for_record(record);
        if before.get(record.id.as_str()) == Some(&guard) {
            continue;
        }
        if let Err(error) = writer.capture(crate::favorite_capture::CaptureJob {
            id: record.id.clone(),
            guard,
            route: route.clone(),
            valid: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            health: None,
        }) {
            return Some(error);
        }
    }
    None
}

impl FavoriteWriteFailure {
    fn new(error: FavoriteError, loading: bool) -> Self {
        Self {
            store_invalid: loading
                || matches!(
                    &error,
                    FavoriteError::Syntax { .. }
                        | FavoriteError::UnsupportedVersion { .. }
                        | FavoriteError::Io { .. }
                ),
            error,
        }
    }
}

/// `left + right`, within the favorite name limit. When the sides do not fit
/// together, the shorter keeps its whole name (up to half the space) and each
/// longer one is cut on a character boundary and ends in an ellipsis.
fn pair_label(left: &str, right: &str) -> String {
    const SEPARATOR: &str = " + ";
    let room = crate::MAX_FAVORITE_NAME_BYTES - SEPARATOR.len();
    let half = room / 2;
    let (left_room, right_room) = if left.len() + right.len() <= room {
        (left.len(), right.len())
    } else if left.len() <= half {
        (left.len(), room - left.len())
    } else if right.len() <= half {
        (room - right.len(), right.len())
    } else {
        (half, room - half)
    };
    format!(
        "{}{SEPARATOR}{}",
        fit_label(left, left_room),
        fit_label(right, right_room)
    )
}

fn fit_label(label: &str, max: usize) -> String {
    const ELLIPSIS: char = '\u{2026}';
    if label.len() <= max {
        return label.to_owned();
    }
    let mut cut = max.saturating_sub(ELLIPSIS.len_utf8());
    while !label.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{ELLIPSIS}", &label[..cut])
}

pub(super) fn default_label(path: &VPath) -> String {
    path.segments()
        .last()
        .map_or_else(|| path.display(), |name| name.display())
}

impl Workspace {
    pub(super) fn cached_saved_folder(
        &self,
        tab: &super::Tab,
        listing_kind: quickthorn_api::ListingKind,
    ) -> Option<quickthorn_api::SavedFolderState> {
        if let Some(diagnostic) = self.favorite_diagnostic() {
            return Some(quickthorn_api::SavedFolderState::Unavailable { diagnostic });
        }
        if listing_kind == quickthorn_api::ListingKind::FindResults {
            return None;
        }
        let target = self.cached_folder_target(tab)?;
        self.favorite_state.saved_folders.get(&target).cloned()
    }

    pub(super) fn favorite_diagnostic(&self) -> Option<String> {
        self.favorite_state
            .diagnostic
            .as_ref()
            .map(ToString::to_string)
    }
    pub fn attach_hotlist_store(&mut self, store: HotlistStore) -> Result<()> {
        match store.load_observed() {
            Ok((loaded, stamp)) => {
                self.favorite_health
                    .attach(crate::favorite_state_store::FavoriteStateStore::for_favorites(&store));
                let folds = FavoriteFoldStore::for_favorites(&store).load();
                self.hotlist = loaded;
                self.hotlist_store = Some(store);
                self.favorite_state = FavoriteState::default();
                self.favorite_state.adopt_folds(folds);
                self.favorite_state.index_snapshot(&self.hotlist);
                self.favorite_state.stamp = Some(stamp);
                self.invalidate_saved_folder_chrome();
                Ok(())
            }
            Err(error) => {
                let current_store = self
                    .hotlist_store
                    .as_ref()
                    .is_none_or(|current| current.path() == store.path());
                if self.hotlist_store.is_none() {
                    self.hotlist_store = Some(store);
                }
                if current_store {
                    let before = self.favorite_diagnostic();
                    self.favorite_state.diagnostic = Some(error.clone());
                    if before != self.favorite_diagnostic() {
                        self.invalidate_saved_folder_chrome();
                    }
                }
                Err(error.into())
            }
        }
    }

    /// Configure a one-shot import/export workspace without migrations or writes.
    /// Read both bounded snapshots before replacing any live state. In particular,
    /// do not use the normal connection setter, whose refresh migrates old stores.
    pub fn configure_favorites_interchange_stores(
        &mut self,
        store: HotlistStore,
        connections: crate::ConnectionStore,
    ) -> std::result::Result<(), quickthorn_api::FavoritesInterchangeError> {
        let snapshot = store.load_import_snapshot()?;
        let (records, _) = connections.load_import_snapshot()?;
        self.hotlist = snapshot;
        self.hotlist_store = Some(store);
        self.favorite_state = FavoriteState::default();
        self.favorite_state.index_snapshot(&self.hotlist);
        // The read-only snapshot has no observed file stamp. Leave it unknown
        // so a later refresh re-reads instead of trusting unrelated metadata.
        self.connection_store = Some(connections);
        *self
            .folder_work
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = records;
        self.invalidate_saved_folder_chrome();
        Ok(())
    }

    /// Fold or unfold groups in the pickers. Every named group must exist, or
    /// nothing changes. Returns whether any group changed.
    pub fn fold_favorite_groups(
        &mut self,
        args: quickthorn_api::HotlistFoldGroupsArgs,
    ) -> Result<bool> {
        let write = self.prepare_favorite_fold(args)?;
        self.finish_favorite_write(write.perform())
            .map(|result| result.changed)
    }

    fn prepare_favorite_fold(
        &self,
        args: quickthorn_api::HotlistFoldGroupsArgs,
    ) -> Result<FavoriteWrite> {
        if args.all == !args.group_ids.is_empty() {
            return Err(invalid("group_ids", "name groups, or set `all`").into());
        }
        if args.group_ids.len() > crate::MAX_FAVORITE_GROUPS {
            return Err(invalid("group_ids", "name at most 256 groups, or set `all`").into());
        }
        let known = group_ids(&self.hotlist);
        if let Some(id) = args.group_ids.iter().find(|id| !known.contains(*id)) {
            return Err(FavoriteError::NotFound { id: id.clone() }.into());
        }
        let ids: Vec<String> = if args.all {
            known.iter().cloned().collect()
        } else {
            args.group_ids
        };
        let asked: std::collections::BTreeMap<_, _> =
            ids.into_iter().map(|id| (id, args.folded)).collect();
        let mut changes = self.favorite_state.unsaved_folds.clone();
        changes.extend(asked.clone());
        Ok(FavoriteWrite {
            store: self.favorite_store()?,
            state_reader: None,
            capture_route: self.favorite_capture_route(),
            action: FavoriteWriteAction::Fold {
                asked,
                changes,
                known,
                live_revision: self.hotlist.revision(),
            },
        })
    }

    pub(super) fn fold_diagnostic(&self) -> Option<String> {
        self.favorite_state
            .fold_diagnostic
            .as_ref()
            .map(ToString::to_string)
    }

    pub fn hotlist_store(&self) -> Option<&HotlistStore> {
        self.hotlist_store.as_ref()
    }

    pub fn capture_folder_pane(&self, pane: quickthorn_api::PaneSide) -> CapturedFolderPane {
        let tab = self.column(pane).active();
        CapturedFolderPane {
            pane,
            tab: tab.id(),
            route_generation: tab.route_generation(),
        }
    }

    pub fn capture_folder_context(
        &self,
        pane: Option<quickthorn_api::PaneSide>,
    ) -> quickthorn_api::FolderOpenContext {
        let pane = pane.unwrap_or_else(|| self.active_side());
        quickthorn_api::FolderOpenContext {
            source: self.capture_folder_pane(pane),
            other: self.capture_folder_pane(pane.other()),
        }
    }

    pub(super) fn captured_folder_index(&self, capture: &CapturedFolderPane) -> Result<usize> {
        self.column(capture.pane)
            .tabs()
            .iter()
            .position(|tab| {
                tab.id() == capture.tab && tab.route_generation() == capture.route_generation
            })
            .ok_or(CoreError::FolderTargetStale)
    }

    pub(super) fn captured_folder_context_index(
        &self,
        context: &quickthorn_api::FolderOpenContext,
    ) -> Result<usize> {
        if context.other.pane != context.source.pane.other() {
            return Err(CoreError::FolderTargetStale);
        }
        let source = self.captured_folder_index(&context.source)?;
        self.captured_folder_index(&context.other)?;
        Ok(source)
    }

    pub(super) fn check_favorite_cache(&self) -> Result<()> {
        if let Some(error) = &self.favorite_state.diagnostic {
            return Err(error.clone().into());
        }
        Ok(())
    }

    /// No attached store is unavailable; an attached store whose missing file
    /// loaded as an empty snapshot is still a valid loaded cache.
    pub(crate) fn favorite_binding_cache(
        &self,
    ) -> std::result::Result<&FavoriteSnapshot, FavoriteError> {
        if let Some(error) = &self.favorite_state.diagnostic {
            return Err(error.clone());
        }
        if self.hotlist_store.is_none() {
            return Err(FavoriteError::Io {
                path: "<hotlist store>".into(),
                reason: "no hotlist store configured".into(),
            });
        }
        Ok(&self.hotlist)
    }

    fn favorite_store_for_write(&self) -> Result<HotlistStore> {
        if let Some(error) = &self.favorite_state.diagnostic {
            return Err(error.clone().into());
        }
        self.favorite_store()
    }

    fn favorite_store(&self) -> Result<HotlistStore> {
        self.hotlist_store
            .clone()
            .ok_or_else(|| CoreError::HotlistIo {
                path: "<hotlist store>".into(),
                reason: "no hotlist store configured".into(),
            })
    }

    /// Cache-only checks that a target can be saved: a saved connection must
    /// be known, and a local path must not sit on a runtime-only route.
    fn check_add_target(&self, place: &quickthorn_api::FavoritePlaceTarget) -> Result<()> {
        if let quickthorn_api::FavoriteTarget::SavedConnection { connection_id, .. }
        | quickthorn_api::FavoriteTarget::RemoteTemplate { connection_id, .. } = &place.target
        {
            self.cached_saved_folder_connection(connection_id)?;
        }
        if matches!(&place.target, quickthorn_api::FavoriteTarget::Local { .. }) {
            let path = favorite_local_path(&place.target)?;
            if self.mounts.resolve(&path).is_ok_and(|(provider, _)| {
                !matches!(provider.kind(), quickthorn_vfs::ProviderKind::Local)
            }) {
                return Err(invalid(
                    "target",
                    "This runtime route has no durable local-folder identity",
                )
                .into());
            }
        }
        Ok(())
    }

    /// Add both panes: the two captured active tabs become one pair record,
    /// the left pane's folder on the left, whichever pane invoked the command.
    /// A pane with no durable folder target (a catalogue or other virtual
    /// route, or a remote folder without one saved connection) refuses the
    /// whole pair by naming that pane. Cache-only; no provider I/O.
    fn both_panes_record(
        &self,
        context: &quickthorn_api::FolderOpenContext,
    ) -> Result<FavoriteRecord> {
        self.captured_folder_context_index(context)?;
        let mut sides = Vec::with_capacity(2);
        for (pane, field) in [
            (quickthorn_api::PaneSide::Left, "left"),
            (quickthorn_api::PaneSide::Right, "right"),
        ] {
            let captured = if context.source.pane == pane {
                &context.source
            } else {
                &context.other
            };
            let index = self.captured_folder_index(captured)?;
            let tab = self
                .column(pane)
                .tab(index)
                .ok_or(CoreError::FolderTargetStale)?;
            let target = self.cached_folder_target(tab).ok_or_else(|| {
                invalid(
                    field,
                    "This pane has no durable folder target; open a folder (a remote one needs a saved connection) first",
                )
            })?;
            sides.push((default_label(tab.file()?.path()), target));
        }
        let (Some((right_label, right)), Some((left_label, left))) = (sides.pop(), sides.pop())
        else {
            return Err(CoreError::FolderTargetStale);
        };
        Ok(FavoriteRecord {
            id: String::new(),
            name: pair_label(&left_label, &right_label),
            place: quickthorn_api::FavoritePlace::Pair {
                left: left.into(),
                right: right.into(),
            },
            group_id: None,
            alias: None,
            quick_key: None,
        })
    }

    pub fn prepare_hotlist_add(&self, args: HotlistAddArgs) -> Result<FavoriteWrite> {
        let mut fields = match args {
            HotlistAddArgs::Fields(fields) => *fields,
            HotlistAddArgs::NoArgs(()) => HotlistAddFields::default(),
        };
        if usize::from(fields.record.is_some())
            + usize::from(fields.source.is_some())
            + usize::from(fields.folder_context.is_some())
            + usize::from(fields.dropped_folder.is_some())
            + usize::from(fields.both_panes.is_some())
            > 1
        {
            return Err(invalid(
                "source",
                "Choose a captured folder or an explicit favorite record",
            )
            .into());
        }
        if let Some(context) = fields.both_panes.take() {
            fields.record = Some(self.both_panes_record(&context)?);
        }
        if fields.saved_connection_id.is_some() && fields.dropped_folder.is_none() {
            return Err(invalid(
                "saved_connection_id",
                "A saved connection requires a dropped-folder offer",
            )
            .into());
        }
        if let Some(token) = fields.dropped_folder {
            let (record, revision) =
                self.dropped_favorite_record(token, fields.saved_connection_id.as_deref())?;
            fields.record = Some(record);
            if fields.expected_revision.is_none() {
                fields.expected_revision = Some(revision);
            }
        }
        if let Some(token) = fields.folder_context {
            self.validate_context_scope(token)?;
            if self
                .active_tab()
                .file()?
                .context_scope()
                .is_none_or(|scope| scope.folder.is_none())
            {
                return Err(CoreError::ContextScopeStale);
            }
        }
        let mut record = match fields.record {
            Some(record) => record,
            None => {
                let source = fields
                    .source
                    .unwrap_or_else(|| self.capture_folder_pane(self.active_side()));
                let index = self.captured_folder_index(&source)?;
                let tab = self
                    .column(source.pane)
                    .tab(index)
                    .ok_or(CoreError::FolderTargetStale)?;
                let path = tab.file()?.path();
                let target = self.cached_folder_target(tab).ok_or_else(|| {
                    invalid(
                        "target",
                        "Save or choose the remote connection before adding this folder",
                    )
                })?;
                FavoriteRecord::folder(String::new(), default_label(path), target)
            }
        };
        canonicalize_record_input(&mut record, None, fields.native_variables)?;
        // Every side and preset is checked before the cache lookups below, so
        // the first problem is reported against its own field (`left`, `right`).
        validate_place(&record.place).map_err(|error| error.with_record_id(&record.id))?;
        match &record.place {
            quickthorn_api::FavoritePlace::Folder(folder) => self.check_add_target(folder)?,
            // An unusable side rejects the whole pair and is named, like the
            // content errors above.
            quickthorn_api::FavoritePlace::Pair { left, right } => {
                for (side, place) in [("left", left), ("right", right)] {
                    self.check_add_target(place).map_err(|error| match error {
                        CoreError::Favorite(FavoriteError::Validation { reason, .. }) => {
                            invalid(side, reason).into()
                        }
                        other => CoreError::from(invalid(side, other.to_string())),
                    })?;
                }
            }
        }
        // frontend-api: an Add that creates a pair or a preset carries the
        // revision its editor read; only legacy folder Adds may omit it.
        let has_place = matches!(record.place, quickthorn_api::FavoritePlace::Pair { .. })
            || record.place.targets().any(|place| place.view.is_some());
        if has_place && fields.expected_revision.is_none() {
            return Err(invalid(
                "expected_revision",
                "Adding a pair or a view preset requires the store revision you read",
            )
            .into());
        }
        Ok(FavoriteWrite {
            store: self.favorite_store_for_write()?,
            state_reader: self.favorite_health_flush_handle(),
            capture_route: self.favorite_capture_route(),
            action: FavoriteWriteAction::Mutate {
                expected: fields.expected_revision,
                mutation: Box::new(FavoriteMutation::Add { record }),
            },
        })
    }

    pub fn prepare_favorite_mutation(&self, args: FavoriteMutationArgs) -> Result<FavoriteWrite> {
        let mut mutation = args.mutation;
        match &mut mutation {
            FavoriteMutation::Add { record } => {
                canonicalize_record_input(record, None, args.native_variables)?;
            }
            FavoriteMutation::Edit { record } => {
                let previous = self.hotlist.get_id(&record.id);
                canonicalize_record_input(record, previous, args.native_variables)?;
            }
            _ if args.native_variables != quickthorn_api::NativeVariablePolicy::Convert => {
                return Err(CoreError::InvalidArguments {
                    id: "FavoriteMutation".into(),
                    message: "Native-variable policy applies only to Add and Edit input".into(),
                });
            }
            _ => {}
        }
        let action = match mutation {
            FavoriteMutation::Undo { token } => {
                let undo = self
                    .favorite_state
                    .undo
                    .as_ref()
                    .filter(|undo| undo.token == token && undo.revision == args.expected_revision)
                    .ok_or_else(|| invalid("undo", "This Undo token is no longer available"))?;
                FavoriteWriteAction::Undo {
                    expected: args.expected_revision,
                    previous: undo.previous.clone(),
                }
            }
            mutation => FavoriteWriteAction::Mutate {
                expected: Some(args.expected_revision),
                mutation: Box::new(mutation),
            },
        };
        Ok(FavoriteWrite {
            store: self.favorite_store_for_write()?,
            state_reader: self.favorite_health_flush_handle(),
            capture_route: self.favorite_capture_route(),
            action,
        })
    }

    pub fn prepare_favorites_refresh(&self) -> Result<FavoriteWrite> {
        self.prepare_favorites_refresh_if_changed(true)
    }

    /// Hosts may check metadata between edits; folder search never calls this.
    pub fn prepare_favorites_refresh_if_changed(&self, force: bool) -> Result<FavoriteWrite> {
        Ok(FavoriteWrite {
            store: self.favorite_store()?,
            state_reader: self.favorite_health_flush_handle(),
            capture_route: self.favorite_capture_route(),
            action: FavoriteWriteAction::Refresh {
                live_revision: self.hotlist.revision(),
                stamp: self.favorite_state.stamp.clone(),
                force: force || self.favorite_state.diagnostic.is_some(),
            },
        })
    }

    pub fn finish_favorite_write(
        &mut self,
        outcome: std::result::Result<FavoriteWriteOutcome, FavoriteWriteFailure>,
    ) -> Result<FavoriteMutationResult> {
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(failure) => {
                if failure.store_invalid {
                    let before = self.favorite_diagnostic();
                    self.favorite_state.diagnostic = Some(failure.error.clone());
                    if before != self.favorite_diagnostic() {
                        self.invalidate_saved_folder_chrome();
                    }
                }
                return Err(failure.error.into());
            }
        };
        let mut result = outcome.result;
        let folds = match outcome.folds {
            Some(FoldOutcome::Changed {
                asked,
                changes,
                saved,
            }) => {
                result.changed = self.favorite_state.finish_fold(asked, changes, saved);
                self.favorite_state.last_result = Some(result.clone());
                return Ok(result);
            }
            Some(FoldOutcome::Loaded(folds)) => Some(folds),
            None => None,
        };
        if outcome
            .refresh_base
            .as_ref()
            .is_some_and(|base| *base != self.hotlist.revision())
        {
            return Err(FavoriteError::Conflict.into());
        }
        if outcome.refresh_base.is_none()
            && outcome
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.revision < self.hotlist.revision)
        {
            // Another off-lock writer already published a newer durable
            // snapshot. A delayed response must not rewind the live cache.
            return Ok(result);
        }
        if let Some(previous) = outcome.previous {
            let token = crate::connections::generate_record_id(&std::collections::HashSet::new());
            self.favorite_state.undo = Some(FavoriteUndo {
                token: token.clone(),
                revision: result.revision.clone(),
                previous,
            });
            result.undo_token = Some(token);
        } else if self
            .favorite_state
            .undo
            .as_ref()
            .is_some_and(|undo| undo.revision != result.revision)
            || result.changed
        {
            self.favorite_state.undo = None;
        }
        let chrome_changed = self.favorite_state.diagnostic.is_some()
            || outcome
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.revision() != self.hotlist.revision());
        if let Some(snapshot) = outcome.snapshot {
            self.invalidate_changed_favorite_health(&snapshot);
            if snapshot.revision() != self.hotlist.revision() {
                self.favorite_state.index_snapshot(&snapshot);
            }
            self.hotlist = snapshot;
        }
        if let Some(state) = outcome.state {
            self.favorite_health.finish_load(state, &self.hotlist);
        }
        if let Some(folds) = folds {
            self.favorite_state.adopt_folds(folds);
        }
        self.favorite_state.stamp = outcome.stamp;
        self.favorite_state.diagnostic = None;
        self.favorite_state.last_result = Some(result.clone());
        if chrome_changed {
            self.invalidate_saved_folder_chrome();
        }
        Ok(result)
    }

    pub fn take_favorite_mutation_result(&mut self) -> Option<FavoriteMutationResult> {
        self.favorite_state.last_result.take()
    }

    pub fn hotlist_add(&mut self) -> Result<()> {
        self.hotlist_add_args(HotlistAddArgs::NoArgs(()))
    }
    pub fn hotlist_add_args(&mut self, args: HotlistAddArgs) -> Result<()> {
        let write = self.prepare_hotlist_add(args)?;
        self.finish_favorite_write(write.perform()).map(|_| ())
    }
    pub fn hotlist_mutate(&mut self, args: FavoriteMutationArgs) -> Result<()> {
        let write = self.prepare_favorite_mutation(args)?;
        self.finish_favorite_write(write.perform()).map(|_| ())
    }
    pub fn hotlist_mutate_command(&mut self, id: &str, args: FavoriteMutationArgs) -> Result<()> {
        validate_mutation_command(id, &args.mutation)?;
        self.hotlist_mutate(args)
    }

    /// The same schema and capture checks as registry dispatch, before a shell
    /// drops its workspace lock to perform this store operation.
    pub fn prepare_favorite_command(
        &self,
        registry: &crate::Registry<Workspace>,
        id: &str,
        args: &serde_json::Value,
    ) -> Result<Option<FavoriteWrite>> {
        if id != "hotlist.add"
            && id != "hotlist.refresh"
            && id != "hotlist.fold_groups"
            && !matches!(
                id,
                "hotlist.edit"
                    | "hotlist.remove"
                    | "hotlist.reorder"
                    | "hotlist.group_save"
                    | "hotlist.group_remove"
                    | "hotlist.group_reorder"
                    | "hotlist.undo"
            )
        {
            return Ok(None);
        }
        registry.validate_args(id, args)?;
        let invalid_arguments = |error: serde_json::Error| CoreError::InvalidArguments {
            id: id.into(),
            message: error.to_string(),
        };
        match id {
            "hotlist.add" => self
                .prepare_hotlist_add(
                    serde_json::from_value(args.clone()).map_err(invalid_arguments)?,
                )
                .map(Some),
            "hotlist.refresh" => self.prepare_favorites_refresh().map(Some),
            "hotlist.fold_groups" => self
                .prepare_favorite_fold(
                    serde_json::from_value(args.clone()).map_err(invalid_arguments)?,
                )
                .map(Some),
            _ => {
                let args: FavoriteMutationArgs =
                    serde_json::from_value(args.clone()).map_err(invalid_arguments)?;
                validate_mutation_command(id, &args.mutation)?;
                self.prepare_favorite_mutation(args).map(Some)
            }
        }
    }
    pub fn hotlist_refresh(&mut self) -> Result<()> {
        let write = self.prepare_favorites_refresh()?;
        self.finish_favorite_write(write.perform()).map(|_| ())
    }

    pub fn favorite_window(&self, id: &str) -> Result<HotlistWindow> {
        let index = self
            .hotlist
            .entries()
            .iter()
            .position(|entry| entry.id == id)
            .ok_or_else(|| FavoriteError::NotFound { id: id.to_owned() })?;
        self.hotlist_window(index as u64, 1, None)
    }

    pub fn hotlist_window(
        &self,
        offset: u64,
        len: u32,
        expected: Option<&str>,
    ) -> Result<HotlistWindow> {
        self.hotlist_window_filtered(offset, len, expected, None)
    }

    pub fn hotlist_window_filtered(
        &self,
        offset: u64,
        len: u32,
        expected: Option<&str>,
        filter: Option<&str>,
    ) -> Result<HotlistWindow> {
        if len > 200 {
            return Err(crate::favorites::limit("window", 200).into());
        }
        let filter = filter.unwrap_or("");
        if filter.len() > 1024 {
            return Err(crate::favorites::limit("query", 1024).into());
        }
        let revision = self.hotlist.revision();
        if expected.is_some_and(|expected| expected != revision) {
            return Err(FavoriteError::Conflict.into());
        }
        let lower = filter.to_lowercase();
        let words: Vec<_> = lower.split_whitespace().collect();
        let groups: std::collections::HashMap<_, _> = self
            .hotlist
            .groups()
            .iter()
            .map(|group| (group.id.as_str(), group.name.as_str()))
            .collect();
        let mut entries = Vec::with_capacity(len as usize);
        let mut total = 0;
        for record in self.hotlist.entries() {
            // A pair's `target` field repeats its left side (see
            // `quickthorn_api::HotlistEntry::kind`); both sides are matched.
            let mut places = record.place.targets();
            let Some(first) = places.next() else {
                continue;
            };
            let target = &first.target;
            let display = (!words.is_empty()).then(|| self.folder_target_display(target));
            if !words.is_empty() {
                let mut fields = vec![
                    record.name.to_lowercase(),
                    record.alias.as_deref().unwrap_or("").to_lowercase(),
                    record
                        .group_id
                        .as_deref()
                        .and_then(|id| groups.get(id))
                        .copied()
                        .unwrap_or("")
                        .to_lowercase(),
                    display.as_deref().unwrap_or("").to_lowercase(),
                ];
                fields.extend(
                    places.map(|place| self.folder_target_display(&place.target).to_lowercase()),
                );
                if !words
                    .iter()
                    .all(|word| fields.iter().any(|field| field.contains(word)))
                {
                    continue;
                }
            }
            let within_page = total >= offset && entries.len() < len as usize;
            total += 1;
            if !within_page {
                continue;
            }
            let mut entry = self.cached_favorite_row(record, target, display);
            // F1 computes destination metadata only for this emitted page; a
            // pair has no single destination.
            if record.folder_target().is_some() {
                entry.destination = Some(self.cached_transfer_destination(target));
            }
            entries.push(entry);
        }
        Ok(HotlistWindow {
            revision,
            offset,
            total,
            entries,
            groups: self.hotlist.groups().to_vec(),
            diagnostic: self
                .favorite_state
                .diagnostic
                .as_ref()
                .map(ToString::to_string),
            mutations_available: self.hotlist_store.is_some()
                && self.favorite_state.diagnostic.is_none(),
        })
    }

    /// Shared saved-record presentation; consumer adapters own their bounds
    /// and destination work. This never probes a provider or rereads the store.
    pub(super) fn cached_favorite_row(
        &self,
        record: &FavoriteRecord,
        target: &quickthorn_api::FavoriteTarget,
        display: Option<String>,
    ) -> quickthorn_api::HotlistEntry {
        let (health, identity) = self.cached_favorite_observations(record);
        let (view, pair) = match &record.place {
            quickthorn_api::FavoritePlace::Folder(folder) => (folder.view.clone(), None),
            quickthorn_api::FavoritePlace::Pair { left, right } => (
                None,
                Some(quickthorn_api::FavoritePairSides {
                    left: self.cached_pair_side_row(quickthorn_api::PairSide::Left, left),
                    right: self.cached_pair_side_row(quickthorn_api::PairSide::Right, right),
                }),
            ),
        };
        quickthorn_api::HotlistEntry {
            health,
            identity: Some(identity),
            dynamic: self.cached_dynamic_target_observation(target),
            alias_token: crate::alias_paths::alias_token_observation(record.alias.as_deref()),
            id: record.id.clone(),
            name: record.name.clone(),
            path: display
                .unwrap_or_else(|| self.folder_target_display(target))
                .into(),
            target: target.clone(),
            group_id: record.group_id.clone(),
            alias: record.alias.clone(),
            quick_key: record.quick_key,
            bindings: Vec::new(),
            destination: None,
            kind: record.kind(),
            view,
            pair,
        }
    }

    /// One side of a pair as observed, from the workspace cache only.
    pub(super) fn cached_pair_side_row(
        &self,
        side: quickthorn_api::PairSide,
        place: &quickthorn_api::FavoritePlaceTarget,
    ) -> quickthorn_api::FavoritePairSideRow {
        quickthorn_api::FavoritePairSideRow {
            dynamic: self.cached_dynamic_target_observation(&place.target),
            side,
            path: self.folder_target_display(&place.target).into(),
            target: place.target.clone(),
            view: place.view.clone(),
            availability: self.cached_folder_availability(&place.target),
        }
    }

    /// Observe validated syntax only; never parse or resolve during presentation.
    pub(super) fn cached_dynamic_target_observation(
        &self,
        target: &quickthorn_api::FavoriteTarget,
    ) -> Option<quickthorn_api::DynamicTargetObservation> {
        self.hotlist.parsed_template(target).map(|parsed| {
            quickthorn_api::DynamicTargetObservation {
                template: parsed.canonical_text().to_owned(),
                class: parsed.class(),
            }
        })
    }

    pub fn hotlist_go(&mut self, name: &str) -> Result<()> {
        self.hotlist_go_args(HotlistGoArgs {
            name: Some(name.into()),
            ..Default::default()
        })
    }

    pub fn hotlist_go_args(&mut self, args: HotlistGoArgs) -> Result<()> {
        // Compatibility method for synchronous headless embedders. The wire
        // gateway calls begin_favorite_open and returns its pending receipt.
        if args.side.is_some() {
            return self.resolve_favorite_side(args).map(|_| ());
        }
        if self.favorite_go_is_pair(&args)? {
            return self.open_pair_favorite(args).map(|_| ());
        }
        let result = self.begin_favorite_open(args)?;
        self.wait_folder_open(&result.intent, std::time::Duration::from_secs(30))
            .map(|_| ())
    }

    /// `hotlist.go { id, side }`: pick-only resolution of one side of a pair
    /// (design Decision 9). Answers that side's durable typed destination
    /// without its preset, through the same path as `folders.resolve`, and
    /// changes no pane, tab, cursor, selection, history, recent folder or
    /// connection. A folder favorite refuses `side`; activation arguments
    /// (`pair_mode`, `swap`, a non-default `mode`) are refused with it.
    pub fn resolve_favorite_side(
        &self,
        args: HotlistGoArgs,
    ) -> Result<quickthorn_api::ResolvedFolderDestination> {
        self.validate_favorite_side(&args)?;
        let id = self.favorite_for_go(&args)?.id.clone();
        self.resolve_folder_destination(quickthorn_api::FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: Some(id),
            target: None,
            path: None,
            source: quickthorn_api::FolderSearchSource::Favorites,
            context: args.context,
            side: args.side,
        })
    }

    pub(super) fn validate_favorite_side(&self, args: &HotlistGoArgs) -> Result<()> {
        for (field, conflict) in [
            ("pair_mode", args.pair_mode.is_some()),
            ("expected", args.expected.is_some()),
            ("expected_pair", args.expected_pair.is_some()),
            ("swap", args.swap),
            ("mode", args.mode != quickthorn_api::FolderOpenMode::Current),
        ] {
            if conflict {
                return Err(invalid(
                    field,
                    "A side picks a destination; it cannot be combined with opening arguments",
                )
                .into());
            }
        }
        Ok(())
    }

    /// The record `hotlist.go` names by stable ID or unambiguous name.
    pub(super) fn favorite_for_go(&self, args: &HotlistGoArgs) -> Result<&FavoriteRecord> {
        self.check_favorite_cache()?;
        Ok(match (&args.id, &args.name) {
            (Some(id), name) => {
                let record = self
                    .hotlist
                    .get_id(id)
                    .ok_or_else(|| FavoriteError::NotFound { id: id.clone() })?;
                if name.as_ref().is_some_and(|name| *name != record.name) {
                    return Err(
                        invalid("name", "Favorite ID and name identify different records").into(),
                    );
                }
                record
            }
            (None, Some(name)) => self.hotlist.get_name(name).map_err(|error| match error {
                FavoriteError::NotFound { .. } => CoreError::UnknownHotlistEntry(name.clone()),
                other => other.into(),
            })?,
            (None, None) => {
                return Err(invalid("id", "Choose a favorite ID or an unambiguous name").into())
            }
        })
    }

    pub fn begin_favorite_open(
        &mut self,
        args: HotlistGoArgs,
    ) -> Result<quickthorn_api::FolderOpenResult> {
        let record = self.favorite_for_go(&args)?;
        if args.side.is_some() {
            // Pick-only requests answer a destination, not an open receipt.
            return Err(invalid(
                "side",
                "A side picks a destination; use resolve_favorite_side (hotlist.go answers it)",
            )
            .into());
        }
        if record.kind() == quickthorn_api::FavoriteRecordKind::Pair {
            // A pair answers both sides (`open_pair_favorite`), never one
            // folder receipt.
            return Err(invalid(
                "id",
                "A pair opens both panes; use open_pair_favorite (hotlist.go answers it)",
            )
            .into());
        }
        for (field, present) in [
            ("pair_mode", args.pair_mode.is_some()),
            ("swap", args.swap),
            ("expected_pair", args.expected_pair.is_some()),
        ] {
            if present {
                return Err(invalid(field, "Only a pair favorite accepts this argument").into());
            }
        }
        let id = record.id.clone();
        let context = args
            .context
            .unwrap_or_else(|| self.capture_folder_context(None));
        self.begin_folder_open(quickthorn_api::FolderOpenArgs {
            expected: args.expected,
            generation: args.generation,
            alias_expectation: None,
            destination: quickthorn_api::FolderResolveArgs {
                project: None,
                dynamic_resolution: None,
                favorite_id: Some(id),
                target: None,
                path: None,
                source: quickthorn_api::FolderSearchSource::Favorites,
                context: None,
                side: None,
            },
            context,
            mode: args.mode,
            existing_tab: None,
            intent: args.intent.unwrap_or_else(|| {
                crate::connections::generate_record_id(&std::collections::HashSet::new())
            }),
        })
    }
}

/// Only changed explicit target text is editor input. A hydrated canonical
/// target remains inert through label, alias, group and preset-only edits.
fn canonicalize_record_input(
    record: &mut FavoriteRecord,
    previous: Option<&FavoriteRecord>,
    policy: quickthorn_api::NativeVariablePolicy,
) -> Result<()> {
    use quickthorn_api::FavoritePlace;
    let canonicalize = |target: &mut quickthorn_api::FavoriteTarget,
                        previous: Option<&quickthorn_api::FavoriteTarget>| {
        if previous == Some(target) {
            return Ok(());
        }
        let (template, scope) = match target {
            quickthorn_api::FavoriteTarget::Template { template } => {
                (template, crate::TemplateScope::Local)
            }
            quickthorn_api::FavoriteTarget::RemoteTemplate { template, .. } => {
                (template, crate::TemplateScope::Remote)
            }
            _ => return Ok(()),
        };
        let parsed =
            crate::dynamic_targets::canonicalize_dynamic_save_input(template, scope, policy)
                .map_err(|error| {
                    CoreError::from(
                        FavoriteError::DynamicTarget {
                            error: Box::new(error),
                        }
                        .with_record_id(&record.id),
                    )
                })?;
        *template = parsed.canonical_text().to_owned();
        Ok(())
    };
    match &mut record.place {
        FavoritePlace::Folder(folder) => {
            let previous = previous.and_then(|record| match &record.place {
                FavoritePlace::Folder(folder) => Some(&folder.target),
                _ => None,
            });
            canonicalize(&mut folder.target, previous)
        }
        FavoritePlace::Pair { left, right } => {
            let previous = previous.and_then(|record| match &record.place {
                FavoritePlace::Pair { left, right } => Some((left, right)),
                _ => None,
            });
            canonicalize(&mut left.target, previous.map(|(left, _)| &left.target))?;
            canonicalize(&mut right.target, previous.map(|(_, right)| &right.target))
        }
    }
}

fn validate_mutation_command(id: &str, mutation: &FavoriteMutation) -> Result<()> {
    let expected = match mutation {
        FavoriteMutation::Add { .. } => "hotlist.add",
        FavoriteMutation::Edit { .. } => "hotlist.edit",
        FavoriteMutation::Remove { .. } => "hotlist.remove",
        FavoriteMutation::Reorder { .. } => "hotlist.reorder",
        FavoriteMutation::SaveGroup { .. } => "hotlist.group_save",
        FavoriteMutation::RemoveGroup { .. } => "hotlist.group_remove",
        FavoriteMutation::ReorderGroup { .. } => "hotlist.group_reorder",
        FavoriteMutation::Undo { .. } => "hotlist.undo",
    };
    if id != expected {
        return Err(invalid("mutation", format!("Use {expected} for this action")).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{FavoriteFoldDiagnostic, FavoriteFolds, FavoriteState};

    #[test]
    fn an_older_read_does_not_clear_the_warning_of_a_newer_save() {
        let warning = Some(FavoriteFoldDiagnostic::Corrupt {
            reason: "not UTF-8 text".into(),
        });
        let folds = |id: &str, diagnostic, order| FavoriteFolds {
            folded: [id.to_owned()].into(),
            diagnostic,
            order,
        };
        let mut state = FavoriteState::default();
        state.adopt_folds(folds("new", warning.clone(), 5));
        state.adopt_folds(folds("old", None, 4));
        assert_eq!(state.fold_diagnostic, warning);
        assert!(state.folded.contains("new"));
        state.adopt_folds(folds("later", None, 6));
        assert_eq!(state.fold_diagnostic, None);
        assert!(state.folded.contains("later"));
    }

    #[test]
    fn default_label_uses_the_last_segment_or_the_root_display() {
        assert_eq!(
            super::default_label(&quickthorn_vfs::VPath::parse("/home/me/projects").expect("path")),
            "projects"
        );
        assert_eq!(super::default_label(&quickthorn_vfs::VPath::root()), "/");
    }
}
