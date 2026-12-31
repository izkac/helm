//! The IPC bridge: the only place the rendering layer meets the core.
//!
//! # Everything here forwards, and nothing here decides
//!
//! Each entry point below takes a `quickthorn-api` value, hands it to
//! `handle_command` or `handle_query`, and returns what came back. There is
//! no key mapping, no sorting, no filtering, no path manipulation, and no
//! caching. If a behaviour belongs to a file manager, it belongs below this
//! line.
//!
//! That is a requirement rather than a preference. R9 — whether WebKitGTK can
//! composite a virtualized list at 60 fps on Linux — is still open, and the
//! escape hatch if it cannot is "the same frontend in a different shell".
//! That hatch stays cheap only while the frontend talks to the core API
//! instead of to Tauri, which means everything Tauri-shaped has to fit in
//! this one file. The moment product logic leaks in here, swapping the shell
//! stops being a configuration change and becomes a rewrite.
//!
//! # Why the payloads are plain
//!
//! This shell shares an address space with core, so it *could* pass a handle
//! or a callback across the boundary and everything would work. It would also
//! silently foreclose the remote-core topology (ADR-0004) while every test
//! stayed green. So the wire carries what a socket could carry, and no more:
//! `Command`, `Query`, `QueryResult` and `ApiError` are the same plain,
//! schema-guarded types a remote consumer would receive.

use quickthorn_api::{ApiError, Command, Query, QueryResult};
use serde::Serialize;
use tauri::{Manager, State};

use crate::state::ShellState;

/// Result shape every bridge entry point returns.
///
/// `Result<T, ApiError>` rather than a bare `T`: Tauri serialises `Err` into
/// a rejected promise, so a core refusal arrives at the frontend as a failure
/// it must handle rather than as an empty success it might render — carrying
/// `target`, `reason` and `action` intact.
pub type BridgeResult<T> = Result<T, ApiError>;

/// Shell-owned queue attach status — not a `quickthorn-api` query.
///
/// Queue-location policy lives in the desktop shell (platform data dir /
/// `QUICKTHORN_QUEUE_DIR`). Surfacing prepare/attach failures here is what makes
/// the "actionable error visible" requirement reachable from Solid without
/// inventing product policy inside `dispatch_command`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueStatus {
    pub queue_dir: Option<String>,
    pub queue_error: Option<String>,
    pub writes_available: bool,
}

impl QueueStatus {
    fn from_shell(state: &ShellState) -> Self {
        Self {
            queue_dir: state.queue_dir().map(|path| path.display().to_string()),
            queue_error: state.queue_error().map(str::to_owned),
            writes_available: state.writes_available(),
        }
    }
}

/// Shell-owned config-load diagnostics — a sibling of [`QueueStatus`], not an
/// extension of it (design decision D5): a settings parse error is not queue
/// status, and `QueueStatus` is read on a polling path.
///
/// Carries the reason (if any) each shell-owned store failed to load — queue,
/// settings, session, keymap, hotlist, and continuous discovery — so a
/// startup failure is explained somewhere in the window rather than replaced
/// by silent working defaults.
/// These are shell facts (which file *this process* resolved and why it
/// failed), not core domain state, so
/// they live here rather than as a `quickthorn-api` variant — `quickthorn-api` is
/// snapshot-guarded, and adding a variant for a desktop diagnostic would be
/// scope creep on a reviewed contract.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigDiagnostics {
    /// Actionable reason the durable queue directory could not be resolved,
    /// prepared, or attached. Write commands stay unavailable (`NoEngine`)
    /// while this is set; see [`QueueStatus`] for the polling-path sibling.
    pub queue_error: Option<String>,
    /// Actionable reason the settings store failed — either the path could
    /// not be resolved, or `settings.toml` resolved but failed to *parse*.
    /// That includes a parse failure discovered while composing the keymap:
    /// the preset layer reads `[keymap] preset` from this same file, so a
    /// failure reading it is a settings.toml failure, not a keymap one — see
    /// [`Self::keymap_error`].
    pub settings_error: Option<String>,
    /// Actionable reason the session store failed — either the path could
    /// not be resolved, or `session.toml` resolved but was corrupt or an
    /// unsupported schema version.
    pub session_error: Option<String>,
    /// Actionable saved-connection, reconnect, or remote-tab restore reason.
    pub connections_error: Option<String>,
    /// Actionable reason the user's keymap.toml overrides layer, or the
    /// keymap-file resolution itself, failed. Never a settings.toml
    /// failure — that lands on [`Self::settings_error`] instead, even though
    /// composing the keymap is what discovers it.
    pub keymap_error: Option<String>,
    /// Actionable reason the hotlist path could not be resolved, or its file
    /// was malformed, unsupported, or unreadable. Browsing remains available
    /// while hotlist mutation fails closed.
    pub hotlist_error: Option<String>,
    /// Suggestions recovery, inactive-store, or attachment diagnostic.
    pub suggestions_error: Option<String>,
    /// Recent-folders file recovered or inactive at startup.
    pub recent_folders_error: Option<String>,
    /// Actionable reason the saved find searches path could not be resolved.
    /// The Find dialog's Saved page shows it; saved-search commands fail
    /// closed with a typed error meanwhile.
    pub saved_searches_error: Option<String>,
    /// Actionable reason the desktop-lifetime discovery worker could not
    /// start. Explicit one-shot discovery and normal browsing remain usable.
    pub discovery_error: Option<String>,
}

impl ConfigDiagnostics {
    /// Forwards `ShellState`'s own load-failure accessors verbatim —
    /// nothing here derives, formats, or decides. `pub(crate)`, not private:
    /// unlike [`QueueStatus::from_shell`] (only ever called from this
    /// module), `state.rs`'s own tests construct a `ShellState` with a
    /// broken config file and read this straight through, the same way they
    /// already drive every other bridge entry point rather than reaching
    /// into `Workspace` directly.
    pub(crate) fn from_shell(state: &ShellState) -> Self {
        Self {
            queue_error: state.queue_error().map(str::to_owned),
            settings_error: state.settings_error().map(str::to_owned),
            session_error: state.session_error().map(str::to_owned),
            connections_error: state.connections_error().map(str::to_owned),
            keymap_error: state.keymap_error().map(str::to_owned),
            hotlist_error: state.hotlist_error().map(str::to_owned),
            suggestions_error: state.suggestions_error().map(str::to_owned),
            recent_folders_error: state.recent_folders_error().map(str::to_owned),
            saved_searches_error: state.saved_searches_error().map(str::to_owned),
            discovery_error: state.discovery_error().map(str::to_owned),
        }
    }
}

/// Dispatch one [`Command`] against the workspace.
///
/// Forwards file and job commands the same way as every other command. When
/// no engine is attached, core answers with a typed `NoEngine` error — this
/// bridge does not invent a second policy.
///
/// `Option<QueryResult>` because that is what core answers: `SubmitJob` names
/// the job it queued ([`QueryResult::JobQueued`]) and every other command
/// answers nothing. The value is forwarded rather than discarded: a bridge
/// typed `BridgeResult<()>` would say the shell can never learn a job id.
fn with_pick_paths<T>(
    state: &ShellState,
    capture: u64,
    paths: &[(String, Option<Box<quickthorn_api::DynamicResolutionRef>>)],
    action: impl FnOnce(&mut quickthorn_core::Workspace) -> BridgeResult<T>,
) -> BridgeResult<T> {
    let prepared = state.with_workspace(|ws, _, _| {
        ws.prepare_transfer_picks(capture, paths)
            .map_err(ApiError::from)
    })?;
    let outcome = prepared.map(|p| p.perform());
    state.with_workspace(|ws, _, _| ws.finish_pick(outcome, action).map_err(ApiError::from)?)
}

pub(crate) fn dispatch(state: &ShellState, command: Command) -> BridgeResult<Option<QueryResult>> {
    let settings = state.with_workspace(|ws, _, _| {
        ws.prepare_favorite_health_settings(&command)
            .map_err(ApiError::from)
    })?;
    if let Some(settings) = settings {
        let outcome = settings.perform();
        return state.with_workspace_mut_keymap(command, |ws, _, _, _| {
            ws.finish_favorite_health_settings(outcome)
                .map_err(ApiError::from)
        });
    }
    if let Some(args) = quickthorn_core::project_folder_open_args(&command) {
        return dispatch_project_folder_open(state, command, args);
    }
    let pick = state
        .with_workspace(|ws, _, _| ws.prepare_pick_command(&command).map_err(ApiError::from))?;
    if let Some(pick) = pick {
        let outcome = pick.perform();
        return state.with_workspace_mut_keymap(
            command.clone(),
            |ws, registry, keymap, command| {
                ws.finish_pick(Some(outcome), |ws| {
                    dispatch_in_workspace(ws, registry, keymap, command.clone())
                })
                .map_err(ApiError::from)?
            },
        );
    }
    if let Command::ConfirmTransfer {
        options,
        alias_expectation,
        capture,
        destination,
        interpretation,
    } = &command
    {
        let prepared = with_pick_paths(
            state,
            *capture,
            &[(
                destination.clone(),
                alias_expectation
                    .as_ref()
                    .and_then(|e| e.dynamic_resolution.clone()),
            )],
            |workspace| {
                workspace
                    .prepare_transfer_confirmation_with_options(
                        *capture,
                        destination.clone(),
                        alias_expectation.clone(),
                        options,
                    )
                    .map_err(ApiError::from)
            },
        )?;
        let outcome = prepared.perform();
        return with_pick_paths(
            state,
            outcome.capture(),
            &[(
                outcome.destination_text().to_owned(),
                outcome.dynamic_resolution(),
            )],
            |workspace| {
                workspace
                    .finish_transfer_confirmation(outcome, *interpretation)
                    .map(|result| Some(QueryResult::TransferConfirmation(result)))
                    .map_err(ApiError::from)
            },
        );
    }
    if let Command::Execute {
        id,
        args,
        binding_chord,
    } = &command
    {
        if id.starts_with("hotlist.") {
            quickthorn_core::normalize_binding_chord(binding_chord.as_deref())
                .map_err(ApiError::from)?;
            let relocation =
                state.with_workspace_mut(command.clone(), |workspace, registry, _| {
                    workspace
                        .prepare_favorite_relocation_command(registry, id, args)
                        .map_err(ApiError::from)
                })?;
            if let Some(relocation) = relocation {
                let outcome = relocation.perform();
                return state.with_workspace_mut(command, |workspace, _, _| {
                    workspace
                        .finish_favorite_relocation(outcome)
                        .map(|r| Some(QueryResult::FavoriteRelocation(Box::new(r))))
                        .map_err(ApiError::from)
                });
            }
            let interchange =
                state.with_workspace_mut(command.clone(), |workspace, registry, _| {
                    workspace
                        .prepare_favorites_interchange_command(registry, id, args)
                        .map_err(ApiError::from)
                })?;
            if let Some(write) = interchange {
                let outcome = write.perform();
                return state.with_workspace_mut(command, |workspace, _, _| {
                    workspace
                        .finish_favorites_interchange_write(outcome)
                        .map(Some)
                        .map_err(ApiError::from)
                });
            }
            let missing = state.with_workspace_mut(command.clone(), |workspace, registry, _| {
                workspace
                    .prepare_missing_folder_command(registry, id, args)
                    .map_err(ApiError::from)
            })?;
            if let Some(missing) = missing {
                let outcome = missing.perform();
                return state.with_workspace_mut(command, |workspace, _, _| {
                    workspace
                        .finish_missing_folder_preparation(outcome)
                        .map(|r| Some(QueryResult::MissingFolderCreation(Box::new(r))))
                        .map_err(ApiError::from)
                });
            }
            let activation =
                state.with_workspace_mut(command.clone(), |workspace, registry, _| {
                    workspace
                        .prepare_favorite_activation_command(registry, id, args)
                        .map_err(ApiError::from)
                })?;
            if let Some(activation) = activation {
                // Native inputs and pair/group preflight may block; no workspace
                // guard survives this boundary. Finish checks the original capture.
                let outcome = activation.perform();
                return state.with_workspace_mut(command, |workspace, _, _| {
                    workspace
                        .finish_favorite_activation(outcome)
                        .map(Some)
                        .map_err(ApiError::from)
                });
            }
            let prepared =
                state.with_workspace_mut(command.clone(), |workspace, registry, _| {
                    workspace
                        .prepare_favorite_command(registry, id, args)
                        .map_err(quickthorn_api::ApiError::from)
                })?;
            if let Some(write) = prepared {
                // OS lock waits, file reads and publication run after the
                // workspace mutex is dropped. Browsing and transfers continue.
                let outcome = write.perform();
                return state.with_workspace_mut(command, |workspace, _, _| {
                    workspace
                        .finish_favorite_write(outcome)
                        .map(|result| Some(QueryResult::FavoriteMutation(result)))
                        .map_err(quickthorn_api::ApiError::from)
                });
            }
        }
    }
    let (result, pending) =
        state.with_workspace_mut_keymap(command, |workspace, registry, keymap, command| {
            let result = dispatch_in_workspace(workspace, registry, keymap, command);
            (result, workspace.take_pending_executable_launch())
        });
    quickthorn_core::merge_pending_executable_launch(result, pending)
}

fn dispatch_project_folder_open(
    state: &ShellState,
    command: Command,
    args: quickthorn_api::FolderOpenArgs,
) -> BridgeResult<Option<QueryResult>> {
    let (id, raw) = match &command {
        Command::Execute { id, args, .. } => (id.clone(), args.clone()),
        _ => {
            return Err(ApiError::from(
                quickthorn_core::CoreError::InvalidArguments {
                    id: "folders.open".into(),
                    message: "Project places open through folders.open".into(),
                },
            ))
        }
    };
    let prepared = state.with_workspace_mut(command.clone(), |workspace, registry, _| {
        registry.validate_args(&id, &raw).map_err(ApiError::from)?;
        workspace
            .prepare_project_place_activation(args)
            .map_err(ApiError::from)
    })?;
    let Some(ticket) = prepared else {
        return Err(ApiError::from(
            quickthorn_core::CoreError::InvalidArguments {
                id: "folders.open".into(),
                message: "The project place did not resolve".into(),
            },
        ));
    };
    // The shell mutex is not held while the copied mount is probed.
    let probed = ticket.probe();
    let (result, pending) = state.with_workspace_mut(command, |workspace, _, _| {
        let result = workspace
            .commit_project_place_activation(probed)
            .map(|result| Some(QueryResult::FolderOpen(result)))
            .map_err(ApiError::from);
        (result, workspace.take_pending_executable_launch())
    });
    quickthorn_core::merge_pending_executable_launch(result, pending)
}

/// All command entry points use this same forwarding seam while holding the
/// caller's workspace lock; callers may inspect state around the dispatch.
fn dispatch_in_workspace(
    workspace: &mut quickthorn_core::Workspace,
    registry: &quickthorn_core::Registry<quickthorn_core::Workspace>,
    keymap: &quickthorn_core::Keymap,
    command: Command,
) -> BridgeResult<Option<QueryResult>> {
    quickthorn_core::handle_command_with_keymap(workspace, registry, keymap, command)
}

/// Forward the scoped loss command and report whether core changed its offer.
/// The command handler owns the token check; both snapshots share its lock.
pub(crate) fn clipboard_offer_lost(state: &ShellState, offer: u64) -> bool {
    let command = Command::Execute {
        binding_chord: None,
        id: "file.clipboard_offer_lost".into(),
        args: serde_json::json!({"offer": offer}),
    };
    state.with_workspace_mut_keymap(command, |workspace, registry, keymap, command| {
        let before = workspace.clipboard_offer();
        dispatch_in_workspace(workspace, registry, keymap, command).is_ok()
            && workspace.clipboard_offer() != before
    })
}

/// Replace only the SMB OS service for the deterministic networking autorun.
/// Startup calls this before Tauri manages the state; mutable core access stays
/// in the bridge. The listing command is lock metadata, not dispatched work.
pub(crate) fn install_networking_fixture(
    state: &ShellState,
    service: std::sync::Arc<quickthorn_platform::smb_network::FakeSmbNetwork>,
) {
    state.with_workspace_mut(
        Command::Execute {
            binding_chord: None,
            id: "locations.list".into(),
            args: serde_json::json!({}),
        },
        |workspace, _, _| workspace.set_smb_network(service),
    );
}

/// Observe external favorite storage with I/O outside the workspace mutex.
pub(crate) fn observe_favorites(state: &ShellState) -> bool {
    let (before, prepared) = state.with_workspace(|workspace, _, _| {
        (
            (
                workspace.hotlist_window(0, 0, None).ok(),
                workspace.favorite_health_generation(),
            ),
            workspace.prepare_favorites_refresh_if_changed(false),
        )
    });
    let Ok(prepared) = prepared else { return false };
    let outcome = prepared.perform();
    state.with_workspace_mut(
        Command::Execute {
            binding_chord: None,
            id: "hotlist.refresh".into(),
            args: serde_json::Value::Null,
        },
        |workspace, _, _| {
            let _ = workspace.finish_favorite_write(outcome);
            before
                != (
                    workspace.hotlist_window(0, 0, None).ok(),
                    workspace.favorite_health_generation(),
                )
        },
    )
}

/// Capture core facts and native projection in one workspace observation.
pub(crate) fn capture_drag(
    state: &ShellState,
    source: quickthorn_api::FileSource,
    require_native: bool,
) -> BridgeResult<(quickthorn_api::TransferDraft, quickthorn_api::FileExport)> {
    state.with_workspace(|workspace, _, _| {
        workspace
            .capture_recorded_file_export(source, require_native)
            .map_err(ApiError::from)
    })
}

/// Answer one [`Query`] against the workspace.
pub(crate) fn ask(state: &ShellState, query: Query) -> BridgeResult<QueryResult> {
    // Fast path: engine-only queries answer directly off-workspace-lock so
    // queue/progress/undo polling never stalls behind workspace mutations.
    if let Some(engine) = state.engine() {
        if let Some(result) = quickthorn_core::try_engine_query_with_create_edits(
            &engine,
            &query,
            state.has_pending_create_edits(),
        ) {
            return result.map_err(ApiError::from);
        }
    }
    if matches!(query, Query::ResolveTransferDestination { .. }) {
        let pick = state
            .with_workspace(|ws, _, _| ws.prepare_pick_query(&query).map_err(ApiError::from))?;
        if let Some(pick) = pick {
            let outcome = pick.perform();
            return state.with_workspace(|ws, registry, keymap| {
                ws.finish_pick(Some(outcome), |ws| {
                    ask_in_workspace(ws, registry, keymap, query)
                })
                .map_err(ApiError::from)?
            });
        }
    }
    if matches!(query, Query::LinkOptions) {
        let inspect =
            state.with_workspace(|ws, _, _| ws.capture_link_options().map_err(ApiError::from))?;
        return inspect()
            .map(QueryResult::LinkOptions)
            .map_err(ApiError::from);
    }
    if let Query::PrepareDroppedFavorite { source, intent } = query {
        let prepared = state.with_workspace(|workspace, _, _| {
            workspace
                .prepare_dropped_favorite(source, intent)
                .map_err(ApiError::from)
        })?;
        let outcome = prepared.perform();
        return state.with_workspace(|workspace, _, _| {
            workspace
                .finish_dropped_favorite(outcome)
                .map(QueryResult::DroppedFavoriteDraft)
                .map_err(ApiError::from)
        });
    }
    if let Query::ValidateTransfer {
        capture,
        destination,
        alias_expectation,
    } = query
    {
        let prepared = with_pick_paths(
            state,
            capture,
            &[(
                destination.clone(),
                alias_expectation
                    .as_ref()
                    .and_then(|e| e.dynamic_resolution.clone()),
            )],
            |workspace| {
                workspace
                    .prepare_transfer_preview(
                        capture,
                        destination.clone(),
                        alias_expectation.as_ref(),
                    )
                    .map_err(ApiError::from)
            },
        )?;
        let outcome = prepared.perform();
        return with_pick_paths(
            state,
            outcome.capture(),
            &[(
                outcome.destination_text().to_owned(),
                outcome.dynamic_resolution(),
            )],
            |workspace| {
                workspace
                    .finish_transfer_validation_checked(outcome)
                    .map(QueryResult::TransferValidation)
                    .map_err(ApiError::from)
            },
        );
    }
    state.with_workspace(|workspace, registry, keymap| {
        ask_in_workspace(workspace, registry, keymap, query)
    })
}

fn ask_in_workspace(
    workspace: &mut quickthorn_core::Workspace,
    registry: &quickthorn_core::Registry<quickthorn_core::Workspace>,
    keymap: &quickthorn_core::Keymap,
    query: Query,
) -> BridgeResult<QueryResult> {
    if matches!(&query, Query::RecoverySnapshot { .. }) {
        // A settled remote pane can hold its window for minutes. Observe the
        // provider on the existing recovery cadence without reading rows.
        for side in [
            quickthorn_api::PaneSide::Left,
            quickthorn_api::PaneSide::Right,
        ] {
            let tab = workspace.column(side).active().id();
            workspace.poll_live_remote_recovery(tab);
        }
    }
    quickthorn_core::handle_query(Some(workspace), registry, keymap, query)
}

/// Read the persisted theme and background via the ordinary `Query::Settings` path.
pub(crate) fn current_appearance(
    state: &ShellState,
) -> Option<crate::window_theme::WindowAppearance> {
    match ask(state, Query::Settings) {
        Ok(QueryResult::Settings(snapshot)) => Some(crate::window_theme::WindowAppearance {
            theme: snapshot.ui.theme,
            background: snapshot.ui.background,
        }),
        _ => None,
    }
}

// Tauri runs async commands on its runtime, away from GTK. The bounded OS
// operation may hold the workspace lock; companion lock-taking reads also
// run here so they cannot reenter that lock from GTK event processing.
#[tauri::command]
pub async fn dispatch_command(
    app: tauri::AppHandle,
    command: Command,
) -> BridgeResult<Option<QueryResult>> {
    contain_panic(async move {
        let state = app.state::<ShellState>();
        // Fast path: Pause/Resume/Cancel answer directly against the engine
        // without queuing behind the workspace mutex or a blocking-pool hop.
        if let Some(engine) = state.engine() {
            if let Some(result) = quickthorn_core::try_engine_command(&engine, &command) {
                return result.map_err(ApiError::from);
            }
        }
        let may_change_theme = crate::window_theme::command_may_change_theme(&command);
        let result = if matches!(command, Command::ConfirmTransfer { .. }) {
            dispatch_async(&state, command).await
        } else {
            let app_for_blocking = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                dispatch(&app_for_blocking.state::<ShellState>(), command)
            })
            .await
            .map_err(|error| ApiError {
                kind: quickthorn_api::ApiErrorKind::Ops,
                target: None,
                reason: format!("Command worker failed: {error}"),
                action: Some("Try again.".into()),
            })?
        };
        if result.is_ok() && may_change_theme {
            let app_for_theme = app.clone();
            if let Ok(Some(appearance)) = tauri::async_runtime::spawn_blocking(move || {
                current_appearance(&app_for_theme.state::<ShellState>())
            })
            .await
            {
                crate::window_theme::sync_app(&app, appearance);
            }
        }
        result
    })
    .await
}

/// Answer a panic in core with an error. A Tauri command that unwinds never
/// settles its promise, so the frontend waited forever (Quick View stuck on
/// "Loading…"). The workspace lock already recovers from poisoning.
async fn contain_panic<T: Send + 'static>(
    work: impl std::future::Future<Output = BridgeResult<T>> + Send + 'static,
) -> BridgeResult<T> {
    tauri::async_runtime::spawn(work)
        .await
        .unwrap_or_else(|error| {
            Err(ApiError {
                kind: quickthorn_api::ApiErrorKind::Ops,
                target: None,
                reason: format!("Quickthorn hit an internal error answering this request: {error}"),
                action: Some("Try again. If it repeats, report the steps that led to it.".into()),
            })
        })
}

pub(crate) async fn dispatch_async(
    state: &ShellState,
    command: Command,
) -> BridgeResult<Option<QueryResult>> {
    // Fast path: Pause/Resume/Cancel answer directly against the engine
    // without queuing behind the global workspace mutex.
    if let Some(engine) = state.engine() {
        if let Some(result) = quickthorn_core::try_engine_command(&engine, &command) {
            return result.map_err(ApiError::from);
        }
    }
    if let Command::ConfirmTransfer {
        options,
        alias_expectation,
        capture,
        destination,
        interpretation,
    } = command
    {
        let prepared = with_pick_paths(
            state,
            capture,
            &[(
                destination.clone(),
                alias_expectation
                    .as_ref()
                    .and_then(|e| e.dynamic_resolution.clone()),
            )],
            |workspace| {
                workspace
                    .prepare_transfer_confirmation_with_options(
                        capture,
                        destination.clone(),
                        alias_expectation,
                        &options,
                    )
                    .map_err(ApiError::from)
            },
        )?;
        let outcome = if prepared.requires_provider_work() {
            tauri::async_runtime::spawn_blocking(move || prepared.perform())
                .await
                .map_err(|error| ApiError {
                    kind: quickthorn_api::ApiErrorKind::Ops,
                    target: None,
                    reason: format!("Transfer confirmation worker failed: {error}"),
                    action: Some("Confirm the destination again".into()),
                })?
        } else {
            prepared.perform()
        };
        return with_pick_paths(
            state,
            outcome.capture(),
            &[(
                outcome.destination_text().to_owned(),
                outcome.dynamic_resolution(),
            )],
            |workspace| {
                workspace
                    .finish_transfer_confirmation(outcome, interpretation)
                    .map(|result| Some(QueryResult::TransferConfirmation(result)))
                    .map_err(ApiError::from)
            },
        );
    }
    dispatch(state, command)
}

/// Answer one [`Query`] against the workspace.
#[tauri::command]
pub async fn run_query(app: tauri::AppHandle, query: Query) -> BridgeResult<QueryResult> {
    contain_panic(async move {
        let state = app.state::<ShellState>();
        if let Some(engine) = state.engine() {
            if let Some(result) = quickthorn_core::try_engine_query_with_create_edits(
                &engine,
                &query,
                state.has_pending_create_edits(),
            ) {
                return result.map_err(ApiError::from);
            }
        }
        if matches!(
            query,
            Query::LinkOptions
                | Query::PrepareDroppedFavorite { .. }
                | Query::ValidateTransfer { .. }
                | Query::DeveloperStorage { .. }
                | Query::ManagedScan { .. }
                | Query::ManagedIntake { .. }
        ) {
            return ask_async(&state, query).await;
        }
        let app_for_blocking = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            ask(&app_for_blocking.state::<ShellState>(), query)
        })
        .await
        .map_err(|error| ApiError {
            kind: quickthorn_api::ApiErrorKind::Ops,
            target: None,
            reason: format!("Query worker failed: {error}"),
            action: Some("Try again.".into()),
        })?
    })
    .await
}

/// Admit provider work under the short workspace lock before scheduling it.
/// Busy/invalid requests never spawn a worker; the core permit bounds the pool.
pub(crate) async fn ask_async(state: &ShellState, query: Query) -> BridgeResult<QueryResult> {
    if matches!(query, Query::LinkOptions) {
        let inspect =
            state.with_workspace(|ws, _, _| ws.capture_link_options().map_err(ApiError::from))?;
        return tauri::async_runtime::spawn_blocking(inspect)
            .await
            .map_err(|error| ApiError {
                kind: quickthorn_api::ApiErrorKind::Ops,
                target: None,
                reason: format!("Link inspection failed: {error}"),
                action: None,
            })?
            .map(QueryResult::LinkOptions)
            .map_err(ApiError::from);
    }
    if let Query::PrepareDroppedFavorite { source, intent } = query {
        let prepared = state.with_workspace(|workspace, _, _| {
            workspace
                .prepare_dropped_favorite(source, intent)
                .map_err(ApiError::from)
        })?;
        let token = prepared.token();
        let outcome = if prepared.requires_provider_work() {
            match tauri::async_runtime::spawn_blocking(move || prepared.perform()).await {
                Ok(outcome) => outcome,
                Err(error) => {
                    state.with_workspace(|workspace, _, _| {
                        workspace.release_dropped_favorite(token)
                    });
                    return Err(ApiError {
                        kind: quickthorn_api::ApiErrorKind::Ops,
                        target: None,
                        reason: format!("Dropped-folder inspection worker failed: {error}"),
                        action: Some("Drop the folder again".into()),
                    });
                }
            }
        } else {
            prepared.perform()
        };
        return state.with_workspace(|workspace, _, _| {
            workspace
                .finish_dropped_favorite(outcome)
                .map(QueryResult::DroppedFavoriteDraft)
                .map_err(ApiError::from)
        });
    }
    if let Query::ValidateTransfer {
        capture,
        destination,
        alias_expectation,
    } = query
    {
        let prepared = with_pick_paths(
            state,
            capture,
            &[(
                destination.clone(),
                alias_expectation
                    .as_ref()
                    .and_then(|e| e.dynamic_resolution.clone()),
            )],
            |workspace| {
                workspace
                    .prepare_transfer_preview(
                        capture,
                        destination.clone(),
                        alias_expectation.as_ref(),
                    )
                    .map_err(ApiError::from)
            },
        )?;
        let outcome = if prepared.requires_provider_work() {
            tauri::async_runtime::spawn_blocking(move || prepared.perform())
                .await
                .map_err(|error| ApiError {
                    kind: quickthorn_api::ApiErrorKind::Ops,
                    target: None,
                    reason: format!("Transfer validation worker failed: {error}"),
                    action: Some("Validate the destination again".into()),
                })?
        } else {
            prepared.perform()
        };
        return with_pick_paths(
            state,
            outcome.capture(),
            &[(
                outcome.destination_text().to_owned(),
                outcome.dynamic_resolution(),
            )],
            |workspace| {
                workspace
                    .finish_transfer_validation_checked(outcome)
                    .map(QueryResult::TransferValidation)
                    .map_err(ApiError::from)
            },
        );
    }
    if let Query::DeveloperStorage { request } = query {
        let store = state.with_workspace(|workspace, _, _| {
            workspace.managed_store_handle().map_err(ApiError::from)
        })?;
        let report = tauri::async_runtime::spawn_blocking(move || store.protect(&request))
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result)
            .map_err(|reason| ApiError {
                kind: quickthorn_api::ApiErrorKind::Ops,
                target: None,
                reason,
                action: Some("Review Developer Storage settings".into()),
            })?;
        return Ok(QueryResult::DeveloperStorage(report));
    }
    if let Query::ManagedScan { request } = query {
        let store = state.with_workspace(|workspace, _, _| {
            workspace.managed_store_handle().map_err(ApiError::from)
        })?;
        let report = tauri::async_runtime::spawn_blocking(move || {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            store
                .scan(&request, &cancel)
                .map_err(quickthorn_core::CoreError::from)
                .map_err(ApiError::from)
        })
        .await
        .map_err(|error| ApiError {
            kind: quickthorn_api::ApiErrorKind::Ops,
            target: None,
            reason: format!("Managed folder scan worker failed: {error}"),
            action: Some("Try scanning again".into()),
        })??;
        return Ok(QueryResult::ManagedScan(report));
    }
    if let Query::ManagedIntake { items, dry_run } = query {
        let (store, engine) = state.with_workspace(|workspace, _, _| {
            let store = workspace.managed_store_handle().map_err(ApiError::from)?;
            let engine = workspace.managed_engine_handle().map_err(ApiError::from)?;
            Ok::<_, ApiError>((store, engine))
        })?;
        let report = tauri::async_runtime::spawn_blocking(move || {
            let plan = store
                .build_intake_plan(items)
                .map_err(quickthorn_core::CoreError::from)
                .map_err(ApiError::from)?;
            store
                .intake_in_workspace(plan, engine, dry_run)
                .map_err(quickthorn_core::CoreError::from)
                .map_err(ApiError::from)
        })
        .await
        .map_err(|error| ApiError {
            kind: quickthorn_api::ApiErrorKind::Ops,
            target: None,
            reason: format!("Managed folder move worker failed: {error}"),
            action: Some("Check Operations for partial progress and try again".into()),
        })??;
        if !dry_run {
            state.with_workspace(|workspace, _, _| {
                workspace.mark_managed_report_stale();
            });
        }
        return Ok(QueryResult::ManagedIntake(report));
    }
    ask(state, query)
}

/// Answer the shell's queue attach status for the statusbar / strip.
#[tauri::command]
pub async fn queue_status(state: State<'_, ShellState>) -> BridgeResult<QueueStatus> {
    Ok(QueueStatus::from_shell(&state))
}

/// Answer the shell's config-load diagnostics (queue, settings, session,
/// keymap) for the Config UI to explain a malformed or unresolved store.
#[tauri::command]
pub async fn config_diagnostics(state: State<'_, ShellState>) -> BridgeResult<ConfigDiagnostics> {
    Ok(ConfigDiagnostics::from_shell(&state))
}

#[cfg(test)]
#[path = "project_place_lock_tests.rs"]
mod project_place_lock_tests;

#[cfg(test)]
#[path = "transfer_validation_tests.rs"]
mod transfer_validation_tests;

#[cfg(test)]
#[path = "dropped_favorite_tests.rs"]
mod dropped_favorite_tests;

#[cfg(test)]
#[path = "transfer_confirmation_tests.rs"]
mod transfer_confirmation_tests;

#[cfg(test)]
#[path = "remote_recovery_bridge_tests.rs"]
mod remote_recovery_bridge_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn malformed_binding_origin_refuses_intercepted_favorite_writes_before_work() {
        let root = tempfile::tempdir().expect("root");
        let stores = tempfile::tempdir().expect("stores");
        let state = crate::test_support::open_isolated(root.path(), stores.path());
        let favorite_path = state
            .with_workspace(|ws, _, _| ws.hotlist_store().expect("favorites").path().to_path_buf());
        let before_file = std::fs::read(&favorite_path).ok();
        let before_jobs = super::ask(&state, quickthorn_api::Query::Jobs).expect("jobs");
        for args in [
            serde_json::Value::Null,
            serde_json::json!({"unexpected": true}),
        ] {
            let command = serde_json::from_value(serde_json::json!({"Execute":{
                "id":"hotlist.add", "args":args, "binding_chord":"Ctrl+NotAKey"
            }}))
            .expect("wire");
            let error = super::dispatch(&state, command)
                .expect_err("origin must refuse before write preparation");
            assert_eq!(error.kind, quickthorn_api::ApiErrorKind::InvalidChord);
            assert_eq!(error.target.as_deref(), Some("Ctrl+NotAKey"));
            assert_eq!(std::fs::read(&favorite_path).ok(), before_file);
            assert_eq!(
                state.with_workspace(|ws, _, _| ws.hotlist().entries().len()),
                0
            );
            assert_eq!(
                super::ask(&state, quickthorn_api::Query::Jobs).expect("jobs"),
                before_jobs
            );
        }
    }

    #[test]
    fn desktop_refuses_terminal_pane_details_intent() {
        let root = tempfile::tempdir().expect("root");
        let stores = tempfile::tempdir().expect("stores");
        let state = crate::test_support::open_isolated(root.path(), stores.path());
        assert!(
            state.writes_available(),
            "real isolated startup attaches queue"
        );
        assert_eq!(
            state.with_workspace(|ws, _, _| ws.keymap_variant()),
            quickthorn_core::KeymapVariant::Base
        );
        let before_panes = super::ask(&state, quickthorn_api::Query::Workspace).unwrap();
        let before_jobs = super::ask(&state, quickthorn_api::Query::Jobs).unwrap();
        let error = super::dispatch(
            &state,
            quickthorn_api::Command::Execute {
                binding_chord: None,
                id: "ui.pane_details_open".into(),
                args: serde_json::Value::Null,
            },
        )
        .expect_err("a terminal presentation must not claim success in desktop");
        assert_eq!(error.kind, quickthorn_api::ApiErrorKind::CommandNotWired);
        assert_eq!(error.target.as_deref(), Some("ui.pane_details_open"));
        assert_eq!(
            super::ask(&state, quickthorn_api::Query::Workspace).unwrap(),
            before_panes
        );
        assert_eq!(
            super::ask(&state, quickthorn_api::Query::Jobs).unwrap(),
            before_jobs
        );
    }

    /// This module's own source, embedded at compile time.
    ///
    /// Reading our own source to assert a structural property is unusual, and
    /// it is the only thing that can express "this layer forwards and does
    /// not decide". A reviewer can enforce that today and forget in six
    /// months; a test cannot forget. Asserting behaviour instead cannot
    /// distinguish "forwarded correctly" from "reimplemented correctly", and
    /// it is the second that quietly costs the escape hatch.
    ///
    /// `include_str!` rather than `std::fs::read_to_string(file!())`: the
    /// latter resolves against the test's working directory, which is the
    /// package root under `cargo test` and the workspace root under some
    /// runners — so it failed for a reason that had nothing to do with the
    /// property being tested. A compile-time include cannot be wrong about
    /// where the file is, and cannot silently read a stale copy.
    const SOURCE: &str = include_str!("bridge.rs");

    /// Plain JSON crosses the real desktop query adapter unchanged.
    ///
    /// The `State`-taking Tauri command remains a structural thin-wrapper
    /// concern; this test exercises the private production adapter it calls,
    /// rather than duplicating `with_workspace` and core dispatch in a test.
    #[test]
    fn pane_chrome_json_round_trips_through_ask() {
        let root = tempfile::tempdir().expect("workspace tempdir");
        let stores = tempfile::tempdir().expect("store tempdir");
        let state = {
            let _guard = quickthorn_testkit::env::env_lock();
            let _pinned = crate::test_support::pin_stores_in(stores.path());
            crate::ShellState::open(root.path()).expect("isolated shell must open")
        };

        let workspace = super::ask(&state, quickthorn_api::Query::Workspace)
            .expect("workspace query must pass through ask");
        let tab = match workspace {
            quickthorn_api::QueryResult::Workspace(snapshot) => snapshot.left.active_tab,
            other => panic!("expected workspace response, got {other:?}"),
        };
        let request_json = serde_json::json!({"PaneChrome": {"tab": tab.get()}});
        let request: quickthorn_api::Query =
            serde_json::from_value(request_json.clone()).expect("decode exact query JSON");
        assert_eq!(request, quickthorn_api::Query::PaneChrome { tab });

        let result = super::ask(&state, request).expect("pane chrome must pass through ask");
        let chrome = match &result {
            quickthorn_api::QueryResult::PaneChrome(chrome) => chrome,
            other => panic!("expected pane chrome response, got {other:?}"),
        };
        let window = super::ask(
            &state,
            quickthorn_api::Query::ListWindow {
                tab,
                offset: 0,
                len: 0,
            },
        )
        .expect("listing query must pass through ask");
        let quickthorn_api::QueryResult::Window(window) = window else {
            panic!("expected listing window, got {window:?}");
        };
        let canonical = std::fs::canonicalize(root.path()).expect("canonical workspace root");
        let logical =
            quickthorn_vfs::VPath::from_os_path(&canonical).expect("absolute workspace root");
        let mut breadcrumbs = vec![serde_json::json!({"label": "/", "target": "/"})];
        for depth in 1..=logical.segments().len() {
            let target = quickthorn_vfs::VPath::from_segments(logical.segments()[..depth].to_vec());
            breadcrumbs.push(serde_json::json!({
                "label": logical.segments()[depth - 1].display(),
                "target": target.display(),
            }));
        }

        let response_json = serde_json::to_value(&result).expect("serialize bridge result");
        assert_eq!(
            response_json,
            serde_json::json!({
                "PaneChrome": {
                    "path": logical.display(),
                    "breadcrumbs": breadcrumbs,
                    "provider_kind": chrome.provider_kind,
                    "provider_label": chrome.provider_label,
                    "sort_key": "Name",
                    "sort_direction": "Asc",
                    "filter": null,
                    "listing_kind": "directory",
                    "source_id": window.source_id,
                }
            })
        );
    }

    fn bridge_code() -> String {
        let source = SOURCE;

        // The executable half only. The doc comments above discuss exactly
        // the words being searched for, and a comment naming a hazard is not
        // the hazard; everything from `mod tests` down is this machinery.
        let code: String = source
            .lines()
            .filter(|line| {
                let trimmed = line.trim_start();
                !trimmed.starts_with("//!")
                    && !trimmed.starts_with("///")
                    && !trimmed.starts_with("//")
            })
            .collect::<Vec<_>>()
            .join("\n");
        code.split_once("mod tests")
            .map_or(code.clone(), |(before, _)| before.to_owned())
    }

    /// The bridge implements no product behaviour. Each of these would be a
    /// decision made *above* the API and therefore lost when the shell is
    /// swapped — which is the whole cost of R9's escape hatch.
    #[test]
    fn the_bridge_implements_no_product_behaviour() {
        let code = bridge_code();
        for forbidden in [
            "KeyCode",
            "keycode",
            ".sort",
            "sort_by",
            ".filter(",
            "PathBuf",
            "Path::new",
            "to_lowercase",
            "chars()",
            "select.toggle_at",
            "select.range_to",
            "tab.activate",
            "pane_split_percent",
            "paneSplitPercent",
            "PANE_SPLIT_",
            "validate_pane_split",
        ] {
            assert!(
                !code.contains(forbidden),
                "the bridge must forward, not decide — found {forbidden:?} in its body.\n\
                 If the behaviour is needed, it belongs in quickthorn-core behind the API, or the \
                 shell stops being swappable."
            );
        }
    }

    /// Every core-facing entry point reaches core's dispatch, so none can
    /// quietly grow into a second implementation of something core already does.
    ///
    /// Shell-owned status (`queue_status`) is exempt: queue-location policy
    /// lives in the desktop shell by design and has no `quickthorn-api` query.
    #[test]
    fn every_core_entry_point_forwards_to_core_dispatch() {
        let code = bridge_code();
        assert!(
            code.contains("quickthorn_core::handle_command"),
            "dispatch_command must forward to handle_command"
        );
        assert!(
            code.contains("quickthorn_core::handle_query"),
            "run_query must forward to handle_query"
        );
        let core_forwards = code.matches("quickthorn_core::handle_").count();
        assert_eq!(
            core_forwards, 2,
            "exactly dispatch_command and run_query forward to quickthorn_core; found {core_forwards}"
        );
        assert!(
            code.contains("fn queue_status"),
            "queue attach status must be exposed to the frontend"
        );
        // M2 (phase-7-ii-config-ui task 1.2 review fix): pin the config
        // diagnostics surface the same way `queue_status` is pinned above,
        // so it cannot be silently dropped in a later edit.
        assert!(
            code.contains("fn config_diagnostics"),
            "config-load diagnostics must be exposed to the frontend"
        );
    }

    /// The bridge must not reintroduce a product-policy write refusal.
    ///
    /// File and job commands forward to core; availability is the attached
    /// engine's problem (`NoEngine`), not a category special-case here.
    #[test]
    fn the_bridge_forwards_without_a_write_refusal() {
        let code = bridge_code();
        assert!(
            !code.contains("refuse_writes"),
            "the bridge must not refuse writes by category — found refuse_writes"
        );
        assert!(
            !code.contains("Category::File"),
            "the bridge must not special-case Category::File"
        );
        assert!(
            !code.contains("CommandNotWired"),
            "the bridge must not mint CommandNotWired refusals for file/job commands"
        );
        let dispatches = code.matches("quickthorn_core::handle_command").count();
        assert!(dispatches > 0, "the bridge must still dispatch commands");
    }

    fn command_path_offenders(name: &str, code: &str) -> Vec<String> {
        [
            "quickthorn_core::handle_command",
            ".with_workspace_mut(",
            ".with_workspace_mut_keymap(",
        ]
        .into_iter()
        .filter(|door| code.contains(*door))
        .map(|door| format!("{name} reaches `{door}`"))
        .collect()
    }

    #[test]
    fn mutable_keymap_gateway_is_a_guarded_command_door() {
        let offenders = command_path_offenders("outside.rs", "state.with_workspace_mut_keymap(command, |workspace, registry, keymap, command| dispatch(workspace, registry, keymap, command))");
        assert_eq!(
            offenders,
            ["outside.rs reaches `.with_workspace_mut_keymap(`"]
        );
    }

    /// The bridge is the *only* module in the crate that reaches the command
    /// path.
    ///
    /// `#[tauri::command]` is an attribute any module can wear.
    /// `acceptance.rs` already wears it twice, for reasons that have nothing
    /// to do with the workspace. A third one, in a module that reaches
    /// `handle_command`, would be a second command path outside this thin
    /// forwarder.
    ///
    /// So the property is stated over the whole crate: the command gateway
    /// and both public mutable workspace accessors are checked.
    ///
    /// Rooted at `CARGO_MANIFEST_DIR` because the working directory differs
    /// between `cargo test` and some runners, and the tree is *walked* —
    /// subdirectories included — so that a module added tomorrow is covered
    /// without anyone remembering to add it here.
    #[test]
    fn the_bridge_is_the_only_module_that_reaches_the_command_path() {
        let src = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
        let mut offenders = Vec::new();
        let mut modules = 0usize;
        let mut saw_bridge = false;

        let mut stack = vec![src.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("the crate must have a src directory") {
                let entry = entry.expect("readable directory entry");
                let path = entry.path();
                if entry.file_type().expect("file type").is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }

                let name = path
                    .strip_prefix(src)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                modules += 1;
                if name == "bridge.rs" {
                    saw_bridge = true;
                    continue;
                }

                let text = std::fs::read_to_string(&path).expect("readable module");
                let code: String = text
                    .lines()
                    .filter(|line| {
                        let trimmed = line.trim_start();
                        !trimmed.starts_with("//!")
                            && !trimmed.starts_with("///")
                            && !trimmed.starts_with("//")
                    })
                    .collect::<Vec<_>>()
                    .join("\n");

                // Match accessor calls rather than definitions in state.rs.
                offenders.extend(command_path_offenders(&name, &code));
            }
        }

        assert!(
            saw_bridge,
            "the scan never found bridge.rs — it read {}",
            src.display()
        );
        assert!(
            modules > 1,
            "the crate has more than one module; the scan found {modules}"
        );
        assert!(
            offenders.is_empty(),
            "only the bridge may reach core's command path: {offenders:?}"
        );
    }

    /// Regression: a core panic during a query left the frontend's promise
    /// unsettled, so Quick View sat on "Loading…" forever. It must answer
    /// with an error the view can show.
    #[test]
    fn a_panic_in_core_answers_with_an_error() {
        let answer = tauri::async_runtime::block_on(super::contain_panic(async {
            if true {
                panic!("byte index 8 is not a char boundary");
            }
            Ok(())
        }));
        let error = answer.expect_err("a panic must become an error");
        assert_eq!(error.kind, quickthorn_api::ApiErrorKind::Ops);
        assert!(error.reason.contains("internal error"), "{}", error.reason);
        assert!(error.reason.contains("char boundary"), "{}", error.reason);

        let fine = tauri::async_runtime::block_on(super::contain_panic(async { Ok(7) }));
        assert_eq!(fine.expect("no panic"), 7);
    }

    #[test]
    fn queue_status_serialises_camel_case_for_the_frontend() {
        let status = super::QueueStatus {
            queue_dir: Some("/tmp/quickthorn-queue".to_owned()),
            queue_error: Some("cannot create /tmp/quickthorn-queue: permission denied".to_owned()),
            writes_available: false,
        };
        let json = serde_json::to_value(&status).expect("serialise");
        assert_eq!(json["queueDir"], "/tmp/quickthorn-queue");
        assert_eq!(
            json["queueError"],
            "cannot create /tmp/quickthorn-queue: permission denied"
        );
        assert_eq!(json["writesAvailable"], false);
    }

    #[test]
    fn config_diagnostics_serialises_the_hotlist_reason_for_the_frontend() {
        let diagnostics = super::ConfigDiagnostics {
            queue_error: None,
            settings_error: None,
            session_error: None,
            connections_error: None,
            keymap_error: None,
            hotlist_error: Some("hotlist file is malformed".to_owned()),
            suggestions_error: None,
            recent_folders_error: None,
            saved_searches_error: Some("no data directory".to_owned()),
            discovery_error: None,
        };

        let json = serde_json::to_value(&diagnostics).expect("serialise");

        assert_eq!(json["hotlistError"], "hotlist file is malformed");
        assert_eq!(json["savedSearchesError"], "no data directory");
    }
}

#[cfg(test)]
mod network_thread_tests {
    #[test]
    fn network_lock_taking_ipc_runs_off_the_gtk_thread() {
        let source = include_str!("bridge.rs")
            .split("#[cfg(test)]")
            .next()
            .expect("production source");
        for name in [
            "dispatch_command",
            "run_query",
            "queue_status",
            "config_diagnostics",
        ] {
            assert!(
                source.contains(&format!("pub async fn {name}")),
                "{name} must not block GTK on the workspace lock"
            );
        }
    }
}

#[cfg(test)]
#[path = "dynamic_activation_tests.rs"]
mod dynamic_activation_tests;

#[cfg(test)]
#[path = "dynamic_pick_tests.rs"]
mod dynamic_pick_tests;

#[cfg(test)]
#[path = "dynamic_missing_tests.rs"]
mod dynamic_missing_tests;

#[cfg(test)]
#[path = "favorites_interchange_tests.rs"]
mod favorites_interchange_tests;
