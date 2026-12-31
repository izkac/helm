//! The shell's single piece of state: one [`Workspace`], plus the registry
//! and keymap every dispatch needs.
//!
//! One workspace, held here, reached only through `quickthorn-api`. The rendering
//! layer keeps scroll offset and viewport geometry and nothing else — cursor,
//! selection, sort, filter, tabs and history all live below this line.
//!
//! That is not tidiness. Two sources of truth for a selection is a display bug
//! that becomes a delete aimed at the wrong file once write commands reach the
//! attached operation engine.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use quickthorn_api::Command;
use quickthorn_core::{
    build_registry, default_keymap_with_user_overrides, ContinuousDiscoveryOptions,
    EventSubscription, Keymap, KeymapSources, Registry, SettingsStore, UserKeymapStore, Workspace,
};
use quickthorn_platform::discovery::DiscoveryProbe;
use quickthorn_platform::drives::DriveCache;
use quickthorn_vfs::{MountTable, VPath};

use crate::connections_file::resolve_connections_store;
use crate::error::ShellError;
use crate::hotlist_file::resolve_hotlist_store;
use crate::keymap_file::resolve_keymap_store;
use crate::queue_dir::prepare_queue_dir;
use crate::saved_searches_file::resolve_saved_searches_store;
use crate::session_file::resolve_session_store;
use crate::settings_file::resolve_settings_store;
use crate::suggestions_file::{attach_suggestions_store, suggestions_status_reason};

type FavoritesNotifier = Arc<dyn Fn() + Send + Sync>;

/// Everything the shell owns, behind one lock.
///
/// A `Mutex` rather than finer-grained locking because Tauri hands commands
/// to a thread pool and `handle_command` takes `&mut Workspace`: the lock is
/// the thing that makes concurrent IPC calls safe, and the critical sections
/// include bounded explicit network commands. IPC lock-taking commands run on
/// Tauri's runtime, away from GTK; listing work runs on core workers.
pub struct ShellState {
    inner: Arc<Mutex<Inner>>,
    /// Direct handle to the attached operation engine so engine-only queries
    /// (`QueueSummary`, `QueueWindow`, `TransferDetail`, `FileOutcomeWindow`,
    /// `Undo`, `JobErrors`, plus `Job`/`Jobs` when no create-and-edit is
    /// pending) and controls (`PauseJob`, `ResumeJob`, `CancelJob`) never wait
    /// behind the workspace mutex.
    engine: Option<Arc<quickthorn_ops::Engine>>,
    pending_create_edits_count: Arc<std::sync::atomic::AtomicUsize>,
    favorites_notifier: Arc<Mutex<Option<FavoritesNotifier>>>,
    #[cfg(feature = "e2e-testing")]
    listing_stall_fault: Option<crate::listing_stall_autorun::ListingStallFault>,
    /// Resolved queue directory after a successful prepare, if any.
    queue_dir: Option<PathBuf>,
    /// Actionable reason the queue could not be resolved, prepared, or attached.
    ///
    /// Non-fatal: the navigation shell still opens. Write commands stay
    /// unavailable until an engine is attached.
    queue_error: Option<String>,
    /// Actionable reason the hotlist store could not be resolved or loaded.
    ///
    /// Non-fatal: directory browsing still opens. The store stays detached,
    /// so hotlist mutations fail closed instead of reporting a false success.
    hotlist_error: Option<String>,
    /// Non-fatal suggestions path, attachment, or recovery diagnostic.
    suggestions_error: Option<String>,
    /// Recent-folders file recovered or inactive at startup.
    recent_folders_error: Option<String>,
    /// Actionable reason the saved-searches store could not be resolved.
    ///
    /// Non-fatal: browsing and searching still work. The store stays
    /// detached, so `find.saved.*` fail closed with a typed error instead of
    /// reporting a save that went nowhere.
    saved_searches_error: Option<String>,
    /// Actionable reason the settings store failed — either the path could
    /// not be resolved, or the path resolved but `settings.toml` failed to
    /// *parse*, including a parse failure discovered while composing the
    /// keymap: the preset layer reads `[keymap] preset` from this same file
    /// (`quickthorn_core::keymap::compose::KeymapConfigError::layer` names it
    /// "the selected keymap preset"), so a failure there is a settings.toml
    /// failure, not a keymap one. [`Self::open`] partitions
    /// `composed.errors` by that field to route it here instead of to
    /// [`Self::keymap_error`] (phase-7-ii-config-ui task 1.2 review fix).
    ///
    /// Non-fatal, same as the queue: the shell still opens, and settings
    /// commands fail closed with the typed "no settings store configured"
    /// refusal rather than a false success.
    settings_error: Option<String>,
    /// Actionable reason the session store path could not be resolved. Set
    /// only when resolution itself failed; a corrupt/unsupported
    /// session.toml after a successful resolve is recorded separately, in
    /// [`Self::session_load_error`].
    ///
    /// Non-fatal: the shell still opens on the launch root. The
    /// [`Self::session_error`] *accessor* forwards whichever of this field or
    /// [`Self::session_load_error`] is set — they are mutually exclusive
    /// (resolution either fails or it doesn't, and only a resolved store can
    /// go on to fail loading), and the frontend needs one reason, not the
    /// distinction between them.
    session_error: Option<String>,
    /// Soft-fail reason from loading an existing session.toml at open
    /// (corrupt TOML / unsupported version). Missing file is not an error.
    /// Forwarded through the [`Self::session_error`] accessor alongside the
    /// field of the same name — see that field's doc comment.
    session_load_error: Option<String>,
    /// Why the saved-connections file path could not be resolved. Reconnect
    /// and remote-tab failures stay in core: see [`Self::connections_error`].
    connections_path_error: Option<String>,
    /// Actionable reason the user's keymap.toml overrides layer, or the
    /// keymap-file resolution itself, failed.
    ///
    /// Distinct from [`Self::settings_error`]: a failure reading the preset
    /// layer (which lives in `settings.toml`, not `keymap.toml`) is routed to
    /// `settings_error` instead — see that field's doc comment. Before the
    /// phase-7-ii-config-ui task 1.2 review fix, both layers' errors landed
    /// here undifferentiated, so a settings.toml parse error was reported
    /// under a "keymap" heading.
    ///
    /// Non-fatal, exactly like the queue, the settings store and the session
    /// store above: the window opens on the shipped default key bindings and
    /// this says which file to fix. Making it fatal instead is what the
    /// group-2 review rejected — the error propagated out of [`Self::open`]
    /// before `tauri::Builder` was ever constructed, so a typo in one of
    /// `settings.toml`'s enumerated fields meant no window at all.
    keymap_error: Option<String>,
    /// Actionable reason the desktop-owned discovery worker could not start.
    ///
    /// Non-fatal: browsing and explicit one-shot discovery remain available.
    /// The shell retains the operating system's reason verbatim so the
    /// startup diagnostics UI can explain why live discovery is unavailable.
    discovery_error: Option<String>,
    /// The settings store this shell resolved at open, retained so
    /// [`Self::recompose_keymap`] reads the SAME store the initial
    /// composition did — never a fresh `resolve_settings_store()` call,
    /// and never the platform default path (the ambient-config mistake
    /// REJECT-1 already rejected for the initial composition; see
    /// [`Self::open`]'s doc comment).
    keymap_settings_store: Option<SettingsStore>,
    /// The user keymap overrides store this shell resolved at open,
    /// retained for the same reason as [`Self::keymap_settings_store`].
    keymap_user_store: Option<UserKeymapStore>,
}

struct Inner {
    workspace: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    favorite_health_notified: u64,
}

impl ShellState {
    /// Open a workspace with both panes rooted at `root`.
    ///
    /// Both panes start at the same directory because [`Workspace`] has no
    /// single-pane constructor — "exactly two columns" is a workspace-session
    /// invariant, not a default. A user moving one pane elsewhere is an
    /// ordinary navigation command afterwards.
    ///
    /// Also resolves and prepares the durable queue directory, then opens and
    /// attaches one operation engine. Failure there does **not** abort
    /// startup: [`Self::queue_error`] carries the reason, navigation stays up,
    /// and write commands stay unavailable (typed `NoEngine`, not false success).
    ///
    /// [`quickthorn_ops::Engine::open`] recovers the journal; this path does **not**
    /// call `resume_recovered` — show-and-wait until the user acts.
    ///
    /// Also resolves and attaches the session store (`QUICKTHORN_SESSION_FILE` or
    /// `data_dir()/session.toml`). A missing file opens both panes on the
    /// launch root (not VFS `/`); an existing file restores via
    /// [`Workspace::open_from_session`]. Resolve failure is non-fatal
    /// ([`Self::session_error`]); corrupt TOML soft-fails to defaults
    /// ([`Self::session_load_error`]). Shutdown flush is
    /// [`Drop`](ShellState#impl-Drop) → [`Workspace::flush_session`] when a
    /// store is attached (errors are logged, not swallowed silently).
    ///
    /// Finally composes the keymap from **the stores this function already
    /// resolved** (`QUICKTHORN_SETTINGS_FILE` / `QUICKTHORN_KEYMAP_FILE`, else the
    /// platform data dir), not from the platform default path — otherwise a
    /// run that overrides those paths, which is every e2e run, would key off
    /// the real machine's config. A config file that cannot be read is the
    /// fourth non-fatal failure here: the window opens on the shipped
    /// default bindings and [`Self::keymap_error`] says which file to fix.
    ///
    /// That resolved store is also attached to the workspace itself
    /// ([`Workspace::set_user_keymap_store`]), not just handed to
    /// composition — otherwise `Command::RebindKey`/`UnbindKey`/
    /// `ResetKeymap` answer core's typed "no user keymap store configured"
    /// refusal no matter what the user asks for, and the Config UI's keymap
    /// editor cannot function (phase-7-ii-config-ui task 1.1).
    pub fn open(root: &Path) -> Result<Self, ShellError> {
        Self::open_with_drives(root, DriveCache::native())
    }

    /// Open the shell with a specific shared drive cache.
    ///
    /// Kept crate-visible only for the deterministic desktop hydration test;
    /// production always enters through [`Self::open`] with the native cache.
    pub(crate) fn open_with_drives(root: &Path, drives: DriveCache) -> Result<Self, ShellError> {
        // Unit tests never browse the real LAN (multicast on the developer's
        // network, and a Windows firewall prompt per rebuilt test binary).
        #[cfg(test)]
        let discovery: Option<Arc<dyn DiscoveryProbe>> = Some(Arc::new(
            quickthorn_platform::discovery::FakeDiscovery::new(),
        ));
        #[cfg(not(test))]
        let discovery = None;
        Self::open_with_injections(
            root,
            drives,
            discovery,
            ContinuousDiscoveryOptions::default(),
            start_workspace_continuous_discovery,
        )
    }

    /// Open with deterministic drive and discovery probes. Acceptance-only:
    /// normal startup still enters through [`Self::open`].
    pub(crate) fn open_with_drives_and_discovery(
        root: &Path,
        drives: DriveCache,
        discovery: Arc<dyn DiscoveryProbe>,
    ) -> Result<Self, ShellError> {
        Self::open_with_injections(
            root,
            drives,
            Some(discovery),
            ContinuousDiscoveryOptions {
                browse_timeout: std::time::Duration::from_millis(10),
                refresh_interval: std::time::Duration::from_millis(10),
                event_debounce: std::time::Duration::from_millis(5),
            },
            start_workspace_continuous_discovery,
        )
    }

    fn open_with_injections(
        root: &Path,
        drives: DriveCache,
        discovery: Option<Arc<dyn DiscoveryProbe>>,
        discovery_options: ContinuousDiscoveryOptions,
        start_discovery: fn(&mut Workspace, ContinuousDiscoveryOptions) -> std::io::Result<()>,
    ) -> Result<Self, ShellError> {
        let canonical = std::fs::canonicalize(root)
            .map_err(|err| ShellError::Startup(format!("{}: {err}", root.display())))?;
        let vpath = VPath::from_os_path(&canonical)
            .map_err(|err| ShellError::Startup(format!("{}: {err}", canonical.display())))?;

        // Resolved BEFORE the workspace opens, and threaded into
        // construction for the two FRESH (non-restored) branches below —
        // not attached only afterward via `set_settings_store` (what this
        // used to do). Every production entry point used to build the
        // initial two tabs first and attach the store second, so the panes
        // open at startup never saw a configured `[panel]`
        // `show_hidden`/`sort_key` default; only tabs opened afterward
        // (`tab.new`) did (phase-7 task 6.3). The `open_from_session`
        // (restored) branch deliberately does NOT get this treatment —
        // workspace-session spec: configured defaults apply to tabs being
        // created, never to tabs being restored — `set_settings_store`
        // below still attaches the store to it, for `Query::Settings`/
        // `Command::UpdateSettings` and the keymap composition, but that
        // attach has no retroactive effect on tabs that already exist.
        let resolved_settings = resolve_settings_store();
        let settings_store = resolved_settings.as_ref().ok().cloned();

        #[cfg(feature = "e2e-testing")]
        let (mounts, listing_stall_fault) = {
            let mut mounts = MountTable::platform_local();
            let fault = crate::listing_stall_autorun::install_from_env(&mut mounts)
                .map_err(ShellError::Startup)?;
            (mounts, fault)
        };
        #[cfg(not(feature = "e2e-testing"))]
        let mounts = MountTable::platform_local();
        let mut workspace = Workspace::new_with_drives_and_settings(
            mounts,
            vpath.clone(),
            vpath.clone(),
            drives,
            settings_store.clone(),
        )
        .map_err(|err| ShellError::Startup(err.to_string()))?;

        workspace.set_name_index(quickthorn_platform::name_index::NativeNameIndex::shared());
        // e2e / native harness: replace the OS index with a JSON fixture
        // (schema: `FakeNameIndex::from_json`), like `--name-index-fixture`.
        #[cfg(feature = "e2e-testing")]
        if let Some(path) = std::env::var_os("QUICKTHORN_NAME_INDEX_FIXTURE") {
            let fixture = std::fs::read_to_string(&path).map_err(|err| {
                ShellError::Startup(format!("QUICKTHORN_NAME_INDEX_FIXTURE: {err}"))
            })?;
            let index = quickthorn_testkit::FakeNameIndex::from_json(&fixture).map_err(|err| {
                ShellError::Startup(format!("QUICKTHORN_NAME_INDEX_FIXTURE: {err}"))
            })?;
            workspace.set_name_index(std::sync::Arc::new(index));
        }
        let settings_resolve_error = resolved_settings.as_ref().err().cloned();
        if let Some(store) = settings_store.clone() {
            workspace.set_settings_store(store);
        }

        let connections_path_error = match resolve_connections_store() {
            Ok(store) => {
                workspace.set_connection_store(store);
                None
            }
            Err(reason) => Some(reason),
        };

        // Autorun / CI: inject an empty fake keychain so first-time
        // password → store_password does not need Secret Service. This must
        // happen before auto-reconnect reads credentials.
        if std::env::var("QUICKTHORN_FAKE_CREDENTIALS").ok().as_deref() == Some("1")
            || std::env::var("QUICKTHORN_FAKE_CREDENTIALS").ok().as_deref() == Some("true")
        {
            use quickthorn_platform::credentials::FakeCredentialStore;
            workspace.set_credential_store(Arc::new(FakeCredentialStore::new()));
        }

        #[cfg(target_os = "linux")]
        crate::gvfs_mount::attach_linux_gvfs_opener(&mut workspace);

        // workspace-network-recovery task 3.1: local/catalogue readiness
        // must never wait on a saved remote connect. `begin_auto_reconnect`
        // admits every flagged entry on the bounded attempt coordinator and
        // returns immediately — it does not await a terminal outcome, so
        // this call (like `restore_session_with_auto_reconnect` below) no
        // longer holds startup hostage to a slow or held remote. What each
        // attempt came to is read when asked for: see `connections_error`.
        workspace.begin_auto_reconnect(&quickthorn_core::AutoReconnectOptions::default());
        let (session_error, session_load_error) = match resolve_session_store() {
            Ok(store) => {
                workspace
                    .restore_session_with_auto_reconnect(store, vpath.clone(), None)
                    .map_err(|err| ShellError::Startup(err.to_string()))?;
                let load_error = workspace.session_load_error().map(str::to_owned);
                (None, load_error)
            }
            Err(reason) => (Some(reason), None),
        };
        for reason in connections_path_error
            .iter()
            .cloned()
            .chain(workspace.restore_report().failure_messages())
        {
            eprintln!("quickthorn-desktop: connections: {reason}");
        }

        if let Some(discovery) = discovery {
            workspace.set_discovery_probe(discovery);
        }
        let discovery_error =
            retain_discovery_startup_error(start_discovery(&mut workspace, discovery_options));
        if let Some(reason) = &discovery_error {
            eprintln!("quickthorn-desktop: discovery: {reason}");
        }

        // One attach point after all workspace-construction branches have
        // converged. This covers restored sessions, fresh sessions, and the
        // session-resolution fallback equally; a malformed hotlist never
        // prevents the browser from opening and never leaves a store that
        // could accept a mutation after its initial load failed.
        let hotlist_error = match resolve_hotlist_store() {
            Ok(store) => workspace
                .attach_hotlist_store(store)
                .err()
                .map(|error| error.to_string()),
            Err(reason) => Some(reason),
        };
        if let Some(reason) = &hotlist_error {
            eprintln!("quickthorn-desktop: hotlist: {reason}");
        }
        // Workspace is still locally owned, before ShellState's mutex exists.
        if let Some(health) = workspace.favorite_health_flush_handle() {
            let _ = health.flush(std::time::Duration::from_secs(3));
            workspace.poll_favorite_health();
        }

        let suggestions_error = attach_suggestions_store(&mut workspace, settings_store.clone());

        // Saved find searches: attaching reads nothing (every operation reads
        // the file it uses), so only an unresolvable platform data directory
        // can fail here — reported, and `find.saved.*` then fail closed with a
        // typed error rather than saving into a store that does not exist.
        let saved_searches_error = match resolve_saved_searches_store() {
            Ok(store) => {
                workspace.attach_saved_search_store(store);
                None
            }
            Err(reason) => Some(reason),
        };
        if let Some(reason) = &saved_searches_error {
            eprintln!("quickthorn-desktop: saved searches: {reason}");
        }

        let (queue_dir, queue_error) = match prepare_queue_dir() {
            Ok(dir) => match attach_queue_engine(&mut workspace, &dir) {
                Ok(()) => (Some(dir), None),
                Err(reason) => (Some(dir), Some(reason)),
            },
            Err(reason) => (None, Some(reason)),
        };

        // Compose from the stores THIS shell resolved — `QUICKTHORN_SETTINGS_FILE`
        // / `QUICKTHORN_KEYMAP_FILE` when set — not from the platform default
        // path. The e2e harness always overrides both, so composing from the
        // platform default made every desktop launch read the real machine's
        // config (group-2 review, REJECT-1).
        let keymap_store = resolve_keymap_store();
        let composed = default_keymap_with_user_overrides(KeymapSources {
            settings: settings_store.as_ref(),
            user: keymap_store.as_ref().ok(),
        })
        .map_err(|err| ShellError::Startup(err.to_string()))?;

        // Cloned here, before `keymap_store` is moved into the workspace
        // below (`set_user_keymap_store`) — this is the handle
        // `Self::recompose_keymap` reuses later, so a rebind takes effect
        // in THIS running shell without a restart (F49). Cheap: both
        // stores are a `PathBuf` wrapper (`#[derive(Clone)]`), not a handle
        // to an open file.
        let keymap_user_store_for_recompose = keymap_store.as_ref().ok().cloned();

        // `composed.errors` mixes two layers' failures behind one
        // `Vec<KeymapConfigError>`. `KeymapConfigError::layer`
        // (`quickthorn_core::keymap::compose`) is `&'static str`, but it only ever
        // takes one of exactly two values today: `preset_layer` (which reads
        // `[keymap] preset` from `settings.toml`, then the preset file
        // itself) tags its errors `"the selected keymap preset"`, and
        // `user_layer` (which reads `keymap.toml`) tags its errors `"your
        // keymap.toml overrides"`. So the preset layer's errors are genuinely
        // settings.toml failures, and belong on `settings_error`, not
        // `keymap_error` — partitioning here, in the shell's own state
        // rather than in the bridge, is what let a settings.toml parse error
        // used to surface under a "keymap" heading (phase-7-ii-config-ui
        // task 1.2 review fix).
        const PRESET_LAYER: &str = "the selected keymap preset";
        let (settings_layer_errors, keymap_layer_errors): (Vec<_>, Vec<_>) = composed
            .errors
            .iter()
            .partition(|error| error.layer == PRESET_LAYER);

        let mut settings_reasons: Vec<String> = settings_resolve_error.into_iter().collect();
        settings_reasons.extend(settings_layer_errors.iter().map(|error| error.to_string()));
        let settings_error = if settings_reasons.is_empty() {
            None
        } else {
            let joined = settings_reasons.join("; ");
            // Surfaced, not swallowed: an accessor the frontend can read AND
            // a line on stderr, the same way the keymap and session-flush
            // failures elsewhere in this function are reported.
            eprintln!("quickthorn-desktop: settings: {joined}");
            Some(joined)
        };

        let mut keymap_reasons: Vec<String> = keymap_layer_errors
            .iter()
            .map(|error| error.to_string())
            .collect();
        if let Err(reason) = &keymap_store {
            keymap_reasons.push(format!("keymap.toml: {reason}"));
        }

        // Attach the SAME store just resolved and used for composition above
        // to the workspace itself — not a second resolution, and not
        // `UserKeymapStore::open_default()` (that would read the platform's
        // real keymap.toml even when `QUICKTHORN_KEYMAP_FILE` overrides it, the
        // exact ambient-config mistake REJECT-1 above already covers for
        // composition). Without this, `Command::RebindKey`/`UnbindKey`/
        // `ResetKeymap` answer core's typed "no user keymap store configured"
        // refusal (`dispatch.rs`'s `user_keymap_store`) no matter what the
        // user asks for — the Config UI's keymap editor cannot function.
        //
        // One attach point after the match covers all three
        // workspace-construction branches above (restored, fresh, and the
        // session-resolve error fallback) the same way `set_settings_store`
        // above does: `workspace` is the one mutable binding regardless of
        // which branch built it.
        if let Ok(store) = keymap_store {
            workspace.set_user_keymap_store(store);
        }

        let keymap_error = if keymap_reasons.is_empty() {
            None
        } else {
            let joined = keymap_reasons.join("; ");
            // Surfaced, not swallowed: an accessor the frontend can read AND
            // a line on stderr, the same way the session flush failure below
            // is reported.
            eprintln!("quickthorn-desktop: keymap: {joined}");
            Some(joined)
        };

        let mut registry = build_registry().map_err(|err| ShellError::Startup(err.to_string()))?;
        // This terminal presentation has no desktop presenter. Keep the
        // ordinary command transport and every file/job handler unchanged.
        registry
            .attach_handler::<quickthorn_core::NoArgs, _>(
                quickthorn_core::CommandId::new("ui.pane_details_open"),
                |_ws, quickthorn_core::NoArgs| {
                    Err(quickthorn_core::CoreError::CommandNotWired(
                        "ui.pane_details_open".into(),
                    ))
                },
            )
            .map_err(|err| ShellError::Startup(err.to_string()))?;

        let suggestions_error = suggestions_error.or_else(|| {
            match quickthorn_core::handle_query(
                Some(&mut workspace),
                &registry,
                &composed.keymap,
                quickthorn_api::Query::FolderSuggestions { offset: 0, len: 0 },
            ) {
                Ok(quickthorn_api::QueryResult::FolderSuggestions(window)) => {
                    suggestions_status_reason(&window.status)
                }
                _ => None,
            }
        });
        if let Some(reason) = &suggestions_error {
            eprintln!("quickthorn-desktop: folder suggestions: {reason}");
        }
        let recent_folders_error = workspace
            .recent_folders_status()
            .as_ref()
            .and_then(crate::suggestions_file::recent_folders_status_reason);
        if let Some(reason) = &recent_folders_error {
            eprintln!("quickthorn-desktop: recent folders: {reason}");
        }

        let engine = workspace.engine().cloned();
        let pending_create_edits_count = workspace.pending_create_edits_count();

        Ok(Self {
            favorites_notifier: Arc::new(Mutex::new(None)),
            engine,
            pending_create_edits_count,
            inner: Arc::new(Mutex::new(Inner {
                favorite_health_notified: workspace.favorite_health_generation(),
                workspace,
                registry,
                keymap: composed.keymap,
            })),
            #[cfg(feature = "e2e-testing")]
            listing_stall_fault,
            queue_dir,
            queue_error,
            hotlist_error,
            suggestions_error,
            recent_folders_error,
            saved_searches_error,
            settings_error,
            session_error,
            session_load_error,
            connections_path_error,
            keymap_error,
            discovery_error,
            keymap_settings_store: settings_store,
            keymap_user_store: keymap_user_store_for_recompose,
        })
    }

    /// Direct handle to the attached operation engine, for lock-free
    /// workspace-independent queries and job controls.
    pub(crate) fn engine(&self) -> Option<Arc<quickthorn_ops::Engine>> {
        self.engine.clone()
    }

    /// Sync watched tabs with active/settled bulk operations (coarse watch
    /// mode entry on `Running` and single rescan on terminal transitions).
    pub(crate) fn sync_watched_tabs(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.workspace.sync_watched_tabs();
    }

    /// Whether any `file.create`-and-open job still needs workspace
    /// reconciliation before `Query::Job` / `Query::Jobs` can bypass the lock.
    pub(crate) fn has_pending_create_edits(&self) -> bool {
        self.pending_create_edits_count
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
    }

    #[cfg(feature = "e2e-testing")]
    pub(crate) fn release_listing_stall_fault(&self) -> bool {
        self.listing_stall_fault.as_ref().is_some_and(|fault| {
            fault.release();
            true
        })
    }

    /// The durable queue directory prepared at open, if preparation succeeded.
    pub fn queue_dir(&self) -> Option<&Path> {
        self.queue_dir.as_deref()
    }

    /// Actionable queue-location failure from open, if any.
    pub fn queue_error(&self) -> Option<&str> {
        self.queue_error.as_deref()
    }

    /// Non-fatal hotlist resolution/load failure from startup, if any.
    pub fn hotlist_error(&self) -> Option<&str> {
        self.hotlist_error.as_deref()
    }

    /// Non-fatal suggestions startup diagnostic, retained for Config.
    pub fn suggestions_error(&self) -> Option<&str> {
        self.suggestions_error.as_deref()
    }

    /// Recent-folders startup diagnostic, retained for Config.
    pub fn recent_folders_error(&self) -> Option<&str> {
        self.recent_folders_error.as_deref()
    }

    /// Non-fatal saved-searches resolution failure from startup, if any.
    pub fn saved_searches_error(&self) -> Option<&str> {
        self.saved_searches_error.as_deref()
    }

    /// Actionable reason a configured keymap.toml overrides layer was
    /// skipped at open, if any — the app is running on the shipped default
    /// bindings and this names the file to fix. Never a settings.toml
    /// failure; see [`Self::settings_error`].
    pub fn keymap_error(&self) -> Option<&str> {
        self.keymap_error.as_deref()
    }

    /// Non-fatal continuous-discovery worker startup failure, verbatim.
    pub fn discovery_error(&self) -> Option<&str> {
        self.discovery_error.as_deref()
    }

    /// Actionable settings-store failure from open, if any — a resolution
    /// failure, or a `settings.toml` parse failure (including one discovered
    /// while composing the keymap's preset layer). See the field doc comment
    /// for why the latter lands here rather than on [`Self::keymap_error`].
    pub fn settings_error(&self) -> Option<&str> {
        self.settings_error.as_deref()
    }

    /// Actionable session-store failure from open, if any — whichever of a
    /// path-resolution failure or [`Self::session_load_error`] is set (they
    /// are mutually exclusive; see the field doc comments).
    pub fn session_error(&self) -> Option<&str> {
        self.session_error
            .as_deref()
            .or(self.session_load_error.as_deref())
    }

    /// Soft-fail reason from loading session.toml at open (corrupt /
    /// unsupported version). Missing file is not recorded here.
    pub fn session_load_error(&self) -> Option<&str> {
        self.session_load_error.as_deref()
    }

    /// Non-fatal saved-connection or remote-session startup failures so far.
    ///
    /// Read from core on every call: reconnect attempts finish after startup,
    /// so a value kept from startup would miss nearly every one that failed.
    pub fn connections_error(&self) -> Option<String> {
        let mut reasons: Vec<String> = self.connections_path_error.iter().cloned().collect();
        reasons.extend(
            self.with_workspace(|workspace, _, _| workspace.restore_report())
                .failure_messages(),
        );
        (!reasons.is_empty()).then(|| reasons.join("; "))
    }

    /// Whether the shell claims file / job commands are available.
    ///
    /// True only when an operation engine is attached to the workspace.
    pub fn writes_available(&self) -> bool {
        self.with_workspace(|ws, _, _| ws.engine().is_some())
    }

    /// Clone the workspace's shared drive cache under a short lock.
    ///
    /// Native probing happens only after this method returns, so the desktop
    /// stays available while a slow mount is being inspected.
    pub(crate) fn drive_cache(&self) -> DriveCache {
        lock(&self.inner).workspace.drives().clone()
    }

    /// Replace the production opener before the state is managed by Tauri.
    /// Used only by the deterministic networking product loop.
    pub(crate) fn set_system_opener(
        &self,
        opener: std::sync::Arc<dyn quickthorn_platform::opener::SystemOpener>,
    ) {
        lock(&self.inner).workspace.set_system_opener(opener);
    }

    /// Install the shell's existing favorites-channel emitter.
    pub(crate) fn set_favorites_notifier(&self, notify: FavoritesNotifier) {
        *lock(&self.favorites_notifier) = Some(notify);
        let writer = lock(&self.inner).workspace.favorite_health_flush_handle();
        if let Some(writer) = writer {
            // The worker owns only weak host references. Publication releases
            // writer locks before briefly entering the workspace to drain cache.
            let inner = Arc::downgrade(&self.inner);
            let notifier = Arc::downgrade(&self.favorites_notifier);
            let wake: FavoritesNotifier = Arc::new(move || {
                let (Some(inner), Some(notifier)) = (inner.upgrade(), notifier.upgrade()) else {
                    return;
                };
                let changed = {
                    let mut inner = lock(&inner);
                    inner.workspace.poll_favorite_health_cache();
                    let generation = inner.workspace.favorite_health_generation();
                    let changed = inner.favorite_health_notified != generation;
                    inner.favorite_health_notified = generation;
                    changed
                };
                if changed {
                    let notify = lock(&notifier).clone();
                    if let Some(notify) = notify {
                        notify();
                    }
                }
            });
            if let Err(error) = writer.set_notifier(wake.clone()) {
                eprintln!("quickthorn-desktop: could not observe favorite health: {error}");
            }
            // Registration may follow a completed worker publication, with no
            // future command or worker message to wake an idle desktop.
            wake();
        }
    }

    /// Run `f` against the workspace mutably — the command path.
    ///
    /// Takes `command` by value (rather than leaving it to `f`'s closure
    /// capture, as before) so this function itself can decide whether the
    /// command that was just run needs [`Self::recompose_keymap`]
    /// afterward (F49, phase-7-ii-config-ui) — that decision belongs here,
    /// in the shell, not in `bridge.rs`, which stays a pure forwarder that
    /// does not know what a keymap is.
    ///
    /// Runs the recompose unconditionally once `command_mutates_keymap`
    /// says yes, whether or not `f` actually succeeded: a refused
    /// `RebindKey`/`UnbindKey`/`ResetKeymap`/preset change wrote nothing,
    /// so recomposing just reproduces the unchanged on-disk map — harmless,
    /// and simpler than threading a success bound through a generic `T`.
    pub fn with_workspace_mut<T>(
        &self,
        command: Command,
        f: impl FnOnce(&mut Workspace, &Registry<Workspace>, Command) -> T,
    ) -> T {
        self.with_workspace_mut_inner(command, |workspace, registry, _, command| {
            f(workspace, registry, command)
        })
    }

    pub fn with_workspace_mut_keymap<T>(
        &self,
        command: Command,
        f: impl FnOnce(&mut Workspace, &Registry<Workspace>, &Keymap, Command) -> T,
    ) -> T {
        self.with_workspace_mut_inner(command, f)
    }

    fn with_workspace_mut_inner<T>(
        &self,
        command: Command,
        f: impl FnOnce(&mut Workspace, &Registry<Workspace>, &Keymap, Command) -> T,
    ) -> T {
        let recompose_after = command_mutates_keymap(&command);
        let observes_favorites =
            matches!(&command, Command::Execute { id, .. } if id.starts_with("hotlist."));
        let notify = lock(&self.favorites_notifier).clone();
        let (result, pending, favorites_changed) = {
            let mut inner = lock(&self.inner);
            let Inner {
                workspace,
                registry,
                keymap,
                favorite_health_notified,
                ..
            } = &mut *inner;
            // Cached, bounded metadata only, on favorite commands only. This
            // observes publication and diagnostic transitions, including a
            // refused write that discovers a broken external store.
            let before = observes_favorites.then(|| workspace.hotlist_window(0, 0, None).ok());
            let result = f(workspace, registry, keymap, command);
            let mut favorites_changed =
                before.is_some_and(|before| before != workspace.hotlist_window(0, 0, None).ok());
            if notify.is_some() {
                let generation = workspace.favorite_health_generation();
                favorites_changed |= *favorite_health_notified != generation;
                *favorite_health_notified = generation;
            }
            let pending = workspace.take_pending_executable_launch();
            (result, pending, favorites_changed)
        };
        if favorites_changed {
            if let Some(notify) = notify {
                notify();
            }
        }
        if recompose_after {
            self.recompose_keymap();
        }
        if let Some(pending) = pending {
            let _ = pending.run();
        }
        result
    }

    /// Where the settings live, when they could be resolved at open.
    pub(crate) fn settings_path(&self) -> Option<PathBuf> {
        let store = self.keymap_settings_store.as_ref()?;
        Some(store.path().to_path_buf())
    }

    /// Recompose the in-memory keymap from the stores this shell resolved
    /// at [`Self::open`] — never a fresh resolution, and never the
    /// platform default path (REJECT-1, see [`Self::open`]'s doc comment)
    /// — replacing `Inner::keymap` in place. Called by
    /// [`Self::with_workspace_mut`] after a command that mutates keymap
    /// state, so a rebind/unbind/reset/preset-change takes effect
    /// immediately in the running shell (F49, phase-7-ii-config-ui).
    ///
    /// A recompose that fails outright — the shipped default itself
    /// failing to parse, effectively unreachable in practice — leaves the
    /// previously composed map in place rather than clearing it: a bad
    /// edit landing between two commands must not blank out the key
    /// bindings the user is mid-session with. A per-layer soft failure
    /// (e.g. a `keymap.toml` a concurrent process left mid-write) behaves
    /// exactly as it does at [`Self::open`]: that layer is skipped, the
    /// rest of the composition still applies, and the reason goes to
    /// stderr. This does not update [`Self::keymap_error`] /
    /// [`Self::settings_error`] — those describe *open-time* failures
    /// only, and a live diagnostics surface for a post-open recompose
    /// failure is not something any task has asked for yet.
    fn recompose_keymap(&self) {
        match default_keymap_with_user_overrides(KeymapSources {
            settings: self.keymap_settings_store.as_ref(),
            user: self.keymap_user_store.as_ref(),
        }) {
            Ok(composed) => {
                for error in &composed.errors {
                    eprintln!("quickthorn-desktop: keymap recompose: {error}");
                }
                lock(&self.inner).keymap = composed.keymap;
            }
            Err(err) => {
                eprintln!(
                    "quickthorn-desktop: keymap recompose failed, keeping the previous map: {err}"
                );
            }
        }
    }

    /// Lexically resolve a local directory tab's OS path when `tab` is still at
    /// `generation`. Releases the workspace lock immediately so callers never
    /// hold it during OS icon extraction.
    pub fn local_tab_directory_os_path(&self, tab: u64, generation: u64) -> Option<PathBuf> {
        let inner = lock(&self.inner);
        inner
            .workspace
            .local_tab_directory_os_path(quickthorn_api::TabId::new(tab), generation)
    }

    /// Run `f` against the workspace — the query path.
    ///
    /// Takes `&mut Workspace` because [`quickthorn_core::handle_query`] may apply
    /// settled session basename rebinds for [`quickthorn_api::Query::Session`].
    /// The shell mutex already serializes access.
    #[cfg(test)]
    pub(crate) fn try_with_workspace<T>(&self, f: impl FnOnce(&mut Workspace) -> T) -> Option<T> {
        let mut inner = self.inner.try_lock().ok()?;
        Some(f(&mut inner.workspace))
    }

    pub fn with_workspace<T>(
        &self,
        f: impl FnOnce(&mut Workspace, &Registry<Workspace>, &Keymap) -> T,
    ) -> T {
        let mut inner = lock(&self.inner);
        let Inner {
            workspace,
            registry,
            keymap,
            ..
        } = &mut *inner;
        f(workspace, registry, keymap)
    }

    /// Take an owned subscription to core's event stream.
    ///
    /// This replaces `drain_events`, and the deletion is the point. That
    /// method existed because `Workspace::events()` handed back a borrowed,
    /// non-`Sync` receiver: a thread could not hold it and wait, so the pump
    /// woke on a 16 ms interval and drained whatever had arrived. Its own doc
    /// comment said it was a workaround and that closing the API gap would
    /// delete it — FINDING-2, closed.
    ///
    /// The subscription owns its receiver half and moves to the pump thread,
    /// which blocks there. Nothing polls, and no lock is held while waiting.
    ///
    /// Not stored on `ShellState`: a `Receiver` is not `Sync`, which is the
    /// type system saying the same thing the design does — the handle belongs
    /// to the one thread that reads it, not to shared state.
    pub fn subscribe(&self) -> EventSubscription {
        lock(&self.inner).workspace.subscribe()
    }
}

impl Drop for ShellState {
    /// Flush the attached session store on shutdown.
    ///
    /// [`Workspace`]'s own `Drop` also flushes when dirty, but swallows I/O
    /// errors. The shell logs failures here so a failed last-write is visible
    /// (mirroring the CLI end-of-workspace flush contract).
    fn drop(&mut self) {
        let mut inner = lock(&self.inner);
        if inner.workspace.session_store().is_none() {
            return;
        }
        if let Err(err) = inner.workspace.flush_session() {
            eprintln!("quickthorn-desktop: session flush on shutdown failed: {err}");
        }
    }
}

/// Open the durable journal at `dir`, build one engine, attach it.
///
/// Matches `quickthorn-cli`'s `open_engine`: [`Workspace::vfs_provider`] so the
/// engine shares the workspace mount table (task 1.4), and
/// [`Workspace::job_event_sink`] so `JobUpdated` reaches the existing pump.
fn attach_queue_engine(workspace: &mut Workspace, dir: &Path) -> Result<(), String> {
    let policy = workspace
        .settings_store()
        .and_then(|store| store.load_history_retention().ok())
        .unwrap_or(quickthorn_ops::RetentionPolicy::DEFAULT);
    let undo_limits = workspace
        .settings_store()
        .and_then(|store| store.load_undo_limits().ok())
        .unwrap_or_default();
    let journal = quickthorn_ops::Journal::open_with(dir.join("queue.jsonl"), policy)
        .map_err(|err| err.to_string())?;
    let provider = workspace.vfs_provider();
    let provider_identity = quickthorn_ops::ProviderIdentity::of(&*provider);
    let sink = workspace.job_event_sink();
    let engine = match provider_identity {
        Some(identity) => {
            quickthorn_ops::Engine::open_with_provider_identity(provider, identity, journal, sink)
        }
        None => quickthorn_ops::Engine::open(provider, journal, sink),
    }
    .map_err(|err| err.to_string())?
    .with_undo_limits(undo_limits);
    workspace.attach_engine(Arc::new(engine));
    Ok(())
}

/// Whether `command`, once run, requires [`ShellState::recompose_keymap`]
/// afterward.
///
/// Exactly the four commands that mutate keymap state — `RebindKey`,
/// `UnbindKey`, `ResetKeymap`, and an `UpdateSettings` that carries a preset
/// — not every dispatch. Recomposing re-reads and re-parses two TOML files;
/// `with_workspace_mut` is also the path for every ordinary navigation
/// command (`Navigate`, `SetSort`, `Execute`, job commands, ...), so paying
/// that cost on every keystroke to catch four commands would be wasteful on
/// what is otherwise a pure in-memory dispatch.
fn command_mutates_keymap(command: &Command) -> bool {
    matches!(
        command,
        Command::RebindKey { .. }
            | Command::UnbindKey { .. }
            | Command::ResetKeymap { .. }
            | Command::UpdateSettings {
                preset: Some(_),
                ..
            }
    )
}

/// Keep a non-fatal worker spawn failure in the shell's diagnostics without
/// changing the operating system's reason.
fn retain_discovery_startup_error(result: std::io::Result<()>) -> Option<String> {
    result.err().map(|error| error.to_string())
}

fn start_workspace_continuous_discovery(
    workspace: &mut Workspace,
    options: ContinuousDiscoveryOptions,
) -> std::io::Result<()> {
    workspace.start_continuous_discovery(options)
}

/// Lock, recovering from a poisoned mutex rather than propagating a panic.
///
/// A panic in one IPC call must not wedge the whole window: the user would
/// see a frozen file manager with no error, which is the same failure profile
/// as the blank WebKitGTK window this shell already works around.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_api::{Query, QueryResult};

    #[derive(Clone)]
    struct EmptyDriveProbe;

    impl quickthorn_platform::drives::DriveProbe for EmptyDriveProbe {
        fn probe(&self) -> quickthorn_platform::drives::DriveSnapshot {
            quickthorn_platform::drives::DriveSnapshot::default()
        }
    }

    struct BlockingDiscoveryProbe {
        entered: std::sync::mpsc::Sender<()>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl DiscoveryProbe for BlockingDiscoveryProbe {
        fn browse(
            &self,
            _timeout: std::time::Duration,
        ) -> quickthorn_platform::discovery::DiscoverySnapshot {
            let _ = self.entered.send(());
            let _ = lock(&self.release).recv_timeout(std::time::Duration::from_secs(2));
            quickthorn_platform::discovery::DiscoverySnapshot::default()
        }
    }

    #[derive(Clone)]
    struct EmptyDiscoveryProbe;

    impl DiscoveryProbe for EmptyDiscoveryProbe {
        fn browse(
            &self,
            _timeout: std::time::Duration,
        ) -> quickthorn_platform::discovery::DiscoverySnapshot {
            quickthorn_platform::discovery::DiscoverySnapshot::default()
        }
    }

    #[test]
    fn local_tab_directory_os_path_validates_generation_and_rejects_non_local_tabs() {
        let _guard = quickthorn_testkit::env::env_lock();
        let root = tempfile::tempdir().expect("workspace tempdir");
        let stores = tempfile::tempdir().expect("store tempdir");
        let _pinned = crate::test_support::pin_stores_in(stores.path());
        let state = ShellState::open_with_drives_and_discovery(
            root.path(),
            DriveCache::new(Box::new(EmptyDriveProbe)),
            Arc::new(EmptyDiscoveryProbe),
        )
        .expect("shell must open");

        let (tab_id, generation) = state.with_workspace(|ws, registry, keymap| {
            let id =
                match quickthorn_core::handle_query(Some(ws), registry, keymap, Query::Workspace) {
                    Ok(QueryResult::Workspace(snap)) => snap.left.active_tab,
                    other => panic!("expected Workspace, got {other:?}"),
                };
            let gen = match quickthorn_core::handle_query(
                Some(ws),
                registry,
                keymap,
                Query::ListWindow {
                    tab: id,
                    offset: 0,
                    len: 10,
                },
            ) {
                Ok(QueryResult::Window(win)) => win.generation,
                other => panic!("expected Window, got {other:?}"),
            };
            (id.get(), gen)
        });

        let resolved = state
            .local_tab_directory_os_path(tab_id, generation)
            .expect("live local tab at matching generation must resolve");
        let canonical_resolved = std::fs::canonicalize(&resolved).expect("canonical resolved path");
        let canonical_root = std::fs::canonicalize(root.path()).expect("canonical root path");
        assert_eq!(
            canonical_resolved, canonical_root,
            "projected local directory must match the tab's OS path"
        );
        assert!(
            state.try_with_workspace(|_| ()).is_some(),
            "workspace lock must be dropped before returning"
        );
        assert_eq!(
            state.local_tab_directory_os_path(tab_id, generation.wrapping_add(1)),
            None,
            "stale generation must return None"
        );
        assert_eq!(
            state.local_tab_directory_os_path(999_999, generation),
            None,
            "unknown tab must return None"
        );

        // Non-local provider (FakeVfs does not implement project_os_path) must return None.
        let fake_vfs = std::sync::Arc::new(quickthorn_testkit::FakeVfs::empty());
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), fake_vfs);
        let mut fake_ws =
            Workspace::new(mounts, VPath::root(), VPath::root()).expect("fake workspace");
        let fake_tab = match quickthorn_core::handle_query(
            Some(&mut fake_ws),
            &quickthorn_core::build_registry().expect("registry"),
            &quickthorn_core::Keymap::default(),
            Query::Workspace,
        ) {
            Ok(QueryResult::Workspace(snap)) => snap.left.active_tab,
            other => panic!("expected Workspace, got {other:?}"),
        };
        assert_eq!(
            fake_ws.local_tab_directory_os_path(fake_tab, 0),
            None,
            "non-local VFS provider must return None"
        );
    }

    #[test]
    fn continuous_discovery_browse_does_not_hold_the_shell_mutex() {
        let _guard = quickthorn_testkit::env::env_lock();
        let root = tempfile::tempdir().expect("workspace tempdir");
        let stores = tempfile::tempdir().expect("store tempdir");
        let _pinned = crate::test_support::pin_stores_in(stores.path());
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let probe = Arc::new(BlockingDiscoveryProbe {
            entered: entered_tx,
            release: Mutex::new(release_rx),
        });
        let state = Arc::new(
            ShellState::open_with_drives_and_discovery(
                root.path(),
                DriveCache::new(Box::new(EmptyDriveProbe)),
                probe,
            )
            .expect("shell must open while discovery starts"),
        );

        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("continuous discovery must enter the injected browse");
        let query_state = Arc::clone(&state);
        let (query_done_tx, query_done_rx) = std::sync::mpsc::channel();
        let query_thread = std::thread::spawn(move || {
            let result = query_state.with_workspace(|workspace, registry, keymap| {
                quickthorn_core::handle_query(Some(workspace), registry, keymap, Query::Workspace)
            });
            let _ = query_done_tx.send(result);
        });

        let query_result = query_done_rx.recv_timeout(std::time::Duration::from_secs(2));
        let _ = release_tx.send(());
        query_thread.join().expect("query thread must finish");
        assert!(
            matches!(query_result, Ok(Ok(QueryResult::Workspace(_)))),
            "workspace query must complete while discovery browse is blocked: {query_result:?}"
        );
        drop(state);
    }

    #[test]
    fn continuous_discovery_startup_error_is_retained_verbatim() {
        fn fail_start(
            _workspace: &mut Workspace,
            _options: ContinuousDiscoveryOptions,
        ) -> std::io::Result<()> {
            Err(std::io::Error::other(
                "cannot spawn discovery worker: resource unavailable",
            ))
        }

        let _guard = quickthorn_testkit::env::env_lock();
        let root = tempfile::tempdir().expect("workspace tempdir");
        let stores = tempfile::tempdir().expect("store tempdir");
        let _pinned = crate::test_support::pin_stores_in(stores.path());
        let reason = "cannot spawn discovery worker: resource unavailable";
        let state = ShellState::open_with_injections(
            root.path(),
            DriveCache::new(Box::new(EmptyDriveProbe)),
            Some(Arc::new(
                quickthorn_platform::discovery::FakeDiscovery::new(),
            )),
            ContinuousDiscoveryOptions::default(),
            fail_start,
        )
        .expect("worker startup failure must not abort the desktop");
        let diagnostics = crate::bridge::ConfigDiagnostics::from_shell(&state);

        assert_eq!(state.discovery_error(), Some(reason));
        assert_eq!(diagnostics.discovery_error.as_deref(), Some(reason));
    }

    #[test]
    fn malformed_connections_are_visible_without_aborting_startup() {
        let _guard = quickthorn_testkit::env::env_lock();
        let root = tempfile::tempdir().expect("workspace tempdir");
        let stores = tempfile::tempdir().expect("store tempdir");
        let _pinned = crate::test_support::pin_stores_in(stores.path());
        let connections_path = stores.path().join("connections.toml");
        let _connections = quickthorn_testkit::env::scoped_var(
            crate::connections_file::CONNECTIONS_FILE_ENV,
            Some(connections_path.as_os_str()),
        );
        std::fs::write(&connections_path, "not valid connections TOML = [")
            .expect("write malformed connections");

        let state = ShellState::open_with_injections(
            root.path(),
            DriveCache::new(Box::new(EmptyDriveProbe)),
            Some(Arc::new(
                quickthorn_platform::discovery::FakeDiscovery::new(),
            )),
            ContinuousDiscoveryOptions::default(),
            |_workspace, _options| Ok(()),
        )
        .expect("connection failure must not abort the desktop");
        let diagnostics = crate::bridge::ConfigDiagnostics::from_shell(&state);

        let reason = state
            .connections_error()
            .expect("connection reason must remain available");
        assert!(reason.contains("could not be parsed"), "reason={reason}");
        assert_eq!(diagnostics.connections_error, Some(reason));
    }

    /// Reconnect attempts finish after startup. Settings reads this reason
    /// whenever it opens, so it must hold what the attempts came to since.
    #[test]
    fn a_reconnect_that_fails_after_startup_is_still_explained() {
        let _guard = quickthorn_testkit::env::env_lock();
        let root = tempfile::tempdir().expect("workspace tempdir");
        let stores = tempfile::tempdir().expect("store tempdir");
        let _pinned = crate::test_support::pin_stores_in(stores.path());
        let connections_path = stores.path().join("connections.toml");
        let _connections = quickthorn_testkit::env::scoped_var(
            crate::connections_file::CONNECTIONS_FILE_ENV,
            Some(connections_path.as_os_str()),
        );
        // Accepts the connection but says nothing until told to, so the
        // attempt is certain to outlast startup.
        let server = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = server.local_addr().expect("address").port();
        std::fs::write(
            &connections_path,
            format!(
                "version = 1\n[[connection]]\nnickname = \"storage\"\nkind = \"sftp\"\n\
                 host = \"127.0.0.1\"\nport = {port}\nusername = \"alice\"\nauto_reconnect = true\n"
            ),
        )
        .expect("write connections");

        let state = ShellState::open_with_injections(
            root.path(),
            DriveCache::new(Box::new(EmptyDriveProbe)),
            Some(Arc::new(
                quickthorn_platform::discovery::FakeDiscovery::new(),
            )),
            ContinuousDiscoveryOptions::default(),
            |_workspace, _options| Ok(()),
        )
        .expect("a held connection must not hold startup");
        assert_eq!(state.connections_error(), None);

        // Hang up: the attempt now fails.
        drop(server);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let reason = loop {
            if let Some(reason) =
                crate::bridge::ConfigDiagnostics::from_shell(&state).connections_error
            {
                break reason;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the failed reconnect was never explained"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!(
            reason.contains("Saved connection \"storage\""),
            "reason={reason}"
        );
    }

    /// Open a shell on `dir` with every store path the caller did not choose
    /// pinned inside a tempdir of its own.
    ///
    /// All four, not just the session file. Pinning only the session store
    /// left settings, keymap and queue resolving to the platform data
    /// directory, so a bare `cargo test -p quickthorn-desktop --lib` created and
    /// deleted a write probe inside the developer's real
    /// `~/.local/share/quickthorn/queue` and replayed their real `queue.jsonl`
    /// (review finding 4).
    ///
    /// Only the *unset* ones: several tests below set `QUICKTHORN_SETTINGS_FILE`
    /// themselves and then open through here, and overriding their choice
    /// would quietly test something other than what they wrote.
    ///
    /// The tempdir comes back with the shell because the shell keeps using it
    /// — the queue journal for as long as the engine is attached, the session
    /// file at `Drop`. Callers bind `let (state, _stores) = …`, so the shell
    /// is declared first and therefore dropped first.
    fn workspace_at(dir: &Path) -> (ShellState, tempfile::TempDir) {
        // Reentrant (`quickthorn_testkit::env`): tests that hold the lock across
        // their own environment change call this inside that bracket, and a
        // plain `Mutex` would deadlock there. The previous code used
        // `try_lock` to dodge exactly that, which silently proceeded
        // *unlocked* whenever the contention came from another thread rather
        // than this one — which is the race it existed to prevent.
        let _guard = quickthorn_testkit::env::env_lock();
        let stores = tempfile::tempdir().expect("store tempdir");
        let _pinned = crate::test_support::fill_unset_stores_in(stores.path());
        let state = ShellState::open(dir).expect("workspace must open");
        (state, stores)
    }

    /// The shell opens against a real directory and both panes see it.
    #[test]
    fn opening_gives_two_panes_over_the_requested_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write");
        let (state, _stores) = workspace_at(dir.path());

        let snapshot = state.with_workspace(|ws, reg, km| {
            quickthorn_core::handle_query(Some(ws), reg, km, Query::Workspace).expect("query")
        });
        match snapshot {
            QueryResult::Workspace(ws) => {
                // The type itself carries exactly two columns — that is the
                // workspace-session invariant, not something to count. What
                // is worth asserting is that both opened live tabs.
                assert!(!ws.left.tabs.is_empty(), "the left pane opens with a tab");
                assert!(!ws.right.tabs.is_empty(), "the right pane opens with a tab");
                assert!(
                    ws.left.tabs.iter().any(|tab| tab.tab == ws.left.active_tab),
                    "the active tab must be one of the pane's own tabs"
                );
            }
            other => panic!("expected a workspace snapshot, got {other:?}"),
        }
    }

    /// A path that is not there fails at startup with the path in the
    /// message, rather than opening an empty window the user cannot explain.
    #[test]
    fn opening_a_missing_root_fails_naming_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("no-such-dir");
        let err = match ShellState::open(&missing) {
            Err(err) => err,
            Ok(_) => panic!("opening a missing root must fail"),
        };
        assert!(
            err.to_string().contains("no-such-dir"),
            "the error must name the path, got {err}"
        );
    }

    /// phase-7-ux-polish task 2.2: the shell wires a settings store at open
    /// (path from `QUICKTHORN_SETTINGS_FILE`, else the platform data dir), so
    /// `Query::Settings` / `Command::UpdateSettings` work through the shell's
    /// production entry point (the bridge) — and the update's domain side
    /// effect lands in the override file, never the real data dir.
    #[test]
    fn settings_round_trip_through_the_shell_state() {
        use crate::settings_file::SETTINGS_FILE_ENV;

        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write");
        let settings_dir = tempfile::tempdir().expect("settings dir");
        let settings_file = settings_dir.path().join("settings.toml");
        let previous = std::env::var_os(SETTINGS_FILE_ENV);
        std::env::set_var(SETTINGS_FILE_ENV, &settings_file);

        let (state, _stores) = workspace_at(dir.path());

        let snapshot = crate::bridge::ask(&state, Query::Settings)
            .expect("settings query must succeed once the shell wires the store");
        match snapshot {
            QueryResult::Settings(settings) => {
                assert_eq!(settings.ui.theme, quickthorn_api::ThemeChoice::System);
                assert!(!settings.ui.first_run_seen);
            }
            other => panic!("expected a settings snapshot, got {other:?}"),
        }

        crate::bridge::dispatch(
            &state,
            quickthorn_api::Command::UpdateSettings {
                quick_search: None,
                theme: Some("dark".to_owned()),
                first_run_seen: None,
                pane_split_percent: None,
                column_widths: None,
                fn_bar_hidden: None,
                dock: Box::default(),
                preset: None,
                editor: None,
                editor_rules: None,
                open_created_file_in_editor: None,
                default_mode: None,
                wrap_f3: None,
                wrap_quick_view: None,
                maximized_f3: None,
                show_hidden: None,
                sort_key: None,
                sort_direction: None,
                confirm_permanent_delete: None,
                confirm_trash: None,
                offer_elevated_retry: None,
                density: None,
                icon_size: None,
                cursor_style: None,
                selection_style: None,
                selection_opacity: None,
                record_recent_searches: None,
                use_system_index: None,
                record_health: None,
                record_recent_folders: None,
                folder_suggestions: None,
                suggest_network_folders: None,
                suggest_removable_folders: None,
                suggestion_exclusions: None,
                project_places: None,
                history_keep_days: None,
                history_keep_jobs: None,
                pinned_commands: None,
                dry_run: None,
            },
        )
        .expect("settings update must succeed");

        // The domain side effect: the update landed in the override file.
        let body = std::fs::read_to_string(&settings_file).expect("settings file written");
        assert!(
            body.contains("theme = \"dark\""),
            "settings.toml must carry the updated theme, got: {body}"
        );

        let snapshot = crate::bridge::ask(&state, Query::Settings).expect("re-query");
        match snapshot {
            QueryResult::Settings(settings) => {
                assert_eq!(settings.ui.theme, quickthorn_api::ThemeChoice::Dark);
            }
            other => panic!("expected a settings snapshot, got {other:?}"),
        }

        match previous {
            Some(value) => std::env::set_var(SETTINGS_FILE_ENV, value),
            None => std::env::remove_var(SETTINGS_FILE_ENV),
        }
    }

    /// persist-hotlist task 2.2: the desktop resolves and attaches its
    /// durable hotlist before the renderer can issue a query. A seeded file
    /// must therefore be visible through the same bridge query the overlay
    /// uses, in stored order and without another command first.
    #[test]
    fn startup_attaches_the_seeded_hotlist_to_the_desktop_workspace() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).expect("root");
        let hotlist_file = dir.path().join("seeded-hotlist.toml");
        std::fs::write(
            &hotlist_file,
            "version = 1\n\n[[entry]]\nname = \"Projects\"\npath = \"/projects\"\n\n\
             [[entry]]\nname = \"Archive\"\npath = \"/archive\"\n",
        )
        .expect("seed hotlist.toml");
        let _hotlist_override = quickthorn_testkit::env::scoped_var(
            crate::hotlist_file::HOTLIST_FILE_ENV,
            Some(hotlist_file.as_os_str()),
        );
        let _pinned = crate::test_support::fill_unset_stores_in(dir.path());

        let state = ShellState::open(&root).expect("seeded hotlist must not block startup");

        let snapshot = crate::bridge::ask(&state, Query::hotlist()).expect("hotlist query");
        match snapshot {
            QueryResult::Hotlist(entries) => assert_eq!(
                entries
                    .entries
                    .into_iter()
                    .map(|entry| (entry.name, entry.path.as_str().to_owned()))
                    .collect::<Vec<_>>(),
                vec![
                    ("Projects".to_owned(), "/projects".to_owned()),
                    ("Archive".to_owned(), "/archive".to_owned()),
                ]
            ),
            other => panic!("expected a hotlist snapshot, got {other:?}"),
        }
        assert_eq!(state.hotlist_error(), None);
    }

    /// workspace-find-redesign 7.3: the desktop attaches the saved-search
    /// store `QUICKTHORN_SAVED_SEARCHES_FILE` names before the renderer can query
    /// it. The renderer's Saved page reads `Query::SavedSearches` and saves
    /// through `find.saved.save`, both through the bridge — so a seeded file
    /// must be listed, and a save must land in that same file (never the
    /// platform default). The variable name is spelled out on purpose: it is
    /// the documented contract.
    #[test]
    fn startup_attaches_the_saved_searches_file_the_environment_names() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).expect("root");
        let saved_file = dir.path().join("seeded-saved-searches.json");
        std::fs::write(
            &saved_file,
            r#"{"version": 1, "searches": [{"name": "Seeded", "criteria": {"name": "*.rs"}}]}"#,
        )
        .expect("seed saved-searches.json");
        let _override = quickthorn_testkit::env::scoped_var(
            "QUICKTHORN_SAVED_SEARCHES_FILE",
            Some(saved_file.as_os_str()),
        );
        let _pinned = crate::test_support::fill_unset_stores_in(dir.path());

        let state = ShellState::open(&root).expect("saved searches must not block startup");

        let names = |state: &ShellState| match crate::bridge::ask(state, Query::SavedSearches)
            .expect("saved searches query")
        {
            QueryResult::SavedSearches(entries) => entries
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<_>>(),
            other => panic!("expected saved searches, got {other:?}"),
        };
        assert_eq!(names(&state), ["Seeded"]);
        assert_eq!(state.saved_searches_error(), None);

        crate::bridge::dispatch(
            &state,
            quickthorn_api::Command::Execute {
                binding_chord: None,
                id: "find.saved.save".to_owned(),
                args: serde_json::json!({ "name": "Added", "criteria": { "name": "*.md" } }),
            },
        )
        .expect("save through the bridge");
        assert_eq!(names(&state), ["Seeded", "Added"]);
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&saved_file).expect("file"))
                .expect("JSON");
        assert_eq!(written["searches"][1]["name"], "Added");
    }

    /// A malformed hotlist is a config problem, not a reason to lose the
    /// file browser. The shell must keep the workspace usable, leave hotlist
    /// mutation unavailable, and forward core's exact reason to the UI.
    #[test]
    fn malformed_hotlist_keeps_browsing_available_and_reports_the_exact_reason() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("visible.txt"), b"visible").expect("seed listing");
        let hotlist_file = dir.path().join("broken-hotlist.toml");
        std::fs::write(&hotlist_file, "version = [").expect("seed malformed hotlist");
        let expected = quickthorn_core::CoreError::from(
            quickthorn_core::HotlistStore::at(&hotlist_file)
                .load()
                .expect_err("fixture must be malformed"),
        )
        .to_string();
        let _hotlist_override = quickthorn_testkit::env::scoped_var(
            crate::hotlist_file::HOTLIST_FILE_ENV,
            Some(hotlist_file.as_os_str()),
        );
        let _pinned = crate::test_support::fill_unset_stores_in(dir.path());

        let state = ShellState::open(&root).expect("bad hotlist must not block browsing");

        let workspace = crate::bridge::ask(&state, Query::Workspace).expect("workspace query");
        let tab = match workspace {
            QueryResult::Workspace(workspace) => workspace.left.active_tab,
            other => panic!("expected a workspace snapshot, got {other:?}"),
        };
        let mut settled = None;
        for _ in quickthorn_testkit::tries() {
            let result = crate::bridge::ask(
                &state,
                Query::ListWindow {
                    tab,
                    offset: 0,
                    len: 10,
                },
            )
            .expect("listing remains queryable");
            let QueryResult::Window(window) = result else {
                panic!("expected a list window, got {result:?}");
            };
            if window.complete {
                settled = Some(window);
                break;
            }
            std::thread::yield_now();
        }
        let window = settled.expect("listing must settle after bounded work");
        assert!(
            window.rows.iter().any(|row| row.name == "visible.txt"),
            "the malformed hotlist must not replace the requested directory with an empty shell"
        );
        assert_eq!(state.hotlist_error(), Some(expected.as_str()));
        let diagnostics = crate::bridge::ConfigDiagnostics::from_shell(&state);
        assert_eq!(
            diagnostics.hotlist_error.as_deref(),
            Some(expected.as_str())
        );

        let hotlist = crate::bridge::ask(&state, Query::hotlist()).expect("hotlist query");
        let QueryResult::Hotlist(window) = hotlist else {
            panic!("expected favorites window");
        };
        assert!(window.entries.is_empty());
        assert!(!window.mutations_available);
        assert!(window.diagnostic.is_some());
        let add_error = crate::bridge::dispatch(
            &state,
            quickthorn_api::Command::Execute {
                binding_chord: None,
                id: "hotlist.add".to_owned(),
                args: serde_json::Value::Null,
            },
        )
        .expect_err("failed attach must leave hotlist mutation unavailable");
        assert_eq!(add_error.kind, quickthorn_api::ApiErrorKind::HotlistSyntax);
    }

    /// Open a shell with every store path pinned inside `dir`, so the test
    /// never reads the developer's or CI machine's real config.
    ///
    /// "Every" now means the queue directory too. It used to pin settings,
    /// keymap and session and leave `QUICKTHORN_QUEUE_DIR` alone, so each call still
    /// wrote a probe file into the developer's real
    /// `~/.local/share/quickthorn/queue` and replayed their real journal (review
    /// finding 4).
    ///
    /// The three variables were also set and never put back, under no lock:
    /// in a test binary that is one process, so whichever test ran next
    /// inherited this one's paths. Both halves are fixed by taking the shared
    /// reentrant lock (callers already hold it — that is what reentrancy is
    /// for) and returning a guard that restores the previous values.
    fn isolated_shell(
        dir: &Path,
        settings_body: Option<&str>,
        keymap_body: Option<&str>,
    ) -> Result<ShellState, ShellError> {
        if let Some(body) = settings_body {
            std::fs::write(dir.join("settings.toml"), body).expect("seed settings.toml");
        }
        if let Some(body) = keymap_body {
            std::fs::write(dir.join("keymap.toml"), body).expect("seed keymap.toml");
        }

        let _guard = quickthorn_testkit::env::env_lock();
        let _pinned = crate::test_support::pin_stores_in(dir);

        let root = dir.join("root");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("a.txt"), b"a").expect("seed");
        ShellState::open(&root)
    }

    /// phase-7 task 6.3 (the structural fix): `ShellState::open`'s fresh
    /// (non-restored) branch must apply configured `[panel]` defaults to
    /// BOTH panes open at startup — this is the shell's own production
    /// entry point, so it is what a real desktop launch goes through.
    /// Before this fix, settings were resolved and attached only AFTER
    /// `Workspace::new` had already built the two initial tabs, so a user
    /// who set `show_hidden`/`sort_key` and restarted never saw it on the
    /// panes that exist at startup — only on tabs opened afterward.
    ///
    /// Goes through the bridge's own query surface (`Query::Workspace` /
    /// `Query::ListWindow`), same as `settings_round_trip_through_the_shell_state`
    /// above, rather than `with_workspace_mut` — `bridge::tests::
    /// the_bridge_is_the_only_module_that_reaches_the_command_path` enforces
    /// that only `bridge.rs` reaches core's command/query path directly.
    #[test]
    fn startup_applies_configured_panel_defaults_to_the_initial_panes() {
        use crate::keymap_file::KEYMAP_FILE_ENV;
        use crate::session_file::SESSION_FILE_ENV;
        use crate::settings_file::SETTINGS_FILE_ENV;

        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_file = dir.path().join("settings.toml");
        std::fs::write(
            &settings_file,
            "version = 1\n\n[panel]\nshow_hidden = true\nsort_key = \"size\"\n\
             sort_direction = \"desc\"\n",
        )
        .expect("seed settings.toml");
        std::env::set_var(SETTINGS_FILE_ENV, &settings_file);
        std::env::set_var(KEYMAP_FILE_ENV, dir.path().join("keymap.toml"));
        std::env::set_var(SESSION_FILE_ENV, dir.path().join("session.toml"));

        // Two visible files whose Size/Desc order differs from Name/Asc
        // (discriminating), plus one dotfile that only a show_hidden=true
        // listing includes.
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("a-small.txt"), b"a").expect("seed");
        std::fs::write(root.join("b-large.txt"), b"bbbbbbbbbb").expect("seed");
        std::fs::write(root.join(".secret"), b"hidden").expect("seed hidden");

        // Pins whatever this test did not set itself — the queue directory
        // above all, which otherwise resolves to the developer's real
        // ~/.local/share/quickthorn/queue and is written and replayed there
        // (review finding 4).
        let _pinned = crate::test_support::fill_unset_stores_in(dir.path());
        let state = ShellState::open(&root).expect("shell must open");

        let snapshot = crate::bridge::ask(&state, Query::Workspace).expect("workspace query");
        let (left_tab, right_tab) = match &snapshot {
            QueryResult::Workspace(ws) => {
                assert_eq!(
                    (ws.left.tabs[0].sort_key, ws.left.tabs[0].sort_direction),
                    (
                        Some(quickthorn_api::SortKey::Size),
                        Some(quickthorn_api::SortDirection::Desc)
                    ),
                    "left initial pane must honour the configured sort at startup"
                );
                assert_eq!(
                    (ws.right.tabs[0].sort_key, ws.right.tabs[0].sort_direction),
                    (
                        Some(quickthorn_api::SortKey::Size),
                        Some(quickthorn_api::SortDirection::Desc)
                    ),
                    "right initial pane must honour the configured sort at startup"
                );
                (ws.left.active_tab, ws.right.active_tab)
            }
            other => panic!("expected a workspace snapshot, got {other:?}"),
        };

        for (label, tab) in [("left", left_tab), ("right", right_tab)] {
            let window = match crate::bridge::ask(
                &state,
                Query::ListWindow {
                    tab,
                    offset: 0,
                    len: 10,
                },
            )
            .expect("list window query")
            {
                QueryResult::Window(window) => window,
                other => panic!("expected a list window, got {other:?}"),
            };
            assert_eq!(
                window.total, 3,
                "{label} initial pane must honour configured show_hidden at startup \
                 (2 visible + 1 dotfile), got {} rows",
                window.total
            );
        }
    }

    fn resolve_chord(state: &ShellState, chord: &str) -> quickthorn_api::ChordResolution {
        let result = crate::bridge::ask(
            state,
            Query::ResolveChord {
                sequence: vec![chord.to_owned()],
            },
        )
        .expect("chord resolution never fails");
        match result {
            QueryResult::ChordResolution(resolution) => resolution,
            other => panic!("expected a chord resolution, got {other:?}"),
        }
    }

    fn shipped_default_resolution(chord: &str) -> quickthorn_api::ChordResolution {
        let keymap = quickthorn_core::default_keymap().expect("shipped default must load");
        let mut resolver = keymap.resolver();
        let mut last = quickthorn_core::Resolution::Unbound;
        for part in chord.split(", ") {
            last = resolver.feed(part.parse().expect("chord parses"));
        }
        match last {
            quickthorn_core::Resolution::Command { id, args } => {
                quickthorn_api::ChordResolution::Command { id, args }
            }
            quickthorn_core::Resolution::Pending => quickthorn_api::ChordResolution::Pending,
            quickthorn_core::Resolution::Unbound => quickthorn_api::ChordResolution::Unbound,
        }
    }

    /// REJECT-1, at the desktop's own production entry point: the shell must
    /// compose its keymap from the settings store it resolved via
    /// `QUICKTHORN_SETTINGS_FILE`, not from the platform default path. The e2e
    /// harness always sets that variable, so before this every desktop e2e
    /// run keyed off the real machine's `~/.local/share/quickthorn/settings.toml`.
    #[test]
    fn shell_composes_its_keymap_from_the_env_resolved_settings_file() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let state = isolated_shell(
            dir.path(),
            Some("version = 1\n\n[keymap]\npreset = \"vanilla-tc\"\n"),
            None,
        )
        .expect("shell must open");

        assert!(
            state.keymap_error().is_none(),
            "a valid settings.toml must not report a keymap failure, got {:?}",
            state.keymap_error()
        );

        // Derived from shipped data, not quoted: `vanilla-tc` exists to
        // restore Ctrl+F to its Total Commander meaning, so the preset must
        // move that chord away from what the shipped default map binds it to.
        let shipped = shipped_default_resolution("Ctrl+F");
        let actual = resolve_chord(&state, "Ctrl+F");
        assert_ne!(
            actual, shipped,
            "the preset persisted in the QUICKTHORN_SETTINGS_FILE fixture must change what the shell \
             resolves Ctrl+F to; reading the platform default path instead is REJECT-1"
        );

        // And it must be exactly what core composes from that same store.
        let expected = quickthorn_core::default_keymap_with_user_overrides(KeymapSources {
            settings: Some(&quickthorn_core::SettingsStore::at(
                dir.path().join("settings.toml"),
            )),
            user: Some(&quickthorn_core::UserKeymapStore::at(
                dir.path().join("keymap.toml"),
            )),
        })
        .expect("core composes")
        .keymap;
        let mut resolver = expected.resolver();
        let expected = match resolver.feed("Ctrl+F".parse().expect("chord parses")) {
            quickthorn_core::Resolution::Command { id, args } => {
                quickthorn_api::ChordResolution::Command { id, args }
            }
            quickthorn_core::Resolution::Pending => quickthorn_api::ChordResolution::Pending,
            quickthorn_core::Resolution::Unbound => quickthorn_api::ChordResolution::Unbound,
        };
        assert_eq!(actual, expected);
    }

    /// REJECT-2: the review's own example — a user hand-edits
    /// `panel.sort_key` to a value that is not in the set. Before this fix
    /// that error propagated out of `ShellState::open` before
    /// `tauri::Builder` existed: no window, no banner, no recovery. The
    /// shell must open on the shipped default keys and say which file to fix.
    ///
    /// phase-7-ii-config-ui task 1.2 review fix: the reason must land on
    /// `settings_error`, not `keymap_error`. Composing the keymap re-reads
    /// this same `settings.toml` for its preset layer, and before the fix
    /// that read's failure was folded into `keymap_error` undifferentiated —
    /// so a broken settings.toml was reported under a "keymap" heading. This
    /// test asserted on `keymap_error()` before the fix; asserting there now
    /// would pass for the wrong reason (that field would be `None`).
    #[test]
    fn a_settings_file_a_user_broke_by_hand_still_opens_the_shell_on_default_keys() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let state = isolated_shell(
            dir.path(),
            Some("version = 1\n\n[panel]\nsort_key = \"owner\"\n"),
            None,
        )
        .expect("a bad settings.toml must not stop the shell from opening");

        let reason = state
            .settings_error()
            .expect("the failure must be surfaced on settings_error, not swallowed");
        assert!(
            reason.contains("settings.toml"),
            "the reason must name the file to fix, got: {reason}"
        );
        assert_eq!(
            state.keymap_error(),
            None,
            "a settings.toml parse failure is not a keymap failure"
        );
        assert_eq!(
            resolve_chord(&state, "Ctrl+F"),
            shipped_default_resolution("Ctrl+F"),
            "the shell must fall back to working shipped default keys"
        );
    }

    /// REJECT-2 for `keymap.toml`: the keymap-customization spec wants a
    /// malformed override file to fail LOUDLY — an actionable reason that
    /// names the offending chord — but loud must not mean unusable.
    #[test]
    fn a_malformed_keymap_file_still_opens_the_shell_and_names_the_bad_chord() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let state = isolated_shell(
            dir.path(),
            None,
            Some("[[binding]]\nchord = \"Ctrl+Bogus\"\ncommand = \"nav.parent\"\n"),
        )
        .expect("a malformed keymap.toml must not stop the shell from opening");

        let reason = state
            .keymap_error()
            .expect("the failure must be surfaced, not swallowed");
        assert!(
            reason.contains("Ctrl+Bogus") && reason.contains("keymap.toml"),
            "the reason must name the offending chord and the file, got: {reason}"
        );
        assert_eq!(
            resolve_chord(&state, "Ctrl+F"),
            shipped_default_resolution("Ctrl+F"),
            "the shell must fall back to working shipped default keys"
        );
    }

    /// phase-2b-ii-session-restore task 4.1: `QUICKTHORN_SESSION_FILE` attaches that
    /// store at open (same injection shape as settings).
    #[test]
    fn session_env_override_attaches_the_store_at_open() {
        use crate::session_file::SESSION_FILE_ENV;

        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write");
        let session_dir = tempfile::tempdir().expect("session dir");
        let session_file = session_dir.path().join("session.toml");
        let previous = std::env::var_os(SESSION_FILE_ENV);
        std::env::set_var(SESSION_FILE_ENV, &session_file);

        // Pins whatever this test did not set itself — the queue directory
        // above all, which otherwise resolves to the developer's real
        // ~/.local/share/quickthorn/queue and is written and replayed there
        // (review finding 4).
        let _pinned = crate::test_support::fill_unset_stores_in(dir.path());
        let state = ShellState::open(dir.path()).expect("workspace must open");
        assert!(
            state.session_error().is_none(),
            "resolve via env override must not surface a session_error"
        );
        let attached =
            state.with_workspace(|ws, _, _| ws.session_store().map(|s| s.path().to_path_buf()));
        assert_eq!(
            attached.as_deref(),
            Some(session_file.as_path()),
            "shell must attach the QUICKTHORN_SESSION_FILE store"
        );

        match previous {
            Some(value) => std::env::set_var(SESSION_FILE_ENV, value),
            None => std::env::remove_var(SESSION_FILE_ENV),
        }
    }

    /// Missing session.toml keeps both panes on the launch root (not VFS `/`).
    #[test]
    fn missing_session_file_opens_both_panes_on_launch_root() {
        use crate::session_file::SESSION_FILE_ENV;
        use quickthorn_vfs::VPath;

        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write");
        let session_dir = tempfile::tempdir().expect("session dir");
        let session_file = session_dir.path().join("session.toml");
        assert!(
            !session_file.exists(),
            "fixture must start without a store file"
        );
        let previous = std::env::var_os(SESSION_FILE_ENV);
        std::env::set_var(SESSION_FILE_ENV, &session_file);

        // Pins whatever this test did not set itself — the queue directory
        // above all, which otherwise resolves to the developer's real
        // ~/.local/share/quickthorn/queue and is written and replayed there
        // (review finding 4).
        let _pinned = crate::test_support::fill_unset_stores_in(dir.path());
        let state = ShellState::open(dir.path()).expect("workspace must open");
        let root = VPath::from_os_path(
            &std::fs::canonicalize(dir.path()).expect("canonicalize launch root"),
        )
        .expect("launch root vpath");
        let root_display = root.display();

        let (left, right) = state.with_workspace(|ws, _, _| {
            (
                ws.column(quickthorn_core::PaneSide::Left)
                    .active()
                    .file()
                    .expect("left pane is a file route")
                    .path()
                    .display(),
                ws.column(quickthorn_core::PaneSide::Right)
                    .active()
                    .file()
                    .expect("right pane is a file route")
                    .path()
                    .display(),
            )
        });
        assert_eq!(left, root_display, "left pane must open on launch root");
        assert_eq!(right, root_display, "right pane must open on launch root");

        match previous {
            Some(value) => std::env::set_var(SESSION_FILE_ENV, value),
            None => std::env::remove_var(SESSION_FILE_ENV),
        }
    }

    /// Existing session.toml restores distinct left/right paths through ShellState::open.
    #[test]
    fn existing_session_file_restores_pane_paths_at_open() {
        use crate::session_file::SESSION_FILE_ENV;
        use quickthorn_core::{PaneSession, Session, SessionStore, TabSession};
        use quickthorn_vfs::VPath;

        let _guard = quickthorn_testkit::env::env_lock();
        let fixture = tempfile::tempdir().expect("fixture");
        let left_dir = fixture.path().join("left-pane");
        let right_dir = fixture.path().join("right-pane");
        std::fs::create_dir(&left_dir).expect("left dir");
        std::fs::create_dir(&right_dir).expect("right dir");
        std::fs::write(left_dir.join("l.txt"), b"l").expect("seed left");
        std::fs::write(right_dir.join("r.txt"), b"r").expect("seed right");

        let left_vp = VPath::from_os_path(&std::fs::canonicalize(&left_dir).expect("canon left"))
            .expect("left vpath")
            .display();
        let right_vp =
            VPath::from_os_path(&std::fs::canonicalize(&right_dir).expect("canon right"))
                .expect("right vpath")
                .display();

        let session_dir = tempfile::tempdir().expect("session dir");
        let session_file = session_dir.path().join("session.toml");
        let store = SessionStore::at(&session_file);
        store
            .save(&Session {
                active_side: quickthorn_core::PaneSide::Right,
                quick_view_enabled: false,
                left: PaneSession {
                    active_tab: 0,
                    tabs: vec![TabSession {
                        route: quickthorn_api::PaneRoute::file(left_vp.clone()),
                        ..TabSession::default()
                    }],
                },
                right: PaneSession {
                    active_tab: 0,
                    tabs: vec![TabSession {
                        route: quickthorn_api::PaneRoute::file(right_vp.clone()),
                        ..TabSession::default()
                    }],
                },
            })
            .expect("seed session.toml");

        let previous = std::env::var_os(SESSION_FILE_ENV);
        std::env::set_var(SESSION_FILE_ENV, &session_file);

        // Launch root is the fixture parent — restore must ignore it for reachable tabs.
        // Pins whatever this test did not set itself — the queue directory
        // above all, which otherwise resolves to the developer's real
        // ~/.local/share/quickthorn/queue and is written and replayed there
        // (review finding 4).
        let _pinned = crate::test_support::fill_unset_stores_in(session_dir.path());
        let state = ShellState::open(fixture.path()).expect("workspace must open");
        let (left, right, active) = state.with_workspace(|ws, _, _| {
            (
                ws.column(quickthorn_core::PaneSide::Left)
                    .active()
                    .file()
                    .expect("left pane is a file route")
                    .path()
                    .display(),
                ws.column(quickthorn_core::PaneSide::Right)
                    .active()
                    .file()
                    .expect("right pane is a file route")
                    .path()
                    .display(),
                ws.active_side(),
            )
        });
        assert_eq!(left, left_vp, "left pane must restore from session.toml");
        assert_eq!(right, right_vp, "right pane must restore from session.toml");
        assert_eq!(
            active,
            quickthorn_core::PaneSide::Right,
            "active_side must restore from session.toml"
        );

        match previous {
            Some(value) => std::env::set_var(SESSION_FILE_ENV, value),
            None => std::env::remove_var(SESSION_FILE_ENV),
        }
    }

    /// phase-7-ii-config-ui task 1.1: the shell must attach the
    /// already-resolved `UserKeymapStore` to the workspace it builds — not
    /// merely use it for keymap composition — or `RebindKey` answers core's
    /// typed "no user keymap store configured" refusal (`user_keymap_store`
    /// in `quickthorn-core`'s `dispatch.rs`) no matter what the user asks for, and
    /// the Config UI's keymap editor cannot function.
    ///
    /// Driven through `crate::bridge::dispatch`/`ask` (not `with_workspace_mut`
    /// directly): `bridge::tests::the_bridge_is_the_only_module_that_reaches_
    /// the_command_path` forbids any other module from reaching the command
    /// path directly.
    ///
    /// Covers both requirement scenarios in one fixture: the rebind reaches
    /// the file the shell resolved (an override path, honouring
    /// `QUICKTHORN_KEYMAP_FILE` rather than the platform default — `isolated_shell`
    /// sets that env var), and the chord resolves to the new command
    /// afterwards (proven by reopening a second shell against the same
    /// resolved file, standing in for a restart, the same technique
    /// `an_unbind_mask_survives_a_reload_through_a_fresh_store_handle` in
    /// `quickthorn-core`'s `dispatch.rs` uses at the core level).
    #[test]
    fn rebind_dispatched_through_the_shell_reaches_the_resolved_keymap_file() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let state = isolated_shell(dir.path(), None, None).expect("shell must open");

        let keymap_file = dir.path().join("keymap.toml");
        assert!(
            !keymap_file.exists(),
            "fixture must start without a keymap override file"
        );

        // Discriminating fixture (not "returned Ok"): the shipped default
        // resolution and the post-rebind resolution must genuinely differ, so
        // an implementation that dropped the write on the floor but still
        // answered `Ok` would be caught. Chord/candidate mirrors
        // `quickthorn-core`'s own `an_unused_chord` fixture — a chord the shipped
        // default genuinely leaves unbound.
        let chord = "Ctrl+Alt+Shift+F12";
        let shipped = shipped_default_resolution(chord);
        assert_eq!(
            shipped,
            quickthorn_api::ChordResolution::Unbound,
            "fixture sanity: the candidate chord must be genuinely unused in the shipped default"
        );

        crate::bridge::dispatch(
            &state,
            quickthorn_api::Command::RebindKey {
                args: None,
                chord: chord.to_owned(),
                command: "nav.parent".to_owned(),
            },
        )
        .expect(
            "rebind through the shell must reach an attached store rather than refuse with \
             the typed \"no user keymap store configured\" error",
        );

        // The path override is honoured: the write landed at the file the
        // shell actually resolved (via QUICKTHORN_KEYMAP_FILE), not merely
        // somewhere.
        let body = std::fs::read_to_string(&keymap_file).expect(
            "keymap.toml at the resolved (env-overridden) path must be written by the rebind",
        );
        assert!(
            body.contains("Ctrl+Alt+Shift+F12") && body.contains("nav.parent"),
            "keymap.toml must carry the new binding, got: {body}"
        );

        // The chord resolves to the new command afterwards: reopen a shell
        // against the same resolved file (standing in for a restart) and
        // confirm composition picks up the persisted override.
        let reopened = isolated_shell(dir.path(), None, None).expect("shell must reopen");
        assert_eq!(
            reopened.keymap_error(),
            None,
            "a well-formed override written by a rebind must not itself report a keymap_error"
        );
        assert_eq!(
            resolve_chord(&reopened, chord),
            quickthorn_api::ChordResolution::Command {
                id: "nav.parent".to_owned(),
                args: serde_json::Value::Null,
            },
            "the persisted rebind must resolve to the new command on a fresh open"
        );
    }

    /// F49 (reviewer finding, phase-7-ii-config-ui): the load-bearing test
    /// for this fix. Before it, `Inner::keymap` was composed once in
    /// `ShellState::open` and never recomposed, so a rebind took effect
    /// only after a restart — the config UI's keymap editor needs the
    /// SAME running shell to resolve the new chord immediately.
    ///
    /// Deliberately does NOT open a second `ShellState` (the previous
    /// rebind test's technique, which only proves persistence across a
    /// restart — a different property). Everything here happens against
    /// one `state`.
    #[test]
    fn rebind_takes_effect_immediately_in_the_same_shell_state() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let state = isolated_shell(dir.path(), None, None).expect("shell must open");

        // Discriminating fixture: a chord the shipped default genuinely
        // leaves unbound, so a no-op recompose (or none at all) is caught.
        let chord = "Ctrl+Alt+Shift+F11";
        assert_eq!(
            shipped_default_resolution(chord),
            quickthorn_api::ChordResolution::Unbound,
            "fixture sanity: candidate chord must be genuinely unused in the shipped default"
        );
        assert_eq!(
            resolve_chord(&state, chord),
            quickthorn_api::ChordResolution::Unbound,
            "fixture sanity: the chord must be unbound in THIS shell before the rebind"
        );

        crate::bridge::dispatch(
            &state,
            quickthorn_api::Command::RebindKey {
                args: None,
                chord: chord.to_owned(),
                command: "nav.parent".to_owned(),
            },
        )
        .expect("rebind must succeed");

        assert_eq!(
            resolve_chord(&state, chord),
            quickthorn_api::ChordResolution::Command {
                id: "nav.parent".to_owned(),
                args: serde_json::Value::Null,
            },
            "the rebind must resolve to the new command in THIS shell, with no second \
             ShellState opened — a restart must not be required"
        );
    }

    /// The Config UI's keymap editor (phase-7-ii-config-ui tasks 5.1/5.4)
    /// reads bindings from `Query::Commands`, not `Query::ResolveChord` — a
    /// recompose that only affected the resolver and left this snapshot
    /// stale would show the editor a list that still looks unbound.
    #[test]
    fn rebind_updates_the_commands_query_bindings_in_the_same_shell() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let state = isolated_shell(dir.path(), None, None).expect("shell must open");

        let chord = "Ctrl+Alt+Shift+F10";
        assert_eq!(
            shipped_default_resolution(chord),
            quickthorn_api::ChordResolution::Unbound,
            "fixture sanity: candidate chord must be genuinely unused in the shipped default"
        );

        let before = match crate::bridge::ask(&state, Query::Commands { query: None })
            .expect("commands query")
        {
            QueryResult::Commands(commands) => commands,
            other => panic!("expected QueryResult::Commands, got {other:?}"),
        };
        let nav_parent_before = before
            .iter()
            .find(|c| c.id == "nav.parent")
            .expect("nav.parent must be present");
        assert!(
            !nav_parent_before.bindings.iter().any(|b| b == chord),
            "fixture sanity: the chord must not already be one of nav.parent's bindings, got \
             {:?}",
            nav_parent_before.bindings
        );

        crate::bridge::dispatch(
            &state,
            quickthorn_api::Command::RebindKey {
                args: None,
                chord: chord.to_owned(),
                command: "nav.parent".to_owned(),
            },
        )
        .expect("rebind must succeed");

        let after = match crate::bridge::ask(&state, Query::Commands { query: None })
            .expect("commands query")
        {
            QueryResult::Commands(commands) => commands,
            other => panic!("expected QueryResult::Commands, got {other:?}"),
        };
        let nav_parent_after = after
            .iter()
            .find(|c| c.id == "nav.parent")
            .expect("nav.parent must be present");
        assert!(
            nav_parent_after.bindings.iter().any(|b| b == chord),
            "Query::Commands must reflect the new binding in the same shell, got {:?}",
            nav_parent_after.bindings
        );
    }

    /// A reset must also take effect immediately, not merely a rebind — the
    /// keymap editor's "reset to default" action needs the same liveness.
    #[test]
    fn resetting_a_rebound_chord_reverts_it_in_the_same_shell_state() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let state = isolated_shell(dir.path(), None, None).expect("shell must open");

        let chord = "Ctrl+Alt+Shift+F9";
        assert_eq!(
            shipped_default_resolution(chord),
            quickthorn_api::ChordResolution::Unbound,
            "fixture sanity: candidate chord must be genuinely unused in the shipped default"
        );

        crate::bridge::dispatch(
            &state,
            quickthorn_api::Command::RebindKey {
                args: None,
                chord: chord.to_owned(),
                command: "nav.parent".to_owned(),
            },
        )
        .expect("rebind must succeed");
        assert_eq!(
            resolve_chord(&state, chord),
            quickthorn_api::ChordResolution::Command {
                id: "nav.parent".to_owned(),
                args: serde_json::Value::Null,
            },
            "fixture sanity: the rebind must have taken effect before the reset"
        );

        crate::bridge::dispatch(
            &state,
            quickthorn_api::Command::ResetKeymap {
                chord: Some(chord.to_owned()),
            },
        )
        .expect("reset must succeed");

        assert_eq!(
            resolve_chord(&state, chord),
            quickthorn_api::ChordResolution::Unbound,
            "the reset must revert the chord in THIS shell, with no restart required"
        );
    }

    /// phase-7-ii-config-ui task 1.2: a malformed settings file must be
    /// explained to the frontend via the shell's bridge-local diagnostics
    /// surface — naming the file, on `ConfigDiagnostics::settings_error` —
    /// while the shell still opens on defaults.
    ///
    /// Group review REJECT: an earlier version of this test asserted the
    /// reason on `ConfigDiagnostics::keymap_error` instead, because that was
    /// where today's (buggy) code actually put it — composing the keymap
    /// re-reads this same `settings.toml` for its preset layer, and that
    /// read's failure was folded into `keymap_error` undifferentiated. A
    /// frontend rendering "Keymap: {keymapError}" would then show a
    /// settings.toml error under a keymap heading. `ShellState::open` now
    /// partitions `composed.errors` by `KeymapConfigError::layer` so this
    /// lands on `settings_error`, matching the spec's "A malformed settings
    /// file is explained in the window" scenario, which names the field by
    /// what it's about, not by which code path happened to produce it.
    #[test]
    fn config_diagnostics_names_a_malformed_settings_file_while_the_shell_still_opens() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let state = isolated_shell(
            dir.path(),
            Some("version = 1\n\n[panel]\nsort_key = \"owner\"\n"),
            None,
        )
        .expect("a bad settings.toml must not stop the shell from opening");

        let diagnostics = crate::bridge::ConfigDiagnostics::from_shell(&state);
        let reason = diagnostics.settings_error.as_deref().expect(
            "the malformed-settings reason must be surfaced on settings_error, not swallowed",
        );
        assert!(
            reason.contains("settings.toml"),
            "the reason must name the file to fix, got: {reason}"
        );

        // The same underlying settings.toml parse failure must not ALSO be
        // reported as a keymap failure — a frontend rendering "Keymap:
        // {keymapError}" must not show a settings.toml error under the
        // keymap heading.
        assert_eq!(
            diagnostics.keymap_error, None,
            "a settings.toml parse failure is not a keymap failure"
        );
        assert_eq!(diagnostics.session_error, None);
        assert_eq!(diagnostics.hotlist_error, None);
        // queue_error is environment-dependent (platform queue dir), so it is
        // deliberately not asserted here.
    }

    /// phase-7-ii-config-ui task 1.2, M1: the spec's own "A healthy start
    /// reports no reason" scenario had no test — the test above only proves
    /// the malformed case, and its own (pre-fix) comment claimed to cover
    /// this by asserting `settings_error`/`session_error` stayed `None`
    /// alongside a *different* field carrying the failure; that is not the
    /// same claim as "every store loaded cleanly". This fixture has no
    /// malformed store at all.
    #[test]
    fn config_diagnostics_reports_no_reason_on_a_healthy_start() {
        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let state = isolated_shell(dir.path(), None, None).expect("a healthy fixture must open");

        let diagnostics = crate::bridge::ConfigDiagnostics::from_shell(&state);
        assert_eq!(diagnostics.settings_error, None);
        assert_eq!(diagnostics.session_error, None);
        assert_eq!(diagnostics.keymap_error, None);
        assert_eq!(diagnostics.hotlist_error, None);
        // queue_error is environment-dependent (platform queue dir), so it is
        // deliberately not asserted here, matching the malformed-settings
        // test above.
    }

    /// phase-7-ii-config-ui task 1.2 review fix: a corrupt/unsupported-version
    /// `session.toml` soft-fails via `Workspace::session_load_error`, which
    /// nothing in `apps/quickthorn-desktop` read before this fix.
    ///
    /// Verified against the code: `ShellState::session_error` (the field)
    /// only ever carried a *path-resolution* failure — see
    /// `session_file::resolve_session_store`'s doc comment and the
    /// `Err(reason)` arm of the match in `ShellState::open` that sets it. A
    /// session.toml that resolves fine but fails to *load* (this fixture,
    /// which sets `resolve_session_store` up to succeed by pointing
    /// `QUICKTHORN_SESSION_FILE` at a file that exists) went through the `Ok(store)`
    /// arm instead, where only `session_load_error` (a separate field) was
    /// populated — and nothing forwarded it. `ShellState::session_error()`
    /// (the accessor) now forwards whichever of the two is set.
    #[test]
    fn a_session_file_with_an_unsupported_version_is_explained_through_session_error() {
        use crate::session_file::SESSION_FILE_ENV;

        let _guard = quickthorn_testkit::env::env_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write");
        let session_dir = tempfile::tempdir().expect("session dir");
        let session_file = session_dir.path().join("session.toml");
        // Unsupported version (not merely unparseable): a discriminating,
        // deterministic failure with a predictable message, mirroring
        // quickthorn-core's own `unknown_version_fails_stating_supported_version`
        // fixture for `SessionStore::load`.
        std::fs::write(
            &session_file,
            "version = 99\nactive_side = \"left\"\n[left]\nactive_tab = 0\n\
             [[left.tabs]]\npath = \"/\"\n[right]\nactive_tab = 0\n[[right.tabs]]\npath = \"/\"\n",
        )
        .expect("seed a session.toml with an unsupported version");
        let previous = std::env::var_os(SESSION_FILE_ENV);
        std::env::set_var(SESSION_FILE_ENV, &session_file);

        // Pins whatever this test did not set itself — the queue directory
        // above all, which otherwise resolves to the developer's real
        // ~/.local/share/quickthorn/queue and is written and replayed there
        // (review finding 4).
        let _pinned = crate::test_support::fill_unset_stores_in(dir.path());
        let state = ShellState::open(dir.path())
            .expect("an unsupported-version session.toml must not stop the shell from opening");

        let reason = state
            .session_error()
            .expect("the corrupt-session reason must be surfaced, not swallowed")
            .to_owned();
        assert!(
            reason.contains("unsupported version 99"),
            "the reason must name the problem, got: {reason}"
        );

        let diagnostics = crate::bridge::ConfigDiagnostics::from_shell(&state);
        assert_eq!(
            diagnostics.session_error.as_deref(),
            Some(reason.as_str()),
            "the bridge must forward the same session reason verbatim"
        );

        match previous {
            Some(value) => std::env::set_var(SESSION_FILE_ENV, value),
            None => std::env::remove_var(SESSION_FILE_ENV),
        }
    }
}
