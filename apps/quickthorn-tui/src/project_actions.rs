//! Project presentation dispatches captured identities; core owns paths and persistence.
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

impl App {
    pub(super) fn route_project_command(
        &mut self,
        id: String,
        args: serde_json::Value,
        binding_chord: Option<String>,
    ) -> FeedOutcome {
        let result = (|| {
            if id == "hotlist.project_add_favorite" && args.is_null() {
                self.open_favorites_picker()?;
                if let Some(picker) = self.favorites.as_mut() {
                    picker.project_source();
                }
                self.refresh_favorites_search()?;
                return Ok(FeedOutcome::Executed { id: id.clone() });
            }
            if id == "hotlist.project_show_file" {
                let args = if args.is_null() {
                    serde_json::json!(quickthorn_api::ProjectPlacesShowFileArgs {
                        context: self.query_folder_context()?.source,
                    })
                } else {
                    args
                };
                return self.run_folder_command(&id, args, binding_chord);
            }
            self.add_project_favorite(args, binding_chord)
        })();
        match result {
            Ok(outcome) => self.record_outcome(outcome),
            Err(error) => {
                let message = format_folder_error(&error);
                if let Some(picker) = self.favorites.as_mut() {
                    picker.suggestion_notice(message.clone(), true);
                }
                self.record_outcome(FeedOutcome::Failed { message })
            }
        }
    }

    fn add_project_favorite(
        &mut self,
        args: serde_json::Value,
        binding_chord: Option<String>,
    ) -> Result<FeedOutcome, ApiError> {
        let owns_selection = self.favorites.as_ref().is_some_and(|picker| {
            picker
                .pure_project_row()
                .is_some_and(|row| args["id"] == row.id)
                && args["context"] == serde_json::json!(picker.context().source)
        });
        let answer = self.shell.dispatch_command(Command::Execute {
            id: "hotlist.project_add_favorite".into(),
            args,
            binding_chord,
        })?;
        let Some(QueryResult::FavoriteMutation(receipt)) = answer else {
            return Err(api_internal(format!(
                "expected FavoriteMutation, got {answer:?}"
            )));
        };
        let id = receipt
            .record_id
            .ok_or_else(|| api_internal("Add returned no favorite identity".into()))?;
        if owns_selection {
            if let Some(picker) = self.favorites.as_mut() {
                picker.reveal_favorite(id);
                picker.suggestion_notice(
                    if receipt.changed {
                        "Saved favorite.".into()
                    } else {
                        "Favorite already saved.".into()
                    },
                    false,
                );
            }
            self.refresh_favorites_search()?;
        }
        Ok(FeedOutcome::Executed {
            id: "hotlist.project_add_favorite".into(),
        })
    }

    pub(super) fn handle_project_key(&mut self, event: KeyEvent) -> Option<FeedOutcome> {
        let picker = self.favorites.as_mut()?;
        if picker.project_diagnostics {
            if event.code == KeyCode::Esc {
                picker.project_diagnostics = false;
                return Some(FeedOutcome::Ignored);
            }
            if matches!(event.code, KeyCode::PageUp | KeyCode::PageDown) {
                picker.scroll_details(event.code == KeyCode::PageDown);
            }
            return Some(FeedOutcome::Ignored);
        }
        if picker.project_actions {
            picker.project_actions = false;
            match event.code {
                KeyCode::Esc => return Some(FeedOutcome::Ignored),
                KeyCode::Char('d') if event.modifiers.is_empty() => {
                    picker.project_diagnostics = true;
                    return Some(FeedOutcome::Ignored);
                }
                KeyCode::Char('s') if event.modifiers.is_empty() => {
                    let args = serde_json::json!(quickthorn_api::ProjectPlacesShowFileArgs {
                        context: picker.context().source.clone(),
                    });
                    return Some(self.route_project_command(
                        "hotlist.project_show_file".into(),
                        args,
                        None,
                    ));
                }
                KeyCode::Char('a') if event.modifiers.is_empty() => {
                    let Some(row) = picker.pure_project_row() else {
                        return Some(FeedOutcome::Ignored);
                    };
                    let args = serde_json::json!(quickthorn_api::ProjectPlaceAddFavoriteArgs {
                        context: picker.context().source.clone(),
                        id: quickthorn_api::ProjectPlaceIdentity(row.id.clone()),
                    });
                    return Some(self.route_project_command(
                        "hotlist.project_add_favorite".into(),
                        args,
                        None,
                    ));
                }
                _ => return Some(FeedOutcome::Ignored),
            }
        }
        if picker.project_state().is_some_and(|state| {
            matches!(
                state.status,
                quickthorn_api::ProjectPlacesStatus::Active
                    | quickthorn_api::ProjectPlacesStatus::Invalid
            )
        }) && (event.code == KeyCode::Menu
            || (event.code == KeyCode::F(10) && event.modifiers == KeyModifiers::SHIFT))
        {
            picker.project_actions = true;
            return Some(FeedOutcome::Ignored);
        }
        None
    }
}
