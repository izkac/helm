//! The terminal owns focus and geometry; the frozen menu is entirely core-owned.
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use quickthorn_api::{
    FolderOpenContext, FolderOpenMode, FolderQuickMenu, FolderQuickMenuRow, FolderQuickMenuSection,
};

pub(super) struct QuickMenu {
    pub(super) detail: Option<quickthorn_api::DynamicTargetResolution>,
    pub(super) context: FolderOpenContext,
    pub(super) model: FolderQuickMenu,
    selected: Option<String>,
    pending: Vec<String>,
    generation: u64,
}

#[derive(Clone)]
pub(super) struct PendingFolderOpen {
    pub(super) intent: String,
    command: String,
    pub(super) binding_chord: Option<String>,
    menu_generation: Option<u64>,
    picker_context: Option<FolderOpenContext>,
    pub(super) context: FolderOpenContext,
    pub(super) mode: FolderOpenMode,
    pub(super) revision: String,
    pub(super) relocation_generation: Option<u64>,
}

impl QuickMenu {
    fn rows(&self) -> Vec<&FolderQuickMenuRow> {
        self.model
            .sections
            .iter()
            .flat_map(|section| match section {
                FolderQuickMenuSection::Ungrouped { rows }
                | FolderQuickMenuSection::Group { rows, .. }
                | FolderQuickMenuSection::Project { rows, .. }
                | FolderQuickMenuSection::Recent { rows }
                | FolderQuickMenuSection::Suggested { rows } => rows,
            })
            .collect()
    }

    fn selected_row(&self) -> Option<&FolderQuickMenuRow> {
        self.rows()
            .into_iter()
            .find(|row| Some(&row.id) == self.selected.as_ref())
    }

    fn move_focus(&mut self, delta: isize) {
        let ids: Vec<_> = self.rows().iter().map(|row| row.id.clone()).collect();
        let index = self
            .selected
            .as_ref()
            .and_then(|id| ids.iter().position(|row| row == id))
            .unwrap_or(ids.len());
        let next = (index as isize + delta).rem_euclid(ids.len() as isize + 1) as usize;
        self.selected = ids.get(next).cloned();
    }
}

impl App {
    pub(super) fn picker_folder_open_pending(&self) -> bool {
        self.folder_open
            .as_ref()
            .is_some_and(|owner| owner.picker_context.is_some())
    }
    pub(super) fn cancel_picker_folder_open(&mut self) {
        if let Some(owner) = self
            .folder_open
            .as_ref()
            .filter(|owner| owner.picker_context.is_some())
        {
            let intent = owner.intent.clone();
            let _ = self
                .shell
                .with_workspace_mut(|ws, _| ws.cancel_folder_work(&intent));
            self.folder_open = None;
        }
    }
    pub(super) fn open_quick_menu(&mut self, args: serde_json::Value) -> Result<(), ApiError> {
        self.shell.with_workspace(|_, registry, _| {
            registry
                .validate_args("hotlist.quick_menu", &args)
                .map_err(ApiError::from)
        })?;
        let context = self.query_folder_context()?;
        let model = self.shell.with_workspace(|ws, registry, keymap| {
            match handle_query(
                Some(ws),
                registry,
                keymap,
                Query::FolderQuickMenu {
                    context: context.clone(),
                },
            )? {
                QueryResult::FolderQuickMenu(model) => Ok(model),
                other => Err(api_internal(format!(
                    "expected FolderQuickMenu, got {other:?}"
                ))),
            }
        })?;
        self.folder_intent = self.folder_intent.saturating_add(1);
        let mut menu = QuickMenu {
            detail: None,
            context,
            model,
            selected: None,
            pending: Vec::new(),
            generation: self.folder_intent,
        };
        menu.selected = menu.rows().first().map(|row| row.id.clone());
        self.cancel_quick_menu_open();
        self.quick_menu = Some(menu);
        self.pending_chords.clear();
        self.mode = UiMode::FolderQuickMenu;
        Ok(())
    }

    pub(super) fn close_quick_menu(&mut self) {
        self.cancel_quick_menu_open();
        self.cancel_dynamic_detail(false);
        self.cancel_dynamic_command();
        self.quick_menu = None;
        self.pending_chords.clear();
        self.mode = UiMode::Normal;
    }

    /// Retire this menu's ordinary open without touching a shortcut or a
    /// different menu invocation. Core retains the physical worker until exit.
    fn cancel_quick_menu_open(&mut self) {
        let generation = self.quick_menu.as_ref().map(|menu| menu.generation);
        let intent = self
            .folder_open
            .as_ref()
            .filter(|owner| generation.is_some() && owner.menu_generation == generation)
            .map(|owner| owner.intent.clone());
        if let Some(intent) = intent {
            let _ = self
                .shell
                .with_workspace_mut(|ws, _| ws.cancel_folder_work(&intent));
            self.folder_open = None;
        }
    }

    pub(super) fn handle_quick_menu_key(&mut self, event: KeyEvent) -> FeedOutcome {
        if event.kind != KeyEventKind::Press {
            return FeedOutcome::Ignored;
        }
        if event.code == KeyCode::Esc {
            self.close_quick_menu();
            return FeedOutcome::Ignored;
        }
        if event.code == KeyCode::F(7) && self.dynamic_missing.is_some() {
            return self.prompt_dynamic_missing();
        }
        if self.is_field_show_target(event) {
            return self.preview_quick_target(true);
        }
        let Some(menu) = self.quick_menu.as_mut() else {
            return FeedOutcome::Ignored;
        };
        if let Some(chord) = crate::chord::chord_from_key(event) {
            let had_prefix = !menu.pending.is_empty();
            let mut candidate = std::mem::take(&mut menu.pending);
            candidate.push(chord.to_string());
            for (binding, mode) in [
                (menu.model.bindings.new_tab.clone(), FolderOpenMode::NewTab),
                (menu.model.bindings.other.clone(), FolderOpenMode::Other),
                (menu.model.bindings.open.clone(), FolderOpenMode::Current),
            ] {
                let sequence: Vec<_> = binding
                    .split(',')
                    .map(|part| part.trim().to_string())
                    .collect();
                if sequence == candidate {
                    return self.activate_quick_menu(None, mode);
                }
                if sequence.starts_with(&candidate) {
                    menu.pending = candidate;
                    return FeedOutcome::Pending;
                }
            }
            if had_prefix {
                return FeedOutcome::Ignored;
            }
            if let KeyCode::Char(ch) = event.code {
                if let Some(slot) = ch.to_digit(10).filter(|slot| (1..=9).contains(slot)) {
                    let scoped = format!("{}+{slot}", menu.model.bindings.quick_key_modifier)
                        .parse::<Chord>()
                        .ok();
                    if scoped == Some(chord) {
                        return self.activate_quick_menu(Some(slot as u8), FolderOpenMode::Current);
                    }
                }
            }
        }
        match event.code {
            KeyCode::Up => menu.move_focus(-1),
            KeyCode::Down => menu.move_focus(1),
            KeyCode::Home => menu.selected = menu.rows().first().map(|row| row.id.clone()),
            KeyCode::End => menu.selected = None,
            KeyCode::Enter => return self.activate_quick_menu(None, FolderOpenMode::Current),
            KeyCode::Char(ch)
                if matches!(event.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT) =>
            {
                if let Some(slot) = ch.to_digit(10).filter(|slot| (1..=9).contains(slot)) {
                    return self.activate_quick_menu(Some(slot as u8), FolderOpenMode::Current);
                }
                let ids: Vec<_> = menu
                    .rows()
                    .into_iter()
                    .filter(|row| {
                        row.name
                            .to_lowercase()
                            .starts_with(&ch.to_lowercase().to_string())
                    })
                    .map(|row| row.id.clone())
                    .collect();
                if !ids.is_empty() {
                    let next = menu
                        .selected
                        .as_ref()
                        .and_then(|id| ids.iter().position(|row| row == id))
                        .map_or(0, |index| (index + 1) % ids.len());
                    menu.selected = Some(ids[next].clone());
                }
            }
            _ => {}
        }
        if matches!(
            event.code,
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End | KeyCode::Char(_)
        ) {
            return self.preview_quick_target(false);
        }
        FeedOutcome::Ignored
    }

    fn preview_quick_target(&mut self, filesystem: bool) -> FeedOutcome {
        self.cancel_quick_menu_open();
        self.cancel_dynamic_command();
        let Some(menu) = self.quick_menu.as_mut() else {
            return FeedOutcome::Ignored;
        };
        if let Some(old) = menu.detail.take() {
            let _ = self
                .shell
                .with_workspace_mut(|ws, _| ws.cancel_folder_work(&old.intent));
        }
        let Some(row) = menu.selected_row().cloned() else {
            return FeedOutcome::Ignored;
        };
        let Some(dynamic) = row.dynamic else {
            return FeedOutcome::Ignored;
        };
        if dynamic.class == quickthorn_api::DynamicTargetClass::FileSystem && !filesystem {
            return FeedOutcome::Ignored;
        }
        let Some(id) = row.favorite_id else {
            return FeedOutcome::Ignored;
        };
        self.folder_intent = self.folder_intent.saturating_add(1);
        let args = quickthorn_api::DynamicResolveArgs {
            source: quickthorn_api::DynamicResolveSource::Favorite { id, side: None },
            context: menu.context.clone(),
            intent: format!("tui-quick-detail-{}", self.folder_intent),
            generation: self.folder_intent,
            allow_filesystem: filesystem,
            native_variables: quickthorn_api::NativeVariablePolicy::Literal,
            current_folder: None,
        };
        match self
            .shell
            .with_workspace_mut(|ws, _| ws.begin_dynamic_resolution(args).map_err(ApiError::from))
        {
            Ok(result) => {
                menu.detail = Some(result);
                FeedOutcome::Pending
            }
            Err(error) => self.record_outcome(FeedOutcome::Failed {
                message: format_folder_error(&error),
            }),
        }
    }

    fn activate_quick_menu(&mut self, slot: Option<u8>, mode: FolderOpenMode) -> FeedOutcome {
        let Some(menu) = self.quick_menu.as_ref() else {
            return FeedOutcome::Ignored;
        };
        let context = menu.context.clone();
        let favorite_id = if let Some(slot) = slot {
            let Some(key) = menu.model.quick_keys.iter().find(|key| key.slot == slot) else {
                return self.record_outcome(FeedOutcome::Failed {
                    message: format!("Quick key {slot} is not assigned"),
                });
            };
            Some(key.id.clone())
        } else {
            menu.selected_row().and_then(|row| row.favorite_id.clone())
        };
        let row = menu.selected_row().cloned();
        self.cancel_quick_menu_open();
        if slot.is_none() && row.is_none() {
            return match self.open_favorites_picker_at(context) {
                Ok(()) => {
                    self.quick_menu = None;
                    FeedOutcome::Executed {
                        id: "hotlist.go".into(),
                    }
                }
                Err(error) => self.record_outcome(FeedOutcome::Failed {
                    message: format_typed_api_error(&error),
                }),
            };
        }
        let (id, args) = if let Some(id) = favorite_id {
            (
                "hotlist.go",
                serde_json::json!({"id": id, "context": context, "mode": mode}),
            )
        } else if let Some(row) = row {
            self.folder_intent = self.folder_intent.saturating_add(1);
            (
                "folders.open",
                serde_json::json!({
                    "destination": if row.project.is_some() && row.favorite_id.is_none() {
                        serde_json::json!({"project": row.id, "source":row.source, "context":context})
                    } else { serde_json::json!({"target":row.target,"source":row.source}) }, "context":context,
                    "mode":mode,"intent":format!("tui-menu-{}",self.folder_intent)
                }),
            )
        } else {
            return FeedOutcome::Ignored;
        };
        let result = self.run_folder_command(id, args, None);
        match result {
            Ok(outcome) => self.record_outcome(outcome),
            Err(error) => self.record_outcome(FeedOutcome::Failed {
                message: format_folder_error(&error),
            }),
        }
    }

    pub(super) fn run_folder_command(
        &mut self,
        id: &str,
        mut args: serde_json::Value,
        binding_chord: Option<String>,
    ) -> Result<FeedOutcome, ApiError> {
        self.poll_folder_open();
        if self.folder_open.is_some() {
            return Err(ApiError {
                kind: quickthorn_api::ApiErrorKind::FavoriteBusy,
                target: None,
                reason: "A folder is still opening".into(),
                action: Some("wait for the current folder request".into()),
            });
        }
        let binding_chord = quickthorn_core::normalize_binding_chord(binding_chord.as_deref())
            .map_err(ApiError::from)?;
        let favorite_id = args["id"]
            .as_str()
            .or_else(|| args["destination"]["favorite_id"].as_str())
            .map(str::to_string);
        let dynamic_group = id == "hotlist.open_group"
            && args["group_id"].as_str().is_some_and(|group| {
                self.shell.with_workspace(|ws, _, _| {
                    ws.hotlist().entries().iter().any(|e| {
                        e.group_id.as_deref() == Some(group)
                            && e.place.targets().any(|p| {
                                matches!(
                                    p.target,
                                    quickthorn_api::FavoriteTarget::Template { .. }
                                        | quickthorn_api::FavoriteTarget::RemoteTemplate { .. }
                                )
                            })
                    })
                })
            });
        if dynamic_group
            || favorite_id
                .as_deref()
                .and_then(|id| self.favorite_entry(id))
                .is_some_and(|e| {
                    e.dynamic.is_some()
                        || e.pair
                            .as_ref()
                            .is_some_and(|p| p.left.dynamic.is_some() || p.right.dynamic.is_some())
                })
        {
            self.folder_intent = self.folder_intent.saturating_add(1);
            args["intent"] = serde_json::json!(format!("tui-command-{}", self.folder_intent));
            args["generation"] = serde_json::json!(self.folder_intent);
            if args.get("context").is_none() {
                args["context"] = serde_json::json!(self.query_folder_context()?);
            }
            if let Some(detail) = self.quick_menu.as_ref().and_then(|m| m.detail.as_ref()).filter(|d| matches!(&d.source, quickthorn_api::DynamicResolveSource::Favorite { id, side: None } if Some(id) == favorite_id.as_ref())) {
                if let Some(quickthorn_api::DynamicResolutionOutcome::Resolved { destination }) = &detail.outcome {
                    args["expected"] = serde_json::json!(destination.target);
                }
            }
            return Ok(self.start_dynamic_command_with_origin(id, args, binding_chord));
        }
        self.cancel_dynamic_command();
        // Project Show forwards its single-pane capture unchanged to Core;
        // only favorite relocation uses a two-pane capture here.
        let context = args
            .get("context")
            .filter(|value| id != "hotlist.project_show_file" && !value.is_null())
            .map(|value| {
                serde_json::from_value(value.clone())
                    .map_err(|error| api_internal(error.to_string()))
            })
            .transpose()?
            .unwrap_or(self.query_folder_context()?);
        let mode = args
            .get("mode")
            .map(|value| {
                serde_json::from_value(value.clone())
                    .map_err(|error| api_internal(error.to_string()))
            })
            .transpose()?
            .unwrap_or_default();
        let revision = self.favorite_metadata_revision()?;
        self.relocation = None;
        let prepared = self
            .perform_place_activation(id, &args)
            .map_err(|mut error| {
                if let Some(chord) = &binding_chord {
                    error.reason = format!("Shortcut `{chord}`: {}", error.reason);
                }
                error
            })?;
        let answer = if let Some(answer) = prepared {
            Ok(Some(answer))
        } else {
            self.shell.dispatch_command(Command::Execute {
                binding_chord: binding_chord.clone(),
                id: id.into(),
                args,
            })
        }?;
        // A pair, group or Undo open finishes in one shared command: its
        // per-side outcome goes to the status line, and success closes the menu
        // like any finished favorite open.
        if answer
            .as_ref()
            .is_some_and(|answer| self.note_place_answer(answer))
        {
            self.close_quick_menu_after_open(
                self.quick_menu
                    .as_ref()
                    .filter(|_| matches!(self.mode, UiMode::FolderQuickMenu))
                    .map(|menu| menu.generation),
            );
            self.last_error = None;
            return Ok(FeedOutcome::Executed { id: id.into() });
        }
        let Some(QueryResult::FolderOpen(result)) = answer else {
            return Err(api_internal(format!("expected FolderOpen, got {answer:?}")));
        };
        self.folder_open = Some(PendingFolderOpen {
            context,
            mode,
            revision,
            relocation_generation: None,
            picker_context: self
                .favorites
                .as_ref()
                .filter(|_| self.mode == UiMode::Favorites)
                .map(|picker| picker.context().clone()),
            intent: result.intent.clone(),
            command: id.into(),
            binding_chord,
            menu_generation: self
                .quick_menu
                .as_ref()
                .filter(|_| matches!(self.mode, UiMode::FolderQuickMenu))
                .map(|menu| menu.generation),
        });
        self.last_error = None;
        if result.status == quickthorn_api::FolderWorkStatus::Pending {
            return Ok(FeedOutcome::Pending);
        }
        self.finish_folder_open(result)
    }

    pub(super) fn finish_folder_open(
        &mut self,
        result: quickthorn_api::FolderOpenResult,
    ) -> Result<FeedOutcome, ApiError> {
        let Some(owner) = self.folder_open.take() else {
            return Ok(FeedOutcome::Ignored);
        };
        if let Some(generation) = owner.relocation_generation {
            return Ok(self.finish_relocation_open(generation, result));
        }
        if let Some(observation) = result.relocation {
            if owner.picker_context.as_ref().is_some_and(|context| {
                self.mode != UiMode::Favorites
                    || self
                        .favorites
                        .as_ref()
                        .is_none_or(|picker| picker.context() != context)
            }) {
                return Ok(FeedOutcome::Ignored);
            }
            self.adopt_relocation(owner, *observation);
            return Ok(FeedOutcome::Ignored);
        }
        if result.offer_forget
            && owner.picker_context.as_ref().is_some_and(|context| {
                self.mode == UiMode::Favorites
                    && self
                        .favorites
                        .as_ref()
                        .is_some_and(|picker| picker.context() == context)
            })
        {
            if let Some(picker) = self.favorites.as_mut() {
                picker.offer_forget();
                let reason = result
                    .error
                    .as_ref()
                    .map(format_actionable_api_error)
                    .unwrap_or_else(|| "Folder could not be opened".into());
                picker.suggestion_notice(format!("{reason} · f Forget suggestion"), true);
            }
        }
        match result.status {
            quickthorn_api::FolderWorkStatus::Opened
            | quickthorn_api::FolderWorkStatus::Unchanged
            | quickthorn_api::FolderWorkStatus::Switched => {
                self.close_quick_menu_after_open(owner.menu_generation);
                if owner.picker_context.as_ref().is_some_and(|context| {
                    self.mode == UiMode::Favorites
                        && self
                            .favorites
                            .as_ref()
                            .is_some_and(|picker| picker.context() == context)
                }) {
                    self.cancel_dynamic_detail(true);
                    self.favorites = None;
                    self.mode = UiMode::Normal;
                }
                Ok(FeedOutcome::Executed { id: owner.command })
            }
            quickthorn_api::FolderWorkStatus::Cancelled => Ok(FeedOutcome::Ignored),
            _ => {
                let mut error = result.error.unwrap_or_else(|| {
                    api_internal(format!("Folder open finished as {:?}", result.status))
                });
                if let Some(chord) = owner.binding_chord {
                    error.reason = format!("Shortcut `{chord}`: {}", error.reason);
                }
                Err(error)
            }
        }
    }

    /// Close the quick menu an open was started from, if it is still the same
    /// menu generation.
    pub(super) fn close_quick_menu_after_open(&mut self, menu_generation: Option<u64>) {
        if menu_generation.is_some()
            && self.quick_menu.as_ref().map(|menu| menu.generation) == menu_generation
        {
            self.cancel_dynamic_detail(false);
            self.quick_menu = None;
            if matches!(self.mode, UiMode::FolderQuickMenu) {
                self.mode = UiMode::Normal;
            }
        }
    }

    pub(super) fn poll_folder_open(&mut self) {
        let Some(intent) = self.folder_open.as_ref().map(|owner| owner.intent.clone()) else {
            return;
        };
        let result = self
            .shell
            .with_workspace_mut(|ws, _| ws.folder_open_result(&intent).map_err(ApiError::from));
        let outcome = match result {
            Ok(result) if result.status == quickthorn_api::FolderWorkStatus::Pending => return,
            Ok(result) => self.finish_folder_open(result),
            Err(mut error) => {
                if let Some(owner) = self.folder_open.take() {
                    if let Some(generation) = owner.relocation_generation {
                        self.finish_relocation_open(
                            generation,
                            quickthorn_api::FolderOpenResult {
                                relocation: None,
                                resolution: None,
                                intent: owner.intent,
                                status: quickthorn_api::FolderWorkStatus::Failed,
                                tab: None,
                                error: Some(error),
                                connection_attempt: None,
                                offer_forget: false,
                            },
                        );
                        return;
                    }
                    if let Some(chord) = owner.binding_chord {
                        error.reason = format!("Shortcut `{chord}`: {}", error.reason);
                    }
                }
                Err(error)
            }
        };
        match outcome {
            Ok(outcome) => {
                self.record_outcome(outcome);
            }
            Err(error) => {
                self.record_outcome(FeedOutcome::Failed {
                    message: format_folder_error(&error),
                });
            }
        }
    }

    pub(super) fn draw_quick_menu(
        &mut self,
        frame: &mut Frame,
        layout: ShellLayout,
        theme: &TuiTheme,
    ) {
        let Some(menu) = self.quick_menu.as_ref() else {
            return;
        };
        let Some(anchor) = layout.pane_area(menu.context.source.pane) else {
            self.close_quick_menu();
            return;
        };
        if anchor.width < 24 || anchor.height < 6 {
            self.close_quick_menu();
            return;
        }
        let mut lines: Vec<(String, bool)> = Vec::new();
        let mut detail_end = None;
        if let quickthorn_api::FavoriteStoreState::Unavailable { diagnostic } = &menu.model.store {
            lines.push((format!("Favorites unavailable: {diagnostic}"), false));
        }
        for section in &menu.model.sections {
            let (name, rows) = match section {
                FolderQuickMenuSection::Ungrouped { rows } => ("Favorites", rows),
                FolderQuickMenuSection::Group { name, rows, .. } => (name.as_str(), rows),
                FolderQuickMenuSection::Project { name, rows, .. } => (name.as_str(), rows),
                FolderQuickMenuSection::Recent { rows } => ("Recent", rows),
                FolderQuickMenuSection::Suggested { rows } => ("Suggested", rows),
            };
            lines.push((
                if matches!(section, FolderQuickMenuSection::Project { .. }) {
                    format!("Project · {name}")
                } else {
                    name.to_string()
                },
                false,
            ));
            for row in rows {
                let selected = menu.selected.as_deref() == Some(&row.id);
                let slot = row
                    .quick_key
                    .map_or(String::new(), |slot| format!("{slot} "));
                let availability = availability_label(&row.availability);
                lines.push((
                    format!(
                        "{} {slot}{}{} {availability}",
                        if selected { '>' } else { ' ' },
                        row.name,
                        if row.project.is_some() {
                            "  Project"
                        } else {
                            ""
                        }
                    ),
                    selected,
                ));
                if let Some(project) = &row.project {
                    let group = row
                        .group
                        .as_ref()
                        .map(|group| format!(" · {group}"))
                        .unwrap_or_default();
                    lines.extend(
                        presentation::wrap(
                            &format!("  {}{group}", project.relative_target),
                            usize::from(anchor.width.min(72).saturating_sub(2)),
                        )
                        .into_iter()
                        .map(|line| (line, false)),
                    );
                }
                if let Some(dynamic) = &row.dynamic {
                    lines.push((format!("  Dynamic: {}", dynamic.template), selected));
                    if selected {
                        if let Some(detail) = &menu.detail {
                            lines.extend(
                                presentation::wrap(
                                    &super::dynamic_targets::resolution_text(detail),
                                    usize::from(anchor.width.min(72).saturating_sub(2)),
                                )
                                .into_iter()
                                .map(|line| (line, false)),
                            );
                            detail_end = Some(lines.len());
                        }
                    }
                }
            }
        }
        lines.push((
            format!(
                "{} More ({})",
                if menu.selected.is_none() { '>' } else { ' ' },
                menu.model.favorites_omitted
            ),
            menu.selected.is_none(),
        ));
        let height = anchor.height.min(
            u16::try_from(lines.len())
                .unwrap_or(u16::MAX)
                .saturating_add(3),
        );
        let outer = Rect::new(anchor.x, anchor.y, anchor.width.min(72), height);
        let block = Block::default()
            .borders(Borders::ALL)
            .title("Favorites Quick Menu")
            .style(theme.surface)
            .border_style(theme.active_border);
        let inner = block.inner(outer);
        frame.render_widget(Clear, outer);
        frame.render_widget(block, outer);
        let rows = usize::from(inner.height.saturating_sub(1));
        let selected = lines
            .iter()
            .position(|(_, selected)| *selected)
            .unwrap_or(0);
        let offset = detail_end
            .unwrap_or(selected + 1)
            .saturating_sub(rows)
            .min(selected);
        for (index, (line, selected)) in lines.into_iter().skip(offset).take(rows).enumerate() {
            frame.render_widget(
                Paragraph::new(presentation::clip(&line, usize::from(inner.width), "")).style(
                    if selected {
                        theme.cursor
                    } else {
                        theme.primary
                    },
                ),
                Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
            );
        }
        frame.render_widget(
            Paragraph::new(presentation::clip(
                &format!(
                    "Up/Down Enter 1-9/{}+1-9 Esc",
                    menu.model.bindings.quick_key_modifier
                ),
                usize::from(inner.width),
                "",
            ))
            .style(theme.muted),
            Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1),
        );
    }
}
