//! `impl Workspace`: Trash route lifecycle, bounded window queries, selection/
//! cursor/sort/filter updates, OS trash handoff, and queued restore/purge/empty
//! submission.

use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::{
    ConflictPolicy as ApiConflictPolicy, JobId, PaneSide, TabId, TrashCapture, TrashEmptyArgs,
    TrashOpenArgs, TrashPurgeArgs, TrashRestoreArgs, TrashRestoreToArgs, TrashSort, TrashWindow,
};
use quickthorn_ops::{ConflictPolicy, JobRequest, JobSpec, TrashRestoreDestination};
use quickthorn_platform::trash::{OsTrash, OsTrashOpenTarget, Trash, TrashItemKey};
use quickthorn_vfs::{VPath, VfsError};

use crate::error::{ConfirmationSubject, CoreError, Result};
use crate::trash_session::{TrashEnumContext, TrashSession};

use super::history::HistoryMode;
use super::tab::Tab;
use super::{side_label, Workspace};

/// Maximum item display names listed verbatim in a trash purge/empty confirmation.
const CONFIRMATION_LISTED: usize = 5;

fn format_trash_confirmation_target(names: &[String]) -> String {
    if names.len() <= CONFIRMATION_LISTED {
        names.join(", ")
    } else {
        format!("{} items", names.len())
    }
}

fn to_ops_trash_restore_conflict_policy(
    cmd_id: &str,
    policy: Option<ApiConflictPolicy>,
) -> Result<ConflictPolicy> {
    match policy.unwrap_or(ApiConflictPolicy::Ask) {
        ApiConflictPolicy::Ask => Ok(ConflictPolicy::Ask),
        ApiConflictPolicy::Skip => Ok(ConflictPolicy::Skip),
        ApiConflictPolicy::Rename => Ok(ConflictPolicy::Rename),
        ApiConflictPolicy::Fail => Ok(ConflictPolicy::Fail),
        ApiConflictPolicy::Overwrite | ApiConflictPolicy::OverwriteOlder => {
            Err(CoreError::InvalidArguments {
                id: cmd_id.into(),
                message:
                    "trash restore never overwrites existing files; choose ask, skip, rename, or fail"
                        .into(),
            })
        }
    }
}

impl Workspace {
    /// Override the trash backend used by Trash route enumeration (tests and
    /// fixture-backed runs). When unset, Trash tabs share the attached
    /// engine's trash backend or fall back to [`OsTrash`].
    pub fn set_trash(&mut self, trash: Arc<dyn Trash>) {
        self.trash_override = Some(trash);
    }

    /// Resolve the trash backend without performing any trash I/O.
    pub fn trash(&self) -> Arc<dyn Trash> {
        if let Some(trash) = &self.trash_override {
            return Arc::clone(trash);
        }
        if let Some(engine) = &self.engine {
            return engine.trash();
        }
        Arc::new(OsTrash)
    }

    /// Open the Trash route in `args.pane` (or the active pane when omitted).
    ///
    /// If the target pane's active tab is already showing Trash, refreshes its
    /// inventory in place without adding a duplicate history entry.
    pub fn open_trash(&mut self, args: TrashOpenArgs) -> Result<()> {
        let side = args.pane.unwrap_or(self.active_side);
        let index = self.column(side).active_index();
        if let Some(tab) = self.column(side).tab(index) {
            if tab.is_trash() {
                let id = tab.id();
                return self.refresh_trash_tab(side, id);
            }
        }
        let route = quickthorn_api::PaneRoute::Trash {
            filter: String::new(),
            cursor: None,
        };
        self.navigate_route_tab(side, index, route, HistoryMode::Push)
    }

    /// Transition `(side, index)` into a live Trash route session and launch
    /// off-lock enumeration using cached drives only (no drive probing).
    pub(super) fn open_trash_tab(
        &mut self,
        side: PaneSide,
        index: usize,
        filter: String,
        cursor: Option<String>,
        mode: HistoryMode,
    ) -> Result<()> {
        let trash = self.trash();
        let drives = self
            .drives
            .read_cached()
            .map(|snapshot| snapshot.entries)
            .unwrap_or_default();
        let event_tx = self.global_event_sender();
        let cursor_key = cursor.map(TrashItemKey::from_raw);

        if self.redirects_navigation(side, index, mode) {
            let id = self.next_tab_id();
            let (tab, liveness, route_gen) = Tab::new_trash_placeholder(id);
            let session = TrashSession::open(
                TrashEnumContext {
                    side,
                    tab: id,
                    route_liveness: liveness,
                    expected_route_gen: route_gen,
                    trash,
                    drives,
                    event_tx,
                },
                filter,
                cursor_key,
            );
            let mut tab = tab;
            tab.install_trash_session(session);
            self.open_beside_locked(side, index, tab);
            self.sync_folder_tree_follow();
            self.sync_quick_view();
            return Ok(());
        }

        let count = self.column(side).tabs().len();
        let id =
            self.column(side)
                .tab(index)
                .map(Tab::id)
                .ok_or(CoreError::TabIndexOutOfRange {
                    side: side_label(side),
                    index,
                    count,
                })?;
        self.before_favorite_health_route_change(id);
        self.unregister_tab_usage(id);
        let (liveness, route_gen) = {
            let tab =
                self.column_mut(side)
                    .tab_mut(index)
                    .ok_or(CoreError::TabIndexOutOfRange {
                        side: side_label(side),
                        index,
                        count,
                    })?;
            tab.prepare_trash_transition(mode)
        };
        let session = TrashSession::open(
            TrashEnumContext {
                side,
                tab: id,
                route_liveness: liveness,
                expected_route_gen: route_gen,
                trash,
                drives,
                event_tx,
            },
            filter,
            cursor_key,
        );
        if let Some(tab) = self.column_mut(side).tab_mut(index) {
            tab.install_trash_session(session);
        }
        self.git_changes.markers.forget_tab(id);
        self.sync_folder_tree_follow();
        self.size_jobs.remove(&id);
        self.previous_selections.remove(&id);
        self.cancel_pending_cursor_continuity(id);
        self.sync_quick_view();
        Ok(())
    }

    /// Trigger an explicit off-lock refresh of an open Trash tab.
    pub fn refresh_trash_tab(&mut self, pane: PaneSide, tab_id: TabId) -> Result<()> {
        let trash = self.trash();
        let drives = self
            .drives
            .read_cached()
            .map(|snapshot| snapshot.entries)
            .unwrap_or_default();
        let event_tx = self.global_event_sender();
        let tab = self.find_trash_tab(pane, tab_id, "trash.refresh")?;
        let liveness = tab.route_liveness();
        let route_gen = tab.route_generation();
        if let Some(session) = tab.trash_session() {
            session.refresh(TrashEnumContext {
                side: pane,
                tab: tab_id,
                route_liveness: liveness,
                expected_route_gen: route_gen,
                trash,
                drives,
                event_tx,
            });
        }
        Ok(())
    }

    /// Refresh every open Trash tab after a Quickthorn `Trash`, `TrashRestore`, or
    /// `TrashPurge` job settles. Does zero trash I/O when no Trash tab is open
    /// or when no trash-mutating job settled since the watermark.
    pub(crate) fn sync_trash_tabs_for_settled_jobs(&mut self) {
        let Some(engine) = self.engine.as_ref() else {
            return;
        };
        let (mutated, next_cursor) = engine.settled_trash_mutation_since(self.trash_refresh_cursor);
        self.trash_refresh_cursor = next_cursor;
        if !mutated {
            return;
        }
        let open_trash_tabs: Vec<(PaneSide, TabId)> = [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .flat_map(|side| {
                self.column(side)
                    .tabs()
                    .iter()
                    .filter(|tab| tab.is_trash())
                    .map(move |tab| (side, tab.id()))
            })
            .collect();
        if open_trash_tabs.is_empty() {
            return;
        }
        let trash = self.trash();
        let drives = self
            .drives
            .read_cached()
            .map(|snapshot| snapshot.entries)
            .unwrap_or_default();
        let event_tx = self.global_event_sender();
        for (side, tab_id) in open_trash_tabs {
            if let Some(tab) = self.column(side).tabs().iter().find(|t| t.id() == tab_id) {
                let liveness = tab.route_liveness();
                let route_gen = tab.route_generation();
                if let Some(session) = tab.trash_session() {
                    session.refresh(TrashEnumContext {
                        side,
                        tab: tab_id,
                        route_liveness: liveness,
                        expected_route_gen: route_gen,
                        trash: Arc::clone(&trash),
                        drives: drives.clone(),
                        event_tx: event_tx.clone(),
                    });
                }
            }
        }
    }

    /// Query a bounded Trash inventory window for `(pane, tab)`.
    pub fn query_trash_window(
        &mut self,
        pane: PaneSide,
        tab: TabId,
        offset: u64,
        len: Option<u32>,
        sort: Option<TrashSort>,
        filter: Option<&str>,
    ) -> Result<TrashWindow> {
        self.sync_trash_tabs_for_settled_jobs();
        let found = self.find_trash_tab(pane, tab, "trash_window")?;
        let session = found.trash_session().ok_or(CoreError::InvalidArguments {
            id: "trash_window".into(),
            message: "tab is not showing Trash".into(),
        })?;
        session.query_window(pane, tab, offset, len, sort, filter)
    }

    /// Block until `tab`'s in-flight Trash enumeration finishes or `timeout` elapses.
    pub fn wait_trash_ready(&self, tab: TabId, timeout: Duration) -> Result<bool> {
        let found = self.find_tab(tab).ok_or(CoreError::UnknownTab(tab.get()))?;
        let session = found.trash_session().ok_or(CoreError::InvalidArguments {
            id: "trash".into(),
            message: "tab is not showing Trash".into(),
        })?;
        Ok(session.wait_ready(timeout))
    }

    pub fn set_trash_cursor(
        &mut self,
        pane: PaneSide,
        tab: TabId,
        key: Option<String>,
    ) -> Result<()> {
        let found = self.find_trash_tab(pane, tab, "set_trash_cursor")?;
        if let Some(session) = found.trash_session() {
            session.set_cursor(key);
        }
        Ok(())
    }

    pub fn toggle_trash_select(&mut self, pane: PaneSide, tab: TabId, key: String) -> Result<()> {
        let found = self.find_trash_tab(pane, tab, "toggle_trash_select")?;
        if let Some(session) = found.trash_session() {
            session.toggle_select(key);
        }
        Ok(())
    }

    pub fn select_all_trash(&mut self, pane: PaneSide, tab: TabId) -> Result<()> {
        let found = self.find_trash_tab(pane, tab, "select_all_trash")?;
        if let Some(session) = found.trash_session() {
            session.select_all();
        }
        Ok(())
    }

    pub fn clear_trash_selection(&mut self, pane: PaneSide, tab: TabId) -> Result<()> {
        let found = self.find_trash_tab(pane, tab, "clear_trash_selection")?;
        if let Some(session) = found.trash_session() {
            session.clear_selection();
        }
        Ok(())
    }

    pub fn set_trash_filter(&mut self, pane: PaneSide, tab: TabId, filter: String) -> Result<()> {
        let found = self.find_trash_tab(pane, tab, "set_trash_filter")?;
        if let Some(session) = found.trash_session() {
            session.set_filter(filter);
        }
        Ok(())
    }

    pub fn set_trash_sort(&mut self, pane: PaneSide, tab: TabId, sort: TrashSort) -> Result<()> {
        let found = self.find_trash_tab(pane, tab, "set_trash_sort")?;
        if let Some(session) = found.trash_session() {
            session.set_sort(sort);
        }
        Ok(())
    }

    /// Open the OS trash in the system file manager via [`SystemOpener`].
    pub fn open_os_trash(&self) -> Result<()> {
        let target = quickthorn_platform::trash::os_trash_open_target().ok_or_else(|| {
            CoreError::TrashUnsupported {
                reason: "opening the OS trash in a system file manager is not supported on this platform"
                    .to_owned(),
            }
        })?;
        match target {
            OsTrashOpenTarget::Path(path) => self.system_opener.open(&path),
            OsTrashOpenTarget::Url(url) => self.system_opener.open_url(&url),
        }
        .map_err(|err| CoreError::SystemOpenLaunch {
            reason: err.to_string(),
        })
    }

    /// Capture the active Trash tab's `(pane, tab, inventory_generation, selection_revision)`
    /// for route-dispatched chords (`Shift+Delete`, `F6`).
    pub(crate) fn active_trash_capture(&self) -> Option<TrashCapture> {
        let side = self.active_side;
        let tab = self.column(side).active();
        tab.trash_session()
            .map(|session| session.capture(side, tab.id()))
    }

    /// Submit a queued `TrashRestore` job returning chosen items to their
    /// original paths without overwriting.
    pub fn trash_restore_job(&mut self, args: TrashRestoreArgs) -> Result<JobId> {
        let policy = to_ops_trash_restore_conflict_policy("trash.restore", args.conflict_policy)?;
        let chosen = self.resolve_trash_chosen(&args.capture)?;
        if chosen.all_missing_original_path {
            return Err(CoreError::InvalidArguments {
                id: "trash.restore".into(),
                message:
                    "selected trash item has no recorded original location; use trash.restore_to to restore into a folder"
                        .into(),
            });
        }
        let spec = JobSpec::new(
            JobRequest::TrashRestore {
                items: chosen.items,
                destination: TrashRestoreDestination::OriginalPath,
            },
            policy,
        );
        self.submit_trash_engine_job(spec)
    }

    /// Submit a queued `TrashRestore` job placing chosen items into a local
    /// destination folder (defaulting to the opposite pane's File route).
    pub fn trash_restore_to_job(&mut self, args: TrashRestoreToArgs) -> Result<JobId> {
        let policy =
            to_ops_trash_restore_conflict_policy("trash.restore_to", args.conflict_policy)?;
        let chosen = self.resolve_trash_chosen(&args.capture)?;
        let destination = match args.destination {
            Some(raw) => VPath::parse(raw.as_str()).map_err(|err| CoreError::InvalidArguments {
                id: "trash.restore_to".into(),
                message: format!("invalid destination path `{}`: {err}", raw.as_str()),
            })?,
            None => {
                let other_side = args.capture.pane.other();
                let other_tab = self.column(other_side).active();
                match other_tab.file() {
                    Ok(file) => file.path().clone(),
                    Err(_) => {
                        return Err(CoreError::DestinationNotLocal {
                            target: format!("{} pane", side_label(other_side)),
                        });
                    }
                }
            }
        };

        // Destination must resolve to a local OS path; refuse remote/archive
        // destinations before queueing anything.
        match self.vfs_provider().to_os_path(&destination) {
            Ok(_) => {}
            Err(VfsError::Unsupported { .. }) => {
                return Err(CoreError::DestinationNotLocal {
                    target: destination.display(),
                });
            }
            Err(err) => return Err(CoreError::Vfs(err)),
        }

        let spec = JobSpec::new(
            JobRequest::TrashRestore {
                items: chosen.items,
                destination: TrashRestoreDestination::Folder(destination),
            },
            policy,
        );
        self.submit_trash_engine_job(spec)
    }

    /// Submit a queued `TrashPurge` job for chosen items after mandatory
    /// confirmation (cannot be disabled by any safety setting).
    pub fn trash_purge_job(&mut self, args: TrashPurgeArgs) -> Result<JobId> {
        let chosen = self.resolve_trash_chosen(&args.capture)?;
        if !args.confirmed {
            return Err(CoreError::ConfirmationRequired {
                target: format_trash_confirmation_target(&chosen.display_names),
                subject: ConfirmationSubject::TrashPurge,
            });
        }
        let spec = JobSpec::new(
            JobRequest::TrashPurge {
                items: chosen.items,
            },
            ConflictPolicy::Fail,
        );
        self.submit_trash_engine_job(spec)
    }

    /// Submit a queued `TrashPurge` job for every item in the confirmed
    /// inventory generation, refusing truncated inventories and unconfirmed calls.
    pub fn trash_empty_job(&mut self, args: TrashEmptyArgs) -> Result<JobId> {
        let session = self.trash_session_for_capture(&args.capture)?;
        let chosen =
            session.resolve_all_for_empty(args.capture.pane, args.capture.tab, &args.capture)?;
        if !args.confirmed {
            return Err(CoreError::ConfirmationRequired {
                target: format_trash_confirmation_target(&chosen.display_names),
                subject: ConfirmationSubject::TrashEmpty {
                    count: chosen.items.len() as u64,
                },
            });
        }
        let spec = JobSpec::new(
            JobRequest::TrashPurge {
                items: chosen.items,
            },
            ConflictPolicy::Fail,
        );
        self.submit_trash_engine_job(spec)
    }

    fn submit_trash_engine_job(&self, spec: JobSpec) -> Result<JobId> {
        let engine = self.engine.as_ref().ok_or(CoreError::NoEngine)?;
        engine.submit(spec).map_err(crate::dispatch::from_ops)
    }

    fn find_trash_tab(&self, pane: PaneSide, tab_id: TabId, cmd_id: &str) -> Result<&Tab> {
        let found = self
            .column(pane)
            .tabs()
            .iter()
            .find(|t| t.id() == tab_id)
            .ok_or_else(|| {
                if self.find_tab(tab_id).is_some() {
                    CoreError::InvalidArguments {
                        id: cmd_id.into(),
                        message: format!(
                            "tab {} is not in the {} pane",
                            tab_id.get(),
                            side_label(pane)
                        ),
                    }
                } else {
                    CoreError::UnknownTab(tab_id.get())
                }
            })?;
        if !found.is_trash() {
            return Err(CoreError::InvalidArguments {
                id: cmd_id.into(),
                message: "tab is not showing Trash".into(),
            });
        }
        Ok(found)
    }

    fn trash_session_for_capture(&self, capture: &TrashCapture) -> Result<&TrashSession> {
        let Some(tab) = self
            .column(capture.pane)
            .tabs()
            .iter()
            .find(|t| t.id() == capture.tab)
        else {
            return Err(CoreError::StaleInventory);
        };
        tab.trash_session().ok_or(CoreError::StaleInventory)
    }

    fn resolve_trash_chosen(
        &self,
        capture: &TrashCapture,
    ) -> Result<crate::trash_session::CapturedTrashSelection> {
        let session = self.trash_session_for_capture(capture)?;
        session.resolve_chosen(capture.pane, capture.tab, capture)
    }
}
