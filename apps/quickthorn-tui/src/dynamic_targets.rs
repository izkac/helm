//! Terminal ownership of shared dynamic work. Paths and plans come only from core.
use super::*;
use quickthorn_api::*;
use std::sync::mpsc::{self, Receiver, TryRecvError};

enum PreparedAnswer {
    Place(Box<quickthorn_core::FavoriteActivationOutcome>),
    Missing(Box<quickthorn_core::MissingFolderPreparationOutcome>),
    Pick(Box<quickthorn_core::PickOutcome>),
}
pub(super) struct PendingCommand {
    binding_chord: Option<String>,
    id: String,
    args: serde_json::Value,
    intent: String,
    receiver: Option<Receiver<PreparedAnswer>>,
    control: Option<quickthorn_core::PickControl>,
}
#[cfg(test)]
impl PendingCommand {
    pub(super) fn intent(&self) -> &str {
        &self.intent
    }
}
pub(super) struct MissingPrompt {
    args: HotlistCreateMissingFolderArgs,
    plan: MissingFolderPlan,
    pub(super) confirming: bool,
    return_mode: UiMode,
}
pub(super) enum FieldOwner {
    Transfer { owner: u64, revision: u64 },
    Find { index: usize },
}
pub(super) struct FieldResolution {
    owner: FieldOwner,
    text: String,
    context: FolderOpenContext,
    result: DynamicTargetResolution,
    alias: bool,
}
#[cfg(test)]
impl FieldResolution {
    pub(super) fn observation(&self) -> &DynamicTargetResolution {
        &self.result
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.join_relocation_command();
        self.cancel_dynamic_detail(false);
        self.cancel_dynamic_command();
        let intents = [
            self.quick_menu
                .as_ref()
                .and_then(|m| m.detail.as_ref())
                .map(|r| r.intent.clone()),
            self.manager
                .as_ref()
                .and_then(|m| m.target_preview.as_ref())
                .map(|r| r.intent.clone()),
            self.field_resolution
                .as_ref()
                .map(|r| r.result.intent.clone()),
        ];
        for intent in intents.into_iter().flatten() {
            let _ = self
                .shell
                .with_workspace_mut(|ws, _| ws.cancel_folder_work(&intent));
        }
        self.dismiss_transfer();
    }
}

pub(crate) fn error_text(error: &DynamicTargetError) -> String {
    match error {
        DynamicTargetError::InvalidTemplate {
            offset,
            problem,
            token,
            suggestion,
            ..
        } => format!(
            "Invalid template at UTF-8 byte {offset}: {problem:?} {}{}",
            token.as_deref().unwrap_or(""),
            suggestion
                .as_ref()
                .map(|s| format!("; use {s}"))
                .unwrap_or_default()
        ),
        DynamicTargetError::LocalOnlyToken { token, offset, .. } => {
            format!("{token} at UTF-8 byte {offset} is local only")
        }
        DynamicTargetError::UndefinedVariable { name } => {
            format!("Environment variable {name} is undefined")
        }
        DynamicTargetError::EmptyVariable { name } => {
            format!("Environment variable {name} is empty")
        }
        DynamicTargetError::EnvironmentValueTooLong { name, max } => {
            format!("Environment variable {name} exceeds {max} bytes")
        }
        DynamicTargetError::UnavailableKnownFolder { folder } => {
            format!("{folder:?} folder is unavailable")
        }
        DynamicTargetError::LocalDateUnavailable => "Local calendar date is unavailable".into(),
        DynamicTargetError::InvalidResolvedPath { cause, token } => format!(
            "Invalid resolved path: {cause:?} {}",
            token.as_deref().unwrap_or("")
        ),
        DynamicTargetError::NoMatch { pattern, .. } => format!("No folder matches {pattern}"),
        DynamicTargetError::TooManyEntries { limit, .. } => {
            format!("Folder exceeds {limit} entries; narrow the target")
        }
        DynamicTargetError::NoRepository { .. } => {
            "No repository found from the captured folder".into()
        }
        DynamicTargetError::UnsupportedLocation { cause } => {
            format!("Unsupported location: {cause:?}")
        }
        DynamicTargetError::NoCurrentFolder => "No captured current folder".into(),
        DynamicTargetError::NeedsResolution { .. } => {
            "Use Show target to resolve this filesystem target".into()
        }
        DynamicTargetError::Cancelled => "Target resolution cancelled".into(),
        DynamicTargetError::ResolutionExpired { .. } => {
            "Target resolution expired; select the folder again".into()
        }
        DynamicTargetError::MissingFolder { plan } => format!(
            "Folder is missing: {}{}",
            plan.resolved.path.as_str(),
            if plan.creatable {
                " · F7 Create folder"
            } else {
                " · creation unavailable"
            }
        ),
    }
}
pub(crate) fn resolution_text(result: &DynamicTargetResolution) -> String {
    let side = match result.source {
        DynamicResolveSource::Favorite {
            side: Some(PairSide::Left),
            ..
        } => "Left ",
        DynamicResolveSource::Favorite {
            side: Some(PairSide::Right),
            ..
        } => "Right ",
        _ => "",
    };
    let text = match &result.outcome {
        Some(DynamicResolutionOutcome::Resolved { destination }) => {
            format!("Resolved: {}", destination.path.as_str())
        }
        Some(DynamicResolutionOutcome::Error { error }) => match &error.kind {
            ApiErrorKind::DynamicTarget { error } => error_text(error),
            _ => format_actionable_api_error(error),
        },
        None => format!("Resolving target: {:?} · Esc Cancel", result.progress),
    };
    format!("{side}{text}")
}

impl App {
    pub(super) fn dynamic_find_pending(&self) -> bool {
        self.dynamic_work
            .as_ref()
            .is_some_and(|work| work.id == "find.start")
    }

    /// Retire publishers before activation, keeping only already displayed identities.
    pub(super) fn cancel_dynamic_detail(&mut self, keep_complete: bool) {
        if let Some(menu) = self.quick_menu.as_mut() {
            if let Some(detail) = menu.detail.take() {
                if keep_complete && detail.status == DynamicResolutionStatus::Complete {
                    menu.detail = Some(detail);
                } else {
                    let _ = self
                        .shell
                        .with_workspace_mut(|ws, _| ws.cancel_folder_work(&detail.intent));
                }
            }
        }
        if let Some(picker) = self.favorites.as_mut() {
            for result in &picker.resolutions {
                if !keep_complete || result.status == DynamicResolutionStatus::Pending {
                    let _ = self
                        .shell
                        .with_workspace_mut(|ws, _| ws.cancel_folder_work(&result.intent));
                }
            }
            if keep_complete {
                picker
                    .resolutions
                    .retain(|r| r.status == DynamicResolutionStatus::Complete);
            } else {
                picker.resolutions.clear();
            }
        }
    }

    pub(super) fn preview_dynamic_selection(&mut self, filesystem: bool) -> FeedOutcome {
        self.cancel_dynamic_command();
        let Some(picker) = self.favorites.as_ref() else {
            return FeedOutcome::Ignored;
        };
        let context = picker.context().clone();
        let mut sources = Vec::new();
        if let Some((_, id)) = picker.dynamic_alias_entry() {
            if filesystem
                && self
                    .favorite_entry(&id)
                    .is_some_and(|e| e.dynamic.is_some())
            {
                sources.push(DynamicResolveSource::Favorite { id, side: None });
            }
        } else if let Some(pair) = picker.selected_pair() {
            for (side, row) in [(PairSide::Left, &pair.left), (PairSide::Right, &pair.right)] {
                if let Some(dynamic) = &row.dynamic {
                    if (!filesystem && dynamic.class == DynamicTargetClass::NoIo)
                        || (filesystem && side == picker.dynamic_side)
                    {
                        sources.push(DynamicResolveSource::Favorite {
                            id: pair.id.clone(),
                            side: Some(side),
                        });
                    }
                }
            }
        } else if let Some(row) = picker.selected_row() {
            if let (Some(id), Some(dynamic)) = (&row.favorite_id, &row.dynamic) {
                if filesystem || dynamic.class == DynamicTargetClass::NoIo {
                    sources.push(DynamicResolveSource::Favorite {
                        id: id.clone(),
                        side: None,
                    });
                }
            }
        }
        for source in sources {
            // Only replace the explicitly requested side; the other completed preview remains.
            let old = self
                .favorites
                .as_ref()
                .and_then(|p| p.resolutions.iter().find(|r| r.source == source))
                .cloned();
            if let Some(old) = old {
                let _ = self
                    .shell
                    .with_workspace_mut(|ws, _| ws.cancel_folder_work(&old.intent));
            }
            self.folder_intent = self.folder_intent.saturating_add(1);
            let args = DynamicResolveArgs {
                source: source.clone(),
                context: context.clone(),
                intent: format!("tui-detail-{}", self.folder_intent),
                generation: self.folder_intent,
                allow_filesystem: filesystem,
                native_variables: NativeVariablePolicy::Literal,
                current_folder: None,
            };
            match self.shell.with_workspace_mut(|ws, _| {
                ws.begin_dynamic_resolution(args).map_err(ApiError::from)
            }) {
                Ok(result) => {
                    if let Some(picker) = self.favorites.as_mut() {
                        picker.resolutions.retain(|r| r.source != source);
                        picker.resolutions.push(result);
                    }
                }
                Err(error) => {
                    return self.record_outcome(FeedOutcome::Failed {
                        message: format_folder_error(&error),
                    })
                }
            }
        }
        FeedOutcome::Ignored
    }

    pub(super) fn cancel_dynamic_command(&mut self) {
        self.cancel_favorite_transfer_pick();
        if let Some(owner) = self.dynamic_work.take() {
            if let Some(control) = &owner.control {
                control.cancel();
            }
            let cancelled = self
                .shell
                .with_workspace_mut(|ws, _| ws.cancel_folder_work(&owner.intent));
            if cancelled.is_ok() || owner.control.is_some() {
                self.place_notice = Some("Target cancellation requested".into());
            }
        }
        if let Some(prompt) = self.dynamic_missing.take() {
            let _ = self
                .shell
                .with_workspace_mut(|ws, _| ws.cancel_folder_work(&prompt.args.intent));
        }
    }

    pub(super) fn start_dynamic_command(
        &mut self,
        id: &str,
        args: serde_json::Value,
    ) -> FeedOutcome {
        self.cancel_dynamic_detail(true);
        self.cancel_field_target();
        self.cancel_dynamic_command();
        let intent = args["intent"].as_str().unwrap_or_default().to_string();
        let prepared = self
            .shell
            .with_workspace_mut(|ws, reg| -> Result<_, ApiError> {
                if let Some(p) = ws
                    .prepare_missing_folder_command(reg, id, &args)
                    .map_err(ApiError::from)?
                {
                    let (tx, rx) = mpsc::sync_channel(1);
                    std::thread::spawn(move || {
                        let _ = tx.send(PreparedAnswer::Missing(Box::new(p.perform())));
                    });
                    return Ok((Some(rx), None));
                }
                if let Some(p) = ws
                    .prepare_favorite_activation_command(reg, id, &args)
                    .map_err(ApiError::from)?
                {
                    let (tx, rx) = mpsc::sync_channel(1);
                    std::thread::spawn(move || {
                        let _ = tx.send(PreparedAnswer::Place(Box::new(p.perform())));
                    });
                    return Ok((Some(rx), None));
                }
                let command = Command::Execute {
                    binding_chord: None,
                    id: id.into(),
                    args: args.clone(),
                };
                if let Some(p) = ws.prepare_pick_command(&command).map_err(ApiError::from)? {
                    let control = p.control();
                    let (tx, rx) = mpsc::sync_channel(1);
                    std::thread::spawn(move || {
                        let _ = tx.send(PreparedAnswer::Pick(Box::new(p.perform())));
                    });
                    return Ok((Some(rx), Some(control)));
                }
                Ok((None, None))
            });
        let (receiver, control) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                return self.record_outcome(FeedOutcome::Failed {
                    message: format_folder_error(&error),
                })
            }
        };
        self.dynamic_work = Some(PendingCommand {
            binding_chord: None,
            id: id.into(),
            args: args.clone(),
            intent,
            receiver,
            control,
        });
        if self
            .dynamic_work
            .as_ref()
            .is_some_and(|p| p.receiver.is_none())
        {
            let result = self.shell.dispatch_command(Command::Execute {
                id: id.into(),
                args,
                binding_chord: None,
            });
            self.apply_dynamic_answer(result);
        }
        FeedOutcome::Pending
    }

    pub(super) fn start_dynamic_command_with_origin(
        &mut self,
        id: &str,
        args: serde_json::Value,
        binding_chord: Option<String>,
    ) -> FeedOutcome {
        let mut outcome = self.start_dynamic_command(id, args);
        if let Some(owner) = self.dynamic_work.as_mut() {
            owner.binding_chord = binding_chord.clone();
        }
        if let Some(chord) = binding_chord {
            if let Some(error) = self.last_error.as_mut() {
                *error = format!("Shortcut `{chord}`: {error}");
            }
            if let FeedOutcome::Failed { message } = &mut outcome {
                *message = format!("Shortcut `{chord}`: {message}");
            }
        }
        outcome
    }

    pub(super) fn poll_dynamic_targets(&mut self) {
        self.poll_field_target();
        if let Some(args) = self.manager.as_ref().and_then(|m| m.target_retry.clone()) {
            match self.shell.with_workspace_mut(|ws, _| {
                ws.begin_dynamic_resolution(args).map_err(ApiError::from)
            }) {
                Ok(result) => {
                    if let Some(manager) = self.manager.as_mut() {
                        manager.target_retry = None;
                        manager.target_preview = Some(result);
                        manager.clear_error();
                    }
                }
                Err(error) if matches!(error.kind, ApiErrorKind::FavoriteBusy) => {}
                Err(error) => {
                    if let Some(manager) = self.manager.as_mut() {
                        manager.target_retry = None;
                        manager.fail(format_folder_error(&error));
                    }
                }
            }
        }
        if let Some(result) = self.quick_menu.as_mut().and_then(|m| m.detail.as_mut()) {
            if result.status == DynamicResolutionStatus::Pending {
                if let Ok(current) = self.shell.with_workspace_mut(|ws, _| {
                    ws.dynamic_resolution_status(&result.intent, result.generation)
                }) {
                    *result = current;
                }
            }
        }
        if let Some(result) = self
            .manager
            .as_mut()
            .and_then(|m| m.target_preview.as_mut())
        {
            if result.status == DynamicResolutionStatus::Pending {
                if let Ok(current) = self.shell.with_workspace_mut(|ws, _| {
                    ws.dynamic_resolution_status(&result.intent, result.generation)
                }) {
                    *result = current;
                }
            }
        }
        if let Some(picker) = self.favorites.as_mut() {
            for result in &mut picker.resolutions {
                if result.status == DynamicResolutionStatus::Pending {
                    if let Ok(current) = self.shell.with_workspace_mut(|ws, _| {
                        ws.dynamic_resolution_status(&result.intent, result.generation)
                    }) {
                        *result = current;
                    }
                }
            }
        }
        let compose = self.favorites.as_ref().and_then(|picker| {
            let (text, id) = picker.dynamic_alias_entry()?;
            let result = picker.resolutions.iter().find(|r| matches!(&r.source, DynamicResolveSource::Favorite { id: resolved, side: None } if &id == resolved) && matches!(r.outcome, Some(DynamicResolutionOutcome::Resolved { .. })))?;
            if picker.displayed_alias().and_then(|a| a.dynamic_resolution.as_ref()).is_some_and(|r| r.intent == result.intent && r.generation == result.generation) { return None; }
            Some((text, picker.context().clone(), DynamicResolutionRef { intent: result.intent.clone(), generation: result.generation }))
        });
        if let Some((text, context, reference)) = compose {
            let result = self.shell.with_workspace(|ws, _, _| {
                ws.resolve_folder_destination(FolderResolveArgs {
                    project: None,
                    dynamic_resolution: Some(Box::new(reference)),
                    favorite_id: None,
                    target: None,
                    path: Some(text),
                    source: FolderSearchSource::Favorites,
                    context: Some(context),
                    side: None,
                })
            });
            match result {
                Ok(result) => {
                    if let (Some(alias), Some(picker)) = (result.alias, self.favorites.as_mut()) {
                        picker.redisplay_alias(AliasPathOutcome::Resolved { resolution: alias });
                    }
                }
                Err(error) => self.last_error = Some(format_folder_error(&ApiError::from(error))),
            }
        }
        let Some(owner) = self.dynamic_work.as_ref() else {
            return;
        };
        if let Some(receiver) = &owner.receiver {
            let outcome = match receiver.try_recv() {
                Ok(outcome) => outcome,
                Err(TryRecvError::Empty) => {
                    if let Some(control) = &owner.control {
                        let text =
                            format!("Resolving target: {:?} · Esc Cancel", control.progress());
                        self.place_notice = Some(text.clone());
                        if owner.id == "find.start" {
                            if let Some(search) = self.search.as_mut() {
                                search.controls.notice = text;
                            }
                        }
                    }
                    if owner.id == "hotlist.open_group" {
                        let generation = owner.args["generation"].as_u64().unwrap_or(0);
                        if let Ok(status) = self.shell.with_workspace_mut(|ws, _| {
                            ws.group_open_status(&owner.intent, generation)
                        }) {
                            self.place_notice =
                                Some(format!("Opening group: {:?} · Esc Cancel", status.progress));
                            if let Some(picker) = self.favorites.as_mut() {
                                picker.set_feedback(Some(places::PlaceFeedback {
                                    title: "Opening group:".into(),
                                    lines: vec![places::FeedbackLine {
                                        tone: places::Tone::Pending,
                                        text: format!("{:?} · Esc Cancel", status.progress),
                                    }],
                                    undo_available: false,
                                }));
                            }
                        }
                    }
                    if owner.id == "hotlist.create_missing_folder" {
                        if let Ok(result) = self.shell.with_workspace_mut(|ws, _| {
                            ws.missing_folder_creation_status(&owner.intent)
                        }) {
                            self.apply_dynamic_answer(Ok(Some(
                                QueryResult::MissingFolderCreation(Box::new(result)),
                            )));
                        }
                    }
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.apply_dynamic_answer(Err(api_internal("Target worker stopped".into())));
                    return;
                }
            };
            if let Some(owner) = self.dynamic_work.as_mut() {
                owner.receiver = None;
            }
            let command = self.dynamic_work.as_ref().map(|p| Command::Execute {
                binding_chord: None,
                id: p.id.clone(),
                args: p.args.clone(),
            });
            let answer = self.shell.with_workspace_mut(|ws, reg| match outcome {
                PreparedAnswer::Place(outcome) => ws
                    .finish_favorite_activation(*outcome)
                    .map(Some)
                    .map_err(ApiError::from),
                PreparedAnswer::Missing(outcome) => ws
                    .finish_missing_folder_preparation(*outcome)
                    .map(|r| Some(QueryResult::MissingFolderCreation(Box::new(r))))
                    .map_err(ApiError::from),
                PreparedAnswer::Pick(outcome) => ws
                    .finish_pick(Some(*outcome), |ws| match command {
                        Some(command) => handle_command(ws, reg, command),
                        None => Err(api_internal("Missing command owner".into())),
                    })
                    .map_err(ApiError::from)
                    .and_then(|r| r),
            });
            self.apply_dynamic_answer(answer);
        } else {
            let intent = owner.intent.clone();
            let creation = owner.id == "hotlist.create_missing_folder";
            let answer = self.shell.with_workspace_mut(|ws, _| {
                if creation {
                    ws.missing_folder_creation_status(&intent)
                        .map(|r| Some(QueryResult::MissingFolderCreation(Box::new(r))))
                        .map_err(ApiError::from)
                } else {
                    ws.folder_open_result(&intent)
                        .map(|r| Some(QueryResult::FolderOpen(r)))
                        .map_err(ApiError::from)
                }
            });
            self.apply_dynamic_answer(answer);
        }
    }

    fn remember_missing(&mut self, plan: &MissingFolderPlan, side: Option<PairSide>) {
        if !plan.creatable {
            return;
        }
        let Some(owner) = &self.dynamic_work else {
            return;
        };
        let id = owner.args["id"]
            .as_str()
            .or_else(|| owner.args["destination"]["favorite_id"].as_str());
        let context = owner
            .args
            .get("context")
            .or_else(|| owner.args.get("capture"));
        if let (Some(id), Some(context)) = (id, context) {
            if let Ok(capture) = serde_json::from_value(context.clone()) {
                self.dynamic_missing = Some(MissingPrompt {
                    args: HotlistCreateMissingFolderArgs {
                        id: id.into(),
                        expected: plan.resolved.target.clone(),
                        capture,
                        intent: owner.intent.clone(),
                        confirmed: false,
                        mode: serde_json::from_value(owner.args["mode"].clone())
                            .unwrap_or_default(),
                        side,
                        pair_mode: serde_json::from_value(owner.args["pair_mode"].clone()).ok(),
                        swap: owner.args["swap"].as_bool().unwrap_or(false),
                    },
                    plan: plan.clone(),
                    confirming: false,
                    return_mode: self.mode.clone(),
                });
            }
        }
    }

    pub(super) fn apply_dynamic_answer(&mut self, answer: Result<Option<QueryResult>, ApiError>) {
        let binding_chord = self
            .dynamic_work
            .as_ref()
            .and_then(|owner| owner.binding_chord.clone());
        if self
            .dynamic_work
            .as_ref()
            .is_some_and(|p| p.id == "find.start")
        {
            self.dynamic_work = None;
            let started = answer.and_then(|_| {
                self.shell.with_workspace(|ws, _, _| {
                    ws.find_session()
                        .map(|s| s.source_id())
                        .ok_or_else(|| api_internal("successful Find start has no session".into()))
                })
            });
            self.finish_find_start(started);
            return;
        }
        let mut pending = false;
        let mut clean = false;
        match answer {
            Ok(Some(QueryResult::FolderOpen(result))) => {
                pending = result.status == FolderWorkStatus::Pending;
                clean = matches!(
                    result.status,
                    FolderWorkStatus::Opened
                        | FolderWorkStatus::Unchanged
                        | FolderWorkStatus::Switched
                );
                if let Some(resolution) = result.resolution {
                    if let Some(menu) = self.quick_menu.as_mut().filter(|menu| {
                        menu.detail
                            .as_ref()
                            .is_some_and(|shown| shown.source == resolution.source)
                    }) {
                        menu.detail = Some((*resolution).clone());
                    }
                    if let Some(picker) = self.favorites.as_mut() {
                        picker.resolutions = vec![*resolution];
                    }
                }
                if let Some(error) = result.error {
                    self.dynamic_error(&error);
                }
                if result.status == FolderWorkStatus::ResolutionChanged {
                    self.last_error =
                        Some("Target changed; review the new target and activate again".into());
                }
            }
            Ok(Some(QueryResult::PairOpen(result))) => {
                let feedback = self.pair_feedback(&result);
                clean = feedback.clean();
                self.show_dynamic_feedback(feedback);
            }
            Ok(Some(QueryResult::GroupOpen(result))) => {
                let feedback = self.group_open_feedback(&result);
                clean = feedback.clean();
                self.show_dynamic_feedback(feedback);
            }
            Ok(Some(QueryResult::MissingFolderCreation(result))) => {
                pending = result.status == MissingFolderCreationStatus::Pending;
                clean = result.status == MissingFolderCreationStatus::Opened;
                let prefix = result
                    .created
                    .iter()
                    .map(|created| {
                        format!(
                            "{} [job {:?}]",
                            quickthorn_core::favorite_target_display(&created.target),
                            created.job
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" → ");
                self.place_notice = Some(format!(
                    "New folder: {:?} · {} created · created prefix: {} · job {:?}",
                    result.status,
                    result.created.len(),
                    if prefix.is_empty() { "none" } else { &prefix },
                    result.current_job
                ));
                if let Some(picker) = self.favorites.as_mut() {
                    let mut lines = result
                        .created
                        .iter()
                        .map(|created| places::FeedbackLine {
                            tone: places::Tone::Ok,
                            text: format!(
                                "Created: {} · job {:?}",
                                quickthorn_core::favorite_target_display(&created.target),
                                created.job
                            ),
                        })
                        .collect::<Vec<_>>();
                    if let Some(job) = result.current_job {
                        lines.push(places::FeedbackLine {
                            tone: places::Tone::Pending,
                            text: format!("Current job {job:?} · Esc Cancel"),
                        });
                    }
                    if let Some(error) = &result.error {
                        lines.push(places::FeedbackLine {
                            tone: places::Tone::Failed,
                            text: format_folder_error(error),
                        });
                    }
                    if lines.is_empty() && pending {
                        lines.push(places::FeedbackLine {
                            tone: places::Tone::Pending,
                            text: "Preparing target · Esc Cancel".into(),
                        });
                    }
                    picker.set_feedback(Some(places::PlaceFeedback {
                        title: format!(
                            "New folder: {:?} · Created prefix: {}",
                            result.status,
                            result.created.len()
                        ),
                        lines,
                        undo_available: false,
                    }));
                }
                if let Some(error) = &result.error {
                    self.last_error = Some(format_folder_error(error));
                }
            }
            Err(error) => self.dynamic_error(&error),
            _ => self.last_error = Some("Unexpected target response".into()),
        }
        if let (Some(chord), Some(error)) = (binding_chord, self.last_error.as_mut()) {
            if !error.starts_with("Shortcut `") {
                *error = format!("Shortcut `{chord}`: {error}");
            }
        }
        if !pending {
            self.dynamic_work = None;
        }
        if clean {
            self.cancel_dynamic_detail(false);
            self.favorites = None;
            self.quick_menu = None;
            self.dynamic_missing = None;
            self.last_error = None;
            self.mode = UiMode::Normal;
        }
    }
    fn show_dynamic_feedback(&mut self, feedback: places::PlaceFeedback) {
        self.place_notice = Some(feedback.status(&self.undo_hint()));
        if let Some(picker) = self.favorites.as_mut() {
            picker.set_feedback(Some(feedback));
        }
    }
    fn dynamic_error(&mut self, error: &ApiError) {
        self.redisplay_picker_alias_error(error);
        match &error.kind {
            ApiErrorKind::DynamicTarget { error } => {
                if let DynamicTargetError::MissingFolder { plan } = &**error {
                    self.remember_missing(plan, None);
                }
            }
            ApiErrorKind::PairSideInvalid { dynamic_errors, .. } => {
                for failure in dynamic_errors.iter() {
                    if let DynamicTargetError::MissingFolder { plan } = &failure.error {
                        self.remember_missing(plan, Some(failure.side));
                        break;
                    }
                }
            }
            ApiErrorKind::PairResolutionChanged { resolutions } => {
                if let Some(picker) = self.favorites.as_mut() {
                    picker.resolutions = [resolutions.left.clone(), resolutions.right.clone()]
                        .into_iter()
                        .flatten()
                        .map(|r| *r)
                        .collect();
                }
            }
            _ => {}
        }
        let message = format_folder_error(error);
        if let Some(picker) = self.favorites.as_mut() {
            let already_shown = picker.resolutions.iter().any(|r| matches!(&r.outcome, Some(DynamicResolutionOutcome::Error { error: shown }) if shown.kind == error.kind));
            picker.set_feedback(
                (!already_shown)
                    .then(|| places::PlaceFeedback::failure("Target could not open", message)),
            );
        }
        // The picker already carries this cause in detail; do not repeat it in a banner.
        self.last_error = self.favorites.is_none().then(|| format_folder_error(error));
    }

    pub(super) fn prompt_dynamic_missing(&mut self) -> FeedOutcome {
        let Some(prompt) = self.dynamic_missing.as_mut().filter(|p| p.plan.creatable) else {
            return FeedOutcome::Ignored;
        };
        prompt.confirming = true;
        self.mode = UiMode::NamePrompt {
            command_id: "hotlist.create_missing_folder".into(),
        };
        FeedOutcome::NeedsConfirmation {
            id: "hotlist.create_missing_folder".into(),
        }
    }
    pub(super) fn handle_dynamic_missing_key(
        &mut self,
        event: crossterm::event::KeyEvent,
    ) -> FeedOutcome {
        if event.kind != crossterm::event::KeyEventKind::Press {
            return FeedOutcome::Ignored;
        }
        use crossterm::event::KeyCode;
        match event.code {
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                if let Some(prompt) = self.dynamic_missing.as_mut() {
                    prompt.confirming = false;
                    self.mode = prompt.return_mode.clone();
                }
                FeedOutcome::NameCancelled
            }
            KeyCode::Char('y' | 'Y') => {
                let Some(prompt) = self.dynamic_missing.take() else {
                    return FeedOutcome::Ignored;
                };
                let mut args = prompt.args;
                args.confirmed = true;
                self.mode = prompt.return_mode;
                match serde_json::to_value(args) {
                    Ok(args) => self.start_dynamic_command("hotlist.create_missing_folder", args),
                    Err(error) => self.record_outcome(FeedOutcome::Failed {
                        message: error.to_string(),
                    }),
                }
            }
            _ => FeedOutcome::Ignored,
        }
    }
    pub(super) fn draw_dynamic_missing(
        &self,
        frame: &mut Frame,
        area: Rect,
        theme: &TuiTheme,
    ) -> bool {
        let Some(prompt) = self.dynamic_missing.as_ref().filter(|p| p.confirming) else {
            return false;
        };
        let ancestor = prompt
            .plan
            .existing_ancestor
            .as_ref()
            .map(quickthorn_core::favorite_target_display)
            .unwrap_or_else(|| "unavailable".into());
        let segments = prompt
            .plan
            .missing
            .iter()
            .enumerate()
            .map(|(i, s)| match s {
                FavoritePathSegment::Text { value } => format!("{}. {value}", i + 1),
                FavoritePathSegment::Native { .. } => format!("{}. native folder name", i + 1),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let text = format!("New folder\nTarget: {}\nExisting ancestor: {ancestor}\nOrdered segments:\n{segments}\nCreate folder? y Confirm · n/Esc Keep", prompt.plan.resolved.path.as_str());
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(text)
                .wrap(ratatui::widgets::Wrap { trim: false })
                .style(theme.primary),
            area,
        );
        true
    }

    pub(super) fn handle_manager_target_key(
        &mut self,
        event: crossterm::event::KeyEvent,
    ) -> FeedOutcome {
        use crossterm::event::{KeyCode, KeyModifiers};
        if self.is_field_show_target(event) {
            return self.preview_manager_target(true);
        }
        if !self.dynamic_chords.is_empty() {
            return FeedOutcome::Pending;
        }
        if let Some(manager) = self.manager.as_mut() {
            match event.code {
                KeyCode::Esc => {
                    if let Some(result) = manager.target_preview.take() {
                        let _ = self
                            .shell
                            .with_workspace_mut(|ws, _| ws.cancel_folder_work(&result.intent));
                    }
                    manager.cancel_target();
                    return FeedOutcome::Ignored;
                }
                KeyCode::Enter => {
                    manager.keep_target();
                    return FeedOutcome::Ignored;
                }
                KeyCode::Char('l' | 'L') if event.modifiers.contains(KeyModifiers::CONTROL) => {
                    manager.target_edited = true;
                    manager.native_variables = match manager.native_variables {
                        NativeVariablePolicy::Convert => NativeVariablePolicy::Literal,
                        NativeVariablePolicy::Literal => NativeVariablePolicy::Convert,
                    };
                }
                KeyCode::Backspace => {
                    manager.target_edited = true;
                    if let Some(input) = manager.target_input.as_mut() {
                        input.pop();
                    }
                }
                KeyCode::Char(ch) if is_text_input(event.modifiers, ch) => {
                    manager.target_edited = true;
                    if let Some(input) = manager.target_input.as_mut() {
                        if input.len() + ch.len_utf8() <= 4096 {
                            input.push(ch);
                        }
                    }
                }
                _ => return FeedOutcome::Ignored,
            }
        }
        self.preview_manager_target(false)
    }

    pub(super) fn preview_manager_target(&mut self, filesystem: bool) -> FeedOutcome {
        let context = match self.query_folder_context() {
            Ok(c) => c,
            Err(error) => return self.manager_failed(&error),
        };
        let Some(manager) = self.manager.as_mut() else {
            return FeedOutcome::Ignored;
        };
        manager.target_retry = None;
        if let Some(result) = manager.target_preview.take() {
            let _ = self
                .shell
                .with_workspace_mut(|ws, _| ws.cancel_folder_work(&result.intent));
        }
        manager.literal_preview = None;
        if !manager.target_edited && !manager.target_dynamic {
            manager.literal_preview = manager.focused_target();
            return FeedOutcome::Ignored;
        }
        let Some(target) = manager.draft_target() else {
            return FeedOutcome::Ignored;
        };
        if !manager.target_dynamic {
            let result = self.shell.with_workspace(|ws, _, _| {
                ws.resolve_folder_destination(FolderResolveArgs {
                    project: None,
                    dynamic_resolution: None,
                    favorite_id: None,
                    side: None,
                    source: FolderSearchSource::Favorites,
                    context: Some(context),
                    target: matches!(target, FavoriteTarget::SavedConnection { .. })
                        .then_some(target.clone()),
                    path: (!matches!(target, FavoriteTarget::SavedConnection { .. }))
                        .then(|| manager.target_input.clone())
                        .flatten(),
                })
                .map_err(ApiError::from)
            });
            match result {
                Ok(result) if result.alias.is_none() => {
                    manager.literal_preview = Some(result.target);
                }
                Ok(_) => {
                    manager.fail(
                        "Aliases are not stored as favorite targets. Enter a literal folder path."
                            .into(),
                    );
                }
                Err(error) => return self.manager_failed(&error),
            }
            return FeedOutcome::Ignored;
        }
        self.folder_intent = self.folder_intent.saturating_add(1);
        let args = DynamicResolveArgs {
            source: DynamicResolveSource::Draft { target },
            context,
            intent: format!("tui-draft-{}", self.folder_intent),
            generation: self.folder_intent,
            native_variables: if manager.target_edited {
                manager.native_variables
            } else {
                NativeVariablePolicy::Literal
            },
            allow_filesystem: filesystem,
            current_folder: None,
        };
        match self.shell.with_workspace_mut(|ws, _| {
            ws.begin_dynamic_resolution(args.clone())
                .map_err(ApiError::from)
        }) {
            Ok(result) => {
                if let Some(manager) = self.manager.as_mut() {
                    manager.target_preview = Some(result);
                    manager.clear_error();
                }
                FeedOutcome::Ignored
            }
            Err(error) if matches!(error.kind, ApiErrorKind::FavoriteBusy) => {
                if let Some(manager) = self.manager.as_mut() {
                    manager.target_retry = Some(args);
                    manager.clear_error();
                }
                FeedOutcome::Pending
            }
            Err(error) => self.manager_failed(&error),
        }
    }

    pub(super) fn is_field_show_target(&mut self, event: crossterm::event::KeyEvent) -> bool {
        if event.kind != crossterm::event::KeyEventKind::Press {
            return false;
        }
        if is_text_input(
            event.modifiers,
            match event.code {
                crossterm::event::KeyCode::Char(ch) => ch,
                _ => '\0',
            },
        ) && matches!(event.code, crossterm::event::KeyCode::Char(_))
        {
            self.dynamic_chords.clear();
            return false;
        }
        let Some(binding) = self.picker_bindings().and_then(|b| b.show_target) else {
            self.dynamic_chords.clear();
            return false;
        };
        let Some(chord) = crate::chord::chord_from_key(event) else {
            return false;
        };
        let sequence: Vec<_> = binding
            .split(',')
            .filter_map(|p| p.trim().parse::<Chord>().ok())
            .map(|c| c.to_string())
            .collect();
        self.dynamic_chords.push(chord.to_string());
        if self.dynamic_chords == sequence {
            self.dynamic_chords.clear();
            return true;
        }
        if !sequence.starts_with(&self.dynamic_chords) {
            self.dynamic_chords.clear();
        }
        false
    }

    pub(super) fn begin_field_target(
        &mut self,
        text: String,
        mut owner: FieldOwner,
    ) -> FeedOutcome {
        self.cancel_field_target();
        if matches!(owner, FieldOwner::Transfer { .. }) {
            self.cancel_transfer_suggestion_pick();
        }
        let window = match self.query_folder_search(FolderSearchArgs {
            text: text.clone(),
            ..Default::default()
        }) {
            Ok(w) => w,
            Err(error) => {
                return self.record_outcome(FeedOutcome::Failed {
                    message: format_folder_error(&error),
                })
            }
        };
        let id = match window.entry {
            Some(FolderEntryObservation::Alias { outcome, .. }) => match *outcome {
                AliasPathOutcome::Error {
                    error: AliasPathError::DynamicTarget { favorite_id, .. },
                } => Some(favorite_id),
                AliasPathOutcome::Resolved { resolution } => Some(resolution.favorite_id),
                _ => None,
            },
            _ => None,
        };
        let alias = id.is_some();
        let id = id.or_else(|| {
            if matches!(owner, FieldOwner::Transfer { .. }) {
                self.transfer_dynamic_suggestion()
            } else {
                None
            }
        });
        let Some(id) = id else {
            return FeedOutcome::Ignored;
        };
        let context = match self.query_folder_context() {
            Ok(c) => c,
            Err(error) => {
                return self.record_outcome(FeedOutcome::Failed {
                    message: format_folder_error(&error),
                })
            }
        };
        if let FieldOwner::Transfer { owner, revision } = &mut owner {
            let Some(current) = self.supersede_transfer_preview(*owner, *revision) else {
                return FeedOutcome::Ignored;
            };
            *revision = current;
        }
        self.folder_intent = self.folder_intent.saturating_add(1);
        let args = DynamicResolveArgs {
            source: DynamicResolveSource::Favorite { id, side: None },
            context: context.clone(),
            intent: format!("tui-field-{}", self.folder_intent),
            generation: self.folder_intent,
            allow_filesystem: true,
            native_variables: NativeVariablePolicy::Literal,
            current_folder: None,
        };
        match self
            .shell
            .with_workspace_mut(|ws, _| ws.begin_dynamic_resolution(args).map_err(ApiError::from))
        {
            Ok(result) => {
                if matches!(&owner, FieldOwner::Find { .. }) {
                    if let Some(search) = self.search.as_mut() {
                        search.target_preview_requested = true;
                    }
                }
                self.field_resolution = Some(FieldResolution {
                    owner,
                    text,
                    context,
                    result,
                    alias,
                });
                FeedOutcome::Pending
            }
            Err(error) => self.record_outcome(FeedOutcome::Failed {
                message: format_folder_error(&error),
            }),
        }
    }

    fn poll_field_target(&mut self) {
        let Some(mut field) = self.field_resolution.take() else {
            return;
        };
        let current = match &field.owner {
            FieldOwner::Transfer { owner, revision } => self
                .transfer_alias_field()
                .is_some_and(|(o, r, text)| o == *owner && r == *revision && text == field.text),
            FieldOwner::Find { index } => self
                .search
                .as_ref()
                .and_then(|s| s.controls.alias_roots.get(*index))
                .is_some_and(|w| w.text == field.text),
        };
        if !current {
            let _ = self
                .shell
                .with_workspace_mut(|ws, _| ws.cancel_folder_work(&field.result.intent));
            return;
        }
        match self.shell.with_workspace_mut(|ws, _| {
            ws.dynamic_resolution_status(&field.result.intent, field.result.generation)
                .map_err(ApiError::from)
        }) {
            Ok(result) => field.result = result,
            Err(error) => {
                self.last_error = Some(format_folder_error(&error));
                return;
            }
        }
        if field.result.status == DynamicResolutionStatus::Pending {
            let text = resolution_text(&field.result);
            self.place_notice = Some(text.clone());
            if matches!(field.owner, FieldOwner::Find { .. }) {
                if let Some(search) = self.search.as_mut() {
                    search.controls.notice = text;
                }
            }
            self.field_resolution = Some(field);
            return;
        }
        self.place_notice = None;
        if !field.alias {
            if let FieldOwner::Transfer { owner, revision } = &field.owner {
                match &field.result.outcome {
                    Some(DynamicResolutionOutcome::Resolved { destination }) => {
                        self.apply_transfer_picked_target(
                            *owner,
                            *revision,
                            destination.target.clone(),
                        );
                    }
                    Some(DynamicResolutionOutcome::Error { error }) => {
                        self.apply_transfer_target_error(*owner, *revision, error);
                    }
                    None => {}
                }
            }
            return;
        }
        let result = self.shell.with_workspace(|ws, _, _| {
            ws.resolve_folder_destination(FolderResolveArgs {
                project: None,
                dynamic_resolution: Some(Box::new(DynamicResolutionRef {
                    intent: field.result.intent.clone(),
                    generation: field.result.generation,
                })),
                favorite_id: None,
                target: None,
                path: Some(field.text),
                source: FolderSearchSource::Favorites,
                context: Some(field.context),
                side: None,
            })
            .map_err(ApiError::from)
        });
        match result {
            Ok(destination) => {
                if let Some(alias) = destination.alias {
                    match field.owner {
                        FieldOwner::Transfer { owner, revision } => {
                            self.apply_transfer_alias(owner, revision, alias)
                        }
                        FieldOwner::Find { index } => {
                            if let Some(window) = self
                                .search
                                .as_mut()
                                .and_then(|s| s.controls.alias_roots.get_mut(index))
                            {
                                window.entry = Some(FolderEntryObservation::Alias {
                                    outcome: Box::new(AliasPathOutcome::Resolved {
                                        resolution: alias,
                                    }),
                                    completions: None,
                                });
                            }
                        }
                    }
                }
            }
            Err(error) => self.last_error = Some(format_folder_error(&error)),
        }
    }

    pub(super) fn transfer_field_progress(&self) -> Option<String> {
        let field = self.field_resolution.as_ref()?;
        matches!(field.owner, FieldOwner::Transfer { .. }).then(|| resolution_text(&field.result))
    }
    pub(super) fn transfer_field_pending(&self) -> bool {
        self.field_resolution.as_ref().is_some_and(|field| {
            matches!(field.owner, FieldOwner::Transfer { .. })
                && field.result.status == DynamicResolutionStatus::Pending
        })
    }
    pub(super) fn cancel_transfer_field_target(&mut self) {
        if self
            .field_resolution
            .as_ref()
            .is_some_and(|field| matches!(field.owner, FieldOwner::Transfer { .. }))
        {
            self.cancel_field_target();
        }
    }
    pub(super) fn cancel_find_field_target(&mut self) -> bool {
        if self
            .field_resolution
            .as_ref()
            .is_some_and(|field| matches!(field.owner, FieldOwner::Find { .. }))
        {
            self.cancel_field_target()
        } else {
            false
        }
    }
    pub(super) fn cancel_field_target(&mut self) -> bool {
        let Some(field) = self.field_resolution.take() else {
            return false;
        };
        let _ = self
            .shell
            .with_workspace_mut(|ws, _| ws.cancel_folder_work(&field.result.intent));
        self.place_notice = None;
        if matches!(field.owner, FieldOwner::Find { .. }) {
            if let Some(search) = self.search.as_mut() {
                search.controls.notice.clear();
            }
        }
        true
    }
    pub(super) fn redisplay_find_alias_error(&mut self, error: &ApiError) -> bool {
        let ApiErrorKind::AliasPath { error } = &error.kind else {
            return false;
        };
        let AliasPathError::StaleResolution { text, current, .. } = &**error else {
            return false;
        };
        let Some(search) = self.search.as_mut() else {
            return false;
        };
        let mut adopted = false;
        for window in &mut search.controls.alias_roots {
            if &window.text == text {
                window.entry = Some(FolderEntryObservation::Alias {
                    outcome: current.clone(),
                    completions: None,
                });
                adopted = true;
            }
        }
        adopted
    }
}
