//! The workspace: two pane columns, each with its own tab strip, plus a
//! workspace-level active side (Task 5.1) — `docs/ARCHITECTURE.md`'s
//! `workspace-session` spec.
//!
//! # Layout
//! - [`pane`] — [`PaneColumn`]: one side's ordered tab strip + active index.
//! - [`tab`] — [`Tab`]: a [`crate::ListingSession`], cursor, selection set,
//!   and directory history, all owned together (Task 5.2).
//! - [`history`] — [`History`]: per-tab back/forward stacks (Task 5.5).
//! - [`events`] — [`EventBus`]/[`TaggedEvent`]: fan-in of every tab's
//!   session events, tagged with pane + tab (Task 5.8).
//! - [`hotlist`] — [`Hotlist`]: ordered named directory shortcuts, loaded
//!   from and immediately written to an attached [`crate::HotlistStore`].
//! - [`navigation`] — `impl Workspace`: enter/parent/root/refresh/swap/
//!   open-in-other-pane, quick filter, sort, and directory history
//!   (Tasks 5.3, 5.4, 5.5).
//! - [`lifecycle`] — `impl Workspace`: new/close/next/prev tab, set active
//!   tab (Task 5.6).
//! - [`cursor`] — `impl Workspace`: cursor movement — up/down/first/last/
//!   page_up/page_down/to, on the active view (post sort and filter).
//! - [`selection`] — `impl Workspace`: the six `select.*` commands (Task
//!   6.4-6.6) — [`tab::Tab`] owns selection storage (`selection`/
//!   `selection_mut`, already clearing it on navigate and, since Task 6.3,
//!   on a `Rescan`); this module owns the toggle/pattern/invert/select-all
//!   behavior plus the cancellable background directory-size job.
//! - [`commands`] — [`commands::build_registry`]: wires the navigation/
//!   lifecycle/hotlist/filter/selection methods above onto
//!   [`crate::phase2a_commands`]'s ids (Task 5.4's registry half).
//! - [`locations`] — OS drive + connected-remote Locations registry
//!   (`locations.list` / `locations.open` / `locations.connect` /
//!   `locations.disconnect` / `locations.discover`) fed by an injectable
//!   [`quickthorn_platform::drives::DriveCache`] plus in-process remote mounts and
//!   an injectable [`quickthorn_platform::discovery::DiscoveryProbe`].
//! - [`connections`] — saved-connection TOML store wiring
//!   (`connections.list` / `save` / `delete` / `connect` plus the stable-ID
//!   `create` / `update` / `rename` / `forget` mutations) and best-effort
//!   [`Workspace::run_auto_reconnect`].
//! - [`find`] — active [`crate::FindSession`] (`find.start` / `cancel` /
//!   `jump` / `feed_to_listbox`).
//! - [`view`] — active [`crate::ViewerSession`] (`view.open` / `close` /
//!   `set_mode` / `goto` + window queries).
//! - [`edit`] — external editor open (`file.edit`) via injectable
//!   [`quickthorn_platform::editor::EditorLauncher`].
//! - [`terminal`] — external terminal open (`shell.open_terminal`) via
//!   injectable [`quickthorn_platform::terminal::TerminalLauncher`].
//! - [`open_system`] — OS default handler opens (`file.open_system` and
//!   `locations.open_smb_assist`) via injectable
//!   [`quickthorn_platform::opener::SystemOpener`].
//! - [`quick_view`] — quick-view overlay (`view.quick_toggle` + sync /
//!   window queries), independent of the F3 [`view`] session.
//! - [`session_persist`] — open/restore from [`crate::SessionStore`],
//!   capture, dirty tracking, debounce flush, and Drop flush.
//!
//! `nav.history_list`, `palette.open`, `panel.drive_menu`, `ui.settings_open`,
//! and `ui.help_open` are wired as successful no-ops in [`commands`] so
//! frontends can open overlays after `Ok` without mutating workspace state.
//! Drive selection's product path remains `locations.list` +
//! `locations.open` (frontend-rendered from the list, or later
//! `Query::Locations`).

mod activation;
pub use activation::{FavoriteActivation, FavoriteActivationOutcome};
mod missing_creation;
pub use missing_creation::{MissingFolderPreparation, MissingFolderPreparationOutcome};
mod activate;
mod arrival;
mod catalogue;
mod chrome;
mod compare_dirs;
mod connection_attempts;
mod connections;
mod cursor;
mod directory_sync;
mod dropped_favorites;
mod edit;
mod edit_session;
pub use edit_session::{EditSessionError, EditSessionRecord, EditSessionState};
mod events;
#[cfg(test)]
mod favorite_capture_tests;
mod favorite_health;
#[cfg(test)]
mod favorite_observation_tests;
mod file_diff;
mod health_settings;
#[cfg(test)]
mod multi_rename_undo_tests;
mod quick_search;
pub use health_settings::{FavoriteHealthSettingsOutcome, PreparedFavoriteHealthSettings};
mod favorite_relocation;
pub use favorite_relocation::{FavoriteRelocationCompletion, FavoriteRelocationPreparation};
mod favorites_import;
pub(crate) mod favorites_interchange_commands;
pub use favorites_interchange_commands::{
    FavoritesInterchangeWrite, FavoritesInterchangeWriteOutcome,
};
mod file_properties;
mod file_tools;
pub use favorites_import::{
    select_favorites_import_candidates, validate_favorites_import_bindings,
    FavoritesImportSelection, FavoritesImportWorkers, FavoritesImportWrite,
    FavoritesImportWriteOutcome,
};
mod enrichment;
#[cfg(test)]
mod enrichment_tests;
mod fed_view;
mod find;
mod find_index;
mod folder_identity_work;
#[cfg(test)]
mod folder_identity_work_tests;
mod folder_navigation;
mod git_changes;
mod git_file_diff;
mod git_history;
mod git_markers;
mod git_revision;
mod git_staging;
mod git_worktrees;
mod pane_view;
mod svn_changes;
#[cfg(test)]
mod svn_workspace_tests;
mod tree_commands;
mod tree_follow;
mod user_commands;
pub use folder_navigation::{project_folder_open_args, ProjectPlaceActivation, ProjectPlaceProbe};
pub use tree_commands::FolderTreeLayout;
mod folder_outline;
mod folder_remotes;
mod folders;
mod recent_store;
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub use folders::with_reversed_folder_order_for_test;
pub(crate) use folders::{
    prepare_replay_rows, ReplayCandidateCache, ReplayRows, MAX_RECENT_FOLDERS,
};
mod history;
mod hotlist;
mod interchange;
mod lifecycle;
mod locations;
mod managed;
mod multi_rename;
mod navigation;
mod network_shares;
mod open_system;
mod pane;
mod pick;
mod places;
mod project_places_cache;
mod project_places_runtime;
pub use pick::{PickControl, PickOutcome, PreparedPick};
mod quick_view;
mod quick_view_folder;
mod reconcile;
mod reveal;
pub use reveal::RevealOutcome;
mod saved_searches;
mod selection;
mod selection_summary;
mod session_persist;
mod shell_menu;
mod space_usage;
mod suggestions;
mod tab;
mod terminal;
pub(crate) mod timeline;
mod transfer;
mod trash;
mod vcs_quick_actions;
mod view;

pub(crate) mod archive_commands;
mod archive_passwords;
pub use quickthorn_api::ArchivePasswordRetention;
pub mod cmdline;
pub mod commands;

pub use activate::{merge_pending_executable_launch, PendingExecutableLaunch};
pub(crate) use connection_attempts::attempt_core_error;
pub use connection_attempts::{
    ConnectionAttemptAction, ConnectionAttemptBeginArgs, ConnectionAttemptCancelArgs,
    ConnectionAttemptError, ConnectionAttemptFailure, ConnectionAttemptFolder,
    ConnectionAttemptKeychainArgs, ConnectionAttemptKind, ConnectionAttemptOpen,
    ConnectionAttemptOpenArgs, ConnectionAttemptRetryArgs, ConnectionAttemptSaveIntent,
    ConnectionAttemptStage, ConnectionAttempts, ConnectionEndpoint, PendingConnectionAttempt,
    TerminalConnectionAttempt, DEFAULT_ATTEMPT_WINDOW, MAX_ATTEMPT_SETTLE, MAX_ATTEMPT_SUBSCRIBERS,
    MAX_ATTEMPT_WINDOW, MAX_PENDING_ATTEMPTS, MAX_RETAINED_ATTEMPTS, ROUTED_ATTEMPT_BASE,
};
pub use connections::{AutoReconnectOptions, AutoReconnectReport};
pub use dropped_favorites::{DroppedFavoriteOutcome, PreparedDroppedFavorite};
pub use events::{EventBus, EventSubscription, TaggedEvent, WorkspaceEvent};
pub use git_staging::{GitIndexActionKind, GitStageOutcome, GitStagePrompt, GIT_INDEX_UNDO_NOTICE};
pub use git_worktrees::{GitWorktreeItem, GitWorktreeOpenResult, GitWorktreesResult};
pub use history::History;
pub use hotlist::{FavoriteWrite, FavoriteWriteFailure, FavoriteWriteOutcome};
pub use hotlist::{Hotlist, HotlistEntry};
pub(crate) use interchange::{clipboard_offer_for, ClipboardOffer};
pub use locations::{
    normalize_discovered_result, ContinuousDiscoveryOptions, DiscoverServicesResult,
    DiscoveryCompletion, DiscoveryObservations, DiscoveryRoundStatus, RetainedObservation,
    SubscriberId, MAX_DISCOVERED_LOCATIONS, MAX_DISCOVERY_ERRORS, MAX_DISCOVERY_SUBSCRIBERS,
};
pub use network_shares::MAX_SHARE_BROWSE_SETTLE;
pub use open_system::{OpenIntent, OpenOutcome, MAX_OPEN_SETTLE, MAX_REPORTED_OPENS};
pub use pane::PaneColumn;
pub use places::PlaceOpenReceipt;
pub use reconcile::{
    CursorReconciliation, OperationReconciliation, ReconciliationOutcome, MAX_CAPTURED_OPERATIONS,
    MAX_CAPTURED_SOURCES,
};
pub(crate) use session_persist::classify_unavailable_cause;
pub use session_persist::{SessionTabRestoreFailure, WorkspaceRestoreReport};
pub use tab::{FileTab, Tab, TabId};
pub use transfer::{PreparedTransferValidation, TransferValidationOutcome};

use std::collections::HashMap;
use std::sync::Arc;

use quickthorn_platform::drives::DriveCache;
use quickthorn_vfs::{MountTable, MountedProvider, VPath};

use crate::clock::{Clock, SystemClock};
use crate::command::PaneSide;
use crate::connections::ConnectionStore;
use crate::error::{CoreError, Result};
use crate::find::FindSession;
use crate::locations::Location;
use crate::session::ListingSession;
use crate::viewer::ViewerSession;

/// Resolve `path` through `mounts` and open a fresh, watch-driven session on
/// it.
///
/// The one place every session this module opens comes from — initial
/// construction ([`Workspace::new`]/[`Workspace::new_with_clock`]), `tab.new`
/// ([`lifecycle`]), and every navigation ([`navigation`]) all funnel through
/// this. Kept as a plain function (not a `&self` method) so
/// [`Workspace::new_with_clock`] can call it before a `Workspace` exists yet.
///
/// [`MountedProvider::resolve`] hands back a PROVIDER-RELATIVE path (segments
/// past the mount point stripped — see its doc comment), and that is what
/// gets passed to [`ListingSession::open_with_watch`], so `session.path()`
/// is that relative path, not necessarily `path` itself. For
/// `MountTable::platform_local` on Unix (a single root mount) the two
/// coincide; on Windows, or any non-root mount, they can differ.
/// [`tab::Tab`] never reads `session.path()` for this reason — it tracks the
/// full logical path itself (`Tab::path`), updated only via
/// [`tab::Tab::apply_navigation`] from the `path` given here, never derived
/// from the session.
///
/// `open_with_watch`, not `open`: every tab a workspace opens gets live
/// filesystem patching (`ARCHITECTURE.md` §5.3) whenever its provider
/// supports it — [`ListingSession::open_with_watch`] degrades gracefully to
/// plain enumeration for a provider that doesn't (or whose `watch()` call
/// itself fails), so this is safe to call unconditionally rather than
/// branching on `provider.capabilities().watch` here too.
///
/// `locations` is the workspace's already-cached `Location` registry
/// (`Workspace::cached_drive_locations`, plus connected remotes where a
/// caller has them) — read-only input to
/// [`crate::listing_deadline::classify_listing_budget`], which this
/// function consults (against `path`, the LOGICAL path given here — see
/// below for why it must be this one and not the provider-relative path
/// [`open_resolved_session`] goes on to use) to choose the local or network
/// listing budget. Never probed or refreshed here: see that function's doc
/// comment.
///
/// Classification happens here rather than in [`open_resolved_session`]
/// because a cached `Location`'s root is a full logical path, and
/// [`MountedProvider::resolve`] can hand back a relative path shorter than
/// that root for any mount that isn't at the VPath root (an archive, a
/// nested SFTP mount, …) — matching a Location's root against that
/// shortened path can never find it, even when the untouched logical `path`
/// plainly falls under it.
///
/// That same class controls the synchronous preflight. Local targets must
/// pass `metadata` and be directories before a caller may replace a tab.
/// Network targets skip metadata and start their listing immediately; a bad
/// target is then reported by the background listing as `Failed`.
fn open_session(
    mounts: &MountedProvider,
    path: &VPath,
    clock: &Arc<dyn Clock>,
    locations: &[Location],
) -> Result<ListingSession> {
    open_session_with_refresh_cache(mounts, path, clock, locations, None, None)
}

fn open_session_with_refresh_cache(
    mounts: &MountedProvider,
    path: &VPath,
    clock: &Arc<dyn Clock>,
    locations: &[Location],
    previous: Option<&ListingSession>,
    known_dir_size: Option<crate::listing::KnownDirSizeLookup>,
) -> Result<ListingSession> {
    let (provider, relative) = mounts.resolve(path)?;
    let class = crate::listing_deadline::classify_listing_budget(provider.kind(), path, locations);
    let policy = crate::ListingBudgets::default().for_class(class);
    if class == crate::listing_deadline::ListingBudgetClass::Local {
        let meta = provider.metadata(&relative).map_err(CoreError::from)?;
        // A logical route through a directory link must also support refresh
        // and session restore. Reject broken links and links to files.
        let directory_link = matches!(
            meta.file_type,
            quickthorn_vfs::FileType::Symlink {
                target: Some(quickthorn_vfs::TargetKind::Dir)
            }
        );
        if !meta.is_dir() && !directory_link {
            return Err(CoreError::Vfs(quickthorn_vfs::VfsError::NotADirectory {
                path: relative.display(),
            }));
        }
    }
    if let Some(previous) = previous {
        ListingSession::open_refresh_with_watch(
            provider,
            relative,
            Arc::clone(clock),
            policy,
            previous,
            known_dir_size,
        )
    } else if known_dir_size.is_some() {
        ListingSession::open_with_watch_deadlines_and_known_dir_size(
            provider,
            relative,
            Arc::clone(clock),
            policy,
            known_dir_size,
        )
    } else {
        open_resolved_session(provider, relative, clock, policy)
    }
}

/// [`crate::ListingBudgets`]'s local or network [`ListingDeadlinePolicy`]
/// for a session on `path`, served by a provider of kind `provider_kind`,
/// given the workspace's cached `Location` registry.
fn resolve_listing_policy(
    provider_kind: quickthorn_vfs::ProviderKind,
    path: &VPath,
    locations: &[Location],
) -> crate::ListingDeadlinePolicy {
    let class = crate::listing_deadline::classify_listing_budget(provider_kind, path, locations);
    crate::ListingBudgets::default().for_class(class)
}

/// Open a listing through a provider already selected by one mount-table
/// resolution, applying an already-resolved `policy` ([`resolve_listing_policy`]
/// — remote restore ([`session_persist::open_sftp_session`]) computes its own,
/// since its provider kind is already known to be remote before it gets
/// here). Remote restore uses this after checking the provider kind so the
/// check and open cannot resolve through different mounts. This function
/// deliberately performs no metadata call: ordinary callers preflight Local
/// targets in [`open_session`], while this function's other caller has
/// already proved that its provider is remote.
fn open_resolved_session(
    provider: Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync>,
    relative: VPath,
    clock: &Arc<dyn Clock>,
    policy: crate::ListingDeadlinePolicy,
) -> Result<ListingSession> {
    ListingSession::open_with_watch_and_deadlines(provider, relative, Arc::clone(clock), policy)
}

/// Apply configured `[panel]` defaults (`show_hidden`, `sort_key`/
/// `sort_direction`) to a freshly opened `session` — shared by every place
/// that CREATES a tab ([`Self::new_with_clock_drives_and_settings`]'s
/// initial two tabs, [`lifecycle`]'s `tab.new`) and by navigation
/// ([`navigation`]'s `navigate_file_tab`, and a folder open that installs a
/// new listing into the current tab or a new one), never by a tab being
/// RESTORED (`session_persist`'s `open_restored_tab`, which does not call
/// this), per the workspace-session spec's "the configured defaults apply
/// to tabs being created, not to tabs being restored."
///
/// A freshly opened session already starts at `ListingTable`'s own defaults
/// (`show_hidden = false`, `sort = (Name, Asc)`, matching
/// [`crate::PanelSettings::default`] by construction — see that type's doc
/// comment), so each field only calls its setter when the configured value
/// differs from the default: this both matches the pattern already
/// established for `show_hidden` and avoids an unnecessary generation bump
/// / view rebuild for a no-op.
pub(super) fn apply_configured_panel_defaults(
    session: &ListingSession,
    settings: &crate::Settings,
) {
    if settings.panel.show_hidden {
        session.set_show_hidden(true);
    }
    let default_sort = crate::PanelSettings::default();
    if (settings.panel.sort_key, settings.panel.sort_direction)
        != (default_sort.sort_key, default_sort.sort_direction)
    {
        session.set_sort(
            crate::dispatch::to_core_sort_key(settings.panel.sort_key),
            crate::dispatch::to_core_sort_direction(settings.panel.sort_direction),
        );
    }
}

/// `"left"`/`"right"` for error messages — [`PaneSide`] has no `Display`
/// impl of its own (see its doc comment), so every module in this crate
/// that needs to name a side in an error message shares this one spelling.
fn side_label(side: PaneSide) -> &'static str {
    match side {
        PaneSide::Left => "left",
        PaneSide::Right => "right",
    }
}

/// Two pane columns (left, right), each with its own tab strip, plus which
/// side is active. The dispatch context navigation/tab/history/hotlist/
/// filter commands run against (see [`commands::build_registry`]).
pub struct Workspace {
    git_changes: git_changes::GitChanges,
    /// Column-set cells and thumbnails for visible rows.
    enrichment: enrichment::Enrichment,
    svn_changes: svn_changes::SvnChanges,
    /// Lazy resolution inputs. Configuration and cached queries never read them;
    /// explicit resolution workers clone the handles before releasing the lock.
    environment: Arc<dyn crate::EnvLookup>,
    known_folders: Arc<dyn crate::KnownFolders>,
    local_calendar: Arc<dyn crate::LocalCalendar>,
    dropped_favorite: Option<dropped_favorites::PendingDroppedFavorite>,
    dropped_inspection: Arc<std::sync::atomic::AtomicBool>,
    transfer: transfer::TransferState,
    file_tools: file_tools::FileTools,
    /// Shared mounted facade — same interior table a frontend will pass to
    /// `Engine::open` via [`Self::mounted_provider`] / [`Self::vfs_provider`].
    mounts: MountedProvider,
    archive_passwords: Arc<archive_passwords::ArchivePasswordStore>,
    archive_password_retention: ArchivePasswordRetention,
    folder_tree: Option<crate::folder_tree::FolderTree>,
    folder_tree_layout: FolderTreeLayout,
    folder_tree_focus: Option<crate::folder_tree::TreeViewId>,
    left: PaneColumn,
    right: PaneColumn,
    active_side: PaneSide,
    hotlist: Hotlist,
    favorite_state: hotlist::FavoriteState,
    favorite_health: favorite_health::Runtime,
    import_previews: favorites_import::ImportPreviews,
    folder_state: Arc<folders::FolderState>,
    folder_work: folder_navigation::FolderWork,
    /// The latest pair or group activation, for Undo open (favorite-places).
    /// Session memory only; never persisted.
    place_receipt: Option<places::PlaceOpenReceipt>,
    /// Durable hotlist store. `None` keeps read/query/go available for
    /// focused workspaces, but `hotlist.add` refuses rather than claiming an
    /// in-memory-only favorite was saved.
    hotlist_store: Option<crate::HotlistStore>,
    file_color_store: Option<crate::file_colors::FileColorStore>,
    file_colors: crate::file_colors::FileColorSnapshot,
    /// Durable folder-suggestions store, shared with the `quickthorn-suggestions`
    /// thread. An empty store leaves session recents on their own path:
    /// visits are not learned and drop does not promote them.
    suggestions: std::sync::Arc<suggestions::SuggestionsState>,
    /// Child and parent navigation set this so the queued visit is `adjacent`.
    /// History mode supplies `history` when it is empty.
    visit_origin_override: std::sync::Mutex<Option<crate::suggestions::VisitOrigin>>,
    /// Durable saved-search store (`saved-searches.json`). `None` refuses
    /// every saved-search operation with a typed I/O error rather than
    /// keeping searches in memory only.
    saved_search_store: Option<crate::SavedSearchStore>,
    /// Why the last recent-search recording failed (workspace-find-redesign
    /// 7.2); `None` after one succeeds or the history is cleared. Reported
    /// by `Query::RecentSearches` — a failed recording never fails the
    /// search it followed.
    recent_record_error: Option<String>,
    bus: EventBus,
    /// The operation queue, once a frontend has attached one.
    ///
    /// `Option` because a workspace is useful without it — every read-only
    /// path, and every test that has no business starting worker threads,
    /// runs with none. A job command arriving at a workspace with no engine
    /// is refused with a typed error rather than silently accepted, since a
    /// caller that submitted a copy and got success back would have every
    /// reason to believe files were moving.
    engine: Option<std::sync::Arc<quickthorn_ops::Engine>>,
    managed: managed::ManagedWorkspace,
    /// Monotonic counter handing out every [`TabId`] this workspace ever
    /// assigns — never reused, even across tab closes (see [`TabId`]'s doc
    /// comment on why reuse would be a correctness hazard for the event
    /// bus).
    next_tab_id: u64,
    /// Outstanding `select.toggle_size` jobs, keyed by the tab they were
    /// started against. [`navigation::navigate_tab`] removes a tab's entry
    /// on every navigation, and [`cursor::Workspace::active_tab_mut`] on a
    /// reconciled `Rescan`, dropping the handle and cancelling its jobs —
    /// see [`selection::SizeJobHandle`]'s doc comment.
    size_jobs: HashMap<TabId, selection::SizeJobHandle>,
    /// Each pane can retain one scan. Covered folders share its results.
    usage: HashMap<PaneSide, Arc<crate::usage::UsageScan>>,
    /// Each listing has a single writer, even where scan roots overlap.
    usage_listings: HashMap<TabId, (PaneSide, VPath, u64)>,
    #[cfg(test)]
    usage_lookup_count: Arc<std::sync::atomic::AtomicUsize>,
    /// Source of `now()` for every session this workspace opens
    /// ([`open_session`]) — [`SystemClock`] by default ([`Self::new`]);
    /// [`Self::new_with_clock`] lets a caller (tests wanting deterministic
    /// watch-debounce timing) supply their own.
    clock: Arc<dyn Clock>,
    /// Project-places discovery. Its workers call the provider without this lock.
    project_places: project_places_runtime::Runtime,
    /// Platform drive / mount enumeration cache behind `locations.*`.
    /// Production uses [`DriveCache::native`]; tests inject a fake probe via
    /// [`Self::new_with_drives`].
    drives: DriveCache,
    /// Connected remote Locations (SFTP, …), keyed by Location id.
    remote_locations: HashMap<String, Location>,
    pub(crate) remote_route_identities: HashMap<String, quickthorn_api::RemoteRouteIdentity>,
    /// Credential store for remote passwords (OS keychain in production).
    credentials: Arc<dyn quickthorn_platform::credentials::CredentialStore>,
    /// The SFTP provider connect an attempt worker runs. Production runs
    /// [`quickthorn_vfs::SftpProvider::connect`]; tests inject a counting or
    /// delayed connector through [`Self::set_sftp_connector`] so an
    /// off-lock connect is observable without a live server.
    sftp_connector: Arc<connection_attempts::StubSftpConnector>,
    /// LAN discovery probe behind `locations.discover`.
    /// Production uses [`quickthorn_platform::discovery::LanDiscoveryProbe`];
    /// tests inject [`quickthorn_platform::discovery::FakeDiscovery`].
    discovery: Arc<dyn quickthorn_platform::discovery::DiscoveryProbe>,
    /// Explicit bounded OS share browse/disconnect service.
    smb_network: Arc<dyn quickthorn_platform::smb_network::SmbNetwork>,
    share_browses: std::collections::BTreeMap<String, network_shares::CachedBrowse>,
    /// The newest in-flight browse per canonical host — the "server
    /// generation" a completion is reconciled against. A newer request
    /// cancels and replaces the entry it finds here.
    share_browse_pending: std::collections::BTreeMap<String, network_shares::PendingBrowse>,
    /// Off-lock browse workers report here; the workspace applies them under
    /// its own lock via [`Workspace::take_share_browse_completions`].
    share_browse_tx: std::sync::mpsc::Sender<network_shares::BrowseCompletion>,
    share_browse_rx: std::sync::mpsc::Receiver<network_shares::BrowseCompletion>,
    /// Browse workers that have not reported yet, including superseded ones.
    share_browse_outstanding: usize,
    /// Bounded, observable connection attempts (`connections.attempt.*`):
    /// caller-named ids, typed stages, generations and retained terminal
    /// outcomes. Provider/OS work runs on a worker without this workspace
    /// (see [`connection_attempts`]), so a held remote leaves local commands
    /// usable; [`Workspace::take_attempt_completions`] applies the results
    /// under the workspace lock.
    connection_attempts: connection_attempts::ConnectionAttempts,
    /// Ids for the legacy coordinator routes, which cannot ask a caller for
    /// one: the assist and saved-connect commands name no attempt, so core
    /// mints one from the namespace reserved for routed attempts
    /// ([`connection_attempts::ROUTED_ATTEMPT_BASE`]), out of reach of a
    /// caller-named wire id.
    next_routed_attempt: u64,
    /// Attempts [`Workspace::begin_auto_reconnect`] admitted without
    /// waiting, plus the accumulated settled report
    /// [`Workspace::poll_auto_reconnect`] reads back — see
    /// [`connections::PendingAutoReconnect`]. Startup readiness (local and
    /// catalogue tabs) must never be hostage to these settling.
    pending_auto_reconnect: connections::PendingAutoReconnect,
    /// Finished opens no host has read yet, bounded by
    /// [`open_system::MAX_REPORTED_OPENS`].
    reported_opens: Vec<quickthorn_api::OpenAttempt>,
    /// Finished assist opens not returned to a caller yet, drained by
    /// [`Workspace::take_open_completions`] /
    /// [`Workspace::settle_pending_opens`]. Each entry is the projection of a
    /// coordinator attempt result, never a second worker's report.
    pending_open_outcomes: Vec<open_system::OpenOutcome>,
    /// Shared bounded snapshot published by one-shot or continuous discovery.
    discovered_locations: locations::DiscoveryState,
    /// The one opt-in continuous discovery worker owned by this workspace.
    continuous_discovery: Option<locations::ContinuousDiscoveryWorker>,
    /// Optional saved-connections TOML store (`connections.*`). `None` means
    /// no persistence — list is empty; save/delete refuse with a typed error.
    connection_store: Option<ConnectionStore>,
    /// Optional user-settings TOML store (`Query::Settings` /
    /// `Command::UpdateSettings`). `None` means no persistence — both
    /// refuse with a typed error, mirroring [`Self::connection_store`].
    settings_store: Option<crate::SettingsStore>,
    /// Optional user keymap overrides TOML store (`Command::RebindKey` /
    /// `UnbindKey` / `ResetKeymap`). `None` means no persistence — every one
    /// of the three refuses with a typed error rather than silently
    /// succeeding, mirroring [`Self::settings_store`]. `handle_command` has
    /// no keymap parameter of its own (unlike `handle_query`), so this is
    /// what lets those three dispatch arms compose the keymap they need to
    /// read/write, from a store the caller resolved the same way it resolves
    /// [`Self::settings_store`].
    user_keymap_store: Option<crate::UserKeymapStore>,
    /// Hydrated scoped shortcuts; folder observations never reopen keymap files.
    folder_picker_bindings: quickthorn_api::FolderPickerBindings,
    /// Must match the map the caller composes for chord resolution.
    keymap_variant: crate::KeymapVariant,
    /// Optional session TOML writer (`Query::Session` /
    /// `Command::SessionFlush`). `None` means no persistence — flush
    /// refuses with a typed error, mirroring [`Self::settings_store`].
    session_writer: Option<std::sync::Arc<session_persist::SessionWriter>>,
    /// True when live state may be ahead of the last successful session
    /// write (debounce pending or unsaved mutation).
    session_dirty: bool,
    #[cfg(test)]
    session_capture_count: Arc<std::sync::atomic::AtomicU64>,
    /// Soft-fail reason when the session store could not be loaded at open
    /// (corrupt / unsupported version). Missing file is not an error.
    session_load_error: Option<String>,
    /// Active recursive find session (`find.*`), if any. It owns the result
    /// cursor (by hit id) `find.jump` falls back to, so the cursor goes with
    /// its search (workspace-find-redesign 7.4, reconciliation C7).
    find_session: Option<FindSession>,
    /// Wall clock and local zone `find.start` resolves date criteria with
    /// ([`Self::set_find_time`]).
    find_time: find::FindTime,
    find_index: find_index::FindIndex,
    /// Active internal viewer session (`view.*`), if any.
    viewer_session: Option<ViewerSession>,
    diff: Option<crate::diff::DiffSession>,
    diff_session_id: u64,
    retired_diff: Option<std::thread::JoinHandle<()>>,
    /// How to restart the current comparison when it compares Git versions.
    git_diff_restart: Option<(u64, git_file_diff::GitComparison)>,
    /// Quick View's Git diff mode (`git-quick-view-diff`).
    quick_git: git_file_diff::QuickGitDiff,
    git_history: git_history::GitHistory,
    git_blame: git_history::GitBlame,
    git_revisions: git_revision::GitRevisionMounts,
    git_staging: git_staging::GitStagingState,
    git_worktrees: git_worktrees::GitWorktreesState,
    last_compare_notice: Option<String>,
    sync: Option<directory_sync::scan::SyncSession>,
    sync_session_id: u64,
    /// Window offset for `view.goto` / scripting queries (line or hex row).
    viewer_offset: u64,
    /// Quick-view overlay enabled (`view.quick_toggle`). Independent of
    /// [`Self::viewer_session`]; may be true with no session when the cursor
    /// is on a directory.
    quick_view_enabled: bool,
    /// Active quick-view preview session, if any.
    quick_view_session: Option<ViewerSession>,
    quick_view_refusal: Option<CoreError>,
    /// Folder summary walk while quick view is on a folder cursor (UX-28).
    quick_view_folder: Option<quick_view_folder::FolderSummaryJob>,
    /// Injectable external-editor launcher (`file.edit`).
    /// Production uses [`quickthorn_platform::editor::OsEditorLauncher`]; tests
    /// inject [`quickthorn_platform::editor::FakeEditor`] via
    /// [`Self::set_editor_launcher`].
    editor_launcher: Arc<dyn quickthorn_platform::editor::EditorLauncher>,
    edit_sessions: edit_session::EditSessionManager,
    /// Bounded queue of `file.create` jobs awaiting clean publish before
    /// launching the external editor.
    pending_create_edits: std::collections::VecDeque<(quickthorn_api::JobId, VPath)>,
    /// Mirror of `pending_create_edits.len()` so off-lock `Query::Job` /
    /// `Query::Jobs` fast paths can skip acquiring the workspace mutex when no
    /// create-and-edit launches are waiting to reconcile.
    pending_create_edits_count: Arc<std::sync::atomic::AtomicUsize>,
    /// Most recent non-fatal post-create editor notice (e.g. non-local path).
    last_create_editor_notice: Option<quickthorn_api::EditorNoticeSnapshot>,
    /// Monotonic sequence for [`Self::last_create_editor_notice`].
    next_editor_notice_seq: u64,
    /// Injectable external-terminal launcher (`shell.open_terminal`).
    /// Production uses [`quickthorn_platform::terminal::OsTerminalLauncher`]; tests
    /// inject [`quickthorn_platform::terminal::FakeTerminal`] via
    /// [`Self::set_terminal_launcher`].
    terminal_launcher: Arc<dyn quickthorn_platform::terminal::TerminalLauncher>,
    cmdline: cmdline::workspace::CmdlineRuns,
    /// Injectable "open with OS default handler" opener (`file.open_system`).
    /// Production uses [`quickthorn_platform::opener::OsSystemOpener`]; tests
    /// inject [`quickthorn_platform::opener::FakeOpener`] via
    /// [`Self::set_system_opener`].
    system_opener: Arc<dyn quickthorn_platform::opener::SystemOpener>,
    /// Injectable executable classify/launch port (`file.activate`).
    /// Production uses [`quickthorn_platform::launcher::OsExecutableLauncher`];
    /// tests inject [`quickthorn_platform::launcher::FakeLauncher`] via
    /// [`Self::set_executable_launcher`].
    executable_launcher: Arc<dyn quickthorn_platform::launcher::ExecutableLauncher>,
    /// Follow-up executable spawn stored by `file.activate`. Taken off this
    /// workspace and run after any shared mutex is dropped.
    pending_executable_launch: Option<activate::PendingExecutableLaunch>,
    /// Injectable system Properties-dialog route (`file.properties`).
    /// Production uses [`quickthorn_platform::file_properties::OsSystemProperties`];
    /// tests inject [`quickthorn_platform::file_properties::FakeSystemProperties`]
    /// via [`Self::set_system_properties`]. Core only ever asks it whether the
    /// route is reachable — the handoff itself is the shell's, off this lock.
    system_properties: Arc<dyn quickthorn_platform::file_properties::SystemProperties>,
    /// Injectable native OS shell context menu route (`file.system_menu`).
    shell_menu: Arc<dyn quickthorn_platform::shell_menu::ShellMenuService>,
    /// Injectable shell-free detached process launcher (shared with Phase 2 user commands).
    process_runner: Arc<dyn quickthorn_platform::process_runner::ProcessRunner>,
    /// Injectable external VCS GUI client probe (TortoiseGit / TortoiseSVN).
    vcs_client_probe: Arc<dyn quickthorn_platform::vcs_clients::VcsClientProbe>,
    /// Bounded per-tab pure-filesystem VCS ancestry cache (off listing/menu path).
    vcs_ancestry_cache: vcs_quick_actions::VcsAncestryCache,
    multi_rename: multi_rename::MultiRenameState,
    /// Last apply job, used only to compare preview ownership with global undo.
    last_multi_rename_apply_job: Option<quickthorn_api::JobId>,
    /// Accepted operations whose marks are still waiting on a terminal
    /// outcome, oldest first — see [`reconcile`]'s module docs for what is
    /// kept, why it lives here rather than on the wire, and how it is
    /// bounded.
    operation_captures: Vec<reconcile::CapturedOperation>,
    /// Engine terminal-sequence watermark already reflected into watchless tabs
    /// (archives, SFTP, or watch-degraded folders).
    watchless_rescan_cursor: u64,
    /// Bulk-job target folders registered while a deferred job is still in
    /// `Preparing` so watched tabs enter coarse mode before the first file
    /// mutation lands (rather than after the first watch debounce storm).
    preparing_bulk_watch_targets: Vec<(quickthorn_api::JobId, Vec<VPath>)>,
    /// Engine terminal-sequence watermark already reflected into watched tabs
    /// after bulk operations settle (reconciling coarse watch mode and any OS
    /// notification overflow).
    bulk_watched_rescan_cursor: u64,
    /// Optional explicit Trash backend override (tests/fixtures); falls back to
    /// `engine.trash()` when attached, or `OsTrash`.
    trash_override: Option<Arc<dyn quickthorn_platform::trash::Trash>>,
    /// Engine terminal-sequence watermark already reflected into open Trash tabs.
    trash_refresh_cursor: u64,
    /// The one previous completed-copy selection each tab remembers, keyed
    /// by [`quickthorn_api::TabId`] — see [`reconcile::PreviousSelection`] for what
    /// is kept and [`Workspace::restore_previous_selection`] for how it is
    /// consumed. Bounded by the number of open tabs: at most one entry per
    /// tab, replaced by the next successful copy, dropped by navigation
    /// (`Workspace::navigate_tab`, same choke point that drops `size_jobs`)
    /// and dropped when the tab itself closes (`Workspace::forget_tab_state`).
    /// That last one is what makes the bound real rather than aspirational:
    /// [`quickthorn_api::TabId`]s are never reused, so an entry left behind by a
    /// closed tab would be unreachable and retained for the workspace's
    /// whole life.
    previous_selections: HashMap<quickthorn_api::TabId, reconcile::PreviousSelection>,
    /// The cursor landing each tab may still owe a finished operation whose
    /// removal has not reached the listing yet — see
    /// [`reconcile::PendingCursorContinuity`] and the module docs' "Cursor
    /// continuity". Bounded exactly like `previous_selections`: at most one
    /// entry per tab, replaced by the next operation, dropped by navigation
    /// and dropped when the tab itself closes.
    pending_cursor_continuity: HashMap<quickthorn_api::TabId, reconcile::PendingCursorContinuity>,
    /// UX-31: the most recently closed tabs, newest last, for
    /// `tab.reopen_closed` — at most [`lifecycle::MAX_CLOSED_TABS`]; the
    /// oldest is dropped first. Route and cursor name only, never a session.
    closed_tabs: std::collections::VecDeque<lifecycle::ClosedTab>,
    /// The one native Cut offer Quickthorn owns, and the rows it still holds
    /// pending — see [`interchange::PendingCut`] for what is kept and why it
    /// is one per workspace rather than one per tab. `None` until a
    /// `file.clipboard_cut` stages one; replaced outright by the next staged
    /// offer, and bounded by the export limits that built it. A closed tab
    /// needs no cleanup hook of its own (unlike `previous_selections`): this
    /// is one value, not one per tab, its rows are hidden the moment the tab
    /// they name is gone, and [`quickthorn_api::TabId`]s are never reused.
    pending_cut: Option<interchange::PendingCut>,
    /// What the last refused delete named; see [`Self::confirmable_delete`].
    refused_delete: Option<quickthorn_api::ChosenScope>,
    /// Identity counter behind [`Self::pending_cut`], so a job captured
    /// against an older offer can never settle or consume a newer one.
    next_cut_offer: u64,
    /// The last completed operation's bounded reconciliation report for each
    /// tab — see [`reconcile::OperationReconciliation`] and
    /// [`Workspace::last_operation_reconciliation`], which is what a frontend
    /// reads it through.
    ///
    /// Retained because the report is *pulled*: reconciliation runs inside
    /// the panel poll and the poll answers with rows, not reports, so a
    /// caller that did not happen to be the one polling would never see it.
    /// Counts and a job id only; the captured sources stay in
    /// [`Self::operation_captures`] (repo rule P1).
    ///
    /// Bounded exactly like `previous_selections`: at most one entry per open
    /// tab, replaced by that tab's next completed operation, and dropped when
    /// the tab closes (`Workspace::forget_tab_state`) — [`quickthorn_api::TabId`]s
    /// are never reused, so an entry left behind would be unreachable
    /// forever. **Not** dropped by navigation: it describes a finished job,
    /// not the current view, and its counts stay true after the user moves.
    last_reconciliations: HashMap<quickthorn_api::TabId, reconcile::OperationReconciliation>,
    /// Shared recovery/restore generation (task 4.1, `workspace-network-recovery`):
    /// bumps whenever the set of Unavailable tabs changes, a provider retry
    /// attempt is stopped, or the startup auto-reconnect/restore report
    /// gains a newly settled entry. The wire-level staleness fact behind
    /// `Query::RecoverySnapshot` / `Query::RestoreSnapshot` and
    /// `TaggedEvent::RecoveryChanged`.
    recovery_generation: u64,
    /// Saved remote tabs that could not restore, captured once by
    /// [`Self::restore_session_with_auto_reconnect`] — the retained half of
    /// [`session_persist::WorkspaceRestoreReport::tab_failures`] a later wire
    /// read (`Query::RestoreSnapshot`) answers from, since that report is
    /// otherwise returned once and never stored. Bounded: at most one entry
    /// per saved tab that failed to restore.
    restore_tab_failures: Vec<session_persist::SessionTabRestoreFailure>,
    /// The live provider retry attempt id last observed for a still-`file`
    /// remote tab, keyed by tab — coordinator review, task 4.1 follow-up:
    /// lets `Query::ListWindow`'s settle-time hook detect the START/SETTLE
    /// edge of a retry running against a tab that has not (or never)
    /// settled Unavailable, so it can publish `TaggedEvent::RecoveryChanged`
    /// exactly on that edge rather than on every poll. Bounded: at most one
    /// entry per open tab, cleared on navigation and tab close (the same
    /// choke points `previous_selections` already uses).
    live_retry_notice: HashMap<TabId, u64>,
}

impl std::fmt::Debug for Workspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Workspace")
            .field("active_side", &self.active_side)
            .field("left_tabs", &self.left.tabs().len())
            .field("right_tabs", &self.right.tabs().len())
            .field("hotlist_entries", &self.hotlist.entries().len())
            .finish_non_exhaustive()
    }
}

impl Workspace {
    /// A visible tree is what gives the workspace's store its lifetime.
    pub fn show_folder_tree_view(
        &mut self,
        view: crate::folder_tree::TreeViewId,
        root: VPath,
        followed: VPath,
        pane: PaneSide,
        tab: TabId,
    ) -> &mut crate::folder_tree::FolderTree {
        let locations = self
            .cached_locations_with_access()
            .into_iter()
            .map(|(location, _)| location)
            .collect();
        let tree = self.folder_tree.get_or_insert_with(|| {
            crate::folder_tree::FolderTree::new(self.mounts.share(), Arc::clone(&self.clock))
                .with_events(self.bus.global_sender())
        });
        tree.set_locations(locations);
        tree.show_view(view, root, followed, pane, tab);
        tree
    }

    pub fn hide_folder_tree_view(&mut self, view: crate::folder_tree::TreeViewId) {
        let was_focused = self.folder_tree_focus == Some(view);
        if was_focused {
            self.folder_tree_focus = None;
        }
        if self
            .folder_tree
            .as_mut()
            .is_some_and(|tree| tree.hide_view(view) && !tree.has_provider_workers())
        {
            self.folder_tree = None;
        }
        if was_focused {
            self.set_folder_tree_focus(self.active_tab_tree());
        }
    }

    pub fn folder_tree_mut(&mut self) -> Option<&mut crate::folder_tree::FolderTree> {
        self.sync_folder_tree_follow();
        self.reconcile_folder_tree();
        self.folder_tree
            .as_mut()
            .filter(|tree| tree.view_ids().next().is_some())
    }

    /// Open a workspace with one tab in each column, at `left_path` and
    /// `right_path` respectively, resolved through `mounts`. Every session
    /// this (and any later navigation/`tab.new`) opens is watch-driven,
    /// timed by [`SystemClock`] — use [`Self::new_with_clock`] to supply a
    /// different [`Clock`] (deterministic tests).
    ///
    /// # Errors
    /// Whatever [`MountedProvider::resolve`]/[`ListingSession::open_with_watch`]
    /// returns for either path — no `Workspace` is constructed if either
    /// initial tab fails to open.
    pub fn new(mounts: MountTable, left_path: VPath, right_path: VPath) -> Result<Self> {
        Self::new_with_clock(mounts, left_path, right_path, Arc::new(SystemClock))
    }

    /// Like [`Self::new`], but with an explicit [`Clock`] for every session
    /// this workspace opens (initial tabs, `tab.new`, every navigation) —
    /// production code wants [`SystemClock`] (what [`Self::new`] uses);
    /// tests that need a watch `Rescan`'s debounce window to land on a
    /// predictable schedule pass their own, the same production/test split
    /// [`ListingSession::open`]/[`open_with_watch`](ListingSession::open_with_watch)
    /// already draws.
    ///
    /// # Errors
    /// Same as [`Self::new`].
    pub fn new_with_clock(
        mounts: MountTable,
        left_path: VPath,
        right_path: VPath,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        Self::new_with_clock_and_drives(mounts, left_path, right_path, clock, DriveCache::native())
    }

    /// Like [`Self::new`], but with an injectable [`DriveCache`] for
    /// `locations.list` / `locations.open` (tests substitute a fake
    /// [`quickthorn_platform::drives::DriveProbe`]).
    ///
    /// # Errors
    /// Same as [`Self::new`].
    pub fn new_with_drives(
        mounts: MountTable,
        left_path: VPath,
        right_path: VPath,
        drives: DriveCache,
    ) -> Result<Self> {
        Self::new_with_clock_and_drives(
            mounts,
            left_path,
            right_path,
            Arc::new(SystemClock),
            drives,
        )
    }

    /// Full constructor: explicit clock and drive cache, no settings store.
    ///
    /// # Errors
    /// Same as [`Self::new`].
    pub fn new_with_clock_and_drives(
        mounts: MountTable,
        left_path: VPath,
        right_path: VPath,
        clock: Arc<dyn Clock>,
        drives: DriveCache,
    ) -> Result<Self> {
        Self::new_with_clock_drives_and_settings(mounts, left_path, right_path, clock, drives, None)
    }

    /// Like [`Self::new_with_drives`], with a settings store to attach
    /// BEFORE the initial two tabs are built.
    ///
    /// This — not [`Self::set_settings_store`] called after construction —
    /// is what closes the startup gap workspace-session's `[panel]`
    /// defaults (`show_hidden`, `sort_key`/`sort_direction`) had: every
    /// production entry point used to build the initial tabs first and
    /// attach the store second, so the two panes open at startup never saw
    /// a configured default — only tabs opened afterward
    /// ([`super::lifecycle::Workspace::new_tab`]) did. Passing the store
    /// in here applies those same configured defaults to the initial tabs
    /// too, through the identical [`apply_configured_panel_defaults`] both
    /// use, while leaving [`Self::set_settings_store`] itself exactly as
    /// non-retroactive as before (attaching a store to an already-running
    /// workspace must not silently resort tabs the user already has open —
    /// see that method's callers and `lifecycle`'s `new_tab` tests).
    ///
    /// # Errors
    /// Same as [`Self::new`].
    pub fn new_with_drives_and_settings(
        mounts: MountTable,
        left_path: VPath,
        right_path: VPath,
        drives: DriveCache,
        initial_settings: Option<crate::SettingsStore>,
    ) -> Result<Self> {
        Self::new_with_clock_drives_and_settings(
            mounts,
            left_path,
            right_path,
            Arc::new(SystemClock),
            drives,
            initial_settings,
        )
    }

    /// Like [`Self::new`], with a settings store to attach BEFORE the
    /// initial two tabs are built — [`SystemClock`] + native drives, the
    /// common case for `quickthorn-desktop`/`quickthorn-tui`-shaped shells. See
    /// [`Self::new_with_drives_and_settings`] for why this exists as a
    /// separate constructor rather than a post-construction attach.
    ///
    /// # Errors
    /// Same as [`Self::new`].
    pub fn new_with_settings(
        mounts: MountTable,
        left_path: VPath,
        right_path: VPath,
        initial_settings: Option<crate::SettingsStore>,
    ) -> Result<Self> {
        Self::new_with_drives_and_settings(
            mounts,
            left_path,
            right_path,
            DriveCache::native(),
            initial_settings,
        )
    }

    /// Full constructor: explicit clock, drive cache, and a settings store
    /// to attach BEFORE the initial two tabs are built (see
    /// [`Self::new_with_drives_and_settings`]).
    ///
    /// # Errors
    /// Same as [`Self::new`].
    pub fn new_with_clock_drives_and_settings(
        mounts: MountTable,
        left_path: VPath,
        right_path: VPath,
        clock: Arc<dyn Clock>,
        drives: DriveCache,
        initial_settings: Option<crate::SettingsStore>,
    ) -> Result<Self> {
        let mounts = MountedProvider::new(mounts);
        let bus = EventBus::new();
        let mut next_tab_id = 0u64;
        // Read once, up front — the same soft-fail `.ok()` discipline
        // `lifecycle::new_tab` uses: a corrupt/unreadable settings file
        // collapses to "no configured value" here too, not a construction
        // failure (`Query::Settings` is the surface that reports a broken
        // settings file, not workspace open).
        let configured_settings = initial_settings
            .as_ref()
            .and_then(|store| store.load().ok());

        // No drive snapshot exists yet at this point in construction —
        // `drives` was just received as a parameter and nothing has called
        // `.read()`/`.refresh()` on it — so this reads back empty and both
        // initial tabs classify as local, the correct answer for a fresh
        // launch root. Reading the cache here rather than hardcoding `&[]`
        // means this stays correct if a caller ever pre-warms `drives`
        // before construction, instead of silently going stale.
        let initial_locations = drives.read_cached().map_or_else(Vec::new, |snapshot| {
            crate::locations::locations_from_snapshot(&snapshot)
        });

        let mut open_tab = |side: PaneSide, path: VPath| -> Result<Tab> {
            let session = open_session(&mounts, &path, &clock, &initial_locations)?;
            if let Some(settings) = &configured_settings {
                apply_configured_panel_defaults(&session, settings);
            }
            let id = TabId::new(next_tab_id);
            next_tab_id += 1;
            bus.spawn_pump(side, id, session.events());
            let identity = navigation::smb_identity_at(&path, &initial_locations);
            let has_parent = navigation::parent_target_of(&mounts, &path).is_some();
            let mut tab = Tab::new(id, path, session);
            tab.set_has_parent(has_parent);
            tab.set_remote_identity(identity);
            Ok(tab)
        };

        let left_tab = open_tab(PaneSide::Left, left_path)?;
        let right_tab = open_tab(PaneSide::Right, right_path)?;
        let (share_browse_tx, share_browse_rx) = std::sync::mpsc::channel();
        let project_places = project_places_runtime::Runtime::new(
            mounts.share(),
            Arc::clone(&clock),
            bus.global_sender(),
        );

        let cmdline = cmdline::workspace::CmdlineRuns::new(initial_settings.as_ref());
        let file_color_store = initial_settings
            .as_ref()
            .map(|store| crate::file_colors::FileColorStore::beside_settings(store.path()));
        let file_colors = file_color_store.as_ref().map_or_else(
            crate::file_colors::FileColorSnapshot::default,
            crate::file_colors::FileColorStore::load,
        );
        let mut workspace = Self {
            enrichment: enrichment::Enrichment::new(bus.global_sender()),
            git_changes: git_changes::GitChanges::new(
                bus.global_sender(),
                configured_settings
                    .as_ref()
                    .is_some_and(|settings| settings.vcs.git),
                configured_settings
                    .as_ref()
                    .is_some_and(|settings| settings.vcs.svn),
            ),
            svn_changes: svn_changes::SvnChanges::default(),
            environment: Arc::new(crate::SystemEnvLookup),
            known_folders: Arc::new(crate::OsKnownFolders),
            local_calendar: Arc::new(crate::SystemLocalCalendar::default()),
            dropped_favorite: None,
            dropped_inspection: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            transfer: transfer::TransferState::default(),
            file_tools: file_tools::FileTools::default(),
            left: PaneColumn::new(PaneSide::Left, left_tab),
            right: PaneColumn::new(PaneSide::Right, right_tab),
            active_side: PaneSide::Left,
            hotlist: Hotlist::new(),
            favorite_state: hotlist::FavoriteState::default(),
            favorite_health: favorite_health::Runtime::default(),
            import_previews: favorites_import::ImportPreviews::default(),
            folder_work: folder_navigation::FolderWork::default(),
            place_receipt: None,
            folder_state: Arc::new(folders::FolderState::new(
                configured_settings
                    .as_ref()
                    .is_none_or(|settings| settings.navigation.record_recent_folders),
            )),
            hotlist_store: None,
            file_color_store,
            file_colors,
            suggestions: suggestions::empty_suggestions_state(),
            visit_origin_override: std::sync::Mutex::new(None),
            saved_search_store: None,
            recent_record_error: None,
            mounts,
            archive_passwords: Arc::default(),
            archive_password_retention: ArchivePasswordRetention::default(),
            folder_tree: None,
            folder_tree_layout: FolderTreeLayout::Off,
            folder_tree_focus: None,
            bus,
            engine: None,
            managed: managed::ManagedWorkspace::default(),
            next_tab_id,
            size_jobs: HashMap::new(),
            usage: HashMap::new(),
            usage_listings: HashMap::new(),
            #[cfg(test)]
            usage_lookup_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            clock,
            project_places,
            drives,
            remote_locations: HashMap::new(),
            remote_route_identities: HashMap::new(),
            credentials: Arc::new(quickthorn_platform::credentials::OsKeychain),
            sftp_connector: Arc::new(connection_attempts::StubSftpConnector::production()),
            discovery: Arc::new(quickthorn_platform::discovery::LanDiscoveryProbe::new()),
            smb_network: Arc::new(quickthorn_platform::smb_network::OsSmbNetwork::new()),
            share_browses: Default::default(),
            share_browse_pending: Default::default(),
            share_browse_tx,
            share_browse_rx,
            share_browse_outstanding: 0,
            connection_attempts: connection_attempts::ConnectionAttempts::new(),
            next_routed_attempt: connection_attempts::ROUTED_ATTEMPT_BASE,
            pending_auto_reconnect: connections::PendingAutoReconnect::default(),
            reported_opens: Vec::new(),
            pending_open_outcomes: Vec::new(),
            discovered_locations: locations::DiscoveryState::default(),
            continuous_discovery: None,
            connection_store: None,
            settings_store: initial_settings,
            user_keymap_store: None,
            folder_picker_bindings: quickthorn_api::FolderPickerBindings::default(),
            keymap_variant: crate::KeymapVariant::Base,
            session_writer: None,
            session_dirty: false,
            #[cfg(test)]
            session_capture_count: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            session_load_error: None,
            find_session: None,
            find_time: find::FindTime::system(),
            find_index: find_index::FindIndex::default(),
            viewer_session: None,
            diff: None,
            diff_session_id: 0,
            retired_diff: None,
            git_diff_restart: None,
            quick_git: Default::default(),
            git_history: Default::default(),
            git_blame: Default::default(),
            git_revisions: Default::default(),
            git_staging: Default::default(),
            git_worktrees: Default::default(),
            last_compare_notice: None,
            sync: None,
            sync_session_id: 0,
            viewer_offset: 0,
            quick_view_enabled: false,
            quick_view_session: None,
            quick_view_refusal: None,
            quick_view_folder: None,
            editor_launcher: edit::default_editor_launcher(),
            edit_sessions: edit_session::EditSessionManager::new(),
            pending_create_edits: std::collections::VecDeque::new(),
            pending_create_edits_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            last_create_editor_notice: None,
            next_editor_notice_seq: 1,
            terminal_launcher: terminal::default_terminal_launcher(),
            cmdline,
            system_opener: open_system::default_system_opener(),
            executable_launcher: activate::default_executable_launcher(),
            pending_executable_launch: None,
            system_properties: file_properties::default_system_properties(),
            shell_menu: shell_menu::default_shell_menu(),
            process_runner: vcs_quick_actions::default_process_runner(),
            vcs_client_probe: vcs_quick_actions::default_vcs_client_probe(),
            vcs_ancestry_cache: vcs_quick_actions::VcsAncestryCache::with_enabled(
                configured_settings
                    .as_ref()
                    .is_none_or(|settings| settings.vcs.quick_actions),
            ),
            multi_rename: Default::default(),
            last_multi_rename_apply_job: None,
            operation_captures: Vec::new(),
            preparing_bulk_watch_targets: Vec::new(),
            watchless_rescan_cursor: 0,
            bulk_watched_rescan_cursor: 0,
            trash_override: None,
            trash_refresh_cursor: 0,
            previous_selections: HashMap::new(),
            pending_cursor_continuity: HashMap::new(),
            closed_tabs: std::collections::VecDeque::new(),
            pending_cut: None,
            refused_delete: None,
            next_cut_offer: 0,
            last_reconciliations: Default::default(),
            recovery_generation: 0,
            restore_tab_failures: Vec::new(),
            live_retry_notice: HashMap::new(),
        };
        workspace.favorite_health.startup_recording = configured_settings
            .as_ref()
            .map(|settings| settings.favorites.record_health);
        if configured_settings
            .as_ref()
            .is_some_and(|settings| !settings.favorites.record_health)
        {
            workspace.favorite_health.suppress_health();
        }
        if configured_settings
            .as_ref()
            .is_some_and(|settings| !settings.navigation.project_places)
        {
            workspace.project_places.set_enabled(false);
        }
        if let Some(settings) = configured_settings {
            workspace.set_folder_tree_layout(settings.ui.folder_tree);
            workspace
                .favorite_health
                .settings_publications
                .publish(settings);
            workspace.apply_published_settings();
        }
        workspace.init_edit_sessions_from_settings();
        workspace.note_project_places(PaneSide::Left);
        workspace.note_project_places(PaneSide::Right);
        Ok(workspace)
    }

    /// Configure environment lookup without reading any variables.
    pub fn set_env_lookup(&mut self, environment: Arc<dyn crate::EnvLookup>) {
        self.environment = environment;
    }

    /// Clone the retained service for an explicit off-lock lookup; does no lookup.
    pub fn env_lookup(&self) -> Arc<dyn crate::EnvLookup> {
        Arc::clone(&self.environment)
    }

    /// Configure native known-folder lookup without resolving any folder.
    pub fn set_known_folders(&mut self, folders: Arc<dyn crate::KnownFolders>) {
        self.known_folders = folders;
    }

    /// Clone the retained service; does not read OS or user-directory configuration.
    pub fn known_folders(&self) -> Arc<dyn crate::KnownFolders> {
        Arc::clone(&self.known_folders)
    }

    /// Configure the local calendar without taking a clock/date snapshot.
    pub fn set_local_calendar(&mut self, calendar: Arc<dyn crate::LocalCalendar>) {
        self.local_calendar = calendar;
    }

    /// Clone the retained calendar for an explicit off-lock snapshot; reads no clock.
    pub fn local_calendar(&self) -> Arc<dyn crate::LocalCalendar> {
        Arc::clone(&self.local_calendar)
    }

    /// Replace the credential store (tests inject [`quickthorn_platform::credentials::FakeCredentialStore`]).
    pub fn set_credential_store(
        &mut self,
        store: Arc<dyn quickthorn_platform::credentials::CredentialStore>,
    ) {
        self.credentials = store;
    }

    /// Replace the SFTP provider connect an attempt worker runs.
    ///
    /// Production runs [`quickthorn_vfs::SftpProvider::connect`]; a test injects a
    /// connector of the same shape to count or delay the off-lock connect
    /// (see [`connection_attempts::StubSftpConnector`]).
    #[cfg(test)]
    pub(crate) fn set_sftp_connector(
        &mut self,
        connector: Arc<connection_attempts::StubSftpConnector>,
    ) {
        self.sftp_connector = connector;
    }

    /// Inject the user-settings store (`Query::Settings` /
    /// `Command::UpdateSettings`) — the same injection pattern
    /// [`Self::set_connection_store`] uses: production wires the platform
    /// data dir's `settings.toml` (task 2.2), tests any temp path.
    ///
    /// [`Self::set_connection_store`]: crate::Workspace::set_connection_store
    pub fn set_settings_store(&mut self, store: crate::SettingsStore) {
        if self.file_color_store.is_none() {
            self.set_file_color_store(crate::file_colors::FileColorStore::beside_settings(
                store.path(),
            ));
        }
        let settings = store.load();
        self.git_changes
            .set_enabled(settings.as_ref().is_ok_and(|settings| settings.vcs.git));
        self.git_changes
            .set_svn_panes(settings.as_ref().is_ok_and(|settings| settings.vcs.svn));
        self.vcs_ancestry_cache
            .set_enabled(settings.as_ref().is_ok_and(|s| s.vcs.quick_actions) || settings.is_err());
        if let Ok(settings) = settings {
            self.set_folder_tree_layout(settings.ui.folder_tree);
            self.favorite_health.startup_recording = Some(settings.favorites.record_health);
            if !settings.favorites.record_health {
                self.favorite_health.suppress_health();
            }
            if let Some(writer) = self.favorite_health_flush_handle() {
                let _ = writer.request_recording(settings.favorites.record_health, false);
            }
            self.favorite_health.settings_publications.publish(settings);
            self.apply_published_settings();
        }
        self.cmdline.attach_history(&store);
        self.init_edit_sessions_from_store_parent(store.path());
        self.settings_store = Some(store);
    }

    /// Load the file colour rules once from an explicit store path.
    pub fn set_file_color_store(&mut self, store: crate::file_colors::FileColorStore) {
        self.file_colors = store.load();
        self.file_color_store = Some(store);
    }

    pub fn file_color_rules(&self) -> &crate::file_colors::FileColorSnapshot {
        &self.file_colors
    }

    /// Fetch the current file and its complete revision for editing.
    pub(crate) fn query_file_color_rules(&self) -> quickthorn_api::FileColorRulesResult {
        self.file_color_store.as_ref().map_or_else(
            || self.file_color_rules().into(),
            |store| (&store.load_for_edit()).into(),
        )
    }

    pub(crate) fn set_file_color_rules(
        &mut self,
        expected_revision: &str,
        rules: &[quickthorn_api::FileColorRule],
        dry_run: bool,
        replace_unloadable: bool,
    ) -> Result<quickthorn_api::FileColorSaveResult> {
        let store = self
            .file_color_store
            .as_ref()
            .ok_or(CoreError::FileColorStoreMissing)?;
        let (draft, stored) = store.apply(expected_revision, rules, dry_run, replace_unloadable)?;
        let result = quickthorn_api::FileColorSaveResult {
            revision: draft.revision().to_owned(),
            rules: draft.rules().to_vec(),
            stored: stored.as_ref().map(Into::into),
        };
        if !dry_run {
            self.file_colors = draft;
            let _ = self
                .global_event_sender()
                .send(TaggedEvent::FileColorsChanged {
                    revision: result.revision.clone(),
                });
        }
        Ok(result)
    }

    /// The workspace's settings store, if one was injected.
    pub fn settings_store(&self) -> Option<&crate::SettingsStore> {
        self.settings_store.as_ref()
    }

    /// Inject the user keymap overrides store (`Command::RebindKey` /
    /// `UnbindKey` / `ResetKeymap`) — the same injection pattern
    /// [`Self::set_settings_store`] uses: production wires the platform
    /// data dir's `keymap.toml` (or a `--keymap-store` override); tests any
    /// temp path.
    pub fn set_user_keymap_store(&mut self, store: crate::UserKeymapStore) {
        let user = store.load(crate::phase2a_catalog()).unwrap_or_default();
        self.update_folder_picker_bindings(&user);
        self.user_keymap_store = Some(store);
    }

    pub fn folder_picker_bindings(&self) -> &quickthorn_api::FolderPickerBindings {
        &self.folder_picker_bindings
    }

    pub(crate) fn update_folder_picker_bindings(&mut self, user: &crate::UserOverrides) {
        self.folder_picker_bindings =
            crate::keymap::picker::compose_picker(user.layer(), self.keymap_variant)
                .map(|map| crate::keymap::picker::metadata(&map))
                .unwrap_or_default();
        crate::keymap::picker::apply_variant(&mut self.folder_picker_bindings, self.keymap_variant);
    }

    /// Select the shipped variant used for keymap displacement and prefix checks.
    pub fn set_keymap_variant(&mut self, variant: crate::KeymapVariant) {
        self.keymap_variant = variant;
        crate::keymap::picker::apply_variant(&mut self.folder_picker_bindings, variant);
    }

    pub fn keymap_variant(&self) -> crate::KeymapVariant {
        self.keymap_variant
    }

    /// The workspace's user keymap overrides store, if one was injected.
    pub fn user_keymap_store(&self) -> Option<&crate::UserKeymapStore> {
        self.user_keymap_store.as_ref()
    }

    /// Borrow the workspace credential store.
    pub fn credentials(&self) -> &dyn quickthorn_platform::credentials::CredentialStore {
        self.credentials.as_ref()
    }

    /// Replace the discovery probe (tests inject [`quickthorn_platform::discovery::FakeDiscovery`]).
    pub fn set_discovery_probe(
        &mut self,
        probe: Arc<dyn quickthorn_platform::discovery::DiscoveryProbe>,
    ) {
        self.discovery = probe;
    }

    /// Replace OS SMB operations (desktop GTK integration or headless fixtures).
    pub fn set_smb_network(
        &mut self,
        service: Arc<dyn quickthorn_platform::smb_network::SmbNetwork>,
    ) {
        self.smb_network = service;
    }

    pub fn smb_network(&self) -> &dyn quickthorn_platform::smb_network::SmbNetwork {
        self.smb_network.as_ref()
    }

    /// Borrow the workspace discovery probe.
    pub fn discovery_probe(&self) -> &dyn quickthorn_platform::discovery::DiscoveryProbe {
        self.discovery.as_ref()
    }

    /// Shared mounted facade for `Engine::open` (task 1.4): same interior
    /// mount table this workspace resolves through.
    pub fn mounted_provider(&self) -> MountedProvider {
        self.mounts.share()
    }

    /// `Arc<dyn VfsProvider>` over [`Self::mounted_provider`] — drop-in for
    /// `Engine::open(provider, …)`.
    pub fn vfs_provider(&self) -> Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync> {
        self.mounts.as_provider()
    }

    /// Pure in-memory attribute capabilities of the mounted provider serving
    /// `path`. Never probes disk or network so `Query::Locations` stays
    /// non-blocking.
    pub(crate) fn cached_location_capabilities(
        &self,
        path: &VPath,
    ) -> Option<quickthorn_api::LocationCapabilities> {
        let (provider, _) = self.mounts.resolve(path).ok()?;
        let caps = provider.capabilities();
        Some(quickthorn_api::LocationCapabilities {
            set_mtime: caps.set_mtime,
            set_windows_attrs: caps.set_windows_attrs,
            create_symlink: caps.create_symlink,
            create_hardlink: caps.create_hardlink,
            create_junction: caps.create_junction,
            set_posix_mode: caps.set_posix_mode,
        })
    }

    /// Which side is currently active. Pane-relative commands
    /// (enter/parent/root/refresh/tab.new/tab.close/history/hotlist/quick
    /// filter) act on this side's active tab unless given an explicit pane
    /// (`nav.open_in_other_pane`, `panel.drive_menu`).
    pub fn active_side(&self) -> PaneSide {
        self.active_side
    }

    /// Set the active side directly.
    pub fn set_active_side(&mut self, side: PaneSide) {
        if self.active_side != side {
            self.set_folder_tree_focus(None);
            self.active_side = side;
            self.sync_folder_tree_follow();
            self.mark_session_dirty();
        } else {
            self.set_folder_tree_focus(self.active_tab_tree());
        }
    }

    /// Flip the active side (`panel.switch`).
    pub fn toggle_active_side(&mut self) {
        self.set_active_side(self.active_side.other());
    }

    /// Borrow one side's pane column.
    pub fn column(&self, side: PaneSide) -> &PaneColumn {
        match side {
            PaneSide::Left => &self.left,
            PaneSide::Right => &self.right,
        }
    }

    /// Mutably borrow one side's pane column.
    pub fn column_mut(&mut self, side: PaneSide) -> &mut PaneColumn {
        match side {
            PaneSide::Left => &mut self.left,
            PaneSide::Right => &mut self.right,
        }
    }

    /// The workspace's in-memory hotlist.
    pub fn hotlist(&self) -> &Hotlist {
        &self.hotlist
    }

    /// Attach an operation queue, bridging its events onto this workspace's
    /// bus.
    ///
    /// The engine reports to an in-process callback and knows nothing about
    /// panes, tabs or this workspace; the bridge is one closure that tags its
    /// events and sends them where every listing event already goes. That is
    /// what puts both on **one** stream — two would mean every transport
    /// interleaving and re-sequencing two independent sources to keep events
    /// resumable (ADR-0004).
    ///
    /// Takes the engine by `Arc` because the frontend keeps its own handle:
    /// `quickthorn-cli`'s queue subcommands and the workspace's `file.*` commands
    /// are two callers of one queue.
    pub fn attach_engine(&mut self, engine: std::sync::Arc<quickthorn_ops::Engine>) {
        engine.set_archive_password_source(self.archive_passwords.clone());
        engine.set_archive_mounts(self.mounted_provider());
        self.favorite_health
            .settings_publications
            .attach_engine(&engine);
        self.watchless_rescan_cursor = engine.terminal_sequence_cursor();
        self.bulk_watched_rescan_cursor = self.watchless_rescan_cursor;
        self.trash_refresh_cursor = self.watchless_rescan_cursor;
        if let Some(tree) = self.folder_tree.as_mut() {
            tree.set_job_cursor(self.watchless_rescan_cursor);
        }
        self.engine = Some(engine);
    }

    /// Whether any open file tab has a background rescan still in flight.
    pub fn has_pending_rescans(&self) -> bool {
        [PaneSide::Left, PaneSide::Right].into_iter().any(|side| {
            self.column(side).tabs().iter().any(|tab| {
                tab.file()
                    .is_ok_and(|file| file.session().has_pending_rescan())
            })
        })
    }

    /// Whether this file tab has a background rescan still in flight.
    pub fn tab_has_pending_rescan(&self, id: TabId) -> bool {
        self.find_tab(id)
            .and_then(|tab| tab.file().ok())
            .is_some_and(|file| file.session().has_pending_rescan())
    }

    /// Lexically project a live local file tab's directory to an OS path when
    /// `id` is a normal (non-Find-fed) local directory tab still at
    /// `expected_generation`. Performs no filesystem I/O.
    pub fn local_tab_directory_os_path(
        &self,
        id: TabId,
        expected_generation: u64,
    ) -> Option<std::path::PathBuf> {
        let tab = self.find_tab(id)?.file().ok()?;
        if tab.find_view().is_some() || tab.session().generation() != expected_generation {
            return None;
        }
        let projected =
            quickthorn_vfs::VfsProvider::project_os_path(&self.mounts, tab.path()).ok()?;
        #[cfg(windows)]
        let projected = dunce::simplified(&projected).to_path_buf();
        projected.is_absolute().then_some(projected)
    }

    /// A sink that republishes an engine's events onto this workspace's bus.
    ///
    /// Handed to [`quickthorn_ops::Engine::new`] or `open` at construction, before
    /// the engine exists to be attached — which is why this is separate from
    /// [`Self::attach_engine`] rather than part of it.
    pub fn job_event_sink(&self) -> impl Fn(quickthorn_ops::JobEvent) + Send + Sync + 'static {
        let sender = self.global_event_sender();
        move |event| {
            // A dead bus means the workspace is gone, which is not the
            // engine's problem: it keeps working, and nobody is listening.
            let _ = sender.send(TaggedEvent::Job {
                job: event.job,
                generation: event.generation,
            });
        }
    }

    /// Clone the shared workspace-bus sender for a global event producer.
    ///
    /// Kept crate-private: producers publish invalidations, while product
    /// state remains readable through queries.
    pub(crate) fn global_event_sender(&self) -> std::sync::mpsc::Sender<TaggedEvent> {
        self.bus.global_sender()
    }

    /// The attached operation queue, if there is one.
    pub fn engine(&self) -> Option<&std::sync::Arc<quickthorn_ops::Engine>> {
        self.engine.as_ref()
    }

    /// Live count of pending `file.create`-and-open jobs awaiting completion.
    /// Shared with shells so `Query::Job` / `Query::Jobs` can answer directly
    /// against [`Self::engine`] without taking the workspace lock when zero.
    pub fn pending_create_edits_count(&self) -> Arc<std::sync::atomic::AtomicUsize> {
        Arc::clone(&self.pending_create_edits_count)
    }

    /// The shared recovery/restore generation (task 4.1) — the current value
    /// of [`Self::bump_recovery_generation`]'s counter.
    pub fn recovery_generation(&self) -> u64 {
        self.recovery_generation
    }

    /// Bump the shared recovery/restore generation. Called by every mutation
    /// that changes what `Query::RecoverySnapshot` / `Query::RestoreSnapshot`
    /// would answer (a tab became Unavailable, was reclassified or reopened
    /// live; a provider retry attempt was stopped; a new auto-reconnect
    /// completion or restore tab failure was folded in) — never by a read,
    /// matching the "publish only when something actually changed"
    /// discipline `Query::ConnectionAttempts` already uses.
    pub(crate) fn bump_recovery_generation(&mut self) -> u64 {
        self.recovery_generation = self.recovery_generation.wrapping_add(1);
        self.recovery_generation
    }

    /// Publish [`TaggedEvent::RecoveryChanged`] at the current recovery
    /// generation. Always call this immediately after
    /// [`Self::bump_recovery_generation`] — never on its own, so the
    /// published generation and the readable one can never disagree.
    pub(crate) fn publish_recovery_changed(&self) {
        let generation = self.recovery_generation;
        let _ = self
            .global_event_sender()
            .send(TaggedEvent::RecoveryChanged { generation });
    }

    /// Take an owned subscription to this workspace's event stream.
    ///
    /// Replaces the borrowed `events()` this used to expose — see
    /// [`EventSubscription`] for what that could not do and why it mattered
    /// (FINDING-2). The returned handle can be moved to another thread and
    /// blocked on there while commands and queries run here.
    pub fn subscribe(&self) -> EventSubscription {
        self.bus.subscribe()
    }

    /// Hand out a fresh, never-reused [`TabId`].
    fn alloc_tab_id(&mut self) -> TabId {
        let id = TabId::new(self.next_tab_id);
        self.next_tab_id += 1;
        id
    }

    /// Find the tab with stable identity `id`, searching both pane columns.
    ///
    /// `TabId`s are unique workspace-wide (minted from one shared monotonic
    /// counter — see [`Self::alloc_tab_id`]), so at most one tab ever
    /// matches. Task 7.1: this is how `crate::dispatch::handle_query`
    /// answers a `Query::ListWindow` addressed by `TabId` instead of path —
    /// two tabs open on the same directory are told apart by which `TabId`
    /// a caller names, not by searching for a matching path.
    pub fn find_tab(&self, id: TabId) -> Option<&Tab> {
        for side in [PaneSide::Left, PaneSide::Right] {
            if let Some(tab) = self.column(side).tabs().iter().find(|tab| tab.id() == id) {
                return Some(tab);
            }
        }
        None
    }

    /// Mutable [`Self::find_tab`], for query paths that must reconcile a tab
    /// before reading it (e.g. applying a settled cursor landing).
    pub fn find_tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        for side in [PaneSide::Left, PaneSide::Right] {
            let index = self
                .column(side)
                .tabs()
                .iter()
                .position(|tab| tab.id() == id);
            if let Some(index) = index {
                return self.column_mut(side).tab_mut(index);
            }
        }
        None
    }

    /// Which pane column currently holds `id`, if any.
    ///
    /// The counterpart to [`Self::find_tab`]/[`Self::find_tab_mut`] for a
    /// producer that also needs to tag an event with where the tab lives
    /// (group-3 review fix 1: an Unavailable conversion publishes a listing
    /// invalidation for its own tab, and [`super::events::TaggedEvent::Listing`]
    /// carries a side, not just a tab id).
    pub(super) fn find_tab_side(&self, id: TabId) -> Option<PaneSide> {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .find(|side| self.column(*side).tabs().iter().any(|tab| tab.id() == id))
    }
}

#[cfg(test)]
mod phase4_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_testkit::FakeVfs;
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

    fn wait_complete(session: &ListingSession) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "enumeration never completed");
    }

    fn sample_workspace() -> Workspace {
        let vfs = FakeVfs::builder().dir("/a").dir("/a/sub").dir("/b").build();
        let ws = Workspace::new(mounts(vfs), vp("/a"), vp("/b")).expect("workspace must open");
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

    #[test]
    fn new_workspace_opens_each_column_at_its_given_path_left_active() {
        let ws = sample_workspace();
        assert_eq!(ws.active_side(), PaneSide::Left);
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/a")
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &vp("/b")
        );
    }

    /// Phase-7 task 6.3 (the structural fix): a settings store passed into
    /// [`Workspace::new_with_settings`] — attached BEFORE the initial two
    /// tabs are built — must apply configured `[panel]` defaults to BOTH
    /// panes open at startup, not only to tabs opened afterward. This is
    /// the gap: every production entry point used to construct with
    /// [`Workspace::new`] (no settings) and attach via
    /// [`Workspace::set_settings_store`] only after, so a user who
    /// configured `show_hidden`/`sort_key` and restarted never saw it on
    /// the two panes that exist at startup.
    #[test]
    fn new_with_settings_applies_configured_defaults_to_both_initial_panes() {
        let vfs = FakeVfs::builder()
            .dir("/a")
            .file("/a/visible.txt", 1)
            .hidden_file("/a/.secret", 1)
            .build();

        let settings_dir = tempfile::tempdir().expect("settings dir");
        let store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        let settings = crate::Settings {
            panel: crate::PanelSettings {
                show_hidden: true,
                sort_key: quickthorn_api::SortKey::Size,
                sort_direction: quickthorn_api::SortDirection::Desc,
            },
            ..Default::default()
        };
        store.save(&settings).expect("seed settings");

        let ws = Workspace::new_with_settings(mounts(vfs), vp("/a"), vp("/a"), Some(store))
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

        for side in [PaneSide::Left, PaneSide::Right] {
            assert!(
                ws.column(side)
                    .active()
                    .file()
                    .expect("file fixture")
                    .session()
                    .show_hidden(),
                "{side:?} initial pane must honour the configured show_hidden default at startup"
            );
            assert_eq!(
                ws.column(side)
                    .active()
                    .file()
                    .expect("file fixture")
                    .session()
                    .sort(),
                (
                    crate::listing::SortKey::Size,
                    crate::listing::SortDirection::Desc
                ),
                "{side:?} initial pane must honour the configured sort default at startup"
            );
        }
    }

    /// The counterpart: no settings passed to [`Workspace::new_with_settings`]
    /// (or plain [`Workspace::new`]) keeps today's hardcoded defaults —
    /// absent configuration must not silently change behavior for a
    /// workspace that predates this setting.
    #[test]
    fn new_with_settings_none_keeps_hardcoded_defaults() {
        let vfs = FakeVfs::builder().dir("/a").build();
        let ws = Workspace::new_with_settings(mounts(vfs), vp("/a"), vp("/a"), None)
            .expect("workspace must open");
        wait_complete(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );

        assert!(!ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .show_hidden());
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session()
                .sort(),
            (
                crate::listing::SortKey::Name,
                crate::listing::SortDirection::Asc
            )
        );
    }

    #[test]
    fn opening_with_an_unresolvable_path_is_a_typed_error() {
        let err = Workspace::new(MountTable::new(), vp("/a"), vp("/b"))
            .expect_err("no mount covers either path");
        assert!(matches!(err, crate::error::CoreError::Vfs(_)));
    }

    /// workspace-session spec: "changing the left column's active tab
    /// leaves the right column's active tab unchanged."
    #[test]
    fn changing_left_active_tab_leaves_right_active_tab_unchanged() {
        let mut ws = sample_workspace();
        ws.column_mut(PaneSide::Left)
            .active_mut()
            .file_mut()
            .expect("file fixture")
            .set_cursor(None); // touch the left column
        let left_before = ws.column(PaneSide::Left).active_index();
        let right_path_before = ws
            .column(PaneSide::Right)
            .active()
            .file()
            .expect("file fixture")
            .path()
            .clone();

        // Add a second left tab and switch to it — a real "changing the
        // active tab" mutation.
        let vfs2 = FakeVfs::builder().dir("/a").dir("/a/sub").build();
        let session = open_session(
            &MountedProvider::new(mounts(vfs2)),
            &vp("/a/sub"),
            &(Arc::new(SystemClock) as Arc<dyn Clock>),
            &[],
        )
        .expect("open");
        wait_complete(&session);
        let id = ws.alloc_tab_id();
        ws.column_mut(PaneSide::Left)
            .push_tab(Tab::new(id, vp("/a/sub"), session));
        assert_ne!(ws.column(PaneSide::Left).active_index(), left_before);

        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &right_path_before,
            "the right column's active tab must be untouched by a left-column change"
        );
    }

    /// Task 1.1: a handle obtained via [`Workspace::mounted_provider`] must
    /// see mounts inserted on the workspace's facade after open — the same
    /// Arc Engine will receive in task 1.4.
    #[test]
    fn mounted_provider_share_sees_mounts_added_after_workspace_open() {
        let ws = sample_workspace();
        let for_engine = ws.mounted_provider();

        let archive: Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync> =
            Arc::new(FakeVfs::builder().file("/inner.txt", 1).build());
        ws.mounted_provider()
            .mount(vp("/a/backup.zip"), Arc::clone(&archive));

        let (resolved, relative) = for_engine
            .resolve(&vp("/a/backup.zip/inner.txt"))
            .expect("engine-facing share must see workspace mounts");
        assert!(
            Arc::ptr_eq(&resolved, &archive),
            "engine share and workspace must resolve to the same provider Arc"
        );
        assert_eq!(relative.display(), "/inner.txt");
    }

    #[test]
    fn toggle_active_side_flips_and_flips_back() {
        let mut ws = sample_workspace();
        assert_eq!(ws.active_side(), PaneSide::Left);
        ws.toggle_active_side();
        assert_eq!(ws.active_side(), PaneSide::Right);
        ws.toggle_active_side();
        assert_eq!(ws.active_side(), PaneSide::Left);
    }

    /// workspace-session spec: "toggling the active side and back leaves
    /// both columns' active tab, cursor, and selection unchanged."
    #[test]
    fn toggling_active_side_and_back_leaves_columns_untouched() {
        let mut ws = sample_workspace();
        let left_path_before = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path()
            .clone();
        let right_path_before = ws
            .column(PaneSide::Right)
            .active()
            .file()
            .expect("file fixture")
            .path()
            .clone();
        let left_cursor_before = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .cursor();

        ws.toggle_active_side();
        ws.toggle_active_side();

        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &left_path_before
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &right_path_before
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .cursor(),
            left_cursor_before
        );
    }
    #[test]
    fn smb_network_service_injection_preserves_scripted_share_outcome() {
        use quickthorn_platform::smb_network::{FakeSmbNetwork, SmbBrowseResult, SmbRequest};
        let mut workspace = sample_workspace();
        let fake = Arc::new(FakeSmbNetwork::new());
        let shares =
            vec![quickthorn_platform::drives::SmbIdentity::new("nas.local", "Public").unwrap()];
        fake.push_browse(Ok(SmbBrowseResult {
            shares: shares.clone(),
            truncated: false,
        }));
        workspace.set_smb_network(fake);
        assert_eq!(
            workspace
                .smb_network()
                .browse("nas.local", &SmbRequest::default())
                .unwrap()
                .shares,
            shares
        );
    }
}

#[cfg(test)]
mod find_index_tests;
#[cfg(test)]
mod find_index_worker_tests;

#[cfg(test)]
#[path = "tree_focus_tests.rs"]
mod tree_focus_tests;
