//! Workspace wiring for user-owned `commands.toml`, `Query::UserCommands`,
//! `Command::SaveUserCommands`, `Command::SetPinnedCommands`, and
//! `user_command.run` dispatch (`detached`, `terminal`, and `capture` via `CmdlineRuns`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use quickthorn_api::{
    ContextScope, PaneSide, SettingsSnapshot, UserCommandDefinition, UserCommandRunMode,
    UserCommandRunOutcome, UserCommandRunPlan, UserCommandRunRequest, UserCommandSnapshot,
    UserCommandsSnapshot,
};
use quickthorn_platform::process_runner::{
    cleanup_stale_list_files, materialize_list_file_arg, write_private_list_file, ListFileEncoding,
    PlaceholderListFileSpec, ProcessSpec, DEFAULT_STALE_LIST_FILE_AGE, USER_CMD_PATH_LIST_PREFIX,
};
use quickthorn_vfs::VfsProvider;

use super::Workspace;
use crate::user_commands::{
    expand_user_command, normalize_local_os_path, ExpansionContext, UserCommandsError,
    UserCommandsStore, USER_COMMANDS_FILENAME, USER_COMMAND_PIN_PREFIX,
};
use crate::{CoreError, Result};

fn prune_stale_user_cmd_list_files_once() {
    static PRUNED: OnceLock<()> = OnceLock::new();
    let _ = PRUNED.get_or_init(|| {
        let _ = cleanup_stale_list_files(
            &std::env::temp_dir(),
            USER_CMD_PATH_LIST_PREFIX,
            DEFAULT_STALE_LIST_FILE_AGE,
        );
    });
}

fn map_user_command_error(id: &str, err: UserCommandsError) -> CoreError {
    CoreError::InvalidArguments {
        id: id.to_owned(),
        message: err.to_string(),
    }
}

fn map_process_launch_error(
    id: &str,
    err: quickthorn_platform::process_runner::ProcessLaunchError,
) -> CoreError {
    CoreError::InvalidArguments {
        id: id.to_owned(),
        message: err.to_string(),
    }
}

fn stem_of_name(name: &str) -> String {
    Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| name.to_owned())
}

impl Workspace {
    fn user_commands_store(&self) -> Option<UserCommandsStore> {
        self.settings_store.as_ref().map(|store| {
            UserCommandsStore::new(store.path().with_file_name(USER_COMMANDS_FILENAME))
        })
    }

    fn current_pinned_commands(&self) -> Vec<String> {
        self.settings_store
            .as_ref()
            .and_then(|store| store.load().ok())
            .map(|s| s.ui.pinned_commands)
            .unwrap_or_default()
    }

    /// Snapshot of saved user commands from the user's `commands.toml` plus any
    /// load diagnostic and whether each command is pinned in `[ui] pinned_commands`.
    pub(crate) fn user_commands_snapshot(&self) -> UserCommandsSnapshot {
        let Some(store) = self.user_commands_store() else {
            return UserCommandsSnapshot {
                commands: Vec::new(),
                path: None,
                load_error: None,
            };
        };
        let path = Some(store.path().display().to_string());
        let pinned_set = self.current_pinned_commands();
        match store.load() {
            Ok(defs) => UserCommandsSnapshot {
                commands: defs
                    .into_iter()
                    .map(|def| {
                        let pin_id = format!("{USER_COMMAND_PIN_PREFIX}{}", def.id);
                        let pinned = pinned_set.iter().any(|entry| entry == &pin_id);
                        UserCommandSnapshot {
                            id: def.id,
                            title: def.title,
                            program: def.program,
                            args: def.args,
                            cwd: def.cwd,
                            run_mode: def.run_mode,
                            confirm: def.confirm,
                            pinned,
                        }
                    })
                    .collect(),
                path,
                load_error: None,
            },
            Err(err) => UserCommandsSnapshot {
                commands: Vec::new(),
                path,
                load_error: Some(err.to_string()),
            },
        }
    }

    /// Validate and atomically save the user-owned `commands.toml`.
    pub(crate) fn save_user_commands(
        &mut self,
        commands: Vec<UserCommandDefinition>,
    ) -> Result<UserCommandsSnapshot> {
        let store = self
            .user_commands_store()
            .ok_or_else(|| CoreError::SettingsIo("no settings store configured".into()))?;
        store
            .save(&commands)
            .map_err(|err| map_user_command_error("user_command.save", err))?;
        Ok(self.user_commands_snapshot())
    }

    /// Validate and persist `[ui] pinned_commands` in `settings.toml`.
    pub(crate) fn set_pinned_commands(
        &mut self,
        pinned_commands: Vec<String>,
    ) -> Result<SettingsSnapshot> {
        let validated =
            crate::settings::validate_pinned_commands(&pinned_commands).map_err(CoreError::from)?;
        let store = crate::dispatch::settings_store(self)?;
        let mut settings = store.load().map_err(CoreError::from)?;
        settings.ui.pinned_commands = validated;
        store.save(&settings).map_err(CoreError::from)?;
        Ok(settings.snapshot())
    }

    fn resolve_expansion_context(
        &self,
        scope: Option<&ContextScope>,
    ) -> Result<(PaneSide, ExpansionContext)> {
        let active_side = self.active_side();
        let inactive_side = active_side.other();

        if let Some(captured) = scope {
            self.validate_context_scope(captured.token)?;
        }

        let active_dir = self
            .active_tab()
            .file()
            .ok()
            .and_then(|file| self.mounts.project_os_path(file.path()).ok())
            .filter(|p| p.is_absolute())
            .map(|p| normalize_local_os_path(&p));

        let inactive_dir = self
            .column(inactive_side)
            .active()
            .file()
            .ok()
            .and_then(|file| self.mounts.project_os_path(file.path()).ok())
            .filter(|p| p.is_absolute())
            .map(|p| normalize_local_os_path(&p));

        let (cursor_path, cursor_name, selected_paths) = match scope {
            Some(captured) if captured.folder.is_some() => {
                if let Some(folder) = &captured.folder {
                    let capture = self.export_folder(folder)?;
                    let mut paths = Vec::new();
                    for entry in &capture.entries {
                        if let Some(os_path) = &entry.os_path {
                            paths.push(normalize_local_os_path(Path::new(os_path)));
                        }
                    }
                    let first_path = paths.first().cloned();
                    let first_name = capture.entries.first().map(|e| e.name.clone());
                    (first_path, first_name, paths)
                } else {
                    (None, None, Vec::new())
                }
            }
            Some(captured) if captured.parent_only => (active_dir.clone(), None, Vec::new()),
            _ => {
                let cursor_row = self.active_tab().file().ok().and_then(|file| {
                    if file.on_parent() {
                        None
                    } else {
                        file.cursor_row_within_epoch()
                    }
                });
                let cursor_name = cursor_row.as_ref().map(|r| r.name.clone());
                let cursor_path = match (&cursor_name, &active_dir) {
                    (Some(name), Some(dir)) => Some(dir.join(name)),
                    _ => None,
                };
                let selected_paths = match self.chosen_paths() {
                    Ok(chosen) => chosen
                        .iter()
                        .filter_map(|vp| {
                            self.mounts
                                .project_os_path(vp)
                                .ok()
                                .filter(|p| p.is_absolute())
                                .map(|p| normalize_local_os_path(&p))
                        })
                        .collect(),
                    Err(_) => Vec::new(),
                };
                (cursor_path, cursor_name, selected_paths)
            }
        };

        let cursor_stem = cursor_name.as_deref().map(stem_of_name);
        Ok((
            active_side,
            ExpansionContext {
                active_dir,
                inactive_dir,
                cursor_path,
                cursor_name,
                cursor_stem,
                selected_paths,
            },
        ))
    }

    /// Resolve, validate, confirm-check, and execute a saved user command.
    pub(crate) fn run_user_command(
        &mut self,
        request: UserCommandRunRequest,
    ) -> Result<UserCommandRunOutcome> {
        let store = self.user_commands_store().ok_or_else(|| {
            CoreError::SettingsIo("no settings store configured for user commands".into())
        })?;
        let defs = store
            .load()
            .map_err(|err| map_user_command_error("user_command.run", err))?;
        let def = defs
            .into_iter()
            .find(|d| d.id == request.id)
            .ok_or_else(|| CoreError::InvalidArguments {
                id: "user_command.run".to_owned(),
                message: format!("unknown user command `{}`", request.id),
            })?;

        let (pane, ctx) = self.resolve_expansion_context(request.scope.as_ref())?;
        let expanded = expand_user_command(&def, &ctx)
            .map_err(|err| map_user_command_error("user_command.run", err))?;

        let plan = UserCommandRunPlan {
            id: def.id.clone(),
            title: def.title.clone(),
            program: expanded.program.display().to_string(),
            args: expanded.display_args.clone(),
            cwd: expanded.cwd.as_ref().map(|p| p.display().to_string()),
            run_mode: def.run_mode,
            target_count: expanded.target_count,
            uses_list_file: expanded.list_file_paths.is_some(),
            dry_run: request.dry_run,
        };

        if request.dry_run {
            return Ok(UserCommandRunOutcome::DryRun { plan });
        }
        if def.confirm && !request.confirmed {
            return Ok(UserCommandRunOutcome::ConfirmationRequired { plan });
        }

        prune_stale_user_cmd_list_files_once();

        let placeholder_list_file =
            expanded
                .list_file_paths
                .clone()
                .map(|paths| PlaceholderListFileSpec {
                    prefix: USER_CMD_PATH_LIST_PREFIX.to_owned(),
                    encoding: ListFileEncoding::Utf8,
                    paths,
                    slots: expanded.list_file_slots.clone(),
                });

        match def.run_mode {
            UserCommandRunMode::Detached => {
                let spec = ProcessSpec {
                    program: expanded.program,
                    args: expanded.args,
                    windows_raw_args: Vec::new(),
                    cwd: expanded.cwd,
                    temp_list_file: None,
                    placeholder_list_file,
                };
                self.process_runner
                    .spawn_detached(&spec)
                    .map_err(|err| map_process_launch_error("user_command.run", err))?;
                Ok(UserCommandRunOutcome::LaunchedDetached { plan })
            }
            UserCommandRunMode::Capture => {
                let cwd_display = expanded
                    .cwd
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let spec = ProcessSpec {
                    program: expanded.program,
                    args: expanded.args,
                    windows_raw_args: Vec::new(),
                    cwd: expanded.cwd,
                    temp_list_file: None,
                    placeholder_list_file,
                };
                let handle = self
                    .process_runner
                    .spawn_capture(&spec)
                    .map_err(|err| map_process_launch_error("user_command.run", err))?;
                let label = format!("{} ({})", def.title, def.program);
                let run_id = self.start_external_capture(pane, label, cwd_display, handle)?;
                Ok(UserCommandRunOutcome::StartedCapture { plan, run_id })
            }
            UserCommandRunMode::Terminal => {
                let cwd: PathBuf = expanded.cwd.ok_or_else(|| CoreError::InvalidArguments {
                    id: "user_command.run".to_owned(),
                    message: format!(
                        "user command `{}` requires a local working directory for terminal mode",
                        def.id
                    ),
                })?;
                let mut final_args: Vec<OsString> = expanded.args;
                let mut created_list_file: Option<PathBuf> = None;
                if let Some(paths) = &expanded.list_file_paths {
                    let list_path = write_private_list_file(
                        &std::env::temp_dir(),
                        USER_CMD_PATH_LIST_PREFIX,
                        paths,
                        ListFileEncoding::Utf8,
                    )
                    .map_err(|err| map_process_launch_error("user_command.run", err))?;
                    for slot in &expanded.list_file_slots {
                        if let Some(arg) = final_args.get_mut(slot.arg_index) {
                            *arg = materialize_list_file_arg(&slot.segments, &list_path);
                        }
                    }
                    created_list_file = Some(list_path);
                }
                if let Err(err) = self.launch_external_terminal_command(
                    &cwd,
                    &expanded.program.to_string_lossy(),
                    &final_args,
                ) {
                    if let Some(path) = created_list_file {
                        let _ = std::fs::remove_file(path);
                    }
                    return Err(err);
                }
                Ok(UserCommandRunOutcome::LaunchedTerminal { plan })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use quickthorn_api::{
        Command, Query, QueryResult, UserCommandCwd, UserCommandDefinition, UserCommandRunMode,
        UserCommandRunOutcome, UserCommandRunRequest,
    };
    use quickthorn_platform::process_runner::FakeProcessRunner;
    use quickthorn_platform::shell::{FakeShellRun, OutputChunk, OutputStream};
    use quickthorn_vfs::{LocalProvider, MountTable, VPath};

    use crate::workspace::commands::build_registry;
    use crate::workspace::Workspace;
    use crate::{handle_command, handle_query, Keymap, SettingsStore};

    #[test]
    fn user_command_save_confirm_capture_and_detached_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let work_dir = dir.path().join("work");
        std::fs::create_dir_all(&work_dir).expect("mkdir work");
        std::fs::write(work_dir.join("notes.txt"), "hello").expect("write notes");
        let cfg_dir = dir.path().join("cfg");
        std::fs::create_dir_all(&cfg_dir).expect("mkdir cfg");

        let provider = Arc::new(LocalProvider::new(work_dir));
        let mut mounts = MountTable::new();
        mounts.mount(VPath::from_segments(Vec::new()), provider);
        let root = VPath::from_segments(Vec::new());
        let mut ws = Workspace::new(mounts, root.clone(), root).expect("workspace");
        ws.set_settings_store(SettingsStore::at(cfg_dir.join("settings.toml")));
        let registry = build_registry().expect("registry");
        let keymap = Keymap::default();

        let fake_runner = Arc::new(FakeProcessRunner::with_capture_runs([
            FakeShellRun::Output {
                chunks: vec![OutputChunk {
                    stream: OutputStream::Stdout,
                    bytes: b"M notes.txt\n".to_vec(),
                }],
                exit_code: 0,
            },
        ]));
        ws.set_process_runner(fake_runner.clone());

        let defs = vec![
            UserCommandDefinition {
                id: "git-status".to_owned(),
                title: "Git Status".to_owned(),
                program: "git".to_owned(),
                args: vec!["status".to_owned(), "-sb".to_owned()],
                cwd: UserCommandCwd::ActiveDir,
                run_mode: UserCommandRunMode::Capture,
                confirm: false,
            },
            UserCommandDefinition {
                id: "danger-push".to_owned(),
                title: "Git Push".to_owned(),
                program: "git".to_owned(),
                args: vec!["push".to_owned()],
                cwd: UserCommandCwd::ActiveDir,
                run_mode: UserCommandRunMode::Detached,
                confirm: true,
            },
        ];

        let saved = handle_command(
            &mut ws,
            &registry,
            Command::SaveUserCommands { commands: defs },
        )
        .expect("save user commands");
        assert!(matches!(saved, Some(QueryResult::UserCommands(s)) if s.commands.len() == 2));

        let _ = handle_command(
            &mut ws,
            &registry,
            Command::SetPinnedCommands {
                pinned_commands: vec!["user:git-status".to_owned()],
            },
        )
        .expect("pin git-status");

        let QueryResult::UserCommands(listed) =
            handle_query(Some(&mut ws), &registry, &keymap, Query::UserCommands)
                .expect("query user commands")
        else {
            panic!("expected UserCommands");
        };
        assert_eq!(listed.commands.len(), 2);
        assert!(listed.commands[0].pinned);
        assert!(!listed.commands[1].pinned);

        // Confirm-gated command returns ConfirmationRequired without spawning.
        let confirm_out = handle_command(
            &mut ws,
            &registry,
            Command::RunUserCommand(Box::new(UserCommandRunRequest {
                id: "danger-push".to_owned(),
                scope: None,
                dry_run: false,
                confirmed: false,
            })),
        )
        .expect("confirm required");
        assert!(matches!(
            confirm_out,
            Some(QueryResult::UserCommandOutcome(box_out))
                if matches!(*box_out, UserCommandRunOutcome::ConfirmationRequired { .. })
        ));
        assert!(fake_runner.recorded().is_empty());

        // Re-running with confirmed=true launches detached.
        let detached_out = handle_command(
            &mut ws,
            &registry,
            Command::RunUserCommand(Box::new(UserCommandRunRequest {
                id: "danger-push".to_owned(),
                scope: None,
                dry_run: false,
                confirmed: true,
            })),
        )
        .expect("confirmed detached run");
        assert!(matches!(
            detached_out,
            Some(QueryResult::UserCommandOutcome(box_out))
                if matches!(*box_out, UserCommandRunOutcome::LaunchedDetached { .. })
        ));
        assert_eq!(fake_runner.recorded().len(), 1);

        // Capture command spawns shell-free and registers in CmdlineRuns.
        let capture_out = handle_command(
            &mut ws,
            &registry,
            Command::RunUserCommand(Box::new(UserCommandRunRequest {
                id: "git-status".to_owned(),
                scope: None,
                dry_run: false,
                confirmed: false,
            })),
        )
        .expect("capture run starts");
        let Some(QueryResult::UserCommandOutcome(outcome)) = capture_out else {
            panic!("expected UserCommandOutcome");
        };
        let UserCommandRunOutcome::StartedCapture { run_id, .. } = *outcome else {
            panic!("expected StartedCapture");
        };
        let QueryResult::CmdlineRuns(runs) =
            handle_query(Some(&mut ws), &registry, &keymap, Query::CmdlineRuns)
                .expect("query cmdline runs")
        else {
            panic!("expected CmdlineRuns");
        };
        assert!(runs.runs.iter().any(|r| r.run == run_id));

        // Keymap Execute path (`user_command.run`) must return the exact same
        // UserCommandOutcome rather than dropping confirmation or capture run ids.
        let exec_confirm = handle_command(
            &mut ws,
            &registry,
            Command::Execute {
                id: "user_command.run".to_owned(),
                args: serde_json::json!({ "id": "danger-push" }),
                binding_chord: Some("Ctrl+Alt+P".to_owned()),
            },
        )
        .expect("Execute returns ConfirmationRequired");
        assert!(matches!(
            exec_confirm,
            Some(QueryResult::UserCommandOutcome(box_out))
                if matches!(*box_out, UserCommandRunOutcome::ConfirmationRequired { .. })
        ));
        assert_eq!(fake_runner.recorded().len(), 2);

        let exec_confirmed = handle_command(
            &mut ws,
            &registry,
            Command::Execute {
                id: "user_command.run".to_owned(),
                args: serde_json::json!({ "id": "danger-push", "confirmed": true }),
                binding_chord: Some("Ctrl+Alt+P".to_owned()),
            },
        )
        .expect("Execute confirmed detached");
        assert!(matches!(
            exec_confirmed,
            Some(QueryResult::UserCommandOutcome(box_out))
                if matches!(*box_out, UserCommandRunOutcome::LaunchedDetached { .. })
        ));
        assert_eq!(fake_runner.recorded().len(), 3);
    }
}
