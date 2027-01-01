//! Workspace session restore, capture, dirty tracking, and debounce flush.
//!
//! Builds on [`crate::SessionStore`]: open rebuilds panes/tabs from a
//! snapshot (per-tab fallback to a safe local root), capture records v1
//! fields from live state, and an attached store is written on explicit
//! flush / close with a ~400 ms debounce while dirty.
//!
//! The saved cursor and selection are **basenames scoped to one directory**
//! (ADR-0054), so a tab that fell back drops them instead of resolving them
//! against the listing it did open — see the guard in `open_restored_tab`.

#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_vfs::{MountTable, MountedProvider, ProviderKind, VPath, VfsName};

use crate::clock::{Clock, SystemClock};
use crate::command::PaneSide;
use crate::error::{CoreError, Result};
use crate::session::ListingUpdated;
use crate::session_store::{PaneSession, Session, SessionError, SessionStore, TabSession};

use super::pane::PaneColumn;
use super::tab::{Tab, TabId};
use super::{
    open_resolved_session, open_session, AutoReconnectOptions, AutoReconnectReport, EventBus,
    TaggedEvent, Workspace, WorkspaceEvent,
};

/// Debounce window before a dirty session is written (~400 ms per design).
pub const SESSION_DEBOUNCE: Duration = Duration::from_millis(400);

/// Larger live selections remain usable but are not restored after restart.
pub(super) const MAX_PERSISTED_SELECTED_NAMES: usize = 1000;

struct SessionCapture {
    snapshot: Session,
    names: Vec<(PaneSide, usize, crate::session::ListingNameCapture)>,
    #[cfg(test)]
    count: Arc<AtomicU64>,
}

impl SessionCapture {
    fn materialize(mut self) -> Session {
        #[cfg(test)]
        self.count.fetch_add(1, Ordering::SeqCst);
        for (side, index, capture) in self.names {
            let pane = match side {
                PaneSide::Left => &mut self.snapshot.left,
                PaneSide::Right => &mut self.snapshot.right,
            };
            let tab = &mut pane.tabs[index];
            let mut names = capture.names().into_iter();
            tab.cursor_name = names.next().flatten();
            tab.selected_names = names.flatten().collect();
            tab.selected_names.sort();
        }
        self.snapshot
    }
}

#[derive(Default)]
struct PendingWrite {
    pending: Option<SessionCapture>,
    generation: u64,
    running: bool,
    dirty: bool,
}

/// One saved remote tab that could not be restored through its provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTabRestoreFailure {
    /// Pane containing the saved tab.
    pub pane: PaneSide,
    /// Zero-based tab index within the pane.
    pub tab_index: usize,
    /// Saved virtual path that was refused or could not be opened.
    pub saved_path: String,
    /// Secret-free reason suitable for a startup diagnostic.
    pub reason: String,
}

/// Non-fatal connection and remote-tab issues from staged workspace restore.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceRestoreReport {
    /// Saved connections attempted before tabs were restored.
    pub auto_reconnect: AutoReconnectReport,
    /// Remote tabs that fell back to the caller's safe local root.
    pub tab_failures: Vec<SessionTabRestoreFailure>,
}

impl WorkspaceRestoreReport {
    /// Render one compact diagnostic per failure, in reconnect-then-pane
    /// order. The count is bounded by saved connections plus saved tabs.
    #[must_use]
    pub fn failure_messages(&self) -> Vec<String> {
        let mut messages =
            Vec::with_capacity(self.auto_reconnect.failures.len() + self.tab_failures.len());
        messages.extend(
            self.auto_reconnect
                .failures
                .iter()
                .map(|(nickname, reason)| {
                    if nickname == "<store>" {
                        format!("Saved connections could not be loaded: {reason}")
                    } else if reason.starts_with("no credential found for SFTP account `") {
                        format!("Saved connection \"{nickname}\" needs credentials to reconnect.")
                    } else {
                        format!("Saved connection \"{nickname}\" could not reconnect: {reason}")
                    }
                }),
        );
        messages.extend(self.tab_failures.iter().map(|failure| {
            format!(
                "remote session restore failed pane={} tab={} path={}: {}",
                super::side_label(failure.pane),
                failure.tab_index,
                failure.saved_path,
                failure.reason
            )
        }));
        messages
    }
}

/// Shared writer state so a debounce thread can save without `&mut Workspace`.
pub(super) struct SessionWriter {
    store: SessionStore,
    state: Mutex<PendingWrite>,
    wake: Condvar,
    write: Mutex<()>,
    #[cfg(test)]
    worker_starts: AtomicU64,
}

impl SessionWriter {
    fn new(store: SessionStore) -> Self {
        Self {
            store,
            state: Mutex::new(PendingWrite::default()),
            wake: Condvar::new(),
            write: Mutex::new(()),
            #[cfg(test)]
            worker_starts: AtomicU64::new(0),
        }
    }

    fn save_now(&self, session: &Session) -> std::result::Result<(), SessionError> {
        let _guard = self
            .write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Cancel any in-flight debounce so it cannot overwrite this write
        // with a stale pending snapshot.
        let generation = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.generation = state.generation.wrapping_add(1);
            state.pending = None;
            state.dirty = true;
            state.generation
        };
        self.wake.notify_one();
        self.store.save(session)?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.generation == generation {
            state.dirty = false;
        }
        Ok(())
    }

    fn is_dirty(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dirty
    }

    fn schedule_debounced(self: &Arc<Self>, capture: SessionCapture) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.pending = Some(capture);
        state.dirty = true;
        state.generation = state.generation.wrapping_add(1);
        self.wake.notify_one();
        if state.running {
            return;
        }
        state.running = true;
        #[cfg(test)]
        self.worker_starts.fetch_add(1, Ordering::SeqCst);
        drop(state);
        let writer = Arc::clone(self);
        thread::spawn(move || writer.run());
    }

    fn run(&self) {
        loop {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.pending.is_none() {
                state.running = false;
                return;
            }
            let mut generation = state.generation;
            let mut deadline = Instant::now() + SESSION_DEBOUNCE;
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                let (next, _) = self
                    .wake
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state = next;
                if state.generation != generation {
                    generation = state.generation;
                    deadline = Instant::now() + SESSION_DEBOUNCE;
                }
            }
            let pending = state.pending.take();
            drop(state);
            let _guard = self
                .write
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .generation
                != generation
            {
                continue;
            }
            if let Some(capture) = pending {
                if self.store.save(&capture.materialize()).is_ok() {
                    let mut state = self
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if state.generation == generation {
                        state.dirty = false;
                    }
                }
            }
        }
    }
}

impl Workspace {
    /// Inject the session store (`Query::Session` / `Command::SessionFlush`
    /// will use this later) — same injection pattern as
    /// [`Self::set_settings_store`].
    pub fn set_session_store(&mut self, store: SessionStore) {
        self.session_writer = Some(Arc::new(SessionWriter::new(store)));
        self.session_dirty = false;
    }

    /// The workspace's session store, if one was injected.
    pub fn session_store(&self) -> Option<&SessionStore> {
        self.session_writer.as_ref().map(|w| &w.store)
    }

    /// Reason the session file failed to load at open, if any. Missing file
    /// is not an error; corrupt / unsupported version soft-fails to defaults
    /// and records the reason here (settings soft-fail pattern).
    pub fn session_load_error(&self) -> Option<&str> {
        self.session_load_error.as_deref()
    }

    /// Open a workspace from `store`, falling back per-tab to `safe_root`
    /// when a snapshot path cannot be opened (or cannot be parsed). A
    /// corrupt store yields defaults plus [`Self::session_load_error`]; open
    /// itself still succeeds when `safe_root` opens.
    ///
    /// A tab that falls back keeps its saved history, sort and hidden-entry
    /// visibility but **not** its saved cursor or selection: those are
    /// basenames for a directory it is not showing.
    ///
    /// # Errors
    /// Whatever opening `safe_root` (or a reachable snapshot path when no
    /// fallback is needed for the first tab of a column) returns.
    pub fn open_from_session(
        mounts: MountTable,
        store: SessionStore,
        safe_root: VPath,
    ) -> Result<Self> {
        Self::open_from_session_with_clock(mounts, store, safe_root, Arc::new(SystemClock))
    }

    /// Like [`Self::open_from_session`], with an injectable [`DriveCache`].
    pub fn open_from_session_with_drives(
        mounts: MountTable,
        store: SessionStore,
        safe_root: VPath,
        drives: quickthorn_platform::drives::DriveCache,
    ) -> Result<Self> {
        Self::open_from_session_with_clock_and_drives(
            mounts,
            store,
            safe_root,
            Arc::new(SystemClock),
            drives,
        )
    }

    /// Like [`Self::open_from_session`], with an explicit [`Clock`].
    pub fn open_from_session_with_clock(
        mounts: MountTable,
        store: SessionStore,
        safe_root: VPath,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        Self::open_from_session_with_clock_and_drives(
            mounts,
            store,
            safe_root,
            clock,
            quickthorn_platform::drives::DriveCache::native(),
        )
    }

    /// Like [`Self::open_from_session_with_clock`], with an injectable
    /// [`DriveCache`] (CLI `--drives-fixture` / tests).
    pub fn open_from_session_with_clock_and_drives(
        mounts: MountTable,
        store: SessionStore,
        safe_root: VPath,
        clock: Arc<dyn Clock>,
        drives: quickthorn_platform::drives::DriveCache,
    ) -> Result<Self> {
        let (snapshot, load_error) = match store.load() {
            Ok(session) => (session, None),
            // Corrupt / unsupported store: seed both panes at `safe_root`
            // (not `Session::default`'s `/`), matching missing-file product
            // paths that open on the launch root.
            Err(err) => (session_at_path(&safe_root), Some(err.to_string())),
        };

        let mounts = MountedProvider::new(mounts);
        let bus = super::events::EventBus::new();
        let mut next_tab_id = 0u64;

        // No drive snapshot exists yet at this point in construction, the
        // same reasoning as `Workspace::new_with_clock_drives_and_settings`'s
        // initial two tabs — this reads back empty today. Reading the cache
        // here rather than hardcoding `&[]` means this stays correct if a
        // caller ever pre-warms `drives` before construction.
        let initial_locations = drives.read_cached().map_or_else(Vec::new, |snapshot| {
            crate::locations::locations_from_snapshot(&snapshot)
        });

        let mut git_revisions = super::git_revision::GitRevisionMounts::default();
        let (left, right, _) = restore_panes(
            &mounts,
            &mut git_revisions,
            &bus,
            &clock,
            &std::collections::HashMap::new(),
            &initial_locations,
            &safe_root,
            &snapshot,
            &mut next_tab_id,
        )?;

        let (share_browse_tx, share_browse_rx) = std::sync::mpsc::channel();
        let project_places = super::project_places_runtime::Runtime::new(
            mounts.share(),
            Arc::clone(&clock),
            bus.global_sender(),
        );
        let store_path = store.path().to_owned();
        let mut ws = Self {
            enrichment: super::enrichment::Enrichment::new(bus.global_sender()),
            git_changes: super::git_changes::GitChanges::new(bus.global_sender(), false, false),
            svn_changes: super::svn_changes::SvnChanges::default(),
            environment: Arc::new(crate::SystemEnvLookup),
            known_folders: Arc::new(crate::OsKnownFolders),
            local_calendar: Arc::new(crate::SystemLocalCalendar::default()),
            dropped_favorite: None,
            dropped_inspection: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            transfer: super::transfer::TransferState::default(),
            file_tools: super::file_tools::FileTools::default(),
            left,
            right,
            active_side: snapshot.active_side,
            hotlist: super::hotlist::Hotlist::new(),
            favorite_state: super::hotlist::FavoriteState::default(),
            favorite_health: super::favorite_health::Runtime::default(),
            import_previews: super::favorites_import::ImportPreviews::default(),
            folder_state: Arc::new(super::folders::FolderState::default()),
            folder_work: super::folder_navigation::FolderWork::default(),
            place_receipt: None,
            hotlist_store: None,
            file_color_store: None,
            file_colors: Default::default(),
            suggestions: super::suggestions::empty_suggestions_state(),
            visit_origin_override: std::sync::Mutex::new(None),
            saved_search_store: None,
            recent_record_error: None,
            mounts,
            archive_passwords: Arc::default(),
            archive_password_retention: Default::default(),
            folder_tree: None,
            folder_tree_layout: super::FolderTreeLayout::Off,
            folder_tree_focus: None,
            bus,
            engine: None,
            managed: super::managed::ManagedWorkspace::default(),
            next_tab_id,
            size_jobs: std::collections::HashMap::new(),
            usage: std::collections::HashMap::new(),
            usage_listings: std::collections::HashMap::new(),
            #[cfg(test)]
            usage_lookup_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            clock,
            project_places,
            drives,
            remote_locations: std::collections::HashMap::new(),
            remote_route_identities: std::collections::HashMap::new(),
            credentials: Arc::new(quickthorn_platform::credentials::OsKeychain),
            sftp_connector: Arc::new(super::connection_attempts::StubSftpConnector::production()),
            discovery: Arc::new(quickthorn_platform::discovery::LanDiscoveryProbe::new()),
            smb_network: Arc::new(quickthorn_platform::smb_network::OsSmbNetwork::new()),
            share_browses: Default::default(),
            share_browse_pending: Default::default(),
            share_browse_tx,
            share_browse_rx,
            share_browse_outstanding: 0,
            connection_attempts: super::connection_attempts::ConnectionAttempts::new(),
            next_routed_attempt: super::connection_attempts::ROUTED_ATTEMPT_BASE,
            pending_auto_reconnect: super::connections::PendingAutoReconnect::default(),
            reported_opens: Vec::new(),
            pending_open_outcomes: Vec::new(),
            discovered_locations: super::locations::DiscoveryState::default(),
            continuous_discovery: None,
            connection_store: None,
            settings_store: None,
            user_keymap_store: None,
            folder_picker_bindings: quickthorn_api::FolderPickerBindings::default(),
            keymap_variant: crate::KeymapVariant::Base,
            session_writer: Some(Arc::new(SessionWriter::new(store))),
            session_dirty: false,
            #[cfg(test)]
            session_capture_count: Arc::new(AtomicU64::new(0)),
            session_load_error: load_error,
            find_session: None,
            find_time: super::find::FindTime::system(),
            find_index: super::find_index::FindIndex::default(),
            viewer_session: None,
            viewer_offset: 0,
            diff: None,
            retired_diff: None,
            git_diff_restart: None,
            quick_git: Default::default(),
            git_history: Default::default(),
            git_blame: Default::default(),
            git_revisions,
            git_staging: Default::default(),
            git_worktrees: Default::default(),
            last_compare_notice: None,
            sync: None,
            sync_session_id: 0,
            diff_session_id: 0,
            quick_view_enabled: snapshot.quick_view_enabled,
            quick_view_session: None,
            quick_view_refusal: None,
            quick_view_folder: None,
            editor_launcher: super::edit::default_editor_launcher(),
            edit_sessions: super::edit_session::EditSessionManager::new(),
            pending_create_edits: std::collections::VecDeque::new(),
            pending_create_edits_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            last_create_editor_notice: None,
            next_editor_notice_seq: 1,
            terminal_launcher: super::terminal::default_terminal_launcher(),
            cmdline: super::cmdline::workspace::CmdlineRuns::new(None),
            system_opener: super::open_system::default_system_opener(),
            executable_launcher: super::activate::default_executable_launcher(),
            pending_executable_launch: None,
            system_properties: super::file_properties::default_system_properties(),
            shell_menu: super::shell_menu::default_shell_menu(),
            process_runner: super::vcs_quick_actions::default_process_runner(),
            vcs_client_probe: super::vcs_quick_actions::default_vcs_client_probe(),
            vcs_ancestry_cache: super::vcs_quick_actions::VcsAncestryCache::default(),
            multi_rename: Default::default(),
            last_multi_rename_apply_job: None,
            operation_captures: Vec::new(),
            preparing_bulk_watch_targets: Vec::new(),
            watchless_rescan_cursor: 0,
            bulk_watched_rescan_cursor: 0,
            trash_override: None,
            trash_refresh_cursor: 0,
            previous_selections: std::collections::HashMap::new(),
            pending_cursor_continuity: std::collections::HashMap::new(),
            closed_tabs: std::collections::VecDeque::new(),
            pending_cut: None,
            refused_delete: None,
            next_cut_offer: 0,
            last_reconciliations: Default::default(),
            recovery_generation: 0,
            restore_tab_failures: Vec::new(),
            live_retry_notice: std::collections::HashMap::new(),
        };
        ws.init_edit_sessions_from_store_parent(&store_path);
        ws.apply_pending_session_rebinds();
        ws.note_project_places(PaneSide::Left);
        ws.note_project_places(PaneSide::Right);
        Ok(ws)
    }

    /// Schedule silent auto-reconnect for saved remotes, then replace this
    /// workspace's panes from a session snapshot WITHOUT waiting for any
    /// scheduled attempt to settle. Configuration stores and providers must
    /// be attached before this method is called.
    ///
    /// workspace-session spec, "Local and catalogue tabs SHALL become usable
    /// without waiting for remote connection attempts" / "A slow remote does
    /// not hold local restore": `auto_reconnect` is admitted on the bounded
    /// attempt coordinator via [`Workspace::begin_auto_reconnect`] and this
    /// method returns as soon as local panes are restored — it never awaits
    /// a saved remote connect. A remote tab whose mount is not registered
    /// yet (the ordinary case right after this returns, since its attempt is
    /// still in flight) restores Unavailable, same as a genuinely
    /// unreachable one; when the matching attempt later completes, the
    /// coordinator's own reconnect-apply
    /// ([`super::open_system::reconnect_unavailable_tabs_for`], run from
    /// `apply_attempt_completion`) reopens it live.
    ///
    /// The returned report's `auto_reconnect` field is a best-effort
    /// snapshot taken via [`Workspace::poll_auto_reconnect`] right before
    /// this returns — almost always empty for a network attempt still in
    /// flight. It is not a stub: an entry that failed at admission time
    /// (unknown nickname, store I/O error) IS in it already, and every
    /// nickname's SETTLED outcome remains readable afterward through
    /// [`Workspace::poll_auto_reconnect`] — the retained core fact a later
    /// wire-level snapshot/startup summary reads from, never re-derived.
    ///
    /// Remote restore failures are non-fatal: the affected tab opens at
    /// `safe_root`, drops its saved cursor/selection, and is included in the
    /// returned report. Paths under `/remote/sftp` are never allowed to fall
    /// through to a local provider.
    ///
    /// When the session file is absent, this attaches the store and preserves
    /// the workspace's existing panes. Startup callers must therefore create
    /// those panes at `safe_root` first; preserving them also keeps configured
    /// defaults already applied during initial construction.
    ///
    /// # Errors
    /// Whatever opening `safe_root` returns.
    pub fn restore_session_with_auto_reconnect(
        &mut self,
        store: SessionStore,
        safe_root: VPath,
        auto_reconnect: Option<&AutoReconnectOptions>,
    ) -> Result<WorkspaceRestoreReport> {
        self.init_edit_sessions_from_store_parent(store.path());
        if let Some(options) = auto_reconnect {
            self.begin_auto_reconnect(options);
        }
        let auto_reconnect = self.poll_auto_reconnect();
        // KF3 (coordinator refutation): bump/publish only when the retained
        // restore facts this call is about to set actually differ from what
        // they already were — never unconditionally at either exit below.
        // `bump_recovery_generation`'s own doc comment says "never a read",
        // and this is the write-side equivalent: a clean restore that
        // changes nothing `Query::RestoreSnapshot` would answer must not
        // publish (the same "publish only when it applies a completion"
        // discipline `connection_attempt_wire.rs` documents) — the exact
        // read→event→read spin that rule exists to forbid.
        let restore_facts_before = (
            self.session_load_error.clone(),
            self.restore_tab_failures.clone(),
        );
        if !store.path().is_file() {
            self.set_session_store(store);
            self.session_load_error = None;
            self.restore_tab_failures = Vec::new();
            if (
                self.session_load_error.clone(),
                self.restore_tab_failures.clone(),
            ) != restore_facts_before
            {
                self.bump_recovery_generation();
                self.publish_recovery_changed();
            }
            self.note_project_places(PaneSide::Left);
            self.note_project_places(PaneSide::Right);
            return Ok(WorkspaceRestoreReport {
                auto_reconnect,
                tab_failures: Vec::new(),
            });
        }
        let (snapshot, load_error) = match store.load() {
            Ok(session) => (session, None),
            Err(err) => (session_at_path(&safe_root), Some(err.to_string())),
        };
        let drive_locations = self.cached_drive_locations();
        let (left, right, tab_failures) = restore_panes(
            &self.mounts,
            &mut self.git_revisions,
            &self.bus,
            &self.clock,
            &self.remote_locations,
            &drive_locations,
            &safe_root,
            &snapshot,
            &mut self.next_tab_id,
        )?;

        self.left = left;
        self.right = right;
        self.prune_unused_git_revisions();
        self.active_side = snapshot.active_side;
        self.quick_view_enabled = snapshot.quick_view_enabled;
        self.quick_view_session = None;
        self.quick_view_folder = None;
        self.size_jobs.clear();
        self.session_writer = Some(Arc::new(SessionWriter::new(store)));
        self.session_dirty = false;
        self.session_load_error = load_error;
        self.apply_pending_session_rebinds();
        self.note_project_places(PaneSide::Left);
        self.note_project_places(PaneSide::Right);
        // Task 4.1: retain this restore's tab failures for the wire
        // (`Query::RestoreSnapshot`) — `restore_panes` returns them once and
        // this is otherwise the only place that ever sees them.
        self.restore_tab_failures = tab_failures.clone();
        if (
            self.session_load_error.clone(),
            self.restore_tab_failures.clone(),
        ) != restore_facts_before
        {
            self.bump_recovery_generation();
            self.publish_recovery_changed();
        }

        Ok(WorkspaceRestoreReport {
            auto_reconnect,
            tab_failures,
        })
    }

    /// Saved remote tabs that could not restore, from the most recent
    /// [`Self::restore_session_with_auto_reconnect`] call — the wire's
    /// `RestoreSnapshotResult::tab_failures` (task 4.1).
    pub(crate) fn restore_tab_failures(&self) -> &[SessionTabRestoreFailure] {
        &self.restore_tab_failures
    }

    /// What startup restore has reported so far. Reconnect attempts settle in
    /// the background, so a later call can hold failures an earlier one did not.
    pub fn restore_report(&mut self) -> WorkspaceRestoreReport {
        WorkspaceRestoreReport {
            auto_reconnect: self.poll_auto_reconnect(),
            tab_failures: self.restore_tab_failures.clone(),
        }
    }

    /// Capture the current workspace as a v1 [`Session`] snapshot (paths as
    /// VPath display strings; cursor/selection as basenames). Applies any
    /// pending basename rebinds for tabs whose listings are already complete.
    ///
    /// Also the answer path for [`quickthorn_api::Query::Session`] (via
    /// `handle_query`), so wire consumers see rebound cursor/selection after
    /// listings settle without a separate rebind helper.
    pub fn session_snapshot(&mut self) -> Session {
        self.apply_pending_session_rebinds();
        self.capture_session()
    }

    /// Write the current session to the attached store immediately.
    ///
    /// # Errors
    /// [`SessionError`] from the store save, or a typed refusal when no
    /// store is attached (mirrors settings: callers that flush without a
    /// store get a clear error rather than a silent Ok).
    pub fn flush_session(&mut self) -> std::result::Result<(), SessionError> {
        let writer = self
            .session_writer
            .as_ref()
            .ok_or_else(|| SessionError::Io {
                path: "<session store>".to_owned(),
                reason: "no session store configured".to_owned(),
            })?;
        let writer = Arc::clone(writer);
        self.apply_pending_session_rebinds();
        let snapshot = self.capture_session();
        writer.save_now(&snapshot)?;
        self.session_dirty = false;
        Ok(())
    }

    /// Apply pending cursor/selection basename rebinds for every tab whose
    /// listing has completed. Safe to call repeatedly; incomplete tabs are
    /// left pending. A tab that fell back to the safe local root has nothing
    /// pending to apply — restore never recorded one (`Tab::set_pending_rebind`).
    pub fn apply_pending_session_rebinds(&mut self) {
        for side in [PaneSide::Left, PaneSide::Right] {
            let count = self.column(side).tabs().len();
            for index in 0..count {
                if let Some(tab) = self.column_mut(side).tab_mut(index) {
                    tab.try_rebind_pending();
                }
            }
        }
        // A restored quick-view arms its preview session here: the restored
        // cursor is only a pending basename until the rebind above lands,
        // and arming earlier would preview the wrong (or no) file.
        if self.quick_view_enabled && self.quick_view_session.is_none() {
            self.sync_quick_view();
        }
    }

    /// `Query::ListWindow`'s settle-time hook for the two deferrals this
    /// task resolves (remote-recovery spec, "Permission failure" /
    /// "Connection drops after listing"): when `tab`'s live listing has
    /// settled [`crate::EnumerationPhase::Failed`], convert it into
    /// Unavailable, classified from the real failure via
    /// [`classify_unavailable_cause`], retaining up to
    /// [`quickthorn_api::MAX_ROW_WINDOW_LEN`] already-loaded rows as bounded
    /// stale context.
    ///
    /// `open_session`/`open_sftp_session` never preflight a network target
    /// (see `Workspace::navigate_tab`'s doc comment: "Network targets
    /// intentionally skip that synchronous check"), so a missing/denied
    /// folder on a reachable endpoint never returns a synchronous `Err` at
    /// navigate time — the background listing failing is the ONLY place
    /// this ever surfaces, which is why this lives on the poll every panel
    /// already makes (`query_list_window`) rather than on navigation.
    ///
    /// A no-op for a local tab, a Catalogue/already-Unavailable tab, a
    /// remote tab with no typed identity (a bare legacy path — never
    /// guessed, same as restore's own rule), or a live remote tab whose
    /// listing has not failed.
    pub(super) fn settle_failed_remote_listing(&mut self, tab: TabId) {
        let Some(found) = self.find_tab_mut(tab) else {
            return;
        };
        let Ok(file) = found.file() else {
            return;
        };
        if file.session().enumeration_phase() != crate::EnumerationPhase::Failed {
            return;
        }
        let Some(err) = file.session().first_error() else {
            return;
        };
        let cause = classify_unavailable_cause(&err);
        let cached = file
            .session()
            .query_window(0, quickthorn_api::MAX_ROW_WINDOW_LEN)
            .rows;
        let total = cached.len() as u64;
        let before = found.route_generation();
        if found.fail_live_remote_to_unavailable(cause, cached) {
            let generation = found.route_generation();
            self.size_jobs.remove(&tab);
            self.previous_selections.remove(&tab);
            self.mark_session_dirty();
            // Group-3 review fix 1: this conversion just dropped the tab's
            // `ListingSession` (with it, the only pump that could otherwise
            // ever emit for this tab), so the transition itself must
            // publish — see `publish_unavailable_invalidation`'s doc
            // comment.
            self.publish_unavailable_invalidation(tab, generation, total);
            // Task 4.1: the Unavailable-tab set `Query::RecoverySnapshot`
            // pages over just changed.
            self.bump_recovery_generation();
            self.publish_recovery_changed();
            // favorite-places: a remote place arrival still settling reports
            // this failure and keeps its preset here.
            self.place_listing_failed(tab, before, Some(err));
        }
    }

    /// `Query::ListWindow`'s other settle-time hook (task 3.4, deferred by
    /// task 3.1): a live remote tab that already has loaded rows can never
    /// itself observe `EnumerationPhase::Failed` — a per-entry stream error
    /// after the first batch lands goes into `shared.errors`, never fails
    /// the enumeration (`session.rs::enumerate_worker`) — so
    /// [`Self::settle_failed_remote_listing`] can never catch "had rows,
    /// then lost the provider". The retry handle's own exhausted-or-Stopped
    /// outcome is the authoritative signal instead
    /// ([`quickthorn_vfs::VfsProvider::lost_provider_signal`], task 3.3/3.4):
    /// when it is set for this tab's mount, convert to Unavailable with a
    /// transport cause, retaining the rows already loaded as bounded stale
    /// context (remote-recovery spec, "Connection drops after listing").
    ///
    /// A pure state read: `lost_provider_signal` never dials the network
    /// (KF4, `workspace-network-connections` — provider I/O must never run
    /// under the workspace lock this method is already called under).
    ///
    /// A no-op for a local tab, a Catalogue/already-Unavailable tab, a
    /// remote tab with no typed identity, or a live remote tab whose
    /// provider has not reported a lost session.
    pub(super) fn settle_lost_provider_tab(&mut self, tab: TabId) {
        let Some(found) = self.find_tab_mut(tab) else {
            return;
        };
        let Some(path) = found.live_remote_path().cloned() else {
            return;
        };
        if !self.vfs_provider().lost_provider_signal(&path) {
            // favorite-places: a recovery retry whose listing completed with
            // no provider loss reported has arrived; its preset is done.
            if let Some(file) = self.find_tab_mut(tab).and_then(|tab| tab.file_mut().ok()) {
                if file.session().enumeration_phase() == crate::EnumerationPhase::Complete {
                    file.end_recovery_arrival();
                }
            }
            return;
        }
        let Some(found) = self.find_tab_mut(tab) else {
            return;
        };
        let Ok(file) = found.file() else {
            return;
        };
        let cached = file
            .session()
            .query_window(0, quickthorn_api::MAX_ROW_WINDOW_LEN)
            .rows;
        let total = cached.len() as u64;
        let before = found.route_generation();
        // A listing the user cancelled stays cancelled, whatever the endpoint
        // does afterwards.
        let cancelled = file.session().enumeration_phase() == crate::EnumerationPhase::Cancelled;
        if found.fail_live_remote_to_unavailable(
            quickthorn_api::UnavailableCause::UnreachableHost,
            cached,
        ) {
            let generation = found.route_generation();
            self.size_jobs.remove(&tab);
            self.previous_selections.remove(&tab);
            self.mark_session_dirty();
            // Group-3 review fix 1 (the Important finding this round exists
            // for): a lost provider is the ONE conversion path with no
            // upstream event at all — the tab's own session is quiescent,
            // so nothing else would ever wake an observer. Publish here or
            // a pane never labels itself unavailable until unrelated
            // interaction happens to re-issue `ListWindow` for this exact
            // tab.
            self.publish_unavailable_invalidation(tab, generation, total);
            // Task 4.1: the Unavailable-tab set `Query::RecoverySnapshot`
            // pages over just changed.
            self.bump_recovery_generation();
            self.publish_recovery_changed();
            // favorite-places: a remote place arrival still settling reports
            // the lost connection and keeps its preset here.
            self.place_listing_failed(
                tab,
                before,
                (!cancelled).then(|| {
                    CoreError::Vfs(quickthorn_vfs::VfsError::Io {
                        message: "the remote connection was lost (disconnected)".into(),
                    })
                }),
            );
        }
    }

    /// Observe provider recovery for a live remote tab without reading its window.
    ///
    /// This reads provider state in memory and publishes changes through the
    /// existing listing and recovery events. Frontends reusing a settled
    /// window can call it at their regular event-loop cadence.
    pub fn poll_live_remote_recovery(&mut self, tab: TabId) {
        self.settle_lost_provider_tab(tab);
        self.settle_retrying_live_tab(tab);
    }

    /// Settle-time hook for a retry running against a
    /// tab that HAS NOT settled Unavailable (coordinator review, task 4.1
    /// follow-up): detects the start/settle edge of a live provider retry
    /// on a still-`file` remote tab and publishes
    /// [`TaggedEvent::RecoveryChanged`] exactly on that edge, so a pane
    /// mid-retry (N13) invalidates promptly without a second scheduler or
    /// timer — the same "pure state read drives an invalidation" shape
    /// [`Self::settle_lost_provider_tab`] already uses.
    ///
    /// Runs AFTER [`Self::settle_lost_provider_tab`] in the caller: once
    /// that call has converted a tab to Unavailable in this same poll,
    /// [`super::tab::Tab::live_remote_path`] answers `None` for it here, so
    /// this method never double-publishes for that same transition — it
    /// only clears its own now-stale tracking for that tab silently.
    ///
    /// A pure state read, exactly like `settle_lost_provider_tab`:
    /// `recovery_attempt` never dials the network (KF4).
    pub(super) fn settle_retrying_live_tab(&mut self, tab: TabId) {
        let Some(path) = self
            .find_tab_mut(tab)
            .and_then(|found| found.live_remote_path().cloned())
        else {
            // Not a live remote `file` tab right now (local, catalogue, or
            // just converted to Unavailable this same poll — that
            // transition already published its own invalidation above).
            self.live_retry_notice.remove(&tab);
            return;
        };
        let current = self
            .vfs_provider()
            .recovery_attempt(&path)
            .map(|observation| observation.attempt_id);
        let previous = self.live_retry_notice.get(&tab).copied();
        if current == previous {
            return;
        }
        match current {
            Some(attempt_id) => {
                self.live_retry_notice.insert(tab, attempt_id);
            }
            None => {
                self.live_retry_notice.remove(&tab);
            }
        }
        self.bump_recovery_generation();
        self.publish_recovery_changed();
    }

    /// Publish the listing invalidation an Unavailable conversion needs
    /// (group-3 review fix 1).
    ///
    /// `settle_failed_remote_listing` / `settle_lost_provider_tab` replace
    /// `TabState::File` with `TabState::Unavailable`, which drops the tab's
    /// `ListingSession` — and with it, the pump that was the ONLY thing
    /// that ever emitted for this tab. Route observers (tab strip, pane
    /// chrome, the other pane) read `PaneRoute` from `Query::Workspace`,
    /// not `Query::ListWindow`, and the desktop shell is purely
    /// event-driven (`main.tsx`'s `onListingInvalidated` is what triggers
    /// its workspace refetch — there is no timer), so without this call
    /// nothing ever tells a pane to relabel itself.
    ///
    /// Sent through the SAME tagged shape (`TaggedEvent::Listing`) every
    /// other listing change already flows through — no new event type, no
    /// timer. `generation`/`total` are not read for their content on this
    /// path: `main.tsx`'s handler treats the tab id as an address, nothing
    /// rendered comes from the event's payload, so a caller passes its own
    /// tab's `route_generation` (bumped by the conversion this follows) and
    /// the bounded stale row count just retained, for a value that is at
    /// least locally meaningful rather than a fabricated placeholder.
    ///
    /// A no-op if `tab` cannot be found in either pane column (closed
    /// concurrently with this settle) — there is then nowhere to tag the
    /// event with, and no observer left to reach.
    fn publish_unavailable_invalidation(&mut self, tab: TabId, generation: u64, total: u64) {
        let Some(side) = self.find_tab_side(tab) else {
            return;
        };
        let _ = self.global_event_sender().send(TaggedEvent::Listing {
            side,
            tab,
            event: WorkspaceEvent::Listing(ListingUpdated { generation, total }),
        });
    }

    /// Mark the session dirty and schedule a debounced write when a store is
    /// attached. No-op without a store.
    pub(super) fn mark_session_dirty(&mut self) {
        let Some(writer) = self.session_writer.as_ref().map(Arc::clone) else {
            return;
        };
        self.apply_pending_session_rebinds();
        let snapshot = self.capture_session_intent();
        self.session_dirty = true;
        writer.schedule_debounced(snapshot);
    }

    fn capture_session(&self) -> Session {
        self.capture_session_intent().materialize()
    }

    fn capture_session_intent(&self) -> SessionCapture {
        let mut names = Vec::new();
        let snapshot = Session {
            active_side: self.active_side,
            quick_view_enabled: self.quick_view_enabled,
            left: capture_pane(self.column(PaneSide::Left), &mut names),
            right: capture_pane(self.column(PaneSide::Right), &mut names),
        };
        SessionCapture {
            snapshot,
            names,
            #[cfg(test)]
            count: Arc::clone(&self.session_capture_count),
        }
    }

    fn flush_session_on_drop(&mut self) {
        let dirty =
            self.session_dirty || self.session_writer.as_ref().is_some_and(|w| w.is_dirty());
        if !dirty {
            return;
        }
        let _ = self.flush_session();
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.archive_passwords.clear();
        self.cancel_usage_on_drop();
        self.abandon_bounded_operations();
        self.stop_continuous_discovery();
        // Suggestions are soft data. A failed final write must not panic
        // while the workspace is going away. No store attached: this is a
        // no-op and session recents stay as they were.
        self.flush_suggestions_on_drop();
        self.flush_session_on_drop();
    }
}

#[allow(clippy::too_many_arguments)]
fn restore_panes(
    mounts: &MountedProvider,
    git_revisions: &mut super::git_revision::GitRevisionMounts,
    bus: &EventBus,
    clock: &Arc<dyn Clock>,
    remote_locations: &std::collections::HashMap<String, crate::Location>,
    locations: &[crate::Location],
    safe_root: &VPath,
    snapshot: &Session,
    next_tab_id: &mut u64,
) -> Result<(PaneColumn, PaneColumn, Vec<SessionTabRestoreFailure>)> {
    let mut failures = Vec::new();
    let mut open_pane = |side: PaneSide, pane: &PaneSession| -> Result<PaneColumn> {
        let default_tab = TabSession::default();
        let tabs = if pane.tabs.is_empty() {
            std::slice::from_ref(&default_tab)
        } else {
            pane.tabs.as_slice()
        };
        let mut restored = Vec::with_capacity(tabs.len());
        for (tab_index, tab_session) in tabs.iter().enumerate() {
            let (tab, failure) = open_restored_tab(
                mounts,
                git_revisions,
                bus,
                clock,
                remote_locations,
                locations,
                safe_root,
                side,
                tab_session,
                next_tab_id,
            )?;
            if let Some(reason) = failure {
                failures.push(SessionTabRestoreFailure {
                    pane: side,
                    tab_index,
                    saved_path: tab_session.route.file_path().unwrap_or_default().to_owned(),
                    reason,
                });
            }
            restored.push(tab);
        }
        Ok(PaneColumn::from_tabs(side, restored, pane.active_tab))
    };

    let left = open_pane(PaneSide::Left, &snapshot.left)?;
    let right = open_pane(PaneSide::Right, &snapshot.right)?;
    Ok((left, right, failures))
}

#[allow(clippy::too_many_arguments)]
fn open_restored_tab(
    mounts: &MountedProvider,
    git_revisions: &mut super::git_revision::GitRevisionMounts,
    bus: &EventBus,
    clock: &Arc<dyn Clock>,
    remote_locations: &std::collections::HashMap<String, crate::Location>,
    locations: &[crate::Location],
    safe_root: &VPath,
    side: PaneSide,
    tab_session: &TabSession,
    next_tab_id: &mut u64,
) -> Result<(Tab, Option<String>)> {
    if let quickthorn_api::PaneRoute::GitRevision {
        repo_root,
        commit_oid,
        requested_ref,
        relative_path,
        ..
    } = &tab_session.route
    {
        let id = TabId::new(*next_tab_id);
        *next_tab_id += 1;
        match super::git_revision::restore_git_revision_tab(
            mounts,
            git_revisions,
            bus,
            clock,
            side,
            id,
            repo_root,
            commit_oid,
            requested_ref,
            relative_path,
        ) {
            Ok(mut tab) => {
                if let Ok(file) = tab.file_mut() {
                    file.session().set_sort(
                        crate::dispatch::to_core_sort_key(tab_session.sort_key),
                        crate::dispatch::to_core_sort_direction(tab_session.sort_direction),
                    );
                    file.session().set_show_hidden(tab_session.show_hidden);
                    file.set_pending_rebind(
                        tab_session.cursor_name.clone(),
                        tab_session.selected_names.clone(),
                    );
                }
                tab.seed_history(
                    tab_session.history_back.clone(),
                    tab_session.history_forward.clone(),
                );
                return Ok((tab, None));
            }
            Err(reason) => {
                let fallback = open_session(mounts, safe_root, clock, locations)?;
                bus.spawn_pump(side, id, fallback.events());
                let mut tab = Tab::new(id, safe_root.clone(), fallback);
                tab.set_has_parent(
                    super::navigation::parent_target_of(mounts, safe_root).is_some(),
                );
                tab.seed_history(
                    tab_session.history_back.clone(),
                    tab_session.history_forward.clone(),
                );
                return Ok((tab, Some(reason)));
            }
        }
    }
    // `None` when the saved path could not be parsed. That is a fallback
    // every bit as much as a failed open is. Carry "did the saved path
    // parse" forward rather than comparing paths afterwards so cursor and
    // selection cannot bind against the safe root by accident.
    let quickthorn_api::PaneRoute::File {
        path: raw_path,
        remote,
    } = &tab_session.route
    else {
        let id = TabId::new(*next_tab_id);
        *next_tab_id += 1;
        let mut tab = if let quickthorn_api::PaneRoute::Unavailable {
            path,
            remote,
            cause,
            ..
        } = &tab_session.route
        {
            // Task 2.2: an already-typed Unavailable route persists for
            // free through the v2 schema — restore round-trips the SAME
            // destination/basename intent it saved, never a listing, so a
            // local directory at the same VPath can never receive the
            // stale cursor/selection (F70 hazard class).
            let target = VPath::parse(path.as_str())?;
            Tab::unavailable(
                id,
                target,
                remote.clone(),
                *cause,
                tab_session.cursor_name.clone(),
                tab_session.selected_names.clone(),
            )
        } else {
            Tab::catalogue(id, tab_session.route.clone())?
        };
        tab.seed_history(
            tab_session.history_back.clone(),
            tab_session.history_forward.clone(),
        );
        return Ok((tab, None));
    };
    let saved_path = match remote {
        Some(identity) => resolve_remote_route(
            identity,
            raw_path.as_str(),
            mounts,
            remote_locations,
            locations,
        ),
        None => parse_tab_path(raw_path.as_str()),
    };
    let remote_missing = remote.is_some() && saved_path.is_none();
    let saved_path_parsed = saved_path.is_some();
    let preferred = saved_path.unwrap_or_else(|| safe_root.clone());
    let is_reserved_remote = is_reserved_sftp_path(&preferred);
    let registered_remote = remote_locations
        .values()
        .filter_map(|location| VPath::from_os_path(&location.root).ok())
        .any(|root| path_has_prefix(&preferred, &root));

    // Task 2.3 (workspace-network-recovery): a KNOWN remote destination —
    // either a typed identity (SFTP or SMB alike; the reserved-namespace
    // guard below is SFTP-only, so `remote.is_some()` is what extends this
    // to SMB) or a legacy path inside core's reserved `/remote/sftp`
    // namespace — that cannot currently open becomes Unavailable, retaining
    // its destination intent, instead of silently opening the safe local
    // root. An ordinary local path that merely failed to open (neither
    // condition) keeps the existing safe-root fallback untouched (the
    // workspace-session spec's "existing fallback scenarios... remain in
    // force for local paths").
    let known_remote_intent = remote.is_some() || is_reserved_remote;
    // The retained destination is always the ORIGINALLY SAVED path, never a
    // resolved-then-discarded candidate (`preferred` can be `safe_root`
    // itself when resolution found nothing) — design decision 1: Unavailable
    // is never a local path substitution. `None` only for a saved path that
    // does not even parse, which has nothing to retain and keeps the
    // existing local-fallback behavior instead.
    let destination = VPath::parse(raw_path.as_str()).ok();

    if remote_missing || (is_reserved_remote && !registered_remote) {
        if let (true, Some(destination)) = (known_remote_intent, destination.clone()) {
            // No provider was ever resolved for this saved path, so there is
            // no `VfsError` to classify against — the best available cause
            // is "known remote, but no registered endpoint covers it" for a
            // typed identity, or a bare legacy reserved-namespace path with
            // nothing to resolve it against at all.
            let cause = if remote.is_some() {
                quickthorn_api::UnavailableCause::UnreachableHost
            } else {
                quickthorn_api::UnavailableCause::UnresolvedEndpoint
            };
            return Ok(unavailable_restored_tab(
                next_tab_id,
                destination,
                remote.clone(),
                cause,
                tab_session,
                "no registered remote provider covers the saved SFTP path".to_owned(),
            ));
        }
        let id = TabId::new(*next_tab_id);
        *next_tab_id += 1;
        let session = open_session(mounts, safe_root, clock, locations)?;
        bus.spawn_pump(side, id, session.events());
        let mut tab = Tab::new(id, safe_root.clone(), session);
        tab.set_has_parent(super::navigation::parent_target_of(mounts, safe_root).is_some());
        tab.seed_history(
            tab_session.history_back.clone(),
            tab_session.history_forward.clone(),
        );
        return Ok((tab, None));
    }

    let opened = if is_reserved_remote {
        open_sftp_session(mounts, &preferred, clock, locations)
    } else {
        open_session(mounts, &preferred, clock, locations)
    };
    let (path, session, opened_saved_path, failure) =
        match (opened, known_remote_intent, &destination) {
            (Ok(session), ..) => (preferred, session, saved_path_parsed, None),
            (Err(err), true, Some(destination)) => {
                // Task 2.4: a mount DID resolve (either a typed identity's
                // own registered Location, or — for a bare legacy path —
                // whatever happens to be mounted at that VPath now, per
                // `is_reserved_remote && registered_remote`), so `err` is a
                // genuine open failure. A typed identity's failure is
                // classified from the real `VfsError` — missing folder /
                // access denied / rejected trust distinguished from a
                // transport failure, never collapsed into `UnreachableHost`.
                // A bare legacy path with no recoverable identity (`remote`
                // is `None`) stays `UnresolvedEndpoint` regardless of the
                // error shape: core still does not know which endpoint this
                // even is, so classifying the failure text would misreport
                // a "which server" problem as a "what went wrong on the
                // server" one.
                let cause = if remote.is_some() {
                    classify_unavailable_cause(&err)
                } else {
                    quickthorn_api::UnavailableCause::UnresolvedEndpoint
                };
                return Ok(unavailable_restored_tab(
                    next_tab_id,
                    destination.clone(),
                    remote.clone(),
                    cause,
                    tab_session,
                    format!("registered remote provider could not open the saved path: {err}"),
                ));
            }
            (Err(_), ..) => (
                safe_root.clone(),
                open_session(mounts, safe_root, clock, locations)?,
                false,
                None,
            ),
        };

    let id = TabId::new(*next_tab_id);
    *next_tab_id += 1;
    bus.spawn_pump(side, id, session.events());
    let mut tab = Tab::new(id, path.clone(), session);
    tab.set_has_parent(super::navigation::parent_target_of(mounts, &path).is_some());
    tab.seed_history(
        tab_session.history_back.clone(),
        tab_session.history_forward.clone(),
    );
    if opened_saved_path {
        let identity = remote
            .clone()
            .or_else(|| super::navigation::smb_identity_at(tab.file().ok()?.path(), locations));
        tab.set_remote_identity(identity);
        tab.file_mut()?.set_pending_rebind(
            tab_session.cursor_name.clone(),
            tab_session.selected_names.clone(),
        );
    }

    let restored_sort = (
        crate::dispatch::to_core_sort_key(tab_session.sort_key),
        crate::dispatch::to_core_sort_direction(tab_session.sort_direction),
    );
    if restored_sort
        != (
            crate::listing::SortKey::Name,
            crate::listing::SortDirection::Asc,
        )
    {
        tab.file()?
            .session()
            .set_sort(restored_sort.0, restored_sort.1);
    }
    // The restored sort becomes the tab's choice for subsequent navigation.
    tab.preferred_sort = Some(restored_sort);
    if tab_session.show_hidden {
        tab.file()?.session().set_show_hidden(true);
    }
    Ok((tab, failure))
}

/// Build an Unavailable tab for a KNOWN remote destination that could not be
/// resolved or opened during restore (task 2.3) — replacing the safe-root
/// fallback for this case. No provider I/O: the destination and basename
/// intent are retained exactly as saved, never a `ListingSession`, so a
/// local directory at the same VPath can never receive the stale cursor or
/// selection (F70 hazard class this state must not widen).
///
/// `cause` is the caller's classification (task 2.4): a genuine open
/// failure is classified from its `VfsError` via
/// [`classify_unavailable_cause`]; "no provider resolved at all" has nothing
/// to classify and stays `UnreachableHost`/`UnresolvedEndpoint`.
fn unavailable_restored_tab(
    next_tab_id: &mut u64,
    destination: VPath,
    remote: Option<quickthorn_api::RemoteRouteIdentity>,
    cause: quickthorn_api::UnavailableCause,
    tab_session: &TabSession,
    reason: String,
) -> (Tab, Option<String>) {
    let id = TabId::new(*next_tab_id);
    *next_tab_id += 1;
    let mut tab = Tab::unavailable(
        id,
        destination,
        remote,
        cause,
        tab_session.cursor_name.clone(),
        tab_session.selected_names.clone(),
    );
    tab.seed_history(
        tab_session.history_back.clone(),
        tab_session.history_forward.clone(),
    );
    (tab, Some(reason))
}

/// Classify a folder-open failure against an already-resolved endpoint into
/// its specific [`quickthorn_api::UnavailableCause`] (task 2.4 — the gap task 2.3
/// deliberately left: the open-failure path collapsed every error into
/// `UnreachableHost`). Missing-folder and denied-folder are distinguished
/// from a genuine transport failure so the caller can offer a parent/
/// location action instead of a connection retry loop (remote-recovery
/// spec, "Recovery actions follow the actual cause and provider").
///
/// `quickthorn_vfs::sftp_conn::is_reconnectable` draws the adjacent boundary
/// (transport failure vs. ordinary status error) but is `pub(crate)` to
/// `quickthorn-vfs` — not reachable from here — and only answers a bool, not a
/// specific cause. Its message-marker set is mirrored in [`classify_message`]
/// rather than duplicated as a second, incompatible taxonomy; the typed
/// [`quickthorn_vfs::VfsError`] variants below are classified directly and never
/// go through message matching at all.
pub(crate) fn classify_unavailable_cause(err: &CoreError) -> quickthorn_api::UnavailableCause {
    use quickthorn_api::UnavailableCause;
    use quickthorn_vfs::VfsError;
    match err {
        CoreError::Vfs(VfsError::NotFound { .. } | VfsError::NotADirectory { .. }) => {
            UnavailableCause::MissingFolder
        }
        CoreError::Vfs(VfsError::HostKeyMismatch { .. } | VfsError::HostKeyUntrusted { .. }) => {
            UnavailableCause::RejectedTrust
        }
        CoreError::Vfs(VfsError::AccessDenied { .. }) => UnavailableCause::AccessDenied,
        CoreError::CredentialMissing(_) => UnavailableCause::MissingCredentials,
        CoreError::Vfs(VfsError::Io { message } | VfsError::Other { message }) => {
            classify_message(message)
        }
        _ => UnavailableCause::TransportOther,
    }
}

/// Mirrors `quickthorn_vfs::sftp_conn::is_reconnectable_io_message`'s marker set
/// (that function is `pub(crate)` to `quickthorn-vfs`): a permission-denied status
/// is `AccessDenied`, a transport-death marker is `UnreachableHost`, and
/// anything else unclassified stays `TransportOther` rather than guessing.
fn classify_message(message: &str) -> quickthorn_api::UnavailableCause {
    use quickthorn_api::UnavailableCause;
    let lower = message.to_ascii_lowercase();
    if lower.contains("permission denied") {
        return UnavailableCause::AccessDenied;
    }
    const TRANSPORT_MARKERS: &[&str] = &[
        "i/o:",
        "broken pipe",
        "connection reset",
        "connection aborted",
        "unexpected end of file",
        "unexpected eof",
        "not connected",
        "session closed",
        "channel closed",
        "disconnected",
        "timeout",
        "senderror",
        "recverror",
    ];
    if TRANSPORT_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return UnavailableCause::UnreachableHost;
    }
    UnavailableCause::TransportOther
}

fn open_sftp_session(
    mounts: &MountedProvider,
    path: &VPath,
    clock: &Arc<dyn Clock>,
    locations: &[crate::Location],
) -> Result<crate::ListingSession> {
    let (provider, relative) = mounts.resolve(path)?;
    if !matches!(
        provider.kind(),
        ProviderKind::Sftp | ProviderKind::Ftp | ProviderKind::WebDav
    ) {
        return Err(CoreError::Vfs(quickthorn_vfs::VfsError::Other {
            message: format!(
                "saved SFTP path resolved through {:?} instead of an SFTP provider",
                provider.kind()
            ),
        }));
    }
    // Already known remote (checked above), so this always resolves to the
    // network budget — computed through the same classifier as every other
    // call site rather than reached for directly, so a future change to
    // what counts as "remote" only has one place to change.
    let policy = super::resolve_listing_policy(provider.kind(), path, locations);
    open_resolved_session(provider, relative, clock, policy)
}

fn is_reserved_sftp_path(path: &VPath) -> bool {
    path.segments()
        .first()
        .is_some_and(|s| s.as_os_str() == "remote")
        && path.segments().get(1).is_some_and(|s| {
            matches!(
                s.display().as_str(),
                "sftp" | "ftp" | "ftps" | "ftps-implicit" | "dav" | "davs"
            )
        })
}

fn path_has_prefix(path: &VPath, prefix: &VPath) -> bool {
    path.segments().starts_with(prefix.segments())
}

/// Dual-pane snapshot with one tab per side at `path` (corrupt-store seed).
fn session_at_path(path: &VPath) -> Session {
    let tab = TabSession {
        route: quickthorn_api::PaneRoute::file(path.display().to_string()),
        ..TabSession::default()
    };
    let pane = PaneSession {
        active_tab: 0,
        tabs: vec![tab],
    };
    Session {
        active_side: PaneSide::Left,
        quick_view_enabled: false,
        left: pane.clone(),
        right: pane,
    }
}

fn parse_tab_path(raw: &str) -> Option<VPath> {
    if raw.is_empty() {
        return None;
    }
    VPath::parse(raw).ok()
}

/// Resolve a recorded endpoint only against authoritative mounted locations.
/// The persisted path alone is never evidence that a remote route is mounted.
pub(super) fn resolve_remote_route(
    identity: &quickthorn_api::RemoteRouteIdentity,
    saved_path: &str,
    mounts: &MountedProvider,
    remotes: &std::collections::HashMap<String, crate::Location>,
    locations: &[crate::Location],
) -> Option<VPath> {
    use quickthorn_api::RemoteRouteIdentity;
    let (roots, relative): (Vec<_>, &str) = match identity {
        RemoteRouteIdentity::Smb {
            host,
            share,
            relative_path,
        } => (
            locations
                .iter()
                .filter(|location| {
                    location
                        .smb_identity
                        .as_ref()
                        .is_some_and(|smb| smb.matches_endpoint(host, share))
                })
                .map(|location| &location.root)
                .collect(),
            relative_path,
        ),
        RemoteRouteIdentity::Transfer {
            transport,
            host,
            port,
            username,
            root,
            relative_path,
        } => {
            let expected = crate::Location::transfer(*transport, username, host, *port, root, None);
            let registered = remotes
                .get(&expected.id)
                .filter(|l| l.root == expected.root)?;
            let prefix = VPath::from_os_path(&registered.root).ok()?;
            if !matches!(
                mounts.provider_kind_at(&prefix).ok()?,
                ProviderKind::Ftp | ProviderKind::WebDav
            ) {
                return None;
            }
            (vec![&registered.root], relative_path)
        }
        RemoteRouteIdentity::Sftp {
            host,
            port,
            username,
            root,
            relative_path,
        } => {
            let expected = crate::Location::sftp(username, host, *port, root);
            let registered = remotes
                .get(&expected.id)
                .filter(|location| location.root == expected.root)?;
            let prefix = VPath::from_os_path(&registered.root).ok()?;
            if mounts.provider_kind_at(&prefix).ok()? != ProviderKind::Sftp {
                return None;
            }
            (vec![&registered.root], relative_path)
        }
    };
    if relative.starts_with('/')
        || relative.contains('\\')
        || relative.split('/').any(|part| matches!(part, "." | ".."))
    {
        return None;
    }
    let targets: Vec<VPath> = roots
        .into_iter()
        .filter_map(|root| {
            let mut path = VPath::from_os_path(root).ok()?;
            for part in relative.split('/').filter(|part| !part.is_empty()) {
                path.push(VfsName::from(part));
            }
            Some(path)
        })
        .collect();
    if let Some(exact) = targets.iter().find(|path| path.display() == saved_path) {
        return Some(exact.clone());
    }
    if targets.len() == 1 {
        targets.into_iter().next()
    } else {
        None
    }
}

fn capture_pane(
    column: &PaneColumn,
    names: &mut Vec<(PaneSide, usize, crate::session::ListingNameCapture)>,
) -> PaneSession {
    PaneSession {
        active_tab: column.active_index(),
        tabs: column
            .tabs()
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let (snapshot, capture) = capture_tab(tab);
                if let Some(capture) = capture {
                    names.push((column.side(), index, capture));
                }
                snapshot
            })
            .collect(),
    }
}

/// Snapshot one tab's restorable state.
///
/// Cursor and selection resolve through [`Tab::cursor_row_within_epoch`] /
/// [`Tab::rows_within_epoch`], the same ADR-0011 guard target resolution
/// uses — **not** `session().entry()`. This is not merely consistency: it is
/// the one reader where a superseded id does lasting harm.
///
/// A tab whose ids belong to an enumeration a `Rescan` superseded resolves
/// them to whatever now occupies those slots. Writing those basenames to the
/// session store would persist the alias: on the next launch
/// [`Tab::try_rebind_pending`] binds them by name to **live ids in a current
/// epoch**, so nothing is left for the epoch guard to refuse, `chosen_paths`
/// resolves them happily, and a `file.delete_permanent` acts on files the
/// user never selected. That converts a transient, one-keystroke window into
/// a persisted one that survives a restart — defeating the mechanism rather
/// than leaking past it. The window is easy to hit: `mark_session_dirty`
/// fires from `navigate_tab`, and this captures BOTH columns, so navigating
/// the *other* pane is enough.
///
/// Recording `None` / `[]` is the right refusal: a superseded id has no
/// basename worth writing, and a restored tab with no cursor is exactly the
/// state a freshly opened tab has.
fn capture_tab(tab: &Tab) -> (TabSession, Option<crate::session::ListingNameCapture>) {
    let mut names = None;
    let route = tab.route();
    let (persisted_route, history_back, history_forward) =
        if matches!(route, quickthorn_api::PaneRoute::Trash { .. }) {
            // Trash routes are session-scoped: persist at the most recent File
            // route in history (or the default root when none exists) and omit
            // Trash entries from both history stacks.
            let back = tab.history().back();
            let forward = tab.history().forward();
            if let Some(pos) = back
                .iter()
                .rposition(|r| matches!(r, quickthorn_api::PaneRoute::File { .. }))
            {
                let chosen = back[pos].clone();
                let filtered_back = back[..pos]
                    .iter()
                    .filter(|r| !matches!(r, quickthorn_api::PaneRoute::Trash { .. }))
                    .cloned()
                    .collect();
                let filtered_forward = forward
                    .iter()
                    .filter(|r| !matches!(r, quickthorn_api::PaneRoute::Trash { .. }))
                    .cloned()
                    .collect();
                (chosen, filtered_back, filtered_forward)
            } else if let Some(pos) = forward
                .iter()
                .rposition(|r| matches!(r, quickthorn_api::PaneRoute::File { .. }))
            {
                let chosen = forward[pos].clone();
                let filtered_back = back
                    .iter()
                    .filter(|r| !matches!(r, quickthorn_api::PaneRoute::Trash { .. }))
                    .cloned()
                    .collect();
                let filtered_forward = forward[..pos]
                    .iter()
                    .filter(|r| !matches!(r, quickthorn_api::PaneRoute::Trash { .. }))
                    .cloned()
                    .collect();
                (chosen, filtered_back, filtered_forward)
            } else {
                let filtered_back = back
                    .iter()
                    .filter(|r| !matches!(r, quickthorn_api::PaneRoute::Trash { .. }))
                    .cloned()
                    .collect();
                let filtered_forward = forward
                    .iter()
                    .filter(|r| !matches!(r, quickthorn_api::PaneRoute::Trash { .. }))
                    .cloned()
                    .collect();
                (
                    quickthorn_api::PaneRoute::file(crate::session_store::DEFAULT_TAB_PATH),
                    filtered_back,
                    filtered_forward,
                )
            }
        } else {
            let filtered_back = tab
                .history()
                .back()
                .iter()
                .filter(|r| !matches!(r, quickthorn_api::PaneRoute::Trash { .. }))
                .cloned()
                .collect();
            let filtered_forward = tab
                .history()
                .forward()
                .iter()
                .filter(|r| !matches!(r, quickthorn_api::PaneRoute::Trash { .. }))
                .cloned()
                .collect();
            (route, filtered_back, filtered_forward)
        };
    let mut snapshot = TabSession {
        route: persisted_route,
        history_back,
        history_forward,
        ..TabSession::default()
    };
    if let Ok(file) = tab.file() {
        let mut ids = vec![file.cursor()];
        if file.selection().len() <= MAX_PERSISTED_SELECTED_NAMES {
            ids.extend(file.selection().iter().copied().map(Some));
        }
        names = Some(
            file.session()
                .capture_names_within_epoch(file.enumeration_epoch(), &ids),
        );
        let (key, direction) = file.session().sort();
        snapshot.sort_key = crate::dispatch::to_api_sort_key(key);
        snapshot.sort_direction = crate::dispatch::to_api_sort_direction(direction);
        snapshot.show_hidden = file.session().show_hidden();
    } else if let Some(unavailable) = tab.unavailable_state() {
        // remote-recovery spec: "Persisted state SHALL contain destination
        // and basename intent, never stale rows or EntryIds" — no listing to
        // resolve against, so the retained basenames round-trip verbatim
        // instead of being dropped like a fallen-back tab's are.
        snapshot.cursor_name = unavailable.cursor_name().map(str::to_owned);
        if unavailable.selected_names().len() <= MAX_PERSISTED_SELECTED_NAMES {
            snapshot.selected_names = unavailable.selected_names().to_vec();
        }
    }
    (snapshot, names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::PaneSide;
    use crate::session::ListingSession;
    use quickthorn_testkit::FakeVfs;
    use std::time::{Duration, Instant};

    #[test]
    fn phase4_dirty_input_does_not_materialize_session_names() {
        let vfs = FakeVfs::builder().dir("/a").file("/a/file.txt", 1).build();
        let mut ws = Workspace::new(mounts(vfs), vp("/a"), vp("/a")).expect("workspace");
        wait_complete(ws.active_tab().file().expect("file").session());
        let directory = tempfile::tempdir().expect("session directory");
        ws.set_session_store(SessionStore::at(directory.path().join("session.toml")));
        let writer = Arc::clone(ws.session_writer.as_ref().expect("writer"));
        // Hold disk work, not command dispatch. A debounced background write
        // cannot race this work-count assertion even on a loaded runner.
        let writing = writer.write.lock().expect("write guard");
        for _ in 0..20 {
            ws.cursor_first().expect("first");
            ws.cursor_down().expect("down");
        }
        let captures = ws.session_capture_count.load(Ordering::SeqCst);
        assert_eq!(
            writer.worker_starts.load(Ordering::SeqCst),
            1,
            "one worker handles an input burst"
        );
        drop(writing);
        assert_eq!(
            captures, 0,
            "input must queue intent rather than build full session snapshots"
        );
        ws.flush_session().expect("flush current intent");
    }

    #[test]
    fn phase4_explicit_flush_cancels_older_pending_session() {
        let vfs = FakeVfs::builder().dir("/a").file("/a/file.txt", 1).build();
        let mut ws = Workspace::new(mounts(vfs), vp("/a"), vp("/a")).expect("workspace");
        wait_complete(ws.active_tab().file().expect("file").session());
        let directory = tempfile::tempdir().expect("session directory");
        let store = SessionStore::at(directory.path().join("session.toml"));
        ws.set_session_store(store.clone());
        ws.cursor_down().expect("queue older snapshot");
        ws.cursor_first().expect("final parent cursor");
        ws.flush_session().expect("explicit flush");
        let writer = Arc::clone(ws.session_writer.as_ref().expect("writer"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while writer.state.lock().expect("state").running {
            assert!(
                Instant::now() < deadline,
                "worker must exit after cancellation"
            );
            thread::yield_now();
        }
        assert!(!writer.is_dirty());
        assert!(store.load().expect("load").left.tabs[0]
            .cursor_name
            .is_none());
        assert_eq!(
            ws.session_capture_count.load(Ordering::SeqCst),
            1,
            "cancelled snapshots must not materialize"
        );
    }

    #[test]
    fn phase4_session_selection_limit_preserves_live_marks_without_a_partial_restore_set() {
        let mut builder = FakeVfs::builder().dir("/a");
        for index in 0..1001 {
            builder = builder.file(&format!("/a/file-{index:04}"), 1);
        }
        let mut ws =
            Workspace::new(mounts(builder.build()), vp("/a"), vp("/a")).expect("workspace");
        wait_complete(ws.active_tab().file().expect("file").session());
        ws.select_all().expect("select files");
        let snapshot = ws.session_snapshot();
        assert!(
            snapshot.left.tabs[0].selected_names.is_empty(),
            "oversized selection must not be persisted or truncated to an arbitrary subset"
        );
        assert_eq!(
            ws.active_tab().file().expect("file").selection().len(),
            1001
        );
        let first = ws
            .active_tab()
            .file()
            .expect("file")
            .session()
            .id_at(0)
            .expect("first");
        ws.active_tab_mut()
            .file_mut()
            .expect("file")
            .selection_mut()
            .remove(&first);
        assert_eq!(
            ws.session_snapshot().left.tabs[0].selected_names.len(),
            1000
        );
    }

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    fn mounts(vfs: FakeVfs) -> MountTable {
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
        table
    }

    fn wait_complete(session: &ListingSession) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "enumeration never completed");
    }

    fn wait_workspace(ws: &Workspace) {
        for side in [PaneSide::Left, PaneSide::Right] {
            for tab in ws.column(side).tabs() {
                wait_complete(tab.file().expect("file fixture").session());
            }
        }
    }

    /// Task 2.4: a folder-open failure classifies into the specific cause
    /// the remote-recovery spec names, never a blind `UnreachableHost`
    /// regardless of what actually went wrong. Every arm here is a
    /// discriminating fixture: each constructed error differs from every
    /// other in exactly the field the classifier must key on (variant, or
    /// message content), so a classifier that ignored its input and
    /// returned one constant cause would fail on the others.
    #[test]
    fn classify_unavailable_cause_maps_each_known_failure_shape() {
        use quickthorn_api::UnavailableCause;
        use quickthorn_vfs::VfsError;

        let cases: &[(CoreError, UnavailableCause)] = &[
            (
                CoreError::Vfs(VfsError::NotFound {
                    path: "/remote/sftp/host/22/alice/team/ghost".to_owned(),
                }),
                UnavailableCause::MissingFolder,
            ),
            (
                CoreError::Vfs(VfsError::NotADirectory {
                    path: "/remote/sftp/host/22/alice/team/file.txt".to_owned(),
                }),
                UnavailableCause::MissingFolder,
            ),
            (
                CoreError::Vfs(VfsError::HostKeyMismatch {
                    host: "host.test".to_owned(),
                    port: 22,
                    algorithm: "ssh-ed25519".to_owned(),
                    fingerprint: "SHA256:changed".to_owned(),
                }),
                UnavailableCause::RejectedTrust,
            ),
            (
                CoreError::Vfs(VfsError::HostKeyUntrusted {
                    host: "host.test".to_owned(),
                    port: 22,
                    algorithm: "ssh-ed25519".to_owned(),
                    fingerprint: "SHA256:unknown".to_owned(),
                }),
                UnavailableCause::RejectedTrust,
            ),
            (
                CoreError::CredentialMissing("quickthorn.sftp/alice@host.test:22".to_owned()),
                UnavailableCause::MissingCredentials,
            ),
            (
                CoreError::Vfs(VfsError::AccessDenied {
                    path: "/remote/sftp/host/22/alice/team".to_owned(),
                }),
                UnavailableCause::AccessDenied,
            ),
            (
                CoreError::Vfs(VfsError::Io {
                    message: "/remote/sftp/host/22/alice/team: permission denied".to_owned(),
                }),
                UnavailableCause::AccessDenied,
            ),
            (
                CoreError::Vfs(VfsError::Other {
                    message: "team: SFTP status: permission denied".to_owned(),
                }),
                UnavailableCause::AccessDenied,
            ),
            (
                CoreError::Vfs(VfsError::Io {
                    message: "i/o: broken pipe".to_owned(),
                }),
                UnavailableCause::UnreachableHost,
            ),
            (
                CoreError::Vfs(VfsError::Io {
                    message: "connection reset by peer".to_owned(),
                }),
                UnavailableCause::UnreachableHost,
            ),
            (
                CoreError::Vfs(VfsError::Other {
                    message: "the server closed the channel unexpectedly".to_owned(),
                }),
                UnavailableCause::TransportOther,
            ),
            (
                CoreError::Vfs(VfsError::NoMount {
                    path: "/remote/sftp/host/22/alice/team".to_owned(),
                }),
                UnavailableCause::TransportOther,
            ),
        ];

        for (err, expected) in cases {
            assert_eq!(
                classify_unavailable_cause(err),
                *expected,
                "expected {expected:?} for {err:?}, got {:?}",
                classify_unavailable_cause(err)
            );
        }
    }

    /// first-class-file-preview 1.2: quick-view enablement survives a
    /// restart. The restored workspace reports it enabled AND re-arms the
    /// preview session for the restored cursor target, so the inactive pane
    /// can render without waiting for the first cursor move.
    #[test]
    fn quick_view_enablement_is_restored_and_rearmed() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/a")
            .file_with_content("/a/readme.txt", "hello quick view\n")
            .build();
        let fixture = Session {
            active_side: PaneSide::Left,
            quick_view_enabled: true,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file("/a".to_owned()),
                    cursor_name: Some("readme.txt".to_owned()),
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file("/a".to_owned()),
                    ..TabSession::default()
                }],
            },
        };
        let (_dir, store) = store_with_session(&fixture);

        let mut ws =
            Workspace::open_from_session(mounts(vfs), store, vp("/a")).expect("restore must open");
        wait_workspace(&ws);

        assert!(
            ws.quick_view_enabled(),
            "restored workspace must report quick view enabled"
        );
        // The production re-arm path is the Query::QuickView heal in
        // dispatch (review F2): the restore-time attempt runs before
        // listings stream and legitimately finds no cursor to bind. Drive
        // the real query, not a hand-called rebind.
        let registry = crate::workspace::commands::build_registry().expect("registry");
        let keymap = crate::keymap::default_keymap().expect("keymap");
        let result = crate::dispatch::handle_query(
            Some(&mut ws),
            &registry,
            &keymap,
            quickthorn_api::Query::QuickView { offset: 0, len: 10 },
        )
        .expect("restored quick-view query must heal and answer");
        let quickthorn_api::QueryResult::View(view) = result else {
            panic!("expected a View result");
        };
        let quickthorn_api::ViewPayload::Text(window) = view.payload else {
            panic!("expected a text window");
        };
        assert_eq!(window.lines[0].text, "hello quick view");
    }

    /// Fixture paths used by restore-structure assertions — expected values
    /// come from this builder only.
    fn restore_structure_fixture() -> (FakeVfs, Session) {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/a")
            .dir("/b")
            .dir("/c")
            .dir("/safe")
            .build();
        let session = Session {
            active_side: PaneSide::Right,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 1,
                tabs: vec![
                    TabSession {
                        route: quickthorn_api::PaneRoute::file("/a".to_owned()),
                        ..TabSession::default()
                    },
                    TabSession {
                        route: quickthorn_api::PaneRoute::file("/b".to_owned()),
                        history_back: vec![quickthorn_api::PaneRoute::file("/".to_owned())],
                        history_forward: vec![quickthorn_api::PaneRoute::file(
                            "/b/nested".to_owned(),
                        )],
                        ..TabSession::default()
                    },
                ],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file("/c".to_owned()),
                    ..TabSession::default()
                }],
            },
        };
        (vfs, session)
    }

    fn store_with_session(session: &Session) -> (tempfile::TempDir, SessionStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::at(dir.path().join("session.toml"));
        store.save(session).expect("save fixture");
        (dir, store)
    }

    /// workspace-session / session-store spec: "A tab's hidden-entry
    /// visibility survives a restart" + "the configured defaults apply to
    /// tabs being created, not to tabs being restored."
    ///
    /// Discriminating fixture (F46 fix): the SAVED `show_hidden` (`true`) is
    /// deliberately the opposite of the CONFIGURED default (`false`) *and*
    /// of the table default (`false`). Before this task `TabSession` had no
    /// `show_hidden` field at all, so a restored tab always fell back to the
    /// table default (`false`) — the old version of this test asserted
    /// exactly that fallback value, which a no-op restore would also
    /// produce, making the scenario vacuous. Asserting `true` here can only
    /// pass if the saved field was actually read and applied, since neither
    /// "restore does nothing" nor "restore wrongly copies the settings
    /// value" can produce `true` (settings say `false` too).
    ///
    /// The second half (new tab afterward) also guards a different bug:
    /// `tab.new` accidentally cloning the sibling tab's live `show_hidden`
    /// state (`true`) instead of consulting configured settings (`false`) —
    /// dedicated non-restore coverage for "configured default applies at
    /// creation" already lives in
    /// `workspace::lifecycle::tests::new_tab_honours_the_configured_show_hidden_default`.
    #[test]
    fn restored_tab_keeps_its_saved_view_while_a_new_tab_honours_the_configured_default() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/visible.txt", 1)
            .hidden_file("/a/.secret", 1)
            .build();
        let fixture = Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file("/a".to_owned()),
                    show_hidden: true,
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file("/a".to_owned()),
                    ..TabSession::default()
                }],
            },
        };
        let (_dir, store) = store_with_session(&fixture);

        let mut ws =
            Workspace::open_from_session(mounts(vfs), store, vp("/a")).expect("restore must open");
        wait_workspace(&ws);

        let settings_dir = tempfile::tempdir().expect("tempdir");
        let settings_store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        let settings = crate::Settings {
            panel: crate::PanelSettings {
                show_hidden: false,
                ..Default::default()
            },
            ..Default::default()
        };
        settings_store.save(&settings).expect("seed settings");
        ws.set_settings_store(settings_store);

        assert!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .show_hidden(),
            "a tab restored from the session store must keep its SAVED show_hidden \
             (true), not fall back to the table default or pick up the configured \
             default set afterward (both are false)"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .query_window(0, 10)
                .total,
            2,
            "restored tab must genuinely list the hidden entry, not merely report \
             show_hidden() == true"
        );

        ws.new_tab(PaneSide::Left).expect("new tab must succeed");
        wait_workspace(&ws);

        assert!(
            !ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .show_hidden(),
            "a tab CREATED afterward, on the same workspace, must honour the \
             configured default (false), not inherit the sibling tab's saved true"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .query_window(0, 10)
                .total,
            1,
            "new tab must genuinely list only the visible entry"
        );
    }

    /// workspace-session / session-store spec: "A tab's sort survives a
    /// restart, even when the configured default differs" + "restoring does
    /// not resort an already-open tab" + "the configured defaults apply to
    /// tabs being created, not to tabs being restored."
    ///
    /// Discriminating fixture (F38 fix): table default is `(Name, Asc)`,
    /// SAVED is `(Size, Asc)`, CONFIGURED is `(Size, Desc)` — all three
    /// pairwise distinct. Before this task `TabSession` had no sort field,
    /// so the old version of this test saved nothing and asserted the
    /// restored tab was `(Name, Asc)` — exactly the table default a no-op
    /// restore would also produce, so the scenario could not fail. Asserting
    /// `(Size, Asc)` here can only pass if the saved key/direction pair was
    /// actually read and applied: it rules out "restore does nothing" (which
    /// would produce `(Name, Asc)`) and "restore wrongly reads the
    /// configured value instead of the saved one" (which would produce
    /// `(Size, Desc)`). Asserts actual row order, not just the `sort()`
    /// accessor, per the fixture's distinct file sizes.
    #[test]
    fn restored_tab_keeps_its_saved_sort_while_a_new_tab_honours_the_configured_default() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .dir("/b")
            .file("/a/a-small.txt", 1)
            .file("/a/b-large.txt", 300)
            .file("/a/c-mid.txt", 50)
            .build();
        let fixture = Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file("/a".to_owned()),
                    sort_key: quickthorn_api::SortKey::Size,
                    sort_direction: quickthorn_api::SortDirection::Asc,
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file("/a".to_owned()),
                    ..TabSession::default()
                }],
            },
        };
        let (_dir, store) = store_with_session(&fixture);

        let mut ws =
            Workspace::open_from_session(mounts(vfs), store, vp("/a")).expect("restore must open");
        wait_workspace(&ws);

        let settings_dir = tempfile::tempdir().expect("tempdir");
        let settings_store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        let settings = crate::Settings {
            panel: crate::PanelSettings {
                sort_key: quickthorn_api::SortKey::Size,
                sort_direction: quickthorn_api::SortDirection::Desc,
                ..Default::default()
            },
            ..Default::default()
        };
        settings_store.save(&settings).expect("seed settings");
        ws.set_settings_store(settings_store);

        let row_names = |ws: &Workspace| -> Vec<String> {
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .query_window(0, 10)
                .rows
                .into_iter()
                .map(|row| row.name)
                .collect()
        };

        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .sort(),
            (
                crate::listing::SortKey::Size,
                crate::listing::SortDirection::Asc
            ),
            "a tab restored from the session store must keep its SAVED sort (Size/Asc), \
             not the table default (Name/Asc) or the configured default set afterward \
             (Size/Desc)"
        );
        assert_eq!(
            row_names(&ws),
            vec!["a-small.txt", "c-mid.txt", "b-large.txt"],
            "restored tab must genuinely list rows in the saved Size/Asc order"
        );

        ws.navigate(PaneSide::Left, vp("/b")).expect("open /b");
        assert_eq!(
            ws.active_tab()
                .file()
                .expect("file fixture")
                .session()
                .sort(),
            (
                crate::listing::SortKey::Size,
                crate::listing::SortDirection::Asc
            ),
            "navigation must keep the restored sort"
        );
        ws.navigate(PaneSide::Left, vp("/a")).expect("return to /a");

        ws.new_tab(PaneSide::Left).expect("new tab must succeed");
        wait_workspace(&ws);

        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .sort(),
            (
                crate::listing::SortKey::Size,
                crate::listing::SortDirection::Desc
            ),
            "a tab CREATED afterward, on the same workspace, must honour the configured default"
        );
        assert_eq!(
            row_names(&ws),
            vec!["b-large.txt", "c-mid.txt", "a-small.txt"],
            "new tab must genuinely list rows in the configured Size/Desc order"
        );
    }

    #[test]
    fn restore_rebuilds_tabs_active_indices_and_active_side() {
        let (vfs, fixture) = restore_structure_fixture();
        let (_dir, store) = store_with_session(&fixture);
        let safe = fixture.left.tabs[0]
            .route
            .file_path()
            .expect("file fixture");

        let mut ws =
            Workspace::open_from_session(mounts(vfs), store, vp(safe)).expect("restore must open");
        wait_workspace(&ws);
        ws.apply_pending_session_rebinds();

        assert_eq!(ws.active_side(), fixture.active_side);
        assert_eq!(
            ws.column(PaneSide::Left).tabs().len(),
            fixture.left.tabs.len()
        );
        assert_eq!(
            ws.column(PaneSide::Left).active_index(),
            fixture.left.active_tab
        );
        assert_eq!(
            ws.column(PaneSide::Left).tabs()[0]
                .file()
                .expect("file fixture")
                .path()
                .display(),
            fixture.left.tabs[0]
                .route
                .file_path()
                .expect("file fixture")
        );
        assert_eq!(
            ws.column(PaneSide::Left).tabs()[1]
                .file()
                .expect("file fixture")
                .path()
                .display(),
            fixture.left.tabs[1]
                .route
                .file_path()
                .expect("file fixture")
        );
        assert_eq!(
            ws.column(PaneSide::Right).tabs().len(),
            fixture.right.tabs.len()
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path()
                .display(),
            fixture.right.tabs[0]
                .route
                .file_path()
                .expect("file fixture")
        );
        assert_eq!(
            ws.column(PaneSide::Left).tabs()[1]
                .history()
                .back()
                .to_vec(),
            fixture.left.tabs[1].history_back
        );
        assert_eq!(
            ws.column(PaneSide::Left).tabs()[1]
                .history()
                .forward()
                .to_vec(),
            fixture.left.tabs[1].history_forward
        );
    }

    #[test]
    fn unreachable_tab_falls_back_to_safe_root_sibling_unaffected() {
        let safe_root = "/safe";
        let good_path = "/good";
        let bad_path = "/missing";
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir(safe_root)
            .dir(good_path)
            .file(&format!("{good_path}/keep.txt"), 1)
            .build();
        let fixture = Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![
                    TabSession {
                        route: quickthorn_api::PaneRoute::file(bad_path.to_owned()),
                        ..TabSession::default()
                    },
                    TabSession {
                        route: quickthorn_api::PaneRoute::file(good_path.to_owned()),
                        ..TabSession::default()
                    },
                ],
            },
            right: PaneSession::default(),
        };
        let (_dir, store) = store_with_session(&fixture);

        let ws = Workspace::open_from_session(mounts(vfs), store, vp(safe_root))
            .expect("restore must open with per-tab fallback");
        wait_workspace(&ws);

        assert_eq!(
            ws.column(PaneSide::Left).tabs()[0]
                .file()
                .expect("file fixture")
                .path()
                .display(),
            safe_root,
            "unreachable tab must open at the caller-provided safe root"
        );
        assert_eq!(
            ws.column(PaneSide::Left).tabs()[1]
                .file()
                .expect("file fixture")
                .path()
                .display(),
            good_path,
            "reachable sibling must keep its snapshot path"
        );
    }

    #[test]
    fn cursor_and_selection_rebind_by_basename_after_listing_settles() {
        let dir = "/proj";
        let cursor_name = "target.rs";
        let selected_a = "a.txt";
        let selected_b = "b.txt";
        let missing = "gone.txt";
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir(dir)
            .file(&format!("{dir}/{selected_a}"), 1)
            .file(&format!("{dir}/{selected_b}"), 2)
            .file(&format!("{dir}/{cursor_name}"), 3)
            .file(&format!("{dir}/other.md"), 4)
            .build();
        let fixture = Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file(dir.to_owned()),
                    cursor_name: Some(cursor_name.to_owned()),
                    selected_names: vec![
                        selected_a.to_owned(),
                        selected_b.to_owned(),
                        missing.to_owned(),
                    ],
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file(dir.to_owned()),
                    ..TabSession::default()
                }],
            },
        };
        let (_dir, store) = store_with_session(&fixture);

        let mut ws = Workspace::open_from_session(mounts(vfs), store, vp(dir)).expect("restore");
        wait_workspace(&ws);
        ws.apply_pending_session_rebinds();

        let tab = ws.column(PaneSide::Left).active();
        let cursor = tab
            .file()
            .expect("file fixture")
            .cursor()
            .expect("cursor must rebind to present basename");
        let cursor_row = tab
            .file()
            .expect("file fixture")
            .session()
            .entry(cursor)
            .expect("rebound cursor must resolve");
        assert_eq!(cursor_row.name, cursor_name);

        let selected: Vec<String> = tab
            .file()
            .expect("file fixture")
            .selection()
            .iter()
            .filter_map(|id| {
                tab.file()
                    .expect("file fixture")
                    .session()
                    .entry(*id)
                    .map(|r| r.name)
            })
            .collect();
        assert!(
            selected.contains(&selected_a.to_owned()),
            "fixture selection {selected_a} must rebind, got {selected:?}"
        );
        assert!(
            selected.contains(&selected_b.to_owned()),
            "fixture selection {selected_b} must rebind, got {selected:?}"
        );
        assert!(
            !selected.iter().any(|n| n == missing),
            "missing basename {missing} must be dropped, got {selected:?}"
        );
        assert_eq!(
            selected.len(),
            2,
            "only present fixture names should remain selected"
        );

        // The rebind files these ids under the enumeration they were
        // resolved from (`Tab::adopt_epoch_of`), so a file command must be
        // able to act on them. Without that bookkeeping a restored tab can
        // come up holding current ids under a stale epoch and refuse
        // everything the user restored — the selection-model spec's
        // "A restored session's cursor and selection are usable".
        let mut chosen: Vec<String> = ws
            .chosen_paths()
            .expect("a restored selection must be actionable")
            .iter()
            .map(|path| {
                path.segments()
                    .last()
                    .map(|name| name.display())
                    .unwrap_or_default()
            })
            .collect();
        chosen.sort();
        assert_eq!(
            chosen,
            vec![selected_a.to_owned(), selected_b.to_owned()],
            "the restored selection is what a file command must act on"
        );
    }

    /// F66: a tab whose saved path cannot be opened falls back to the
    /// caller's safe local root — correct and specified — but used to apply
    /// the cursor and selection basenames saved for the directory it did NOT
    /// open.
    ///
    /// The fixture is discriminating in the one way that matters: the safe
    /// root CONTAINS entries named exactly like the saved cursor
    /// (`notes.txt`) and the saved selection (`src`). Without that collision
    /// the test passes against the defect, because the rebind would find
    /// nothing to bind either way. With it, the difference between fixed and
    /// unfixed is a cursor sitting on an unrelated real file at launch —
    /// where `Shift+Del` acts on whatever the cursor names — versus the no
    /// cursor a freshly opened tab has.
    ///
    /// The tail of the test pins the neighbours the fix deliberately leaves
    /// on the fallback branch: history is a list of PATHS, so which directory
    /// opened does not change what "back" means; sort and hidden-entry
    /// visibility are view preferences, not entry identity, so applying them
    /// to the fallback listing names no file. Only the basenames identify
    /// entries within one directory, and only they are discarded.
    #[test]
    fn a_tab_that_fell_back_adopts_no_cursor_or_selection_from_the_directory_it_did_not_open() {
        let safe_root = "/safe";
        let unreachable = "/gone";
        let cursor_name = "notes.txt";
        let selected_name = "src";
        let hidden_name = ".hidden";
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir(safe_root)
            // The collision: the safe root holds entries with the very names
            // saved for the unreachable directory.
            .file(&format!("{safe_root}/{cursor_name}"), 1)
            .dir(&format!("{safe_root}/{selected_name}"))
            .hidden_file(&format!("{safe_root}/{hidden_name}"), 1)
            .build();
        let fixture = Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file(unreachable.to_owned()),
                    cursor_name: Some(cursor_name.to_owned()),
                    selected_names: vec![selected_name.to_owned()],
                    history_back: vec![quickthorn_api::PaneRoute::file("/".to_owned())],
                    history_forward: vec![quickthorn_api::PaneRoute::file(unreachable)],
                    // Distinct from the table default (Name/Asc) and from the
                    // saved-view tests' values, so these assertions cannot pass
                    // on a no-op restore.
                    sort_key: quickthorn_api::SortKey::Size,
                    sort_direction: quickthorn_api::SortDirection::Desc,
                    show_hidden: true,
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file(safe_root.to_owned()),
                    ..TabSession::default()
                }],
            },
        };
        let (_dir, store) = store_with_session(&fixture);

        let mut ws = Workspace::open_from_session(mounts(vfs), store, vp(safe_root))
            .expect("restore must open with per-tab fallback");
        wait_workspace(&ws);
        ws.apply_pending_session_rebinds();

        let tab = ws.column(PaneSide::Left).active();
        assert_eq!(
            tab.file().expect("file fixture").path().display(),
            safe_root,
            "fixture assumption: the unreachable tab must have fallen back to the safe root"
        );
        let listed: Vec<String> = tab
            .file()
            .expect("file fixture")
            .session()
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|row| row.name)
            .collect();
        assert!(
            listed.contains(&cursor_name.to_owned()) && listed.contains(&selected_name.to_owned()),
            "fixture must collide: the safe root has to list {cursor_name} and \
             {selected_name} for this test to discriminate, got {listed:?}"
        );

        let landed = tab
            .file()
            .expect("file fixture")
            .cursor()
            .and_then(|id| tab.file().expect("file fixture").session().entry(id))
            .map(|row| row.name);
        assert_eq!(
            landed, None,
            "a tab showing the safe root must not adopt the cursor saved for \
             {unreachable}; it landed on the same-named entry in {safe_root}"
        );
        let selected: Vec<String> = tab
            .file()
            .expect("file fixture")
            .selection()
            .iter()
            .filter_map(|id| {
                tab.file()
                    .expect("file fixture")
                    .session()
                    .entry(*id)
                    .map(|row| row.name)
            })
            .collect();
        assert!(
            selected.is_empty(),
            "a tab showing the safe root must not adopt the selection saved for \
             {unreachable}, got {selected:?}"
        );

        // The neighbours: still applied on the fallback branch, by design.
        assert_eq!(
            tab.history().back().to_vec(),
            fixture.left.tabs[0].history_back,
            "history is a list of paths, not names — a fallback does not \
             invalidate it, so seeding must still happen"
        );
        assert_eq!(
            tab.history().forward().to_vec(),
            fixture.left.tabs[0].history_forward,
            "the forward stack seeds on a fallback too — it can still lead back \
             to the saved path once it is reachable"
        );
        assert_eq!(
            tab.file().expect("file fixture").session().sort(),
            (
                crate::listing::SortKey::Size,
                crate::listing::SortDirection::Desc
            ),
            "sort is a view preference, not entry identity: the saved sort still \
             applies to a fallback listing"
        );
        assert!(
            tab.file().expect("file fixture").session().show_hidden(),
            "hidden-entry visibility is a view preference too and still applies"
        );
        assert!(
            listed.contains(&hidden_name.to_owned()),
            "the fallback listing must genuinely include the hidden entry, not \
             merely report show_hidden(), got {listed:?}"
        );
    }

    /// F66, the route a naive fix misses. `parse_tab_path` returns `None` for
    /// a malformed saved path and `unwrap_or_else` substitutes the safe root
    /// **before any open is attempted** — so the open succeeds and the opened
    /// path equals the preferred one. A guard phrased as "did we open the
    /// path we preferred?" reports a match here and applies the names anyway.
    /// Same colliding fixture as the failed-open case.
    ///
    /// The malformed value is a non-absolute path, which is what
    /// `VPath::parse` rejects for a non-empty string (a session written on
    /// another platform, or hand-edited). An *absent* path cannot reach here:
    /// `SessionStore::load` already substitutes `DEFAULT_TAB_PATH` (`/`) for
    /// an empty or missing field, so `parse_tab_path`'s empty check is
    /// defensive only.
    #[test]
    fn an_unparseable_saved_path_is_a_fallback_even_though_its_open_succeeded() {
        let safe_root = "/safe";
        let cursor_name = "notes.txt";
        let selected_name = "src";
        // This test's whole value is that it traverses the `Ok` arm — the saved
        // path is substituted BEFORE any open, so the open succeeds and
        // `path == preferred`. That is the route a guard phrased as "did we
        // open what we preferred?" lets through. If `VPath::parse` ever
        // accepted relative input, the string below would parse, the open
        // would fail against this fixture, the `Err` arm would fire, and this
        // test would stay green while silently becoming a duplicate of
        // `a_tab_that_fell_back_…`. Pin the assumption rather than rely on it.
        assert!(
            parse_tab_path("home/me/proj").is_none(),
            "fixture assumption: the saved path must fail to PARSE, not merely fail to open"
        );
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir(safe_root)
            .file(&format!("{safe_root}/{cursor_name}"), 1)
            .dir(&format!("{safe_root}/{selected_name}"))
            .build();
        // The version-2 writer validates routes, so this store cannot be
        // produced by `SessionStore::save` any more — an unparseable path
        // reaches core only from a legacy version-1 file (hand-edited, or
        // written on another platform), which the legacy reader still accepts
        // verbatim. Written as raw bytes for exactly that reason.
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::at(dir.path().join("session.toml"));
        std::fs::write(
            store.path(),
            format!(
                "version = 1\nactive_side = 'left'\n\
                 [[left.tabs]]\npath = 'home/me/proj'\n\
                 cursor_name = '{cursor_name}'\nselected_names = ['{selected_name}']\n\
                 [[right.tabs]]\npath = '{safe_root}'\n"
            ),
        )
        .expect("legacy fixture");
        let _dir = dir;

        let mut ws = Workspace::open_from_session(mounts(vfs), store, vp(safe_root))
            .expect("an unusable saved path must not abort open");
        wait_workspace(&ws);
        ws.apply_pending_session_rebinds();

        let tab = ws.column(PaneSide::Left).active();
        assert_eq!(
            tab.file().expect("file fixture").path().display(),
            safe_root,
            "fixture assumption: an unparseable saved path opens the safe root"
        );
        let listed: Vec<String> = tab
            .file()
            .expect("file fixture")
            .session()
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|row| row.name)
            .collect();
        assert!(
            listed.contains(&cursor_name.to_owned()) && listed.contains(&selected_name.to_owned()),
            "fixture must collide: the safe root has to list {cursor_name} and \
             {selected_name} for this test to discriminate, got {listed:?}"
        );

        let landed = tab
            .file()
            .expect("file fixture")
            .cursor()
            .and_then(|id| tab.file().expect("file fixture").session().entry(id))
            .map(|row| row.name);
        assert_eq!(
            landed, None,
            "a tab whose saved path never parsed is a fallback too — the names \
             were saved for some other directory, so nothing may be bound here"
        );
        let selected: Vec<String> = tab
            .file()
            .expect("file fixture")
            .selection()
            .iter()
            .filter_map(|id| {
                tab.file()
                    .expect("file fixture")
                    .session()
                    .entry(*id)
                    .map(|row| row.name)
            })
            .collect();
        assert!(
            selected.is_empty(),
            "an unparseable saved path must discard the saved selection too, got {selected:?}"
        );
    }

    #[test]
    fn flush_session_writes_current_paths_and_tabs_to_disk() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/start")
            .dir("/nav")
            .dir("/extra")
            .build();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.toml");
        let store = SessionStore::at(&path);

        let mut ws = Workspace::new(mounts(vfs), vp("/start"), vp("/start")).expect("open");
        wait_workspace(&ws);
        ws.set_session_store(store);
        ws.navigate(PaneSide::Left, vp("/nav"))
            .expect("navigate left");
        wait_complete(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        ws.new_tab(PaneSide::Left).expect("open tab");
        // New tab duplicates active path (/nav); move it to /extra so the
        // flushed structure is discriminating (two distinct left paths).
        ws.navigate(PaneSide::Left, vp("/extra"))
            .expect("navigate new tab");
        wait_complete(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        ws.set_active_side(PaneSide::Right);

        ws.flush_session().expect("flush must write");

        let loaded = SessionStore::at(&path).load().expect("reload");
        assert_eq!(loaded.active_side, PaneSide::Right);
        assert_eq!(loaded.left.tabs.len(), 2);
        assert_eq!(
            loaded.left.tabs[0].route.file_path().expect("file fixture"),
            "/nav"
        );
        assert_eq!(
            loaded.left.tabs[1].route.file_path().expect("file fixture"),
            "/extra"
        );
        assert_eq!(loaded.left.active_tab, 1);
        assert_eq!(
            loaded.right.tabs[0]
                .route
                .file_path()
                .expect("file fixture"),
            "/start"
        );
    }

    /// workspace-session / session-store spec: sort key/direction and
    /// hidden-entry visibility are "written on capture" — the runtime caller
    /// is `capture_tab` (via `Workspace::flush_session` ->
    /// `capture_session`). Proves capture on a genuinely live tab (not a
    /// hand-built `TabSession` fixture): change the live sort and visibility
    /// through the same `ListingSession` setters a real UI action would use,
    /// flush, and read the persisted fields back off disk.
    #[test]
    fn flush_session_captures_live_sort_key_direction_and_show_hidden() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/visible.txt", 1)
            .hidden_file("/a/.secret", 1)
            .build();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.toml");
        let store = SessionStore::at(&path);

        let mut ws = Workspace::new(mounts(vfs), vp("/a"), vp("/a")).expect("open");
        wait_workspace(&ws);
        ws.set_session_store(store);

        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .set_sort(
                crate::listing::SortKey::Size,
                crate::listing::SortDirection::Desc,
            );
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .set_show_hidden(true);
        wait_complete(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        ws.flush_session().expect("flush must write");

        let loaded = SessionStore::at(&path).load().expect("reload");
        assert_eq!(loaded.left.tabs[0].sort_key, quickthorn_api::SortKey::Size);
        assert_eq!(
            loaded.left.tabs[0].sort_direction,
            quickthorn_api::SortDirection::Desc
        );
        assert!(loaded.left.tabs[0].show_hidden);
        // Sibling tab (right pane) untouched by the left tab's live change —
        // capture reads each tab's OWN state, not a workspace-wide setting.
        assert_eq!(loaded.right.tabs[0].sort_key, quickthorn_api::SortKey::Name);
        assert_eq!(
            loaded.right.tabs[0].sort_direction,
            quickthorn_api::SortDirection::Asc
        );
        assert!(!loaded.right.tabs[0].show_hidden);
    }

    /// End-to-end capture -> restore round trip through genuinely live
    /// listings on both sides, per "Runtime integrity": a restored tab must
    /// actually list in the saved order with the saved visibility, not
    /// merely report that a field round-tripped. Sets live sort/visibility
    /// through `ListingSession` setters (capture's real caller), flushes,
    /// then opens a SECOND, independent `Workspace` from the same store
    /// (restore's real caller) and asserts the new workspace's actual
    /// listing rows — not just the `sort()`/`show_hidden()` accessors.
    #[test]
    fn capture_then_restore_round_trips_genuine_listing_order_and_visibility() {
        fn vfs_fixture() -> FakeVfs {
            FakeVfs::builder()
                .dir("/a")
                .file("/a/a-small.txt", 1)
                .file("/a/b-large.txt", 300)
                .file("/a/c-mid.txt", 50)
                .hidden_file("/a/.secret", 1)
                .build()
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.toml");

        let mut first = Workspace::new(mounts(vfs_fixture()), vp("/a"), vp("/a")).expect("open");
        wait_workspace(&first);
        first.set_session_store(SessionStore::at(&path));
        first
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .set_sort(
                crate::listing::SortKey::Size,
                crate::listing::SortDirection::Desc,
            );
        first
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .set_show_hidden(true);
        wait_complete(
            first
                .column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        first.flush_session().expect("flush must write");
        drop(first);

        let restored =
            Workspace::open_from_session(mounts(vfs_fixture()), SessionStore::at(&path), vp("/a"))
                .expect("restore must open");
        wait_workspace(&restored);

        assert!(
            restored
                .column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .show_hidden(),
            "restored tab must show its saved hidden-entry visibility"
        );
        let rows: Vec<String> = restored
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .query_window(0, 10)
            .rows
            .into_iter()
            .map(|row| row.name)
            .collect();
        assert_eq!(
            rows,
            vec!["b-large.txt", "c-mid.txt", ".secret", "a-small.txt"],
            "restored tab must genuinely list all entries (including the hidden \
             one) in the saved Size/Desc order (ties broken by name ascending: \
             `.secret` and `a-small.txt` both have size 1), not just report \
             matching accessors"
        );
    }

    #[test]
    fn drop_flushes_dirty_session_without_waiting_for_debounce() {
        let vfs = FakeVfs::builder().dir("/").dir("/a").dir("/b").build();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.toml");
        // Pre-seed so a no-op Drop cannot look like success against a missing file.
        let store = SessionStore::at(&path);
        store
            .save(&Session {
                active_side: PaneSide::Left,
                quick_view_enabled: false,
                left: PaneSession {
                    active_tab: 0,
                    tabs: vec![TabSession {
                        route: quickthorn_api::PaneRoute::file("/a".to_owned()),
                        ..TabSession::default()
                    }],
                },
                right: PaneSession {
                    active_tab: 0,
                    tabs: vec![TabSession {
                        route: quickthorn_api::PaneRoute::file("/a".to_owned()),
                        ..TabSession::default()
                    }],
                },
            })
            .expect("seed");

        {
            let mut ws = Workspace::new(mounts(vfs), vp("/a"), vp("/a")).expect("open");
            wait_workspace(&ws);
            ws.set_session_store(SessionStore::at(&path));
            ws.navigate(PaneSide::Left, vp("/b")).expect("dirty nav");
            wait_complete(
                ws.column(PaneSide::Left)
                    .active()
                    .file()
                    .expect("file fixture")
                    .session(),
            );
            // Drop immediately — must not wait for SESSION_DEBOUNCE.
        }

        let loaded = SessionStore::at(&path).load().expect("reload after drop");
        assert_eq!(
            loaded.left.tabs[0].route.file_path().expect("file fixture"),
            "/b",
            "Drop must flush dirty navigation before debounce elapses"
        );
    }

    #[test]
    fn corrupt_store_opens_defaults_and_surfaces_load_error() {
        let vfs = FakeVfs::builder().dir("/").dir("/safe").build();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.toml");
        std::fs::write(&path, "this is not [ valid toml").expect("write corrupt");
        let store = SessionStore::at(&path);

        let ws = Workspace::open_from_session(mounts(vfs), store, vp("/safe"))
            .expect("corrupt store must not abort open");
        assert_eq!(ws.active_side(), PaneSide::Left);
        assert_eq!(ws.column(PaneSide::Left).tabs().len(), 1);
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path()
                .display(),
            "/safe"
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path()
                .display(),
            "/safe"
        );
        let err = ws
            .session_load_error()
            .expect("corrupt load must surface a reason");
        assert!(
            err.contains("session.toml") || err.contains("parse"),
            "load error should name the problem, got: {err}"
        );
    }

    /// F60, persistence half (found by review): capturing the session in the
    /// window after a `Rescan` used to resolve cursor and selection ids with
    /// `session().entry()`, which does not check the epoch — so the snapshot
    /// recorded the ALIASED basenames.
    ///
    /// That is worse than leaking past the guard. On the next launch
    /// `try_rebind_pending` binds those names to live ids in a current
    /// epoch, leaving nothing for the epoch check to refuse: `chosen_paths`
    /// then resolves them and a destructive command acts on files the user
    /// never chose. The transient window becomes a persisted one.
    ///
    /// The fixture discriminates the same way the rest of this change's do —
    /// `aaa` sorts first in enumeration order, so the id the cursor and the
    /// selection hold names `b.txt` after the rescan, while the user chose
    /// `c.txt`. The assertion is on what LANDS IN THE SNAPSHOT, and it fails
    /// on the aliased name specifically, not merely on "something changed".
    #[test]
    fn a_session_snapshot_after_a_rescan_persists_no_aliased_names() {
        // Guards the epoch path a rescan no longer takes (2026-11-17 reconcile).
        crate::session::use_superseding_rescans_on_this_thread();
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/a")
                .file("/a/b.txt", 1)
                .file("/a/c.txt", 1)
                .build(),
        );
        let script = vfs.watch_script(&vp("/a"));
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&vfs) as Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync>,
        );
        let mut ws = Workspace::new(table, vp("/a"), vp("/a")).expect("workspace must open");
        wait_workspace(&ws);

        // Cursor and selection on c.txt — what the user actually chose.
        let tab = ws.column(PaneSide::Left).active();
        let total = tab
            .file()
            .expect("file fixture")
            .session()
            .query_window(0, u32::MAX)
            .total;
        let chosen = (0..total)
            .filter_map(|i| tab.file().expect("file fixture").session().id_at(i))
            .find(|id| {
                tab.file()
                    .expect("file fixture")
                    .session()
                    .entry(*id)
                    .map(|row| row.name)
                    .as_deref()
                    == Some("c.txt")
            })
            .expect("c.txt must be listed");
        {
            let tab = ws.column_mut(PaneSide::Left).active_mut();
            tab.file_mut()
                .expect("file fixture")
                .set_cursor(Some(chosen));
            tab.file_mut()
                .expect("file fixture")
                .selection_mut()
                .insert(chosen);
        }
        assert_eq!(
            ws.session_snapshot().left.tabs[0].cursor_name.as_deref(),
            Some("c.txt"),
            "fixture assumption: the snapshot names the chosen entry before the rescan"
        );

        quickthorn_vfs::VfsProvider::mkdir(&*vfs, &vp("/a/aaa")).expect("mkdir must succeed");
        script.emit(quickthorn_vfs::WatchEvent {
            path: vp("/a"),
            kind: quickthorn_vfs::WatchEventKind::Rescan,
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        while ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .enumeration_epoch()
            == 0
        {
            assert!(Instant::now() < deadline, "the rescan never landed");
            std::thread::yield_now();
        }
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .entry(chosen)
                .map(|row| row.name)
                .as_deref(),
            Some("b.txt"),
            "fixture must discriminate: the held id must name a different file \
             after the rescan"
        );

        let snapshot = ws.session_snapshot();
        let tab = &snapshot.left.tabs[0];
        assert_eq!(
            tab.cursor_name, None,
            "a cursor id from a superseded enumeration must persist as no \
             cursor at all — persisting `b.txt` would rebind it to a live id \
             on the next launch, past every epoch check"
        );
        assert!(
            tab.selected_names.is_empty(),
            "a selection from a superseded enumeration must persist as empty, \
             got {:?}",
            tab.selected_names
        );
    }
}
