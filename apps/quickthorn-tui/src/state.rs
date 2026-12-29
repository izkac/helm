//! The TUI shell's single piece of state: one [`Workspace`], registry, and keymap.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use quickthorn_core::{
    build_registry, default_keymap_from_attached_stores_with_variant, Clock, EventSubscription,
    Keymap, KeymapSources, Registry, SystemClock, Workspace,
};
use quickthorn_vfs::{MountTable, VPath};

use crate::connections_file::resolve_connections_store;
use crate::error::ShellError;
use crate::hotlist_file::resolve_hotlist_store;
use crate::keymap_file::resolve_keymap_store;
use crate::queue_dir::prepare_queue_dir;
use crate::saved_searches_file::resolve_saved_searches_store;
use crate::settings_file::resolve_settings_store;

/// Everything the TUI owns, behind one lock.
pub struct ShellState {
    inner: Mutex<Inner>,
    queue_dir: Option<PathBuf>,
    queue_error: Option<String>,
    /// Actionable reason a configured keymap layer could not be loaded.
    ///
    /// Non-fatal, same as the queue: the TUI still starts, on the shipped
    /// default bindings. Making it fatal instead — which is what
    /// propagating the composition error did — meant a typo in one of
    /// `settings.toml`'s enumerated fields stopped the TUI from starting at
    /// all, with no way to fix it from inside the app.
    keymap_error: Option<String>,
    /// Actionable reason the settings store could not be resolved (platform
    /// data dir unavailable). Non-fatal: `[safety]`/`[panel]`/`[keymap]`
    /// read as their own defaults until it is fixed. `None` when a
    /// settings store IS attached — it may still fail to *load* later
    /// (corrupt TOML), which soft-fails elsewhere (`Query::Settings`,
    /// [`Self::keymap_error`]), not here.
    settings_error: Option<String>,
    connections_error: Option<String>,
    /// Typed reason the durable hotlist store could not be resolved or
    /// loaded. Non-fatal: panes remain available and the broken store stays
    /// detached so a later add cannot claim persistence.
    hotlist_error: Option<quickthorn_core::CoreError>,
    suggestions_error: Option<crate::suggestions_file::SuggestionsStartupDiagnostic>,
    known_hosts_path: Option<PathBuf>,
    fake_credentials: Option<Arc<quickthorn_platform::credentials::FakeCredentialStore>>,
}

struct Inner {
    workspace: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
}

impl ShellState {
    /// Open a workspace with both panes rooted at `root`.
    ///
    /// Resolves and prepares the durable queue directory, then opens and attaches
    /// one operation engine. Failure there does **not** abort startup.
    pub fn open(root: &Path) -> Result<Self, ShellError> {
        Self::open_with_connections_resolution(root, resolve_connections_store())
    }

    #[allow(dead_code)]
    pub(crate) fn open_with_connections_resolution(
        root: &Path,
        resolved_connections: Result<quickthorn_core::ConnectionStore, String>,
    ) -> Result<Self, ShellError> {
        Self::open_with_clock(root, resolved_connections, Arc::new(SystemClock))
    }

    pub(crate) fn open_with_clock(
        root: &Path,
        resolved_connections: Result<quickthorn_core::ConnectionStore, String>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ShellError> {
        let canonical = std::fs::canonicalize(root)
            .map_err(|err| ShellError::Startup(format!("{}: {err}", root.display())))?;
        let vpath = VPath::from_os_path(&canonical)
            .map_err(|err| ShellError::Startup(format!("{}: {err}", canonical.display())))?;

        // Resolved BEFORE the workspace opens and threaded into
        // construction — not attached only afterward via
        // `set_settings_store` — so the two initial tabs see configured
        // `[panel]` defaults the same way `quickthorn-desktop`'s `ShellState::open`
        // and `quickthorn-cli`'s `open_workspace_pair_with_drives` do (phase-7
        // task 6.3). `QUICKTHORN_SETTINGS_FILE` / the platform data dir default,
        // the same override `quickthorn-desktop` uses (`settings_file::resolve_settings_store`).
        // Resolution failure is non-fatal — `Self::settings_error` carries
        // the reason, the workspace opens with no store at all, and
        // `[safety]`/`[panel]`/`[keymap]` all read as their own defaults
        // until it is fixed (phase-7 group-7 review, finding I-1: this used
        // to never happen at all, so a user's `confirm_permanent_delete =
        // false` was silently ignored and there was no way to confirm a
        // permanent delete from inside the TUI).
        let resolved_settings = resolve_settings_store();
        let settings_store = resolved_settings.as_ref().ok().cloned();
        let settings_error = resolved_settings.err();
        let resolved_keymap = resolve_keymap_store();
        let keymap_store = resolved_keymap.as_ref().ok().cloned();
        let keymap_resolution_error = resolved_keymap.err();

        let mut workspace = Workspace::new_with_clock_drives_and_settings(
            MountTable::platform_local(),
            vpath.clone(),
            vpath,
            clock,
            quickthorn_platform::drives::DriveCache::native(),
            settings_store.clone(),
        )
        .map_err(|err| ShellError::Startup(err.to_string()))?;

        workspace.set_name_index(quickthorn_platform::name_index::NativeNameIndex::shared());
        if let Some(store) = keymap_store.as_ref() {
            workspace.set_user_keymap_store(store.clone());
        }
        workspace.set_keymap_variant(quickthorn_core::KeymapVariant::Terminal);

        let connections_error = match resolved_connections {
            Ok(store) => {
                workspace.set_connection_store(store);
                None
            }
            Err(reason) => Some(reason),
        };

        let hotlist_error = match resolve_hotlist_store() {
            Ok(store) => workspace.attach_hotlist_store(store).err(),
            Err(error) => Some(error.into()),
        };
        // Initial epoch loading happens before this locally owned workspace
        // is installed behind the frontend's shared state.
        if let Some(health) = workspace.favorite_health_flush_handle() {
            let _ = health.flush(std::time::Duration::from_secs(3));
            workspace.poll_favorite_health();
        }
        let suggestions_error = crate::suggestions_file::attach_suggestions_store(
            &mut workspace,
            settings_store.clone(),
        );
        // Attaching reads nothing: a malformed or newer saved-searches file
        // is reported by the operation that uses it. Without a resolvable
        // data dir no store is attached and every saved-search operation is
        // refused (typed `SavedSearchIo`), never kept in memory only.
        if let Ok(store) = resolve_saved_searches_store() {
            workspace.attach_saved_search_store(store);
        }

        let known_hosts_path = std::env::var_os("QUICKTHORN_SFTP_KNOWN_HOSTS")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        workspace.set_folder_connection_options(quickthorn_core::AutoReconnectOptions {
            known_hosts_path: known_hosts_path.clone(),
            ..Default::default()
        });

        let fake_credentials_enabled = matches!(
            std::env::var("QUICKTHORN_FAKE_CREDENTIALS").ok().as_deref(),
            Some("1" | "true")
        );
        let fake_credentials = fake_credentials_enabled
            .then(|| Arc::new(quickthorn_platform::credentials::FakeCredentialStore::new()));
        if let Some(store) = fake_credentials.as_ref() {
            workspace.set_credential_store(
                Arc::clone(store) as Arc<dyn quickthorn_platform::credentials::CredentialStore>
            );
        }

        let (queue_dir, queue_error) = match prepare_queue_dir() {
            Ok(dir) => match attach_queue_engine(&mut workspace, &dir) {
                Ok(()) => (Some(dir), None),
                Err(reason) => (Some(dir), Some(reason)),
            },
            Err(reason) => (None, Some(reason)),
        };

        // Compose from the same resolved settings and user stores attached
        // above. A failed resolution contributes no layer; it never starts
        // another ambient resolution behind the workspace's back.
        let composed = default_keymap_from_attached_stores_with_variant(
            KeymapSources {
                settings: settings_store.as_ref(),
                user: keymap_store.as_ref(),
            },
            workspace.keymap_variant(),
        )
        .map_err(|err| ShellError::Startup(err.to_string()))?;
        let keymap_error = if composed.errors.is_empty() {
            keymap_resolution_error
        } else {
            let joined = composed
                .errors
                .iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            eprintln!("quickthorn-tui: keymap: {joined}");
            Some(joined)
        };

        let registry = build_registry().map_err(|err| ShellError::Startup(err.to_string()))?;
        let suggestions_error = suggestions_error.or_else(|| {
            match quickthorn_core::handle_query(
                Some(&mut workspace),
                &registry,
                &composed.keymap,
                quickthorn_api::Query::FolderSuggestions { offset: 0, len: 0 },
            ) {
                Ok(quickthorn_api::QueryResult::FolderSuggestions(window)) => {
                    crate::suggestions_file::status_diagnostic(window.status)
                }
                _ => None,
            }
        });
        Ok(Self {
            inner: Mutex::new(Inner {
                workspace,
                registry,
                keymap: composed.keymap,
            }),
            queue_dir,
            queue_error,
            keymap_error,
            settings_error,
            connections_error,
            hotlist_error,
            suggestions_error,
            known_hosts_path,
            fake_credentials,
        })
    }

    /// Actionable settings-resolution failure from open, if any — the
    /// platform data dir could not be resolved. `QUICKTHORN_SETTINGS_FILE` naming
    /// an unusable path is NOT a failure here: any path string is accepted
    /// at resolve time, only a later `load()` call can fail, and that
    /// soft-fails elsewhere (`Query::Settings`, [`Self::keymap_error`]).
    /// `None` also on the common "no file yet" case — a missing
    /// `settings.toml` is not an error, just [`quickthorn_core::Settings::default`].
    pub fn settings_error(&self) -> Option<&str> {
        self.settings_error.as_deref()
    }

    pub fn queue_dir(&self) -> Option<&Path> {
        self.queue_dir.as_deref()
    }

    pub fn queue_error(&self) -> Option<&str> {
        self.queue_error.as_deref()
    }

    /// Actionable reason a configured keymap layer was skipped at open, if
    /// any — the shipped default bindings are in force and this names the
    /// file to fix.
    pub fn keymap_error(&self) -> Option<&str> {
        self.keymap_error.as_deref()
    }

    pub fn connections_error(&self) -> Option<&str> {
        self.connections_error.as_deref()
    }

    /// Typed startup failure from resolving or loading the durable hotlist.
    /// `None` means the store is attached, including when its file is absent
    /// and therefore represents an empty hotlist.
    pub fn hotlist_error(&self) -> Option<&quickthorn_core::CoreError> {
        self.hotlist_error.as_ref()
    }

    pub fn suggestions_error(
        &self,
    ) -> Option<&crate::suggestions_file::SuggestionsStartupDiagnostic> {
        self.suggestions_error.as_ref()
    }

    pub fn known_hosts_path(&self) -> Option<&Path> {
        self.known_hosts_path.as_deref()
    }

    #[allow(dead_code)]
    pub(crate) fn fake_credentials(
        &self,
    ) -> Option<&quickthorn_platform::credentials::FakeCredentialStore> {
        self.fake_credentials.as_deref()
    }

    pub fn writes_available(&self) -> bool {
        self.with_workspace(|ws, _, _| ws.engine().is_some())
    }

    pub(crate) fn with_pick_paths<T>(
        &self,
        capture: u64,
        paths: &[(String, Option<Box<quickthorn_api::DynamicResolutionRef>>)],
        action: impl FnOnce(
            &mut Workspace,
            &Registry<Workspace>,
            &Keymap,
        ) -> Result<T, quickthorn_api::ApiError>,
    ) -> Result<T, quickthorn_api::ApiError> {
        let prepared = self.with_workspace(|ws, _, _| {
            ws.prepare_transfer_picks(capture, paths)
                .map_err(quickthorn_api::ApiError::from)
        })?;
        let outcome = prepared.map(|p| p.perform());
        self.with_workspace(|ws, reg, km| {
            ws.finish_pick(outcome, |ws| action(ws, reg, km))
                .map_err(quickthorn_api::ApiError::from)?
        })
    }
    /// Dispatch typed mutations and refresh the live terminal map after a
    /// successful rebind, mask, reset, or persisted preset change.
    pub fn dispatch_command(
        &self,
        command: quickthorn_api::Command,
    ) -> Result<Option<quickthorn_api::QueryResult>, quickthorn_api::ApiError> {
        if let quickthorn_api::Command::Execute {
            id,
            args,
            binding_chord,
        } = &command
        {
            if id == "hotlist.relocate" {
                quickthorn_core::normalize_binding_chord(binding_chord.as_deref())
                    .map_err(quickthorn_api::ApiError::from)?;
                let prepared = self.with_workspace(|ws, registry, _| {
                    ws.prepare_favorite_relocation_command(registry, id, args)
                        .map_err(quickthorn_api::ApiError::from)
                })?;
                if let Some(prepared) = prepared {
                    let outcome = prepared.perform();
                    return self.with_workspace(|ws, _, _| {
                        ws.finish_favorite_relocation(outcome)
                            .map(|r| {
                                Some(quickthorn_api::QueryResult::FavoriteRelocation(Box::new(r)))
                            })
                            .map_err(quickthorn_api::ApiError::from)
                    });
                }
            }
        }
        if let Some(args) = quickthorn_core::project_folder_open_args(&command) {
            return self.dispatch_project_folder_open(command, args);
        }
        if let quickthorn_api::Command::Execute {
            id,
            args,
            binding_chord,
        } = &command
        {
            if matches!(id.as_str(), "hotlist.import.apply" | "hotlist.export") {
                quickthorn_core::normalize_binding_chord(binding_chord.as_deref())
                    .map_err(quickthorn_api::ApiError::from)?;
                let prepared = self.with_workspace(|ws, registry, _| {
                    ws.prepare_favorites_interchange_command(registry, id, args)
                        .map_err(quickthorn_api::ApiError::from)
                })?;
                if let Some(write) = prepared {
                    let outcome = write.perform();
                    return self.with_workspace(|ws, _, _| {
                        ws.finish_favorites_interchange_write(outcome)
                            .map(Some)
                            .map_err(quickthorn_api::ApiError::from)
                    });
                }
            }
        }
        if let quickthorn_api::Command::ConfirmTransfer {
            options,
            alias_expectation,
            capture,
            destination,
            interpretation,
        } = command
        {
            let prepared = self.with_pick_paths(
                capture,
                &[(
                    destination.clone(),
                    alias_expectation
                        .as_ref()
                        .and_then(|e| e.dynamic_resolution.clone()),
                )],
                |ws, _, _| {
                    ws.prepare_transfer_confirmation_with_options(
                        capture,
                        destination.clone(),
                        alias_expectation,
                        &options,
                    )
                    .map_err(quickthorn_api::ApiError::from)
                },
            )?;
            let outcome = prepared.perform();
            return self.with_pick_paths(
                outcome.capture(),
                &[(
                    outcome.destination_text().to_owned(),
                    outcome.dynamic_resolution(),
                )],
                |ws, _, _| {
                    ws.finish_transfer_confirmation(outcome, interpretation)
                        .map(|result| {
                            Some(quickthorn_api::QueryResult::TransferConfirmation(result))
                        })
                        .map_err(quickthorn_api::ApiError::from)
                },
            );
        }
        let refresh = matches!(
            &command,
            quickthorn_api::Command::RebindKey { .. }
                | quickthorn_api::Command::UnbindKey { .. }
                | quickthorn_api::Command::ResetKeymap { .. }
                | quickthorn_api::Command::UpdateSettings {
                    preset: Some(_),
                    ..
                }
        );
        let settings = self.with_workspace(|ws, _, _| {
            ws.prepare_favorite_health_settings(&command)
                .map_err(quickthorn_api::ApiError::from)
        })?;
        let (result, pending) = if let Some(settings) = settings {
            let outcome = settings.perform();
            (
                self.with_workspace(|ws, _, _| {
                    ws.finish_favorite_health_settings(outcome)
                        .map_err(quickthorn_api::ApiError::from)
                }),
                None,
            )
        } else {
            let prepared = self.with_workspace(|ws, _, _| {
                ws.prepare_pick_command(&command)
                    .map_err(quickthorn_api::ApiError::from)
            })?;
            let outcome = prepared.map(|p| p.perform());
            let (result, pending) = self.with_workspace_mut_keymap(|ws, registry, keymap| {
                let result = ws
                    .finish_pick(outcome, |ws| {
                        quickthorn_core::handle_command_with_keymap(ws, registry, keymap, command)
                    })
                    .map_err(quickthorn_api::ApiError::from)
                    .and_then(|result| result);
                (result, ws.take_pending_executable_launch())
            });
            (result, pending)
        };
        let result = quickthorn_core::merge_pending_executable_launch(result, pending);
        if result.is_ok() && refresh {
            let mut inner = lock(&self.inner);
            let composed = default_keymap_from_attached_stores_with_variant(
                KeymapSources {
                    settings: inner.workspace.settings_store(),
                    user: inner.workspace.user_keymap_store(),
                },
                inner.workspace.keymap_variant(),
            )
            .map_err(quickthorn_api::ApiError::from)?;
            for error in &composed.errors {
                eprintln!("quickthorn-tui: keymap: {error}");
            }
            inner.keymap = composed.keymap;
        }
        result
    }

    fn dispatch_project_folder_open(
        &self,
        command: quickthorn_api::Command,
        args: quickthorn_api::FolderOpenArgs,
    ) -> Result<Option<quickthorn_api::QueryResult>, quickthorn_api::ApiError> {
        let (id, raw) = match &command {
            quickthorn_api::Command::Execute { id, args, .. } => (id.clone(), args.clone()),
            _ => {
                return Err(quickthorn_api::ApiError::from(
                    quickthorn_core::CoreError::InvalidArguments {
                        id: "folders.open".into(),
                        message: "Project places open through folders.open".into(),
                    },
                ))
            }
        };
        let prepared = self.with_workspace(|workspace, registry, _| {
            registry
                .validate_args(&id, &raw)
                .map_err(quickthorn_api::ApiError::from)?;
            workspace
                .prepare_project_place_activation(args)
                .map_err(quickthorn_api::ApiError::from)
        })?;
        let Some(ticket) = prepared else {
            return Err(quickthorn_api::ApiError::from(
                quickthorn_core::CoreError::InvalidArguments {
                    id: "folders.open".into(),
                    message: "The project place did not resolve".into(),
                },
            ));
        };
        // The shell mutex is not held while the copied mount is probed.
        let probed = ticket.probe();
        let (result, pending) = self.with_workspace_mut_keymap(|workspace, _, _| {
            let result = workspace
                .commit_project_place_activation(probed)
                .map(|result| Some(quickthorn_api::QueryResult::FolderOpen(result)))
                .map_err(quickthorn_api::ApiError::from);
            (result, workspace.take_pending_executable_launch())
        });
        quickthorn_core::merge_pending_executable_launch(result, pending)
    }

    pub fn with_workspace_mut<T>(
        &self,
        f: impl FnOnce(&mut Workspace, &Registry<Workspace>) -> T,
    ) -> T {
        self.with_workspace_mut_keymap(|workspace, registry, _| f(workspace, registry))
    }

    pub fn with_workspace_mut_keymap<T>(
        &self,
        f: impl FnOnce(&mut Workspace, &Registry<Workspace>, &Keymap) -> T,
    ) -> T {
        let (result, pending) = {
            let mut inner = lock(&self.inner);
            let Inner {
                workspace,
                registry,
                keymap,
                ..
            } = &mut *inner;
            let result = f(workspace, registry, keymap);
            let pending = workspace.take_pending_executable_launch();
            (result, pending)
        };
        if let Some(pending) = pending {
            let _ = pending.run();
        }
        result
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
        } = &mut *inner;
        f(workspace, registry, keymap)
    }

    pub fn subscribe(&self) -> EventSubscription {
        lock(&self.inner).workspace.subscribe()
    }
}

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
    let provider_identity = provider.stable_undo_identity();
    let sink = workspace.job_event_sink();
    let engine = match provider_identity {
        Some(identity) => quickthorn_ops::Engine::open_with_provider_identity(
            provider,
            quickthorn_ops::ProviderIdentity::new(identity),
            journal,
            sink,
        ),
        None => quickthorn_ops::Engine::open(provider, journal, sink),
    }
    .map_err(|err| err.to_string())?
    .with_undo_limits(undo_limits);
    workspace.attach_engine(Arc::new(engine));
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
