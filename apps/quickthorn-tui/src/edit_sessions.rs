//! External edit sessions are owned by core. The TUI remembers only the last
//! query and which changes still need to be shown to the user.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use quickthorn_api::{Command, EditSessionSnapshot, EditSessionState as State, Query, QueryResult};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::Line,
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
    Frame,
};
use serde_json::json;

use crate::{presentation, theme::TuiTheme, App, FeedOutcome, UiMode};

// EditSessions forces a temp-file check. Bound the fallback rate; notifications
// still refresh immediately, and idle browsing with no copies does no polling.
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const SHORTCUT: &str = "Alt+E";

#[derive(Default)]
pub(crate) struct EditSessionUi {
    next_poll: Option<Instant>,
    pending: HashSet<String>,
    prompt: Option<Prompt>,
}

struct Prompt {
    selected: String,
    previous_mode: UiMode,
    quitting: bool,
    error: Option<String>,
}

pub(crate) fn refresh(app: &mut App, notified: bool) -> bool {
    let due = !app.edit_sessions.is_empty()
        && app
            .edit_session_ui
            .next_poll
            .is_none_or(|next| Instant::now() >= next);
    let changed = (notified || due) && update_snapshots(app);
    changed | show_pending(app)
}

fn update_snapshots(app: &mut App) -> bool {
    app.edit_session_ui.next_poll = Some(Instant::now() + POLL_INTERVAL);
    let query = app.shell.with_workspace(|ws, registry, keymap| {
        quickthorn_core::handle_query(Some(ws), registry, keymap, Query::EditSessions)
    });
    let Ok(QueryResult::EditSessions(rows)) = query else {
        return false;
    };
    if rows == app.edit_sessions {
        return false;
    }
    app.edit_session_ui.track_changes(&app.edit_sessions, &rows);
    app.edit_sessions = rows;
    if app.edit_session_ui.prompt.is_some() && selected(app).is_none() {
        dismiss(app);
    }
    true
}

impl EditSessionUi {
    fn track_changes(&mut self, before: &[EditSessionSnapshot], after: &[EditSessionSnapshot]) {
        let previous: HashMap<_, _> = before
            .iter()
            .map(|row| (row.id.as_str(), row.state))
            .collect();
        self.pending = after
            .iter()
            .filter(|row| {
                needs_attention(row.state)
                    && (self.pending.contains(&row.id)
                        || previous.get(row.id.as_str()) != Some(&row.state))
            })
            .map(|row| row.id.clone())
            .collect();
        if let Some(prompt) = &self.prompt {
            self.pending.remove(&prompt.selected);
        }
    }
}

fn show_pending(app: &mut App) -> bool {
    if !app.can_open_edit_session_prompt() {
        return false;
    }
    let Some(row) = app
        .edit_sessions
        .iter()
        .filter(|row| app.edit_session_ui.pending.contains(&row.id))
        .min_by_key(|row| rank(row.state))
    else {
        return false;
    };
    open(app, row.id.clone(), false);
    true
}

fn open(app: &mut App, id: String, quitting: bool) {
    app.edit_session_ui.pending.remove(&id);
    app.pending_chords.clear();
    app.edit_session_ui.prompt = Some(Prompt {
        selected: id,
        previous_mode: std::mem::replace(&mut app.mode, UiMode::EditSessionPrompt),
        quitting,
        error: None,
    });
}

fn dismiss(app: &mut App) {
    if let Some(prompt) = app.edit_session_ui.prompt.take() {
        app.mode = prompt.previous_mode;
    }
}

pub(crate) fn request_quit(app: &mut App) -> FeedOutcome {
    update_snapshots(app);
    if let Some(row) = app.edit_sessions.iter().find(|row| row.dirty) {
        open(app, row.id.clone(), true);
        FeedOutcome::Ignored
    } else {
        app.should_quit = true;
        FeedOutcome::Quit
    }
}

fn selected(app: &App) -> Option<(usize, &EditSessionSnapshot)> {
    let id = &app.edit_session_ui.prompt.as_ref()?.selected;
    app.edit_sessions
        .iter()
        .enumerate()
        .find(|(_, row)| &row.id == id)
}

pub(crate) fn handle_edit_session_prompt_key(app: &mut App, event: KeyEvent) -> bool {
    if app.mode != UiMode::EditSessionPrompt {
        return open_manually(app, event);
    }
    if event.kind == KeyEventKind::Press && event.modifiers.is_empty() {
        handle_prompt_action(app, event.code);
    }
    true
}

fn open_manually(app: &mut App, event: KeyEvent) -> bool {
    if event.kind != KeyEventKind::Press
        || event.code != KeyCode::Char('e')
        || event.modifiers != KeyModifiers::ALT
        || !app.can_open_edit_session_prompt()
    {
        return false;
    }
    update_snapshots(app);
    let Some(row) = app.edit_sessions.iter().min_by_key(|row| rank(row.state)) else {
        return false;
    };
    open(app, row.id.clone(), false);
    true
}

fn handle_prompt_action(app: &mut App, key: KeyCode) {
    match key {
        KeyCode::Esc => dismiss(app),
        KeyCode::Up => move_selection(app, true),
        KeyCode::Down | KeyCode::Tab => move_selection(app, false),
        KeyCode::Char('q')
            if app
                .edit_session_ui
                .prompt
                .as_ref()
                .is_some_and(|p| p.quitting) =>
        {
            app.should_quit = true;
        }
        _ => dispatch_action(app, key),
    }
}

fn move_selection(app: &mut App, backwards: bool) {
    let (Some((index, _)), count) = (selected(app), app.edit_sessions.len()) else {
        return;
    };
    let next = if backwards {
        index + count - 1
    } else {
        index + 1
    } % count;
    if let Some((prompt, row)) = app
        .edit_session_ui
        .prompt
        .as_mut()
        .zip(app.edit_sessions.get(next))
    {
        prompt.selected.clone_from(&row.id);
        prompt.error = None;
        app.edit_session_ui.pending.remove(&row.id);
    }
}

fn dispatch_action(app: &mut App, key: KeyCode) {
    let Some((_, row)) = selected(app) else {
        return;
    };
    let Some((id, args)) = command_for_key(row, key) else {
        return;
    };
    let result = app.shell.dispatch_command(Command::Execute {
        id: id.into(),
        args,
        binding_chord: None,
    });
    update_snapshots(app);
    if let Some(prompt) = &mut app.edit_session_ui.prompt {
        prompt.error = result.err().map(|err| err.reason);
    }
}

fn command_for_key(
    row: &EditSessionSnapshot,
    key: KeyCode,
) -> Option<(&'static str, serde_json::Value)> {
    let id = &row.id;
    let state = row.state;
    match key {
        KeyCode::Char('s' | 'y') | KeyCode::Enter if can_sync(state) => {
            Some(("edit_session.sync", json!({ "id": id, "force": false })))
        }
        KeyCode::Char('o') if state == State::Conflict => {
            Some(("edit_session.sync", json!({ "id": id, "force": true })))
        }
        KeyCode::Char('d') if row.dirty && state != State::Syncing => {
            Some(("edit_session.discard", json!({ "id": id })))
        }
        KeyCode::Char('c') | KeyCode::Enter if key != KeyCode::Enter || state == State::Clean => {
            Some(("edit_session.close", json!({ "id": id, "force": false })))
        }
        _ => None,
    }
}

fn can_sync(state: State) -> bool {
    matches!(
        state,
        State::ModifiedPendingSync | State::SyncFailed | State::RecoveredDirty
    )
}

fn needs_attention(state: State) -> bool {
    can_sync(state) || state == State::Conflict
}

fn rank(state: State) -> u8 {
    match state {
        State::Conflict => 0,
        State::SyncFailed => 1,
        State::RecoveredDirty => 2,
        State::ModifiedPendingSync => 3,
        State::Syncing => 4,
        State::Clean => 5,
    }
}

fn label(state: State) -> &'static str {
    match state {
        State::Conflict => "Conflict",
        State::SyncFailed => "Sync failed",
        State::RecoveredDirty => "Recovered",
        State::ModifiedPendingSync => "Modified",
        State::Syncing => "Syncing",
        State::Clean => "Clean",
    }
}

fn state_style(state: State, theme: &TuiTheme) -> Style {
    match state {
        State::Conflict | State::SyncFailed => theme.failure,
        State::ModifiedPendingSync | State::RecoveredDirty => theme.warning,
        State::Syncing => theme.progress,
        State::Clean => theme.muted,
    }
}

fn indicator(rows: &[EditSessionSnapshot], cells: u16) -> Option<(String, State)> {
    let state = rows
        .iter()
        .map(|row| row.state)
        .min_by_key(|state| rank(*state))?;
    let count = rows.len();
    let matching = rows.iter().filter(|row| row.state == state).count();
    let name = label(state).to_ascii_lowercase();
    let detail = if count == 1 || matching == count {
        format!("[Edit: {count} {name}]")
    } else {
        format!("[Edit: {count} active ({matching} {name})]")
    };
    [
        format!("{detail} {SHORTCUT}"),
        detail,
        format!("[Edit: {count}]"),
        "[Edit]".into(),
    ]
    .into_iter()
    .find(|text| text.len() <= usize::from(cells))
    .map(|text| (text, state))
}

pub(crate) fn draw_status(
    app: &App,
    frame: &mut Frame,
    mut area: Rect,
    theme: &TuiTheme,
    text: String,
    style: Style,
) {
    if let Some((badge, state)) = indicator(&app.edit_sessions, area.width / 2) {
        let width = badge.len() as u16;
        let x = area.right().saturating_sub(width);
        frame.render_widget(
            Paragraph::new(badge).style(state_style(state, theme)),
            Rect::new(x, area.y, width, area.height),
        );
        area.width = area.width.saturating_sub(width + 1);
    }
    if !text.is_empty() {
        frame.render_widget(Paragraph::new(Line::styled(text, style)), area);
    }
}

pub(crate) fn draw_prompt(app: &App, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
    if app.mode != UiMode::EditSessionPrompt {
        return;
    }
    let Some((prompt, (index, row))) = app.edit_session_ui.prompt.as_ref().zip(selected(app))
    else {
        return;
    };
    let width = area.width.min(76);
    let height = area.height.saturating_sub(2).min(14);
    if width < 4 || height < 4 {
        return;
    }
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    let title = format!(" Edit session ({}/{}) ", index + 1, app.edit_sessions.len());
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .style(theme.surface)
        .border_style(theme.active_border);
    let inner = block.inner(rect);
    let actions = prompt_actions(row, app.edit_sessions.len() > 1, prompt.quitting);
    let action_lines = presentation::wrap(&actions, usize::from(inner.width));
    let action_height = (action_lines.len() as u16).min(inner.height.saturating_sub(1));
    let [body, footer] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(action_height)]).areas(inner);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(
        Paragraph::new(prompt_lines(row, prompt, theme)).wrap(Wrap { trim: false }),
        body,
    );
    frame.render_widget(
        Paragraph::new(action_lines.into_iter().map(Line::raw).collect::<Vec<_>>())
            .style(theme.primary),
        footer,
    );
}

fn prompt_lines(
    row: &EditSessionSnapshot,
    prompt: &Prompt,
    theme: &TuiTheme,
) -> Vec<Line<'static>> {
    let mut lines = vec![Line::styled(
        format!("State: {}", label(row.state)),
        state_style(row.state, theme),
    )];
    if row.state == State::Conflict {
        lines.push(Line::styled(
            "The source changed since it was opened.",
            theme.warning,
        ));
    }
    let path = row.source_path.as_deref().unwrap_or(&row.temp_path);
    lines.push(Line::styled(presentation::escape(path), theme.primary));
    if let Some(error) = prompt.error.as_ref().or(row.last_error.as_ref()) {
        lines.push(Line::styled(presentation::escape(error), theme.failure));
    }
    lines
}

fn prompt_actions(row: &EditSessionSnapshot, multiple: bool, quitting: bool) -> String {
    let actions = match row.state {
        State::Conflict => "o Overwrite source | d Discard | c Close",
        State::Clean => "c/Enter Close",
        State::Syncing => "Sync in progress",
        _ => "s/y/Enter Sync | d Discard | c Close",
    };
    let quit = if quitting {
        " | q Quit and keep copies"
    } else {
        ""
    };
    let select = if multiple {
        " | Tab/↑/↓ Select"
    } else {
        ""
    };
    format!("{actions} | Esc Dismiss{quit}{select}")
}
