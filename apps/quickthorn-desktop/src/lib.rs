//! Quickthorn's desktop shell: a Tauri window over the headless core.
//!
//! # What this is
//!
//! A shell, in the strict sense. It owns one [`Workspace`](quickthorn_core::Workspace),
//! opens a window, and forwards everything the window asks for to `quickthorn-api`.
//! Cursor, selection, sort, filter, tabs, history and key bindings all live in
//! `quickthorn-core`; this crate renders them and nothing more.
//!
//! At open it attaches one operation engine to a durable queue directory so
//! file and job commands reach core the same way navigation does. Progress
//! strip and conflict UI land in later task groups; the bridge itself no
//! longer invents a write refusal.
//!
//! # Layout
//!
//! | Module | Role |
//! | ------ | ---- |
//! | [`state`] | the one `Workspace`, queue attach, and the lock around it |
//! | [`capacity`] | startup drive-cache hydration outside the workspace lock |
//! | [`queue_dir`] | durable queue path policy (`QUICKTHORN_QUEUE_DIR` / platform default) |
//! | [`settings_file`] | settings file path policy (`QUICKTHORN_SETTINGS_FILE` / platform default) |
//! | [`connections_file`] | connections file path policy (`QUICKTHORN_CONNECTIONS_FILE` / platform default) |
//! | [`hotlist_file`] | hotlist file path policy (`QUICKTHORN_HOTLIST_FILE` / platform default) |
//! | [`saved_searches_file`] | saved find searches file path policy (`QUICKTHORN_SAVED_SEARCHES_FILE` / platform default) |
//! | [`keymap_file`] | keymap override file path policy (`QUICKTHORN_KEYMAP_FILE` / platform default) |
//! | [`session_file`] | session file path policy (`QUICKTHORN_SESSION_FILE` / platform default) |
//! | [`window_placement`] | reopening the window on the monitor, position and size it was closed at |
//! | [`bridge`] | the only place the renderer meets `quickthorn-api` — forwards, never decides |
//! | [`events`] | forwarding core's invalidation events to the webview |
//! | [`gvfs_mount`] | Linux-only GIO/GTK `SystemOpener` for SMB Open |
//! | [`activation`] | the desktop activation token Quickthorn hands to windows it asks another app to open |
//! | [`webkit`] | the Linux blank-window workaround R9 found |
//! | [`e2e_bridge`] | feature-gated Playwright ↔ WebKitGTK control server |
//! | [`error`] | what a failure looks like on the wire |

mod acceptance;
mod activation;
mod bridge;
mod capacity;
mod clipboard;
mod connections_autorun;
pub mod connections_file;
mod drag_drop;
mod e2e_bridge;
mod editor_picker;
mod error;
mod events;
#[cfg(test)]
mod favorite_observation_tests;
mod favorites_watch;
mod file_properties;
mod file_type_icons;
#[cfg(target_os = "linux")]
mod gvfs_mount;
pub mod hotlist_file;
pub mod keymap_file;
mod listing_stall_autorun;
mod networking_autorun;
pub mod queue_dir;
mod queue_loop;
pub mod saved_searches_file;
pub mod session_file;
pub mod settings_file;
mod shell_menu;
mod smb_signin;
mod state;
pub mod suggestions_file;
#[cfg(test)]
mod test_support;
mod updates;
mod webkit;
#[cfg(target_os = "linux")]
mod window_icon;
mod window_placement;
mod window_theme;

pub use e2e_bridge::{bridge_compiled_in, SOCKET_PATH};
pub use error::ShellError;
pub use state::ShellState;

use std::path::PathBuf;

use tauri::Manager;

/// Run the shell against `root`, or the current directory if none is given.
///
/// # Errors
///
/// Fails if the workspace cannot be opened — a missing or unreadable root.
/// There is nothing to render without one, so this is fatal rather than an
/// empty window.
pub fn run(root: Option<PathBuf>) -> Result<(), ShellError> {
    // Before the builder, never after: WebKitGTK reads this when it
    // initialises its compositor, so setting it later has no effect and the
    // window silently never maps.
    let outcome = webkit::apply_webkit_workarounds();
    if outcome == webkit::WorkaroundOutcome::Applied {
        eprintln!(
            "quickthorn-desktop: set {}=1 (WebKitGTK renders nothing without it on some systems)",
            webkit::DMABUF_VAR
        );
    }

    let root = match root {
        Some(root) => root,
        None => std::env::current_dir()
            .map_err(|err| ShellError::Startup(format!("no working directory: {err}")))?,
    };
    let mode = acceptance::autorun_mode();
    #[cfg(feature = "e2e-testing")]
    if matches!(mode, acceptance::AutorunMode::ListingStall) {
        listing_stall_autorun::prepare_path_for_autorun(&root).map_err(ShellError::Startup)?;
    }
    // Connections autorun must prepare the SFTP fixture + isolated store
    // *before* ShellState::open attaches them.
    let _connections_cleanup = if matches!(mode, acceptance::AutorunMode::Connections) {
        Some(connections_autorun::prepare_before_shell_open().map_err(ShellError::Startup)?)
    } else {
        None
    };
    let networking = if matches!(mode, acceptance::AutorunMode::Networking) {
        Some(networking_autorun::prepare_before_shell_open(&root).map_err(ShellError::Startup)?)
    } else {
        None
    };
    // Surface fixtures must land *before* ShellState::open so the initial
    // listing already contains them. Seeding in `.setup` (after open) races
    // the watch/rescan path and makes autoruns time out looking for files
    // that only appear later — or never, when session restore pointed panes
    // elsewhere.
    match mode {
        acceptance::AutorunMode::Viewer => acceptance::seed_viewer_fixture(&root),
        acceptance::AutorunMode::QuickView => acceptance::seed_quickview_fixture(&root),
        acceptance::AutorunMode::Find => acceptance::seed_find_fixture(&root),
        acceptance::AutorunMode::MultiRename => acceptance::seed_multi_rename_fixture(&root),
        acceptance::AutorunMode::ContextMenu => acceptance::seed_context_menu_fixture(&root),
        _ => {}
    }
    let state = match networking {
        Some(injection) => {
            let state = ShellState::open_with_drives_and_discovery(
                &root,
                injection.drives,
                injection.discovery,
            )?;
            state.set_system_opener(injection.opener);
            bridge::install_networking_fixture(&state, injection.smb_network);
            state
        }
        None => ShellState::open(&root)?,
    };

    if matches!(mode, acceptance::AutorunMode::Off) {
        if let Ok(store) = state.with_workspace(|workspace, _, _| workspace.managed_store_handle())
        {
            store.start_storage_check();
        }
    }
    // Automated runs measure a window of the configured size.
    let remember_window = matches!(mode, acceptance::AutorunMode::Off);
    let initial_appearance =
        bridge::current_appearance(&state).unwrap_or(window_theme::WindowAppearance {
            theme: quickthorn_api::ThemeChoice::System,
            background: quickthorn_api::BackgroundChoice::Standard,
        });

    let builder = tauri::Builder::default()
        .manage(state)
        .manage(acceptance::AcceptanceEventProbe::new(mode, root.clone()))
        .manage(clipboard::ClipboardState::default())
        .manage(drag_drop::DragState::default())
        .manage(shell_menu::ShellMenuState::default())
        .setup(move |app| {
            drag_drop::setup(app).map_err(std::io::Error::other)?;
            #[cfg(target_os = "linux")]
            window_icon::setup(app)?;
            window_theme::apply_to_app(app.handle(), initial_appearance);
            if remember_window {
                window_placement::setup(app);
                for window in app.webview_windows().values() {
                    window.show()?;
                }
            }
            events::spawn_pump(app.handle().clone());
            favorites_watch::spawn(app.handle().clone());
            match mode {
                acceptance::AutorunMode::Acceptance => {
                    // The watchdog is what turns "rendered nothing" into a
                    // failure rather than a hang. The frontend starts the
                    // event probe only after its idle query measurements.
                    acceptance::spawn_watchdog();
                }
                acceptance::AutorunMode::Queue => {
                    acceptance::spawn_watchdog();
                    queue_loop::spawn(app.handle().clone(), queue_loop::QueueScenario::Full);
                }
                acceptance::AutorunMode::QueueRestart => {
                    acceptance::spawn_watchdog();
                    queue_loop::spawn(app.handle().clone(), queue_loop::QueueScenario::Restart);
                }
                acceptance::AutorunMode::Intro => {
                    // The watchdog is the only Rust-side involvement: unlike
                    // Queue/QueueRestart (driven entirely against
                    // `ShellState`), the intro's dismissal is frontend state
                    // (a Solid signal, a `<dialog>`) that only the frontend
                    // can observe — see `intro_autorun_requested` /
                    // `report_intro_result` in `acceptance.rs`.
                    acceptance::spawn_watchdog();
                }
                acceptance::AutorunMode::ThemeCycle => {
                    // Same shape as Intro: the DOM attribute and the
                    // `execute("ui.theme_cycle")` call both live in the
                    // frontend, so the watchdog is the only thing Rust needs
                    // to do here — see `theme_cycle_autorun_requested` /
                    // `report_theme_cycle_result` in `acceptance.rs`.
                    acceptance::spawn_watchdog();
                }
                acceptance::AutorunMode::Overlays => {
                    // Same shape as Intro / ThemeCycle: palette open state
                    // and the Hotlist re-query live in the frontend — see
                    // `overlays_autorun_requested` / `report_overlays_result`.
                    acceptance::spawn_watchdog();
                }
                acceptance::AutorunMode::LocationsMenu => {
                    // Same shape as Overlays: overlay open + Workspace
                    // re-query live in the frontend — see
                    // `locations_menu_autorun_requested` /
                    // `report_locations_menu_result`.
                    acceptance::spawn_watchdog();
                }
                acceptance::AutorunMode::ConfigUi => {
                    // Same shape as Overlays / LocationsMenu: the Config UI
                    // overlay's open state, the theme pick and the rebind all
                    // live in the frontend, which re-reads core after each —
                    // see `config_ui_autorun_requested` /
                    // `report_config_ui_result`.
                    acceptance::spawn_watchdog();
                }
                acceptance::AutorunMode::Viewer
                | acceptance::AutorunMode::QuickView
                | acceptance::AutorunMode::Find
                | acceptance::AutorunMode::MultiRename
                | acceptance::AutorunMode::Connections
                | acceptance::AutorunMode::ListingStall
                | acceptance::AutorunMode::Networking => {
                    // Fixtures seeded before ShellState::open (above). Frontend
                    // drives the product loop and reports via the matching
                    // `report_*_result` command.
                    acceptance::spawn_watchdog();
                }
                acceptance::AutorunMode::ContextMenu => {
                    acceptance::spawn_watchdog();
                }
                acceptance::AutorunMode::Off => {}
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bridge::dispatch_command,
            clipboard::clipboard_write,
            clipboard::clipboard_write_text,
            clipboard::clipboard_clear,
            clipboard::clipboard_read,
            clipboard::clipboard_finish,
            clipboard::clipboard_reconcile,
            drag_drop::drag_prepare,
            drag_drop::drag_start,
            drag_drop::drag_cancel,
            drag_drop::drag_claim,
            drag_drop::drag_finish,
            file_properties::show_system_properties,
            shell_menu::shell_menu_available,
            shell_menu::warm_system_shell_menu,
            shell_menu::show_system_shell_menu,
            shell_menu::cancel_system_shell_menu,
            file_type_icons::resolve_file_type_icons,
            file_type_icons::resolve_embedded_file_icons,
            editor_picker::pick_editor_executable,
            editor_picker::pick_terminal_executable,
            editor_picker::pick_folder,
            smb_signin::smb_server_sign_in,
            updates::update_check_automatic,
            updates::update_check,
            updates::update_skip,
            updates::update_open_release,
            bridge::run_query,
            bridge::queue_status,
            bridge::config_diagnostics,
            capacity::hydrate_pane_capacity,
            capacity::refresh_pane_capacity,
            acceptance::autorun_requested,
            acceptance::begin_acceptance_scroll,
            acceptance::report_acceptance,
            acceptance::intro_autorun_requested,
            acceptance::report_intro_result,
            acceptance::theme_cycle_autorun_requested,
            acceptance::report_theme_cycle_result,
            acceptance::overlays_autorun_requested,
            acceptance::report_overlays_result,
            acceptance::locations_menu_autorun_requested,
            acceptance::report_locations_menu_result,
            acceptance::config_ui_autorun_requested,
            acceptance::report_config_ui_result,
            acceptance::viewer_autorun_requested,
            acceptance::report_viewer_result,
            acceptance::quick_view_autorun_requested,
            acceptance::report_quick_view_result,
            acceptance::find_autorun_requested,
            acceptance::report_find_result,
            acceptance::multi_rename_autorun_requested,
            acceptance::report_multi_rename_result,
            acceptance::context_menu_autorun_requested,
            acceptance::report_context_menu_result,
            connections_autorun::connections_autorun_requested,
            connections_autorun::connections_autorun_fixture,
            connections_autorun::report_connections_result,
            listing_stall_autorun::listing_stall_autorun_requested,
            listing_stall_autorun::release_listing_stall_fault,
            listing_stall_autorun::report_listing_stall_result,
            networking_autorun::networking_autorun_requested,
            networking_autorun::networking_autorun_should_drive,
            networking_autorun::networking_autorun_fixture,
            networking_autorun::release_networking_discovery,
            networking_autorun::report_networking_result
        ]);

    // Playwright control server — only compiled in for e2e/CI builds.
    #[cfg(feature = "e2e-testing")]
    let builder = e2e_bridge::attach_plugin(builder);

    let mut context = tauri::generate_context!();
    // Native adapters validate bytes before IPC. Tauri's default handlers
    // otherwise probe dropped paths and publish unbounded native lists.
    for window in &mut context.config_mut().app.windows {
        window.drag_drop_enabled = false;
        window.theme = window_theme::native_theme(initial_appearance.theme);
        // Placed first, then shown, so it does not open in one spot and jump.
        window.visible = !remember_window;
    }
    builder
        .build(context)
        .map_err(|err| ShellError::Startup(err.to_string()))?
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                clipboard::clear_on_exit(app);
            }
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    /// The two halves of an IPC command live in different files.
    ///
    /// `#[tauri::command]` on a function in `bridge.rs` or `acceptance.rs`
    /// makes it *callable*; the `generate_handler!` list above makes it
    /// *reachable*. Nothing relates them: deleting one line from that list
    /// compiles, leaves every desktop test green, and turns the frontend's
    /// `invoke("…")` into a runtime error nobody sees until a user hits the
    /// feature. `bridge.rs` pins its own function definitions by reading its
    /// own source, which cannot catch this — the definition is still there
    /// (F51).
    ///
    /// So this relates the two. Both sides are *derived from the sources*: a
    /// hardcoded list of expected names would be a third place to forget, and
    /// would go stale exactly when a command is added.
    ///
    /// Rooted at `CARGO_MANIFEST_DIR` and walked, for the same reasons
    /// `bridge.rs`'s crate-wide scan is: the working directory differs between
    /// runners, and a module added tomorrow must be covered without anyone
    /// remembering to add it here.
    mod handler_registration {
        use super::BTreeMap;

        /// Does this line *open* a Tauri command attribute?
        ///
        /// A prefix test, not equality. `#[tauri::command]` is only the bare
        /// form; `#[tauri::command(rename_all = "snake_case")]` and
        /// `#[tauri::command(async)]` are ordinary usage and were invisible to
        /// an exact-line match, so a command written that way could be left
        /// out of `generate_handler!` with this guard still green (review
        /// finding 2).
        ///
        /// The bare `#[command]` form (under `use tauri::command`) is caught
        /// too: it is the same attribute, it is what a copy-paste from the
        /// Tauri docs produces, and treating it as ordinary would leave the
        /// hole open under a different spelling. False positives are not a
        /// risk worth trading for — a *different* `#[command]` macro in this
        /// crate would have to be named identically to Tauri's, and if one
        /// ever is, this guard failing loudly is the right way to find out.
        ///
        /// The needles are assembled from parts so that they do not appear
        /// literally on an executable line of `lib.rs` — this module is inside
        /// the tree being scanned.
        fn opens_command_attr(line: &str) -> bool {
            let trimmed = line.trim_start();
            let qualified = format!("#[{}::command", "tauri");
            let bare = format!("#[{}", "command");
            trimmed.starts_with(&qualified) || trimmed.starts_with(&bare)
        }

        /// A module's source with comments and its own `mod tests` removed.
        ///
        /// Doc comments in these files discuss the very tokens being searched
        /// for, and a comment naming a thing is not the thing.
        fn code_of(path: &std::path::Path) -> String {
            let text = std::fs::read_to_string(path).expect("readable module");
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
            code.split_once("mod tests")
                .map_or(code.clone(), |(before, _)| before.to_owned())
        }

        fn src_dir() -> std::path::PathBuf {
            std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))
        }

        /// Every `#[tauri::command]` function in the crate, by name, with the
        /// module that declares it.
        fn declared() -> BTreeMap<String, String> {
            let src = src_dir();
            let mut found = BTreeMap::new();

            let mut stack = vec![src.clone()];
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

                    let module = path
                        .strip_prefix(&src)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .into_owned();
                    let code = code_of(&path);
                    let lines: Vec<&str> = code.lines().collect();
                    for (index, line) in lines.iter().enumerate() {
                        if !opens_command_attr(line) {
                            continue;
                        }
                        // Skip anything between the attribute and the
                        // signature (further attributes, `#[allow]`, …).
                        let signature = lines[index + 1..]
                            .iter()
                            .find(|candidate| candidate.contains("fn "))
                            .unwrap_or_else(|| {
                                panic!(
                                    "{module}: a Tauri command attribute at line {} has no \
                                     function after it",
                                    index + 1
                                )
                            });
                        let name: String = signature
                            .split_once("fn ")
                            .expect("a line containing `fn `")
                            .1
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        assert!(
                            !name.is_empty(),
                            "{module}: could not read a command name out of {signature:?}"
                        );
                        found.insert(name, module.clone());
                    }
                }
            }
            found
        }

        /// Every entry of the `generate_handler!` list, by name, with the path
        /// it was written as.
        fn registered() -> BTreeMap<String, String> {
            let code = code_of(&src_dir().join("lib.rs"));
            let list = code
                .split_once("generate_handler![")
                .expect("lib.rs must register its commands with generate_handler!")
                .1
                .split_once(']')
                .expect("the generate_handler! list must be closed")
                .0;

            list.split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(|entry| {
                    let name = entry.rsplit("::").next().unwrap_or(entry).to_owned();
                    (name, entry.to_owned())
                })
                .collect()
        }

        /// Every `#[tauri::command]` in the crate is registered, and every
        /// registration names one that exists.
        #[test]
        fn the_invoke_handler_lists_exactly_the_crate_s_commands() {
            let declared = declared();
            let registered = registered();

            // A vacuous pass — both sides empty because the parsing broke —
            // would be the worst outcome here, since it looks like a green
            // guard. The crate has had more than ten commands since group 8.
            assert!(
                declared.len() > 10,
                "the scan found only {} `#[tauri::command]` functions; the parser is broken, \
                 not the crate",
                declared.len()
            );

            let unregistered: Vec<String> = declared
                .iter()
                .filter(|(name, _)| !registered.contains_key(*name))
                .map(|(name, module)| format!("{module}: {name}"))
                .collect();
            let dangling: Vec<String> = registered
                .iter()
                .filter(|(name, _)| !declared.contains_key(*name))
                .map(|(_, path)| path.clone())
                .collect();

            assert!(
                unregistered.is_empty(),
                "these `#[tauri::command]` functions are not in `generate_handler!` — they \
                 compile, every test stays green, and `invoke(\"…\")` fails at runtime for \
                 whoever calls them: {unregistered:?}"
            );
            assert!(
                dangling.is_empty(),
                "`generate_handler!` names commands that no longer exist: {dangling:?}"
            );
        }
    }
}
