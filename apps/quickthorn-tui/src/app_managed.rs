use crossterm::event::KeyEvent;
use quickthorn_api::{
    ApiError, Command, ManagedConfigEdit, ManagedLastReport, Query, QueryResult, QueueView,
};
use ratatui::{layout::Rect, Frame};

use super::{api_internal, format_actionable_api_error, managed_folders, App, FeedOutcome, UiMode};
use crate::{managed_settings, theme::TuiTheme};

pub(super) fn format_managed_startup_notice(report: &ManagedLastReport) -> Option<(String, bool)> {
    let mut parts = Vec::new();
    if report.ready_to_quarantine_count > 0 {
        let noun = if report.ready_to_quarantine_count == 1 {
            "folder"
        } else {
            "folders"
        };
        parts.push(format!(
            "{} {noun} ready to quarantine, {}",
            report.ready_to_quarantine_count,
            format_binary_size(report.ready_to_quarantine_bytes),
        ));
    }
    for warning in &report.low_free_space {
        parts.push(format!(
            "Low disk space in {}: {} free",
            warning.root,
            format_binary_size(warning.free_bytes),
        ));
    }
    if parts.is_empty() {
        return None;
    }
    Some((parts.join(" · "), !report.low_free_space.is_empty()))
}

fn format_binary_size(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.1} GB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

impl App {
    pub(super) fn open_managed_command(
        &mut self,
        id: String,
        args: serde_json::Value,
        binding_chord: Option<String>,
    ) -> FeedOutcome {
        let opened = self
            .dispatch_execute_with_origin(&id, args, binding_chord)
            .and_then(|()| {
                if id == "managed.storage" {
                    self.open_settings()?;
                    if let Some(action) = self
                        .settings
                        .as_mut()
                        .and_then(|screen| screen.open_storage())
                    {
                        self.apply_managed_settings_action(action);
                    }
                } else if id == "managed.tools" {
                    self.open_settings()?;
                    if let Some(settings) = &mut self.settings {
                        settings.open_managed_tools();
                    }
                } else {
                    self.managed_startup_notice = None;
                    let scan_root = self
                        .shell
                        .with_workspace(|ws, _, _| ws.active_pane_local_os_path())
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    self.managed_folders =
                        Some(managed_folders::ManagedFolders::with_scan_root(scan_root));
                    self.mode = UiMode::ManagedFolders;
                }
                Ok(())
            });
        self.record_outcome(match opened {
            Ok(()) => FeedOutcome::Executed { id },
            Err(error) => FeedOutcome::Failed {
                message: format_actionable_api_error(&error),
            },
        })
    }

    pub(super) fn query_managed(&self, query: Query) -> Result<QueryResult, ApiError> {
        self.shell.with_workspace(|workspace, registry, keymap| {
            quickthorn_core::handle_query(Some(workspace), registry, keymap, query)
        })
    }

    pub(super) fn handle_managed_key(&mut self, event: KeyEvent) -> FeedOutcome {
        let action = self
            .managed_folders
            .as_mut()
            .map_or(managed_folders::Action::Close, |view| {
                view.handle_key(event)
            });
        let result = match action {
            managed_folders::Action::Stay => return FeedOutcome::Ignored,
            managed_folders::Action::Close => {
                self.managed_folders = None;
                self.mode = UiMode::Normal;
                return FeedOutcome::Ignored;
            }
            managed_folders::Action::Operations => {
                let outcome =
                    self.route_resolved_command("queue.panel_open".into(), serde_json::Value::Null);
                if matches!(outcome, FeedOutcome::Executed { .. }) {
                    self.managed_folders = None;
                    self.switch_jobs_view(QueueView::History);
                } else if let FeedOutcome::Failed { message } = &outcome {
                    if let Some(view) = &mut self.managed_folders {
                        view.fail(message.clone());
                    }
                }
                return outcome;
            }
            managed_folders::Action::Execute(id, args) => (id, self.dispatch_execute(id, args)),
            managed_folders::Action::Intake(items) => {
                match self.query_managed(Query::ManagedIntake {
                    items,
                    dry_run: false,
                }) {
                    Ok(QueryResult::ManagedIntake(report)) => {
                        if let Some(view) = &mut self.managed_folders {
                            view.intake_completed(report);
                        }
                        return self.record_outcome(FeedOutcome::Executed {
                            id: "managed.intake".into(),
                        });
                    }
                    Ok(_) => {
                        return self.managed_error(api_internal(
                            "Quickthorn did not return the Scan & Move report.".into(),
                        ));
                    }
                    Err(error) => return self.managed_error(error),
                }
            }
        };
        let (id, result) = result;
        match result {
            Ok(()) => {
                if id == "managed.open" {
                    self.managed_folders = None;
                    self.mode = UiMode::Normal;
                } else if let Some(view) = &mut self.managed_folders {
                    view.executed(id);
                }
                self.record_outcome(FeedOutcome::Executed { id: id.into() })
            }
            Err(error) => self.managed_error(error),
        }
    }

    fn managed_error(&mut self, error: ApiError) -> FeedOutcome {
        let message = format_actionable_api_error(&error);
        if let Some(view) = &mut self.managed_folders {
            view.fail(message.clone());
        }
        self.record_outcome(FeedOutcome::Failed { message })
    }

    pub(super) fn draw_managed_folders(&mut self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        let Some(mut view) = self.managed_folders.take() else {
            return;
        };
        if view.waiting_for_operation() {
            match self.query_managed(Query::ManagedMutation) {
                Ok(QueryResult::ManagedMutation(mutation)) => view.mutation(mutation),
                Ok(_) => {
                    view.operation_error("Quickthorn did not return the operation status.".into())
                }
                Err(error) => view.operation_error(format_actionable_api_error(&error)),
            }
        }
        if let Some(query) = view.query() {
            match self.query_managed(query) {
                Ok(reply) => view.accept(reply),
                Err(error) => view.fail(format_actionable_api_error(&error)),
            }
        }
        view.draw(frame, area, theme);
        self.managed_folders = Some(view);
    }

    pub(super) fn query_managed_settings(
        &self,
    ) -> Result<quickthorn_api::ManagedSettingsSnapshot, ApiError> {
        match self.query_managed(Query::ManagedSettings)? {
            QueryResult::ManagedSettings(settings) => Ok(settings),
            _ => Err(api_internal("expected ManagedSettings".into())),
        }
    }

    fn edit_managed_settings(
        &self,
        edit: ManagedConfigEdit,
        dry_run: bool,
    ) -> Result<(), ApiError> {
        match self
            .shell
            .dispatch_command(Command::EditManagedSettings { edit, dry_run })?
        {
            Some(QueryResult::ManagedSettingsChange(change)) if change.dry_run == dry_run => Ok(()),
            _ => Err(api_internal(
                "Quickthorn did not confirm the managed settings change.".into(),
            )),
        }
    }

    pub(super) fn apply_managed_settings_action(&mut self, action: managed_settings::Action) {
        use managed_settings::Action;
        match action {
            Action::Validate(edit, advance) => {
                match self.edit_managed_settings(edit.clone(), true) {
                    Ok(()) if advance && edit.affects_retention() => {
                        if let Some(screen) = &mut self.settings {
                            screen.managed_mut().review_retention(edit);
                        }
                    }
                    Ok(()) if advance && matches!(edit, ManagedConfigEdit::Set { .. }) => {
                        self.save_managed_setting(edit);
                    }
                    Ok(()) => {
                        if let Some(screen) = &mut self.settings {
                            screen.managed_mut().validated(advance);
                        }
                    }
                    Err(error) => self.managed_settings_error(error),
                }
            }
            Action::Save(edit) => self.save_managed_setting(edit),
            Action::SetSchedule(enabled) => {
                match self
                    .shell
                    .dispatch_command(Command::SetManagedSchedule { enabled })
                {
                    Ok(Some(QueryResult::ManagedSchedule(_))) => {
                        if let Some(screen) = &mut self.settings {
                            screen.managed_mut().schedule_saved(enabled);
                        }
                        self.reload_managed_settings();
                    }
                    Ok(_) => self.managed_settings_error(api_internal(
                        "Quickthorn did not confirm the daily check change.".into(),
                    )),
                    Err(error) => self.managed_settings_error(error),
                }
            }
            Action::Storage(request) => {
                let store = self
                    .shell
                    .with_workspace(|workspace, _, _| workspace.managed_store_handle());
                let Ok(store) = store else {
                    return self
                        .managed_settings_error(api_internal("Storage unavailable.".into()));
                };
                let (tx, rx) = std::sync::mpsc::channel();
                match std::thread::Builder::new()
                    .name("developer-storage".into())
                    .spawn(move || {
                        let _ = tx.send(store.protect(&request));
                    }) {
                    Ok(_) => self.storage_work = Some(rx),
                    Err(e) => self.managed_settings_error(api_internal(e.to_string())),
                }
            }
            Action::Wiring(request) => match self.query_managed(Query::ManagedWiring { request }) {
                Ok(QueryResult::ManagedWiring(report)) => {
                    if let Some(screen) = &mut self.settings {
                        screen.managed_mut().wiring_report(report);
                    }
                }
                Ok(_) => self.managed_settings_error(api_internal(
                    "Quickthorn did not return tool wiring status.".into(),
                )),
                Err(error) => self.managed_settings_error(error),
            },
            Action::Reload => self.reload_managed_settings(),
        }
    }

    fn save_managed_setting(&mut self, edit: ManagedConfigEdit) {
        if matches!(edit, ManagedConfigEdit::RemoveRoot { .. }) {
            if let Err(error) = self.edit_managed_settings(edit.clone(), true) {
                self.managed_settings_error(error);
                return;
            }
        }
        match self.edit_managed_settings(edit.clone(), false) {
            Ok(()) => {
                if let Some(screen) = &mut self.settings {
                    screen.managed_saved(&edit);
                }
                self.reload_managed_settings();
            }
            Err(error) => self.managed_settings_error(error),
        }
    }

    fn reload_managed_settings(&mut self) {
        let snapshot = self
            .query_managed_settings()
            .map_err(|error| format_actionable_api_error(&error));
        if let Some(screen) = &mut self.settings {
            screen.install_managed(snapshot);
        }
    }

    fn managed_settings_error(&mut self, error: ApiError) {
        if let Some(screen) = &mut self.settings {
            screen
                .managed_mut()
                .failed(format_actionable_api_error(&error));
        }
    }

    pub(super) fn poll_managed_settings(&mut self) {
        if let Some(work) = self.storage_work.as_ref() {
            match work.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                result => {
                    self.storage_work = None;
                    match result {
                        Ok(Ok(report)) => {
                            if let Some(screen) = &mut self.settings {
                                screen.managed_mut().storage_report(report);
                            }
                        }
                        Ok(Err(reason)) => self.managed_settings_error(api_internal(reason)),
                        Err(_) => self
                            .managed_settings_error(api_internal("Storage worker stopped.".into())),
                    }
                }
            }
        }
        let validation = self
            .settings
            .as_mut()
            .and_then(|screen| screen.managed_mut().validation_due());
        if let Some(action) = validation {
            self.apply_managed_settings_action(action);
        }
        let query = self
            .settings
            .as_mut()
            .and_then(|screen| screen.managed_mut().preview_query());
        let Some(query) = query else {
            return;
        };
        match self.query_managed(query) {
            Ok(QueryResult::ManagedReportWindow(preview)) => {
                if let Some(screen) = &mut self.settings {
                    screen.managed_mut().preview(preview);
                }
            }
            Ok(_) => self.managed_settings_error(api_internal(
                "Quickthorn did not return the location preview.".into(),
            )),
            Err(error) => self.managed_settings_error(error),
        }
    }
}
