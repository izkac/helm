//! Picker-scoped suggestion actions; all mutations go through shared dispatch.
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

impl App {
    pub(super) fn clear_suggestions_from_settings(&mut self) {
        let result = self.shell.dispatch_command(Command::Execute {
            binding_chord: None,
            id: "folders.clear_suggestions".into(),
            args: serde_json::json!({}),
        });
        if let Some(screen) = self.settings.as_mut() {
            match result {
                Ok(Some(QueryResult::ClearSuggestions(outcome))) => {
                    screen.suggestion_status(Some(format!("{} folders cleared.", outcome.removed)))
                }
                Ok(other) => screen
                    .fail_validation(format!("Unexpected Clear suggestions result: {other:?}")),
                Err(error) => screen.fail_validation(format_actionable_api_error(&error)),
            }
        }
    }
    pub(super) fn query_suggestions_status(
        &self,
    ) -> Result<quickthorn_api::FolderSuggestionsWindow, ApiError> {
        self.shell.with_workspace(|ws, reg, km| {
            match handle_query(
                Some(ws),
                reg,
                km,
                Query::FolderSuggestions { offset: 0, len: 0 },
            )? {
                QueryResult::FolderSuggestions(window) => Ok(window),
                other => Err(api_internal(format!(
                    "expected FolderSuggestions, got {other:?}"
                ))),
            }
        })
    }

    /// Follow the published suggestions snapshot while the picker is open.
    ///
    /// Core replaces that snapshot from its background recheck, for example
    /// after another process clears the file. The query reads only memory.
    /// A selected suggestion that vanishes leaves nothing selected, so Enter
    /// never falls through to another row.
    pub(super) fn observe_suggestions(&mut self) -> bool {
        let Some(picker) = self.favorites.as_ref() else {
            return false;
        };
        let Ok(window) = self.query_suggestions_status() else {
            return false;
        };
        if !picker.suggestions_changed(&window) {
            return false;
        }
        let selected = picker
            .suggestion_row()
            .map(|_| picker.selected_id().map(str::to_owned));
        if let Some(picker) = self.favorites.as_mut() {
            picker.apply_suggestions_status(&window);
        }
        if let Err(error) = self.refresh_favorites_search() {
            self.last_error = Some(format_api_error(&error));
            return true;
        }
        if let (Some(before), Some(picker)) = (selected, self.favorites.as_mut()) {
            if picker.selected_id().map(str::to_owned) != before {
                picker.clear_suggestion_selection();
            }
        }
        true
    }

    fn refresh_suggestions_status(&mut self) -> Result<(), ApiError> {
        let window = self.query_suggestions_status()?;
        if let Some(picker) = self.favorites.as_mut() {
            picker.apply_suggestions_status(&window);
        }
        Ok(())
    }

    pub(super) fn handle_suggestion_key(&mut self, event: KeyEvent) -> Option<FeedOutcome> {
        let picker = self.favorites.as_mut()?;
        if picker.suggestion_actions() {
            let action = match event.code {
                KeyCode::Esc => {
                    picker.ask_suggestion_actions(false);
                    return Some(FeedOutcome::Ignored);
                }
                KeyCode::Char(ch) if event.modifiers.is_empty() => ch,
                _ => return Some(FeedOutcome::Ignored),
            };
            if matches!(action, 'f' | 'n' | 'a') {
                picker.ask_suggestion_actions(false);
                return Some(self.mutate_suggestion(action));
            }
            if matches!(action, 'd' | 's') && picker.project_visible() {
                picker.ask_suggestion_actions(false);
                picker.project_actions = true;
                return self.handle_project_key(event);
            }
            return Some(FeedOutcome::Ignored);
        }
        if picker.forget_offer().is_some()
            && event.code == KeyCode::Char('f')
            && event.modifiers.is_empty()
        {
            return Some(self.mutate_suggestion('f'));
        }
        if picker.suggestion_row().is_some()
            && (event.code == KeyCode::Menu
                || (event.code == KeyCode::F(10) && event.modifiers == KeyModifiers::SHIFT))
        {
            picker.ask_suggestion_actions(true);
            return Some(FeedOutcome::Ignored);
        }
        None
    }

    fn mutate_suggestion(&mut self, action: char) -> FeedOutcome {
        let Some((row, revision)) = self.favorites.as_ref().and_then(|picker| {
            Some((
                picker
                    .forget_offer()
                    .or_else(|| picker.suggestion_row())?
                    .clone(),
                picker.store_revision()?.to_string(),
            ))
        }) else {
            return FeedOutcome::Ignored;
        };
        let (command, args) = if action == 'a' {
            (
                "hotlist.add",
                serde_json::json!({
                    "record": quickthorn_api::FavoriteRecord::folder("", &row.name, row.target),
                    "expected_revision": revision,
                }),
            )
        } else {
            (
                "folders.forget_suggestion",
                serde_json::json!({
                    "path": row.target, "exclude": action == 'n',
                }),
            )
        };
        let result = self
            .shell
            .dispatch_command(Command::Execute {
                binding_chord: None,
                id: command.into(),
                args,
            })
            .and_then(|answer| match answer {
                Some(QueryResult::FavoriteMutation(_)) if action == 'a' => Ok(false),
                Some(QueryResult::ForgetSuggestion(outcome)) if action != 'a' => Ok(outcome
                    == quickthorn_api::ForgetSuggestionOutcome::ForgottenAndExcludedPurgePending),
                other => Err(api_internal(format!(
                    "unexpected suggestion action result: {other:?}"
                ))),
            });
        let pending = match result {
            Ok(pending) => pending,
            Err(error) => {
                let message = format_folder_error(&error);
                if let Some(picker) = self.favorites.as_mut() {
                    picker.suggestion_notice(message.clone(), true);
                }
                return self.record_outcome(FeedOutcome::Failed { message });
            }
        };
        if let Some(picker) = self.favorites.as_mut() {
            picker.clear_suggestion_selection();
            let message = match action {
                'a' => format!("Saved favorite {}.", row.name),
                'n' if pending => {
                    "Matching suggestions are hidden and will be removed at the next save.".into()
                }
                'n' => format!("{} will not be suggested again.", row.name),
                _ => format!("Forgot suggestion {}.", row.name),
            };
            picker.suggestion_notice(message, false);
        }
        if let Err(error) = self
            .refresh_suggestions_status()
            .and_then(|()| self.refresh_favorites_search())
        {
            return self.record_outcome(FeedOutcome::Failed {
                message: format_actionable_api_error(&error),
            });
        }
        self.record_outcome(FeedOutcome::Executed { id: command.into() })
    }
}

pub(super) fn settings_outcome_message(answer: Option<&QueryResult>) -> Option<String> {
    let QueryResult::SuggestionSettingsUpdated {
        disabled,
        purge,
        fresh,
        ..
    } = answer?
    else {
        return None;
    };
    if let Some(transition) = disabled {
        return Some(match transition {
            quickthorn_api::SuggestionSettingsTransition::Deleted {} => "Learned folders were deleted.".into(),
            quickthorn_api::SuggestionSettingsTransition::Remaining { paths } => format!(
                "Suggestions are off, but these files could not be deleted yet: {}. Quickthorn retries the next time it starts.", paths.join(", "),
            ),
        });
    }
    if let Some(purge) = purge {
        return Some(match purge {
            quickthorn_api::ExclusionPurgeOutcome::Completed => {
                "Matching suggestions were removed.".into()
            }
            quickthorn_api::ExclusionPurgeOutcome::Pending => {
                "Matching suggestions are hidden and will be removed at the next save.".into()
            }
        });
    }
    fresh.then(|| "Suggestions are on. Quickthorn starts learning from your next visits.".into())
}
