//! Favorite places in the terminal: pair rows, group tabs, Add both panes and
//! Undo open. Every action is a shared command; this file issues it and shows
//! what core answered. It keeps no store, ranking or activation logic.
use super::*;
use crate::places::{GroupSummary, PlaceFeedback};
use quickthorn_api::{FolderOpenMode, GroupOpenResult, PairOpenMode, PairOpenResult};

impl App {
    fn place_answer(
        &mut self,
        id: &str,
        args: serde_json::Value,
    ) -> Result<Option<QueryResult>, ApiError> {
        self.cancel_dynamic_command();
        self.cancel_dynamic_detail(true);
        if let Some(result) = self.perform_place_activation(id, &args)? {
            return Ok(Some(result));
        }
        self.shell.dispatch_command(Command::Execute {
            binding_chord: None,
            id: id.into(),
            args,
        })
    }

    /// One record by its ID, however many records precede it in the store.
    pub(super) fn favorite_entry(&self, id: &str) -> Option<quickthorn_api::HotlistEntry> {
        self.shell.with_workspace(|ws, registry, keymap| {
            match handle_query(
                Some(ws),
                registry,
                keymap,
                Query::Favorite { id: id.into() },
            ) {
                Ok(QueryResult::Hotlist(window)) => window.entries.into_iter().next(),
                _ => None,
            }
        })
    }

    fn pair_sides_of(&self, id: &str) -> Option<(String, [String; 2])> {
        let entry = self.favorite_entry(id)?;
        let pair = entry.pair?;
        Some((
            entry.name,
            [
                pair.left.path.as_str().to_string(),
                pair.right.path.as_str().to_string(),
            ],
        ))
    }

    pub(super) fn pair_feedback(&self, result: &PairOpenResult) -> PlaceFeedback {
        let (name, paths) = self
            .pair_sides_of(&result.id)
            .unwrap_or_else(|| (result.id.clone(), ["left".into(), "right".into()]));
        places::describe_pair(result, &name, [&paths[0], &paths[1]])
    }

    fn group_feedback(&self, summary: &GroupSummary<'_>, group_id: &str) -> PlaceFeedback {
        // Each mentioned record is resolved by its own ID, never from a page.
        let names: std::collections::HashMap<String, String> = summary
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .chain(summary.skipped_pair_ids.iter().map(String::as_str))
            .filter_map(|id| Some((id.to_string(), self.favorite_entry(id)?.name)))
            .collect();
        let group = self
            .query_hotlist("")
            .ok()
            .and_then(|window| {
                window
                    .groups
                    .into_iter()
                    .find(|group| group.id == group_id)
                    .map(|group| group.name)
            })
            .unwrap_or_else(|| group_id.to_string());
        let name_of =
            |id: &str| -> String { names.get(id).cloned().unwrap_or_else(|| id.to_string()) };
        places::describe_group(summary, &name_of, &group)
    }

    pub(super) fn group_open_feedback(&self, result: &GroupOpenResult) -> PlaceFeedback {
        self.group_feedback(
            &GroupSummary {
                entries: &result.entries,
                not_attempted: result.not_attempted,
                skipped_pair_ids: &result.skipped_pair_ids,
                skipped_pairs: result.skipped_pairs,
                pane: Some(result.pane),
                undo_available: result.undo_available,
            },
            &result.group_id,
        )
    }

    /// Where to find Undo open, from the effective scoped binding.
    pub(super) fn undo_hint(&self) -> String {
        places::undo_open_hint(
            self.picker_bindings()
                .and_then(|bindings| bindings.undo_open)
                .as_deref(),
        )
    }

    fn undo_notice(feedback: &PlaceFeedback) -> String {
        match feedback.lines.first() {
            Some(line) => format!("{}: {}", feedback.title, line.text),
            None => feedback.title.clone(),
        }
    }

    /// A pair, group or Undo open result that arrived through a shortcut, the
    /// palette or the quick menu: shown in the status line. False for any other
    /// answer.
    pub(super) fn note_place_answer(&mut self, answer: &QueryResult) -> bool {
        let notice = match answer {
            QueryResult::PairOpen(result) => self.pair_feedback(result).status(&self.undo_hint()),
            QueryResult::GroupOpen(result) => {
                self.group_open_feedback(result).status(&self.undo_hint())
            }
            QueryResult::UndoOpen(result) => Self::undo_notice(&places::describe_undo(result)),
            _ => return false,
        };
        self.place_notice = Some(notice);
        true
    }

    /// Show a finished activation: a clean open closes the picker and leaves
    /// its summary in the status line; anything else keeps the picker, its
    /// query and its selection, and lists each side or entry.
    fn show_place_feedback(&mut self, feedback: PlaceFeedback, close_when_clean: bool) {
        self.place_notice = Some(feedback.status(&self.undo_hint()));
        self.last_error = None;
        if close_when_clean && feedback.clean() {
            self.favorites = None;
            self.pending_chords.clear();
            self.mode = UiMode::Normal;
        } else if let Some(picker) = self.favorites.as_mut() {
            picker.set_feedback(Some(feedback));
        }
    }

    fn place_failure(&mut self, feedback: PlaceFeedback) -> FeedOutcome {
        let message = feedback.status(&self.undo_hint());
        self.place_notice = Some(message.clone());
        if let Some(picker) = self.favorites.as_mut() {
            picker.set_feedback(Some(feedback));
        }
        FeedOutcome::Failed { message }
    }

    fn generic_place_failure(&mut self, title: String, error: &ApiError) -> FeedOutcome {
        let text = match error.action.as_deref().filter(|action| !action.is_empty()) {
            Some(action) => format!("{} - {action}", error.reason),
            None => error.reason.clone(),
        };
        self.place_failure(PlaceFeedback::failure(title, text))
    }

    pub(super) fn open_selected_pair(&mut self, mode: PairOpenMode, swap: bool) -> FeedOutcome {
        let Some((pair, context)) = self
            .favorites
            .as_ref()
            .and_then(|picker| Some((picker.selected_pair()?.clone(), picker.context().clone())))
        else {
            return FeedOutcome::Ignored;
        };
        let paths = [
            pair.left.path.as_str().to_string(),
            pair.right.path.as_str().to_string(),
        ];
        let mut args = serde_json::json!({
            "id": pair.id, "context": context, "pair_mode": mode, "swap": swap,
        });
        if pair.left.dynamic.is_some() || pair.right.dynamic.is_some() {
            let expected = self.favorites.as_ref().and_then(|picker| {
                let side_target = |side, row: &quickthorn_api::FavoritePairSideRow| {
                    if row.dynamic.is_none() {
                        return Some(row.target.clone());
                    }
                    picker
                        .resolutions
                        .iter()
                        .find_map(|r| match (&r.source, &r.outcome) {
                            (
                                quickthorn_api::DynamicResolveSource::Favorite {
                                    id,
                                    side: Some(s),
                                },
                                Some(quickthorn_api::DynamicResolutionOutcome::Resolved {
                                    destination,
                                }),
                            ) if id == &pair.id && *s == side => Some(destination.target.clone()),
                            _ => None,
                        })
                };
                Some(quickthorn_api::DynamicPairExpectation {
                    left: side_target(quickthorn_api::PairSide::Left, &pair.left)?,
                    right: side_target(quickthorn_api::PairSide::Right, &pair.right)?,
                })
            });
            let displayed = self.favorites.as_ref().is_some_and(|picker| picker.resolutions.iter().any(|r| matches!(&r.source, quickthorn_api::DynamicResolveSource::Favorite { id, side: Some(_) } if id == &pair.id) && matches!(r.outcome, Some(quickthorn_api::DynamicResolutionOutcome::Resolved { .. }))));
            if displayed && expected.is_none() {
                let message = "Show both targets before opening this pair.".to_string();
                if let Some(picker) = self.favorites.as_mut() {
                    picker.set_feedback(Some(PlaceFeedback::notice(&message)));
                }
                self.last_error = None;
                return FeedOutcome::Failed { message };
            }
            args["expected_pair"] = serde_json::json!(expected);
            self.folder_intent = self.folder_intent.saturating_add(1);
            args["intent"] = serde_json::json!(format!("tui-pair-{}", self.folder_intent));
            args["generation"] = serde_json::json!(self.folder_intent);
            return self.start_dynamic_command("hotlist.go", args);
        }
        match self.place_answer("hotlist.go", args) {
            Ok(Some(QueryResult::PairOpen(result))) => {
                let feedback = places::describe_pair(&result, &pair.name, [&paths[0], &paths[1]]);
                self.show_place_feedback(feedback, true);
                FeedOutcome::Executed {
                    id: "hotlist.go".into(),
                }
            }
            Ok(other) => self.place_failure(PlaceFeedback::failure(
                format!("Pair {} could not open", pair.name),
                format!("expected PairOpen, got {other:?}"),
            )),
            Err(error) => match places::pair_failure(&error, &pair.name, [&paths[0], &paths[1]]) {
                Some(feedback) => self.place_failure(feedback),
                None => {
                    self.generic_place_failure(format!("Pair {} could not open", pair.name), &error)
                }
            },
        }
    }

    /// Fold the group the selection is in, or unfold the selected heading. Core
    /// remembers it; the picker only follows.
    pub(super) fn fold_selected_group(&mut self, folded: bool) -> FeedOutcome {
        let Some(id) = self
            .favorites
            .as_ref()
            .and_then(|picker| picker.fold_target(folded))
        else {
            return FeedOutcome::Ignored;
        };
        let args = serde_json::json!({ "folded": folded, "group_ids": [id] });
        if let Err(error) = self.place_answer("hotlist.fold_groups", args) {
            return self.generic_place_failure("The group could not be folded".into(), &error);
        }
        if let Some(picker) = self.favorites.as_mut() {
            picker.follow_fold(id, folded);
        }
        match self.refresh_favorites_search() {
            Ok(()) => FeedOutcome::Executed {
                id: "hotlist.fold_groups".into(),
            },
            Err(error) => FeedOutcome::Failed {
                message: format_api_error(&error),
            },
        }
    }

    /// Open the group in reach as tabs; a group over the limit asks first.
    pub(super) fn open_selected_group(&mut self) -> FeedOutcome {
        let Some(group) = self
            .favorites
            .as_ref()
            .and_then(|picker| picker.group_in_reach().cloned())
        else {
            return FeedOutcome::Ignored;
        };
        if group.eligible > places::GROUP_TAB_LIMIT {
            if let Some(picker) = self.favorites.as_mut() {
                picker.ask_truncation(Some(GroupAsk {
                    group_id: group.id,
                    name: group.name,
                    eligible: group.eligible,
                    limit: places::GROUP_TAB_LIMIT,
                }));
            }
            return FeedOutcome::Ignored;
        }
        self.run_group_open(&group.id, &group.name, false)
    }

    fn run_group_open(&mut self, group_id: &str, name: &str, accept: bool) -> FeedOutcome {
        let Some(context) = self
            .favorites
            .as_ref()
            .map(|picker| picker.context().clone())
        else {
            return FeedOutcome::Ignored;
        };
        self.folder_intent = self.folder_intent.saturating_add(1);
        let args = serde_json::json!({
            "group_id": group_id, "context": context, "accept_truncation": accept,
            "intent": format!("tui-group-{}", self.folder_intent), "generation": self.folder_intent,
        });
        if self.shell.with_workspace(|ws, _, _| {
            ws.hotlist().entries().iter().any(|entry| {
                entry.group_id.as_deref() == Some(group_id)
                    && entry.folder_target().is_some_and(|target| {
                        matches!(
                            target,
                            quickthorn_api::FavoriteTarget::Template { .. }
                                | quickthorn_api::FavoriteTarget::RemoteTemplate { .. }
                        )
                    })
            })
        }) {
            return self.start_dynamic_command("hotlist.open_group", args);
        }
        match self.place_answer("hotlist.open_group", args) {
            Ok(Some(QueryResult::GroupOpen(result))) => {
                let feedback = self.group_open_feedback(&result);
                self.show_place_feedback(feedback, true);
                FeedOutcome::Executed {
                    id: "hotlist.open_group".into(),
                }
            }
            Ok(other) => self.place_failure(PlaceFeedback::failure(
                format!("Group {name} could not open"),
                format!("expected GroupOpen, got {other:?}"),
            )),
            Err(ApiError {
                kind: quickthorn_api::ApiErrorKind::GroupExceedsTabLimit { eligible, limit },
                ..
            }) => {
                if let Some(picker) = self.favorites.as_mut() {
                    picker.ask_truncation(Some(GroupAsk {
                        group_id: group_id.into(),
                        name: name.into(),
                        eligible,
                        limit,
                    }));
                }
                FeedOutcome::Ignored
            }
            Err(ApiError {
                kind: quickthorn_api::ApiErrorKind::GroupNothingOpened(detail),
                ..
            }) => {
                let feedback = self.group_feedback(
                    &GroupSummary {
                        entries: &detail.entries,
                        not_attempted: detail.not_attempted,
                        skipped_pair_ids: &[],
                        skipped_pairs: detail.skipped_pairs,
                        pane: None,
                        undo_available: false,
                    },
                    group_id,
                );
                self.place_failure(feedback)
            }
            Err(error) => {
                let text = places::place_error_text(&error);
                self.generic_place_failure(
                    format!("Group {name} could not open"),
                    &ApiError {
                        reason: text.unwrap_or_else(|| error.reason.clone()),
                        ..error
                    },
                )
            }
        }
    }

    /// `y` or Enter opens the first sixteen; `n` or Esc leaves the group closed.
    pub(super) fn handle_truncation_key(
        &mut self,
        event: crossterm::event::KeyEvent,
    ) -> Option<FeedOutcome> {
        use crossterm::event::KeyCode;
        let ask = self.favorites.as_ref()?.truncation()?.clone();
        Some(match event.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                if let Some(picker) = self.favorites.as_mut() {
                    picker.ask_truncation(None);
                }
                self.run_group_open(&ask.group_id, &ask.name, true)
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                if let Some(picker) = self.favorites.as_mut() {
                    picker.ask_truncation(None);
                }
                FeedOutcome::Ignored
            }
            _ => FeedOutcome::Ignored,
        })
    }

    /// Enter on a pair row or a folded heading; folder rows keep their own activation.
    pub(super) fn activate_place_selection(&mut self, mode: FolderOpenMode) -> Option<FeedOutcome> {
        let picker = self.favorites.as_ref()?;
        let is_pair = picker.selected_pair().is_some();
        if !is_pair && picker.selected_group().is_none() {
            return None;
        }
        // Pairs and groups have no existing tab to switch to.
        if mode == FolderOpenMode::SwitchTab {
            return Some(FeedOutcome::Ignored);
        }
        Some(match mode {
            _ if is_pair => self.open_selected_pair(PairOpenMode::NewTabs, false),
            FolderOpenMode::Current => self.fold_selected_group(false),
            FolderOpenMode::NewTab => self.open_selected_group(),
            _ => FeedOutcome::Ignored,
        })
    }

    /// Copy here and Move here need one folder; a pair has two and a group many.
    pub(super) fn refuse_place_transfer(&mut self) -> bool {
        let Some(picker) = self.favorites.as_mut() else {
            return false;
        };
        if picker.selected_pair().is_none() && picker.selected_group().is_none() {
            return false;
        }
        picker.set_feedback(Some(PlaceFeedback::failure(
            "Copy here and Move here need a folder row".to_string(),
            "A pair has two folders and a group has many; choose a folder row.".to_string(),
        )));
        true
    }

    pub(super) fn undo_open_from_picker(&mut self) -> FeedOutcome {
        let feedback = match self.place_answer("hotlist.undo_open", serde_json::Value::Null) {
            Ok(Some(QueryResult::UndoOpen(result))) => places::describe_undo(&result),
            Ok(other) => PlaceFeedback::failure(
                "Undo open failed".to_string(),
                format!("expected UndoOpen, got {other:?}"),
            ),
            Err(ApiError {
                kind: quickthorn_api::ApiErrorKind::NothingToUndoOpen,
                ..
            }) => places::nothing_to_undo(),
            Err(error) => PlaceFeedback::failure("Undo open failed".to_string(), error.reason),
        };
        self.place_notice = Some(Self::undo_notice(&feedback));
        if let Some(picker) = self.favorites.as_mut() {
            picker.set_feedback(Some(feedback));
        }
        match self.refresh_favorites_search() {
            Ok(()) => FeedOutcome::Executed {
                id: "hotlist.undo_open".into(),
            },
            Err(error) => FeedOutcome::Failed {
                message: format_api_error(&error),
            },
        }
    }

    /// Add both panes as one pair through `hotlist.add { both_panes }`; core
    /// names the pane that has no durable folder.
    fn add_both_panes(
        &mut self,
        context: quickthorn_api::FolderOpenContext,
    ) -> Result<String, ApiError> {
        let revision = self.query_hotlist("")?.revision;
        let args = serde_json::to_value(quickthorn_api::HotlistAddArgs::Fields(Box::new(
            quickthorn_api::HotlistAddFields {
                both_panes: Some(context),
                expected_revision: Some(revision),
                ..Default::default()
            },
        )))
        .map_err(|error| api_internal(format!("both panes args: {error}")))?;
        match self.place_answer("hotlist.add", args)? {
            Some(QueryResult::FavoriteMutation(result)) => {
                let id = result.record_id.unwrap_or_default();
                Ok(self
                    .favorite_entry(&id)
                    .map_or_else(|| id.clone(), |entry| entry.name))
            }
            other => Err(api_internal(format!(
                "expected FavoriteMutation, got {other:?}"
            ))),
        }
    }

    pub(super) fn add_both_panes_from_picker(&mut self) -> FeedOutcome {
        let Some(context) = self
            .favorites
            .as_ref()
            .map(|picker| picker.context().clone())
        else {
            return FeedOutcome::Ignored;
        };
        match self.add_both_panes(context) {
            Ok(name) => {
                let feedback = PlaceFeedback::notice(format!("Added pair {name}"));
                self.place_notice = Some(feedback.status(&self.undo_hint()));
                if let Some(picker) = self.favorites.as_mut() {
                    picker.set_feedback(Some(feedback));
                }
                match self.refresh_favorites_search() {
                    Ok(()) => FeedOutcome::Executed {
                        id: "hotlist.add".into(),
                    },
                    Err(error) => FeedOutcome::Failed {
                        message: format_api_error(&error),
                    },
                }
            }
            Err(error) => {
                let text = places::both_panes_failure_text(&error);
                self.place_failure(PlaceFeedback::failure(
                    "Could not add both panes as a pair".to_string(),
                    text,
                ))
            }
        }
    }

    pub(super) fn add_both_panes_from_manager(&mut self) -> FeedOutcome {
        let context = match self.query_folder_context() {
            Ok(context) => context,
            Err(error) => return self.manager_failed(&error),
        };
        match self.add_both_panes(context) {
            Ok(_) => self.reload_manager_outcome(false),
            Err(error) => {
                let text = places::both_panes_failure_text(&error);
                self.manager_failed(&ApiError {
                    reason: text,
                    ..error
                })
            }
        }
    }
}
