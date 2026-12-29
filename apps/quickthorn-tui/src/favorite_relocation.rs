//! Contextual terminal confirmation. Only core's opaque offer authorizes work.
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use quickthorn_api::{
    FavoriteRelocationObservation as Observation, HotlistRelocateResult as ResultKind,
};
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub(super) struct PendingRelocationCommand {
    generation: u64,
    undo: bool,
    receiver: Receiver<CompletedCommand>,
    worker: std::thread::JoinHandle<()>,
}
enum CompletedCommand {
    Relocate(Box<quickthorn_core::FavoriteRelocationCompletion>),
    Undo(Box<Result<quickthorn_core::FavoriteWriteOutcome, quickthorn_core::FavoriteWriteFailure>>),
}

pub(super) struct RelocationPrompt {
    generation: u64,
    owner: quick_menu::PendingFolderOpen,
    observation: Observation,
    update: bool,
    once: bool,
    pending: bool,
    submitting: bool,
    finished: bool,
    message: String,
    saved: Option<quickthorn_api::FavoriteMutationResult>,
    undone: bool,
    undo_message: Option<String>,
    undo_pending: bool,
    observations: Vec<String>,
    scroll: usize,
}
impl RelocationPrompt {
    fn id(&self) -> &str {
        match &self.observation {
            Observation::Offered { favorite_id, .. }
            | Observation::InTrash { favorite_id }
            | Observation::NotFound { favorite_id, .. }
            | Observation::Ambiguous { favorite_id }
            | Observation::VolumeUnavailable { favorite_id }
            | Observation::VolumeMismatch { favorite_id }
            | Observation::TimedOut { favorite_id }
            | Observation::Busy { favorite_id } => favorite_id,
        }
    }
}

impl App {
    pub(super) fn favorite_metadata_revision(&self) -> Result<String, ApiError> {
        self.shell.with_workspace(|ws, r, k| {
            match handle_query(
                Some(ws),
                r,
                k,
                Query::Hotlist {
                    offset: 0,
                    len: 0,
                    expected_revision: None,
                    filter: None,
                },
            )? {
                QueryResult::Hotlist(window) => Ok(window.revision),
                other => Err(api_internal(format!("expected Hotlist, got {other:?}"))),
            }
        })
    }
    pub(super) fn sync_favorite_observation_generation(&mut self) {
        self.favorite_observations_seen = self.shell.with_workspace_mut(|ws, _| {
            ws.poll_favorite_health_cache();
            ws.favorite_health_generation()
        });
    }
    pub(super) fn observe_favorite_observations(&mut self) -> bool {
        let expired = self.expire_relocation();
        let before = self.favorite_observations_seen;
        self.sync_favorite_observation_generation();
        if before == self.favorite_observations_seen {
            return expired;
        }
        let mut visible = false;
        // A retained original picker cannot query its pre-navigation context
        // during a confirmation. It closes on our own successful landing.
        if self.favorites.is_some() && self.relocation.is_none() {
            visible = true;
            if let Err(error) = self.refresh_favorites_search() {
                self.last_error = Some(format_folder_error(&error));
            }
        }
        if self.manager.is_some() {
            visible = true;
            let filter = self
                .manager
                .as_ref()
                .map(|m| m.filter().to_owned())
                .unwrap_or_default();
            match self.query_hotlist(&filter) {
                Ok(mut window) => {
                    let selected = self
                        .manager
                        .as_ref()
                        .and_then(|manager| manager.selected_id())
                        .map(str::to_owned);
                    if let Some(id) =
                        selected.filter(|id| !window.entries.iter().any(|entry| &entry.id == id))
                    {
                        if let Some(entry) = self.favorite_entry(&id) {
                            window.entries.push(entry);
                        }
                    }
                    if let Some(manager) = self.manager.as_mut() {
                        manager.apply_observations(window);
                    }
                }
                Err(error) => {
                    if let Some(manager) = self.manager.as_mut() {
                        manager.fail(format_folder_error(&error));
                    }
                }
            }
        }
        if self.relocation.is_some() {
            visible = true;
            self.refresh_relocation_observations();
        }
        visible || expired
    }
    fn expire_relocation(&mut self) -> bool {
        let Some(prompt) = self.relocation.as_mut() else {
            return false;
        };
        let Observation::Offered { expires_at, .. } = &prompt.observation else {
            return false;
        };
        if (prompt.update || prompt.once) && !unexpired(expires_at) {
            prompt.update = false;
            prompt.once = false;
            prompt.message = "Offer expired. Open the favorite again.".into();
            return true;
        }
        false
    }
    fn refresh_relocation_observations(&mut self) {
        let Some(id) = self
            .relocation
            .as_ref()
            .map(|prompt| prompt.id().to_owned())
        else {
            return;
        };
        let answer = self
            .shell
            .with_workspace(|ws, r, k| handle_query(Some(ws), r, k, Query::Favorite { id }));
        if let (Ok(QueryResult::Hotlist(window)), Some(prompt)) = (answer, self.relocation.as_mut())
        {
            prompt.observations = window
                .entries
                .first()
                .map(|entry| {
                    crate::favorite_observations::labels(
                        entry.health.as_ref(),
                        entry.identity.as_ref(),
                    )
                })
                .unwrap_or_default();
        }
    }
    pub(super) fn adopt_relocation(
        &mut self,
        owner: quick_menu::PendingFolderOpen,
        observation: Observation,
    ) {
        self.folder_intent = self.folder_intent.saturating_add(1);
        let offered = matches!(observation, Observation::Offered { .. });
        let message = match &owner.binding_chord {
            Some(chord) => format!("Shortcut `{chord}`: {}", lookup_message(&observation)),
            None => lookup_message(&observation).into(),
        };
        self.last_error = (!offered).then(|| message.clone());
        self.relocation = Some(RelocationPrompt {
            generation: self.folder_intent,
            owner,
            observation,
            update: offered,
            once: offered,
            pending: false,
            submitting: false,
            finished: false,
            message,
            saved: None,
            undone: false,
            undo_message: None,
            undo_pending: false,
            observations: Vec::new(),
            scroll: 0,
        });
        self.refresh_relocation_observations();
    }
    pub(super) fn handle_relocation_key(&mut self, event: KeyEvent) -> FeedOutcome {
        if event.kind != KeyEventKind::Press {
            return FeedOutcome::Ignored;
        }
        self.expire_relocation();
        let Some(prompt) = self.relocation.as_mut() else {
            return FeedOutcome::Ignored;
        };
        if matches!(event.code, KeyCode::PageDown | KeyCode::Down) {
            prompt.scroll = prompt.scroll.saturating_add(1);
            return FeedOutcome::Ignored;
        }
        if matches!(event.code, KeyCode::PageUp | KeyCode::Up) {
            prompt.scroll = prompt.scroll.saturating_sub(1);
            return FeedOutcome::Ignored;
        }
        if event.code == KeyCode::Esc
            || (event.code == KeyCode::Char('c') && event.modifiers.is_empty())
        {
            if !prompt.pending && !prompt.submitting && !prompt.undo_pending {
                let finished = prompt.finished;
                self.relocation = None;
                if finished {
                    self.favorites = None;
                    self.quick_menu = None;
                    self.mode = UiMode::Normal;
                } else if self.favorites.is_some() {
                    if let Err(error) = self.refresh_favorites_search() {
                        self.last_error = Some(format_folder_error(&error));
                    }
                }
            }
            return FeedOutcome::Ignored;
        }
        if event.code == KeyCode::Char('z') && event.modifiers == KeyModifiers::CONTROL {
            return self.undo_relocation();
        }
        let choice = match (event.code, event.modifiers) {
            (KeyCode::Char('u') | KeyCode::Enter, KeyModifiers::NONE) if prompt.update => {
                quickthorn_api::FavoriteRelocationChoice::UpdateAndOpen
            }
            (KeyCode::Char('o'), KeyModifiers::NONE) if prompt.once => {
                quickthorn_api::FavoriteRelocationChoice::OpenOnce
            }
            _ => return FeedOutcome::Ignored,
        };
        let Observation::Offered {
            favorite_id, token, ..
        } = &prompt.observation
        else {
            return FeedOutcome::Ignored;
        };
        let args = quickthorn_api::HotlistRelocateArgs {
            id: favorite_id.clone(),
            token: token.clone(),
            choice,
            expected_revision: prompt.owner.revision.clone(),
        };
        prompt.update = false;
        prompt.once = false;
        let generation = prompt.generation;
        if self.relocation_command.is_some() {
            return FeedOutcome::Ignored;
        }
        // Use the registered hotlist.relocate preparation used by ShellState;
        // only its off-lock wait moves to this bounded UI-owned worker.
        let prepared = self.shell.with_workspace(|ws, registry, _| {
            ws.prepare_favorite_relocation_command(
                registry,
                "hotlist.relocate",
                &serde_json::json!(args),
            )
            .map_err(ApiError::from)
        });
        match prepared {
            Ok(Some(prepared)) => {
                let (send, receiver) = mpsc::sync_channel(1);
                let worker = std::thread::spawn(move || {
                    let _ = send.send(CompletedCommand::Relocate(Box::new(prepared.perform())));
                });
                self.relocation_command = Some(PendingRelocationCommand {
                    generation,
                    undo: false,
                    receiver,
                    worker,
                });
                if let Some(prompt) = self.relocation.as_mut() {
                    prompt.submitting = true;
                    prompt.message = "Verifying folder…".into();
                }
                FeedOutcome::Pending
            }
            Err(error) => {
                if let Some(prompt) = self.relocation.as_mut() {
                    prompt.message = format_folder_error(&error);
                }
                FeedOutcome::Ignored
            }
            Ok(None) => FeedOutcome::Ignored,
        }
    }
    pub(super) fn poll_relocation_command(&mut self) {
        let Some(command) = self.relocation_command.as_ref() else {
            return;
        };
        let completed = match command.receiver.try_recv() {
            Ok(completed) => Some(completed),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None,
        };
        let Some(command) = self.relocation_command.take() else {
            return;
        };
        let _ = command.worker.join();
        // Always finish core's real receipt, even if this UI owner retired.
        let answer = completed.map(|completed| {
            self.shell.with_workspace_mut(|ws, _| match completed {
                CompletedCommand::Relocate(completed) => ws
                    .finish_favorite_relocation(*completed)
                    .map(|answer| QueryResult::FavoriteRelocation(Box::new(answer)))
                    .map_err(ApiError::from),
                CompletedCommand::Undo(completed) => ws
                    .finish_favorite_write(*completed)
                    .map(QueryResult::FavoriteMutation)
                    .map_err(ApiError::from),
            })
        });
        let Some(prompt) = self
            .relocation
            .as_mut()
            .filter(|prompt| prompt.generation == command.generation)
        else {
            return;
        };
        prompt.submitting = false;
        if command.undo {
            prompt.undo_pending = false;
            self.apply_relocation_undo(answer.unwrap_or_else(|| {
                Err(api_internal(
                    "Undo worker stopped. Check Favorites before trying again.".into(),
                ))
            }));
            return;
        }
        match answer {
            Some(Ok(QueryResult::FavoriteRelocation(answer))) => {
                self.apply_relocation_answer(*answer);
            }
            Some(Err(error)) => prompt.message = format_folder_error(&error),
            None => {
                prompt.message =
                    "Relocation worker stopped. Check Favorites before trying again.".into()
            }
            Some(Ok(other)) => {
                prompt.message = format!("Unexpected relocation response: {other:?}")
            }
        }
    }
    pub(super) fn join_relocation_command(&mut self) {
        if let Some(command) = self.relocation_command.take() {
            let _ = command.worker.join();
        }
    }
    pub(super) fn apply_relocation_answer(&mut self, answer: ResultKind) -> FeedOutcome {
        let Some(prompt) = self.relocation.as_mut() else {
            return FeedOutcome::Ignored;
        };
        prompt.update = false;
        prompt.once = false;
        prompt.submitting = false;
        match answer {
            ResultKind::Updated { mutation, open } => {
                prompt.saved = Some(mutation);
                self.start_relocation_open(open)
            }
            ResultKind::OpenOnce { open } => self.start_relocation_open(open),
            ResultKind::StaleOffer { reason } => {
                prompt.message = match reason {
                    quickthorn_api::RelocationStaleReason::UnknownToken => {
                        "Offer is no longer available. Open the favorite again."
                    }
                    quickthorn_api::RelocationStaleReason::Expired => {
                        "Offer expired. Open the favorite again."
                    }
                    quickthorn_api::RelocationStaleReason::TargetChanged => {
                        "Favorite target changed. Open the favorite again."
                    }
                    quickthorn_api::RelocationStaleReason::CandidateChanged => {
                        "Candidate moved or was replaced. Open the favorite again."
                    }
                    quickthorn_api::RelocationStaleReason::Superseded => {
                        "A newer folder request replaced this offer."
                    }
                    quickthorn_api::RelocationStaleReason::ContextChanged => {
                        "Original pane or tab changed. Open the favorite again."
                    }
                }
                .into();
                FeedOutcome::Ignored
            }
            ResultKind::RevisionConflict {
                error,
                open_once_available,
                expires_at,
            } => {
                prompt.message = format!("Favorites changed: {}", format_folder_error(&error));
                prompt.once = open_once_available && unexpired(&expires_at);
                if let Observation::Offered {
                    expires_at: old, ..
                } = &mut prompt.observation
                {
                    *old = expires_at;
                }
                if open_once_available && !prompt.once {
                    prompt.message = "Offer expired. Open the favorite again.".into();
                }
                FeedOutcome::Ignored
            }
            ResultKind::VerificationFailed { error } => {
                prompt.message = format!(
                    "Candidate verification failed: {}",
                    format_folder_error(&error)
                );
                FeedOutcome::Ignored
            }
        }
    }
    fn start_relocation_open(&mut self, open: quickthorn_api::FolderOpenResult) -> FeedOutcome {
        let Some(prompt) = self.relocation.as_mut() else {
            return FeedOutcome::Ignored;
        };
        prompt.pending = open.status == quickthorn_api::FolderWorkStatus::Pending;
        let generation = prompt.generation;
        if prompt.pending {
            prompt.message = "Opening folder…".into();
            let mut owner = prompt.owner.clone();
            owner.intent = open.intent;
            owner.relocation_generation = Some(generation);
            self.folder_open = Some(owner);
            return FeedOutcome::Pending;
        }
        self.finish_relocation_open(generation, open)
    }
    pub(super) fn finish_relocation_open(
        &mut self,
        generation: u64,
        open: quickthorn_api::FolderOpenResult,
    ) -> FeedOutcome {
        let Some(prompt) = self
            .relocation
            .as_mut()
            .filter(|p| p.generation == generation)
        else {
            return FeedOutcome::Ignored;
        };
        prompt.pending = false;
        prompt.finished = true;
        let successful = open.relocation.is_none()
            && matches!(
                open.status,
                quickthorn_api::FolderWorkStatus::Opened
                    | quickthorn_api::FolderWorkStatus::Unchanged
                    | quickthorn_api::FolderWorkStatus::Switched
            );
        prompt.message = if successful {
            if prompt.saved.is_some() {
                "Folder opened."
            } else {
                "Opened once; favorite unchanged."
            }
            .into()
        } else if let Some(observation) = &open.relocation {
            format!("Folder did not open: {}", lookup_message(observation))
        } else {
            format!(
                "Folder did not open ({:?}): {}",
                open.status,
                open.error
                    .as_ref()
                    .map(format_folder_error)
                    .unwrap_or_default()
            )
        };
        if successful {
            // Ordinary picker lifecycle closes after landing; its old captured
            // context must never be used for post-navigation observation reads.
            self.favorites = None;
            self.quick_menu = None;
            self.mode = UiMode::Normal;
        }
        self.refresh_relocation_observations();
        FeedOutcome::Executed {
            id: "hotlist.relocate".into(),
        }
    }
    fn undo_relocation(&mut self) -> FeedOutcome {
        if self.relocation_command.is_some() {
            return FeedOutcome::Ignored;
        }
        let Some(receipt) = self
            .relocation
            .as_ref()
            .filter(|p| !p.undone)
            .and_then(|p| p.saved.clone())
        else {
            return FeedOutcome::Ignored;
        };
        let Some(token) = receipt.undo_token else {
            return FeedOutcome::Ignored;
        };
        let args = quickthorn_api::FavoriteMutationArgs {
            native_variables: quickthorn_api::NativeVariablePolicy::Convert,
            expected_revision: receipt.revision,
            mutation: quickthorn_api::FavoriteMutation::Undo { token },
        };
        let prepared = self.shell.with_workspace(|ws, registry, _| {
            ws.prepare_favorite_command(registry, "hotlist.undo", &serde_json::json!(args))
                .map_err(ApiError::from)
        });
        match prepared {
            Ok(Some(prepared)) => {
                let generation = self
                    .relocation
                    .as_ref()
                    .map(|prompt| prompt.generation)
                    .unwrap_or(0);
                let (send, receiver) = mpsc::sync_channel(1);
                let worker = std::thread::spawn(move || {
                    let _ = send.send(CompletedCommand::Undo(Box::new(prepared.perform())));
                });
                self.relocation_command = Some(PendingRelocationCommand {
                    generation,
                    undo: true,
                    receiver,
                    worker,
                });
                if let Some(prompt) = self.relocation.as_mut() {
                    prompt.undo_pending = true;
                    prompt.undo_message = Some("Undoing saved target…".into());
                }
                return FeedOutcome::Pending;
            }
            Err(error) => self.apply_relocation_undo(Err(error)),
            Ok(None) => {
                self.apply_relocation_undo(Err(api_internal("Undo command is unavailable".into())))
            }
        }
        FeedOutcome::Ignored
    }
    fn apply_relocation_undo(&mut self, answer: Result<QueryResult, ApiError>) {
        if let Some(prompt) = self.relocation.as_mut() {
            match answer {
                Ok(QueryResult::FavoriteMutation(_)) => {
                    prompt.undone = true;
                    prompt.undo_message = Some("Undone; original favorite target restored.".into());
                }
                Err(error) => {
                    prompt.undo_message =
                        Some(format!("Undo failed: {}", format_folder_error(&error)));
                }
                other => {
                    prompt.undo_message = Some(format!("Unexpected Undo response: {other:?}"));
                }
            }
        }
    }
    pub(super) fn draw_relocation(&mut self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        let Some(prompt) = self.relocation.as_mut() else {
            return;
        };
        let cells = usize::from(area.width).max(1);
        let destination = match prompt.owner.mode {
            quickthorn_api::FolderOpenMode::Other | quickthorn_api::FolderOpenMode::OtherNewTab => {
                prompt.owner.context.other.pane
            }
            _ => prompt.owner.context.source.pane,
        };
        let mode = match prompt.owner.mode {
            quickthorn_api::FolderOpenMode::Current => "Current tab",
            quickthorn_api::FolderOpenMode::NewTab => "New tab",
            quickthorn_api::FolderOpenMode::Other => "Other pane",
            quickthorn_api::FolderOpenMode::OtherNewTab => "New tab in other pane",
            quickthorn_api::FolderOpenMode::SwitchTab => "Existing tab",
        };
        let mut lines = vec![
            "Favorite folder relocation".to_owned(),
            format!("Destination {destination:?} pane · {mode}"),
        ];
        if let Observation::Offered { candidate, .. } = &prompt.observation {
            lines.push(format!("Candidate: {candidate}"));
        }
        if let Some(receipt) = &prompt.saved {
            lines.push(if prompt.undone {
                "Undone".into()
            } else if receipt.changed {
                "Saved".into()
            } else {
                "Favorite unchanged".into()
            });
        }
        // A late listing completion cannot overwrite a newer Undo outcome.
        if !prompt.undone {
            lines.push(prompt.message.clone());
        }
        lines.extend(prompt.undo_message.clone());
        lines.extend(prompt.observations.clone());
        let body: Vec<_> = lines
            .iter()
            .flat_map(|line| presentation::wrap(line, cells))
            .collect();
        let mut actions = Vec::new();
        if prompt.update {
            actions.push("u/Enter Update and open");
        }
        if prompt.once {
            actions.push("o Open once");
        }
        if prompt
            .saved
            .as_ref()
            .is_some_and(|r| r.undo_token.is_some())
            && !prompt.undone
        {
            actions.push("Ctrl+Z Undo saved target");
        }
        actions.push(if prompt.undo_pending {
            "Undoing; wait for result"
        } else if prompt.submitting {
            "Verifying; wait for result"
        } else if prompt.pending {
            "Opening; wait for result"
        } else if prompt.finished {
            "Esc Close"
        } else {
            "Esc Cancel"
        });
        actions.push("PgUp/PgDn Scroll");
        let footer = places::wrap_items(
            &actions.into_iter().map(str::to_owned).collect::<Vec<_>>(),
            cells,
        );
        let rows = usize::from(area.height).saturating_sub(footer.len()).max(1);
        prompt.scroll = prompt.scroll.min(body.len().saturating_sub(rows));
        let mut rendered: Vec<_> = body
            .into_iter()
            .skip(prompt.scroll)
            .take(rows)
            .map(|text| StyledLine {
                text,
                kind: LineKind::Plain,
            })
            .collect();
        while rendered.len() + footer.len() < usize::from(area.height) {
            rendered.push(StyledLine {
                text: String::new(),
                kind: LineKind::Plain,
            });
        }
        rendered.extend(footer.into_iter().map(|text| StyledLine {
            text,
            kind: LineKind::Muted,
        }));
        draw_styled_lines(frame, area, rendered, theme);
    }
}
fn lookup_message(observation: &Observation) -> &'static str {
    match observation {
        Observation::Offered { .. } => "Found the recorded folder at a new path. Choose an action.",
        Observation::InTrash { .. } => "Folder is in Trash. Restore it before opening.",
        Observation::NotFound {
            limited_coverage: true,
            ..
        } => {
            "Folder not found in the limited search area. Edit the favorite or restore the folder."
        }
        Observation::NotFound {
            limited_coverage: false,
            ..
        } => "Folder not found. Edit the favorite or restore the folder.",
        Observation::Ambiguous { .. } => "More than one folder matched; no safe candidate.",
        Observation::VolumeUnavailable { .. } => {
            "Recorded volume is unavailable. Reconnect it and open again."
        }
        Observation::VolumeMismatch { .. } => {
            "A different volume is mounted at the recorded location."
        }
        Observation::TimedOut { .. } => "Folder lookup timed out. Open again to retry.",
        Observation::Busy { .. } => "Folder lookup is busy. Wait, then open again.",
    }
}

/// Core emits UTC display deadlines. This only retires visible actions; core
/// freshly checks the opaque offer's monotonic lifetime on every submission.
fn unexpired(value: &str) -> bool {
    fn seconds(value: &str) -> Option<i64> {
        if value.len() != 20 || !value.is_ascii() || &value[10..11] != "T" || &value[19..] != "Z" {
            return None;
        }
        let year = value[0..4].parse::<u16>().ok()?;
        let month = value[5..7].parse::<u8>().ok()?;
        let day = value[8..10].parse::<u8>().ok()?;
        quickthorn_core::LocalDate::new(year, month, day).ok()?;
        let hour = value[11..13].parse::<i64>().ok()?;
        let minute = value[14..16].parse::<i64>().ok()?;
        let second = value[17..19].parse::<i64>().ok()?;
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        let y = i64::from(year) - i64::from(month <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = i64::from(month) + if month > 2 { -3 } else { 9 };
        let doy = (153 * m + 2) / 5 + i64::from(day) - 1;
        let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
        Some(days * 86400 + hour * 3600 + minute * 60 + second)
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_secs()).ok());
    seconds(value)
        .zip(now)
        .is_some_and(|(expiry, now)| expiry > now)
}
