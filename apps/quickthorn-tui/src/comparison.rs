//! The comparison screen owns presentation and approval. Core owns both sessions.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use quickthorn_api::{
    CompareFilesArgs, DiffHexRow, DiffMode, DiffRows, DiffStatus, DiffWindowAnswer, Query,
    QueryResult, SyncAction, SyncClassification, SyncPlanStatus, SyncRowFilter as RowFilter,
    SyncStartArgs, SyncStatus, SyncWindowAnswer, DIFF_HEX_ROW_BYTES, MAX_DIFF_WINDOW_ROWS,
};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::{Block, Paragraph},
    Frame,
};
use serde_json::{json, Value};

use super::{display_path, format_api_error, handle_query, App, FeedOutcome, TuiTheme, UiMode};

#[derive(Debug)]
enum Window {
    Diff(DiffWindowAnswer),
    Sync(SyncWindowAnswer),
}

impl Window {
    fn session(&self) -> u64 {
        match self {
            Self::Diff(view) => view.session,
            Self::Sync(view) => view.session,
        }
    }
}

#[derive(Debug)]
enum Options {
    Diff(CompareFilesArgs),
    Sync(SyncStartArgs),
}

#[derive(Debug)]
pub(super) struct Comparison {
    options: Options,
    window: Option<Window>,
    offset: u64,
    len: u32,
    horizontal: u16,
    selected: usize,
    filter: RowFilter,
    wildcard_edit: Option<String>,
    dirty_options: bool,
    requested_preview: bool,
    reviewed_digest: Option<String>,
    preview_presented: bool,
    replaced: bool,
    error: Option<String>,
}

impl Comparison {
    fn new(options: Options) -> Self {
        Self {
            options,
            window: None,
            offset: 0,
            len: 1,
            horizontal: 0,
            selected: 0,
            filter: RowFilter::All,
            wildcard_edit: None,
            dirty_options: false,
            requested_preview: false,
            reviewed_digest: None,
            preview_presented: false,
            replaced: false,
            error: None,
        }
    }

    fn is_diff(&self) -> bool {
        matches!(self.options, Options::Diff(_))
    }

    pub(super) fn matches_event(&self, diff: bool, session: u64) -> bool {
        self.is_diff() == diff
            && self
                .window
                .as_ref()
                .is_none_or(|view| session >= view.session())
    }

    fn clear_review(&mut self) {
        self.requested_preview = false;
        self.dismiss_review();
    }

    fn dismiss_review(&mut self) {
        self.reviewed_digest = None;
        self.preview_presented = false;
    }

    fn select(&mut self, selected: usize) {
        self.selected = selected;
        self.dismiss_review();
    }

    fn page(&self) -> (u64, u64) {
        let rows = u64::from(self.len);
        match &self.window {
            Some(Window::Diff(view)) => {
                let unit = if view.mode == Some(DiffMode::Binary) {
                    DIFF_HEX_ROW_BYTES as u64
                } else {
                    1
                };
                (
                    rows * unit,
                    view.total_rows.unwrap_or(0).saturating_mul(unit),
                )
            }
            Some(Window::Sync(view)) => (rows, u64::from(view.total_rows)),
            None => (rows, 0),
        }
    }

    fn accept(&mut self, next: Window) {
        if self
            .window
            .as_ref()
            .is_some_and(|view| view.session() != next.session())
        {
            self.replaced = true;
            self.clear_review();
            self.error =
                Some("This comparison was replaced. Press Esc to return to the panes.".into());
            return;
        }
        if let Window::Sync(view) = &next {
            self.selected = self.selected.min(view.rows.len().saturating_sub(1));
            if let Some(plan) = view
                .preview
                .as_ref()
                .filter(|_| view.plan_status == SyncPlanStatus::Previewed)
            {
                if self.requested_preview {
                    self.reviewed_digest = Some(plan.plan_digest.clone());
                    self.requested_preview = false;
                }
                if self.reviewed_digest.as_deref() != Some(&plan.plan_digest) {
                    self.clear_review();
                }
            } else {
                self.reviewed_digest = None;
                self.preview_presented = false;
                if view.plan_status == SyncPlanStatus::Failed {
                    self.clear_review();
                }
            }
        }
        self.error = None;
        self.window = Some(next);
    }

    fn active(&self) -> bool {
        match &self.window {
            Some(Window::Diff(view)) => view.status == DiffStatus::Comparing || view.window_pending,
            Some(Window::Sync(view)) => {
                view.status == SyncStatus::Scanning
                    || matches!(
                        view.plan_status,
                        SyncPlanStatus::Preparing | SyncPlanStatus::Applying
                    )
            }
            None => false,
        }
    }

    fn set_offset(&mut self, offset: u64) {
        self.offset = offset;
        self.select(0);
    }
}

impl App {
    pub(super) fn open_comparison(
        &mut self,
        id: &str,
        args: Value,
    ) -> Result<(), quickthorn_api::ApiError> {
        let args = if args.is_null() { json!({}) } else { args };
        let options = match id {
            "compare.files" => serde_json::from_value(args).map(Options::Diff),
            _ => serde_json::from_value(args).map(Options::Sync),
        }
        .map_err(|err| super::api_internal(err.to_string()))?;
        self.comparison = Some(Comparison::new(options));
        self.mode = UiMode::Comparison;
        self.refresh_comparison();
        Ok(())
    }

    pub(super) fn refresh_comparison(&mut self) {
        let Some(screen) = &mut self.comparison else {
            return;
        };
        if screen.replaced {
            return;
        }
        let offset = screen.offset;
        let len = screen.len;
        let query = if screen.is_diff() {
            Query::DiffWindow { offset, len }
        } else {
            Query::SyncWindow {
                offset,
                len,
                show: screen.filter,
            }
        };
        let answer = self
            .shell
            .with_workspace(|ws, commands, keys| handle_query(Some(ws), commands, keys, query));
        match answer {
            Ok(QueryResult::DiffWindow(view)) => screen.accept(Window::Diff(view)),
            Ok(QueryResult::SyncWindow(view)) => screen.accept(Window::Sync(view)),
            Ok(_) => screen.error = Some("Comparison results are unavailable.".into()),
            Err(err) => {
                screen.clear_review();
                screen.error = Some(format_api_error(&err));
            }
        }
    }

    pub(super) fn handle_comparison_key(&mut self, event: KeyEvent) -> FeedOutcome {
        if event.kind == KeyEventKind::Release
            || !matches!(event.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT)
        {
            return FeedOutcome::Ignored;
        }
        let Some(screen) = &mut self.comparison else {
            return FeedOutcome::Ignored;
        };
        let key = event.code;
        if let Some(input) = &mut screen.wildcard_edit {
            match key {
                KeyCode::Esc => screen.wildcard_edit = None,
                KeyCode::Enter => {
                    if let Options::Sync(options) = &mut screen.options {
                        options.filter = (!input.is_empty()).then(|| input.clone());
                    }
                    screen.dirty_options = true;
                    screen.wildcard_edit = None;
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(ch) if !ch.is_control() && input.len() + ch.len_utf8() <= 1024 => {
                    input.push(ch)
                }
                _ => {}
            }
            return FeedOutcome::Ignored;
        }
        if key == KeyCode::Esc {
            let cancel = !screen.replaced
                && match &screen.window {
                    Some(Window::Diff(view)) => {
                        view.status == DiffStatus::Comparing || view.mode == Some(DiffMode::Binary)
                    }
                    Some(Window::Sync(view)) => {
                        view.status == SyncStatus::Scanning
                            || view.plan_status == SyncPlanStatus::Preparing
                    }
                    None => false,
                };
            let command = if screen.is_diff() {
                "compare.cancel"
            } else {
                "sync.cancel"
            };
            self.comparison = None;
            self.mode = UiMode::Normal;
            if cancel {
                if let Err(err) = self.dispatch_execute(command, Value::Null) {
                    return self.record_outcome(FeedOutcome::Failed {
                        message: format_api_error(&err),
                    });
                }
            }
            return FeedOutcome::Ignored;
        }
        if screen.replaced {
            return FeedOutcome::Ignored;
        }

        let (step, extent) = screen.page();
        match key {
            KeyCode::PageUp => screen.set_offset(screen.offset.saturating_sub(step)),
            KeyCode::PageDown if screen.offset.saturating_add(step) < extent => {
                screen.set_offset(screen.offset + step)
            }
            KeyCode::Home => screen.set_offset(0),
            KeyCode::PageDown => return FeedOutcome::Ignored,
            _ => {
                return if screen.is_diff() {
                    self.handle_diff_key(key)
                } else {
                    self.handle_sync_key(key)
                };
            }
        }
        self.refresh_comparison();
        FeedOutcome::Ignored
    }

    fn handle_diff_key(&mut self, key: KeyCode) -> FeedOutcome {
        let Some(screen) = &mut self.comparison else {
            return FeedOutcome::Ignored;
        };
        let (Some(Window::Diff(view)), Options::Diff(options)) = (&screen.window, &screen.options)
        else {
            return FeedOutcome::Ignored;
        };
        match key {
            KeyCode::Left => screen.horizontal = screen.horizontal.saturating_sub(8),
            KeyCode::Right => screen.horizontal = screen.horizontal.saturating_add(8),
            KeyCode::Char('n' | 'p') => {
                let target = if key == KeyCode::Char('n') {
                    view.next_hunk
                } else {
                    view.previous_hunk
                };
                if let Some(offset) = target {
                    screen.set_offset(offset);
                    self.refresh_comparison();
                }
            }
            KeyCode::Char('w' | 'i' | 'h') => {
                let mut next = options.clone();
                next.left = None;
                next.right = None;
                next.session = Some(view.session);
                match key {
                    KeyCode::Char('w') => next.ignore_whitespace = !next.ignore_whitespace,
                    KeyCode::Char('i') => next.ignore_case = !next.ignore_case,
                    _ => {
                        next.text_limit_bytes = if next.text_limit_bytes == Some(0) {
                            None
                        } else {
                            Some(0)
                        }
                    }
                }
                return self.run_comparison_command(
                    "compare.files",
                    json!(next),
                    Some(Options::Diff(next)),
                );
            }
            KeyCode::Char('x') if view.status == DiffStatus::Comparing => {
                return self.run_comparison_command("compare.cancel", Value::Null, None);
            }
            KeyCode::Char('r') => self.refresh_comparison(),
            _ => {}
        }
        FeedOutcome::Ignored
    }

    fn handle_sync_key(&mut self, key: KeyCode) -> FeedOutcome {
        if key == KeyCode::Char('y') {
            // Re-read the current session before issuing any approval.
            self.refresh_comparison();
        }
        let Some(screen) = &mut self.comparison else {
            return FeedOutcome::Ignored;
        };
        let (Some(Window::Sync(view)), Options::Sync(options)) =
            (&screen.window, &mut screen.options)
        else {
            return FeedOutcome::Ignored;
        };
        let finished = view.status != SyncStatus::Scanning
            && !matches!(
                view.plan_status,
                SyncPlanStatus::Preparing | SyncPlanStatus::Applying
            );
        let can_edit = finished
            && !screen.dirty_options
            && view.plan_status != SyncPlanStatus::Applied
            && view.completed_jobs == 0;
        match key {
            KeyCode::Char('x') if !finished => {
                screen.clear_review();
                return self.run_comparison_command("sync.cancel", Value::Null, None);
            }
            KeyCode::Char('c') if finished => {
                let mut next = options.clone();
                next.left = Some(view.left.clone());
                next.right = Some(view.right.clone());
                screen.clear_review();
                return self.run_comparison_command(
                    "sync.start",
                    json!(next),
                    Some(Options::Sync(next)),
                );
            }
            KeyCode::Char('p') if can_edit => {
                screen.clear_review();
                screen.requested_preview = true;
                return self.run_comparison_command("sync.preview", Value::Null, None);
            }
            KeyCode::Char('y')
                if can_edit && screen.preview_presented && view.status == SyncStatus::Ready =>
            {
                let Some(plan) = view.preview.as_ref().filter(|plan| {
                    plan.blocked_reason.is_none()
                        && view.plan_status == SyncPlanStatus::Previewed
                        && screen.reviewed_digest.as_deref() == Some(&plan.plan_digest)
                }) else {
                    return FeedOutcome::Ignored;
                };
                let args = json!({ "plan_digest": plan.plan_digest });
                screen.clear_review();
                return self.run_comparison_command("sync.apply", args, None);
            }
            KeyCode::Left => screen.horizontal = screen.horizontal.saturating_sub(8),
            KeyCode::Right => screen.horizontal = screen.horizontal.saturating_add(8),
            KeyCode::Up if screen.selected == 0 && screen.offset > 0 => {
                screen.set_offset(screen.offset - 1);
                self.refresh_comparison();
            }
            KeyCode::Up => screen.select(screen.selected.saturating_sub(1)),
            KeyCode::Down
                if screen.selected + 1 == view.rows.len()
                    && screen.offset + (view.rows.len() as u64) < u64::from(view.total_rows) =>
            {
                screen.offset += 1;
                screen.dismiss_review();
                self.refresh_comparison();
            }
            KeyCode::End => {
                screen.set_offset(u64::from(view.total_rows.saturating_sub(screen.len)));
                screen.selected = screen.len.saturating_sub(1) as usize;
                self.refresh_comparison();
            }
            KeyCode::Down => {
                let count = view.rows.len();
                screen.select(
                    screen
                        .selected
                        .saturating_add(1)
                        .min(count.saturating_sub(1)),
                );
            }
            KeyCode::Char('f') => {
                screen.filter = match screen.filter {
                    RowFilter::All => RowFilter::Different,
                    RowFilter::Different => RowFilter::Issues,
                    RowFilter::Issues => RowFilter::All,
                };
                screen.set_offset(0);
                self.refresh_comparison();
            }
            KeyCode::Char('a' | 'l' | 'r' | 'd' | ' ')
                if can_edit && view.status == SyncStatus::Ready =>
            {
                let action = match key {
                    KeyCode::Char('a') => SyncAction::Automatic,
                    KeyCode::Char('l') => SyncAction::CopyLeftToRight,
                    KeyCode::Char('r') => SyncAction::CopyRightToLeft,
                    KeyCode::Char('d') => SyncAction::DeleteRight,
                    _ => SyncAction::Skip,
                };
                let Some(row) = view.rows.get(screen.selected) else {
                    return FeedOutcome::Ignored;
                };
                let args = json!({ "relative_path": row.relative_path, "action": action });
                screen.clear_review();
                return self.run_comparison_command("sync.set_action", args, None);
            }
            KeyCode::Char('s' | 'b' | 'i' | 'm' | 't' | 'w') => {
                match key {
                    KeyCode::Char('s') => options.subdirs = !options.subdirs,
                    KeyCode::Char('b') => options.by_content = !options.by_content,
                    KeyCode::Char('i') => options.ignore_date = !options.ignore_date,
                    KeyCode::Char('m') => options.asymmetric = !options.asymmetric,
                    KeyCode::Char('t') => {
                        options.timestamp_tolerance_secs = if options.timestamp_tolerance_secs == 0
                        {
                            2
                        } else {
                            0
                        }
                    }
                    _ => screen.wildcard_edit = Some(options.filter.clone().unwrap_or_default()),
                }
                screen.dirty_options |= key != KeyCode::Char('w');
                screen.clear_review();
            }
            _ => {}
        }
        FeedOutcome::Ignored
    }

    fn run_comparison_command(
        &mut self,
        id: &str,
        args: Value,
        replacement: Option<Options>,
    ) -> FeedOutcome {
        match self.dispatch_execute(id, args) {
            Ok(()) => {
                if let Some(options) = replacement {
                    let mut next = Comparison::new(options);
                    if let Some(old) = &self.comparison {
                        next.len = old.len;
                    }
                    self.comparison = Some(next);
                }
                self.refresh_comparison();
                FeedOutcome::Executed { id: id.into() }
            }
            Err(error) => {
                let message = format_api_error(&error);
                if let Some(screen) = &mut self.comparison {
                    screen.clear_review();
                    screen.error = Some(message.clone());
                }
                FeedOutcome::Failed { message }
            }
        }
    }

    pub(super) fn draw_comparison(&mut self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        if area.width < 44 || area.height < 17 {
            if let Some(screen) = &mut self.comparison {
                screen.preview_presented = false;
            }
            frame.render_widget(
                Paragraph::new("Enlarge the terminal to see comparison results. Esc closes."),
                area,
            );
            return;
        }
        let [title, paths, controls, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Min(4),
            Constraint::Length(8),
        ])
        .areas(area);
        let len = u32::from(body.height.saturating_sub(2)).clamp(1, MAX_DIFF_WINDOW_ROWS);
        let Some(screen) = &mut self.comparison else {
            return;
        };
        let needs_refresh = screen.len != len || screen.active();
        if screen.len != len {
            screen.len = len;
            screen.dismiss_review();
        }
        if needs_refresh {
            self.refresh_comparison();
        }
        let Some(screen) = &self.comparison else {
            return;
        };
        let name = if screen.is_diff() {
            "Compare Files by Content"
        } else {
            "Synchronize Directories"
        };
        frame.render_widget(Paragraph::new(name).style(theme.active_border), title);
        let mut notes = Vec::new();
        match (&screen.window, &screen.options) {
            (Some(Window::Diff(view)), Options::Diff(options)) => {
                match &view.labels {
                    // Git comparisons name their sides ("Staged: …", "On disk: …").
                    Some([left, right]) => draw_labels(frame, paths, left, right, theme),
                    None => draw_paths(frame, paths, &view.left, &view.right, theme),
                }
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::from(
                            "PgUp/PgDn Page | Home First | n/p Next/previous change | ←/→ Scroll",
                        ),
                        Line::from(format!(
                            "w Ignore whitespace [{}] | i Ignore case [{}] | h Hex [{}]",
                            on_off(options.ignore_whitespace),
                            on_off(options.ignore_case),
                            on_off(options.text_limit_bytes == Some(0))
                        )),
                        Line::from("r Retry window | x Stop | Esc Close"),
                    ])
                    .style(theme.muted),
                    controls,
                );
                draw_diff(frame, body, view, screen.horizontal, theme);
                let progress = match view.mode {
                    Some(DiffMode::Text) => format!(
                        "Text · {} changes · Row {}",
                        view.hunk_count.unwrap_or(0),
                        screen.offset + 1
                    ),
                    Some(DiffMode::Binary) => format!(
                        "Hex · {} differing bytes · Offset {:x}",
                        view.different_bytes.unwrap_or(0),
                        screen.offset
                    ),
                    None => format!("{} / {} bytes read", view.bytes_read[0], view.bytes_read[1]),
                };
                notes.push(Line::from(format!("{:?} · {progress}", view.status)));
                if view.window_pending {
                    notes.push(Line::from("Loading window"));
                }
                if let Some(reason) = view.binary_reason {
                    let description = match reason {
                        quickthorn_api::DiffBinaryReason::BinaryContent => "Binary content",
                        quickthorn_api::DiffBinaryReason::TextSizeLimit => {
                            "File exceeds the text size limit"
                        }
                        quickthorn_api::DiffBinaryReason::TextLineLimit => {
                            "Line exceeds the text length limit"
                        }
                        quickthorn_api::DiffBinaryReason::TextWorkLimit => {
                            "Text comparison reached its work limit"
                        }
                    };
                    notes.push(Line::from(description));
                }
                if let Some(error) = &view.error {
                    notes.push(Line::styled(error.reason.clone(), theme.failure));
                }
            }
            (Some(Window::Sync(view)), Options::Sync(options)) => {
                draw_paths(frame, paths, &view.left, &view.right, theme);
                frame.render_widget(Paragraph::new(vec![
                    Line::from(format!("c Compare | s Subdirs {} | b Content {} | i Ignore dates {} | m Mirror {} | t Tolerance {}s | w Wildcard {}",
                        on_off(options.subdirs), on_off(options.by_content), on_off(options.ignore_date), on_off(options.asymmetric),
                        options.timestamp_tolerance_secs, options.filter.as_deref().unwrap_or("all"))),
                    Line::from(format!("↑/↓ Select | ←/→ Scroll | PgUp/PgDn Page | f Filter results [{:?}] | a Auto | l Copy L→R | r Copy R→L | d Delete right | Space Skip", screen.filter)),
                    Line::from("p Preview plan | x Stop | Esc Close"),
                ]).style(theme.muted), controls);
                draw_sync_rows(frame, body, view, screen, theme);
                notes.push(Line::from(format!(
                    "{:?} · {} results · {} unreadable · {} / {} entries · {:?}",
                    view.status,
                    view.total_rows,
                    view.unreadable,
                    view.observed_entries[0],
                    view.observed_entries[1],
                    view.plan_status
                )));
                if let Some(progress) = view.plan_progress {
                    let total = u64::from(progress.copy_count)
                        + u64::from(progress.overwrite_count)
                        + u64::from(progress.create_directories)
                        + u64::from(progress.delete_count);
                    notes.push(Line::from(format!(
                        "{} of {total} actions checked · No files changed",
                        progress.checked_actions
                    )));
                }
                if let Some(input) = &screen.wildcard_edit {
                    notes.push(Line::styled(
                        format!("Wildcard: {input}▏  Enter Keep | Esc Cancel"),
                        theme.active_border,
                    ));
                } else if screen.dirty_options {
                    notes.push(Line::styled(
                        "Press c to compare with these options.",
                        theme.warning,
                    ));
                }
                if let Some(plan) = view
                    .preview
                    .as_ref()
                    .filter(|plan| screen.reviewed_digest.as_deref() == Some(&plan.plan_digest))
                {
                    notes.push(Line::styled(
                        format!(
                            "Copy {} · Overwrite {}",
                            plan.copy_count, plan.overwrite_count
                        ),
                        theme.warning,
                    ));
                    notes.push(Line::from(format!(
                        "Create folders {}",
                        plan.create_directories
                    )));
                    notes.push(Line::from(format!(
                        "{} B · {} unreadable skipped",
                        plan.known_bytes, plan.skipped_unreadable
                    )));
                    let trash = plan
                        .delete_count
                        .saturating_sub(plan.permanent_delete_count);
                    if trash > 0 {
                        notes.push(Line::from(format!("Move to Trash {trash}")));
                    }
                    if plan.permanent_delete_count > 0 {
                        notes.push(Line::styled(
                            format!("Permanently delete {}", plan.permanent_delete_count),
                            theme.warning,
                        ));
                    }
                    let approval = plan.blocked_reason.as_deref().or(plan
                        .deletions_blocked
                        .then_some("Deletion is blocked for this scan."));
                    if let Some(reason) = approval {
                        notes.push(Line::styled(reason, theme.warning));
                    }
                    if plan.blocked_reason.is_none() && view.status == SyncStatus::Ready {
                        notes.push(Line::styled("y Approve and apply", theme.active_border));
                    }
                }
                if let Some(error) = &view.plan_error {
                    notes.push(Line::styled(error.as_str(), theme.failure));
                }
            }
            _ => notes.push(Line::from("Loading comparison…  Esc Close")),
        }
        if let Some(error) = &screen.error {
            notes.insert(0, Line::styled(error.as_str(), theme.failure));
        }
        frame.render_widget(Paragraph::new(notes).style(theme.primary), footer);
        if let Some(screen) = &mut self.comparison {
            screen.preview_presented = screen.reviewed_digest.is_some();
        }
    }
}

fn draw_paths(
    frame: &mut Frame,
    area: Rect,
    left: &quickthorn_api::VPathRepr,
    right: &quickthorn_api::VPathRepr,
    theme: &TuiTheme,
) {
    let halves =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(area);
    frame.render_widget(
        Paragraph::new(format!("Left  {}", display_path(left))).style(theme.muted),
        halves[0],
    );
    frame.render_widget(
        Paragraph::new(format!("Right  {}", display_path(right))).style(theme.muted),
        halves[1],
    );
}

fn draw_labels(frame: &mut Frame, area: Rect, left: &str, right: &str, theme: &TuiTheme) {
    let halves =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(area);
    frame.render_widget(
        Paragraph::new(left.escape_debug().to_string()).style(theme.muted),
        halves[0],
    );
    frame.render_widget(
        Paragraph::new(right.escape_debug().to_string()).style(theme.muted),
        halves[1],
    );
}

fn draw_diff(
    frame: &mut Frame,
    area: Rect,
    view: &DiffWindowAnswer,
    horizontal: u16,
    theme: &TuiTheme,
) {
    let halves =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(area);
    for (index, side) in ["Left", "Right"].into_iter().enumerate() {
        let lines = match &view.window {
            Some(DiffRows::Text { rows }) => rows
                .iter()
                .map(|row| {
                    let line = if index == 0 { &row.left } else { &row.right };
                    let style = if row.hunk.is_some() {
                        theme.warning
                    } else {
                        theme.primary
                    };
                    Line::styled(
                        line.as_ref().map_or_else(String::new, |line| {
                            format!("{:>6} {}", line.number, line.text)
                        }),
                        style,
                    )
                })
                .collect(),
            Some(DiffRows::Binary { rows }) => {
                rows.iter().map(|row| hex_line(row, index, theme)).collect()
            }
            None => Vec::new(),
        };
        frame.render_widget(
            Paragraph::new(lines)
                .scroll((0, horizontal))
                .block(Block::bordered().title(side).border_style(theme.border)),
            halves[index],
        );
    }
}

fn hex_line(row: &DiffHexRow, side: usize, theme: &TuiTheme) -> Line<'static> {
    let bytes = if side == 0 { &row.left } else { &row.right };
    let mut spans = vec![Span::styled(format!("{:08x} ", row.offset), theme.muted)];
    spans.extend((0..DIFF_HEX_ROW_BYTES).map(|index| {
        let value = bytes
            .get(index)
            .map_or_else(|| "   ".into(), |byte| format!("{byte:02x} "));
        let style = if row.different_offsets.contains(&(row.offset + index as u64)) {
            theme
                .warning
                .add_modifier(ratatui::style::Modifier::UNDERLINED)
        } else {
            theme.primary
        };
        Span::styled(value, style)
    }));
    Line::from(spans)
}

fn draw_sync_rows(
    frame: &mut Frame,
    area: Rect,
    view: &SyncWindowAnswer,
    screen: &Comparison,
    theme: &TuiTheme,
) {
    let mut lines: Vec<_> = view
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let path = if row.relative_path.is_empty() {
                "Roots"
            } else {
                &row.relative_path
            };
            let issue = row
                .issue
                .as_deref()
                .map_or(String::new(), |issue| format!(" · {issue}"));
            let style = if index == screen.selected {
                theme.cursor
            } else {
                theme.primary
            };
            Line::styled(
                format!(
                    "{} · {} · {path}{issue}",
                    classification(row.classification),
                    action_name(row.action)
                ),
                style,
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::from("No matching results"));
    }
    frame.render_widget(
        Paragraph::new(lines).scroll((0, screen.horizontal)).block(
            Block::bordered()
                .title(format!("Results · Row {}", view.offset + 1))
                .border_style(theme.border),
        ),
        area,
    );
}

fn classification(value: SyncClassification) -> &'static str {
    match value {
        SyncClassification::LeftOnly => "Left only",
        SyncClassification::RightOnly => "Right only",
        SyncClassification::LeftNewer => "Left newer",
        SyncClassification::RightNewer => "Right newer",
        SyncClassification::MetadataDiffers => "Metadata differs",
        SyncClassification::ContentDiffers => "Content differs",
        SyncClassification::EqualContent => "Equal content",
        SyncClassification::EqualMetadata => "Equal metadata",
        SyncClassification::TypeConflict => "Type conflict",
        SyncClassification::Unreadable => "Unreadable",
    }
}

fn action_name(value: SyncAction) -> &'static str {
    match value {
        SyncAction::Automatic => "Automatic",
        SyncAction::CopyLeftToRight => "Copy left to right",
        SyncAction::CopyRightToLeft => "Copy right to left",
        SyncAction::DeleteRight => "Delete from right",
        SyncAction::Skip => "Skip",
    }
}

fn on_off(enabled: bool) -> &'static str {
    if enabled {
        "on"
    } else {
        "off"
    }
}
