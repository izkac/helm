//! Keyboard-driven Multi-Rename screen (`file.multi_rename.preview`).
//!
//! Product logic stays in core: the screen edits the rule fields, dispatches
//! `file.multi_rename.*` commands, and renders the core's preview query.
//! It never validates names or checks collisions itself.

use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    MultiRenameCase, MultiRenamePreset, MultiRenamePreviewResult, MultiRenamePreviewStatus,
    MultiRenameRulesSnapshot,
};

/// Mask tokens offered by the F7 picker, with a short description.
const TOKENS: &[(&str, &str)] = &[
    ("[N]", "name without extension"),
    ("[E]", "extension"),
    ("[C]", "counter"),
    ("[N1-5]", "name characters 1 to 5"),
    ("[N-4]", "last 4 name characters"),
    ("[P]", "parent folder name"),
    ("[YMD]", "modified date"),
    ("[hms]", "modified time"),
    ("[Y]", "modified year"),
    ("[M]", "modified month"),
    ("[D]", "modified day"),
    ("[h]", "modified hour"),
    ("[m]", "modified minute"),
    ("[s]", "modified second"),
    ("[exif.date]", "image capture date and time"),
    ("[exif.ymd]", "image capture date"),
    ("[exif.width]", "image width"),
    ("[exif.height]", "image height"),
    ("[exif.camera]", "camera model"),
];

const FIELD_LABELS: [&str; 6] = [
    "Mask",
    "Search",
    "Replace",
    "Counter start",
    "Counter step",
    "Counter width",
];
const MASK: usize = 0;
const FIRST_NUMERIC: usize = 3;

#[derive(Debug, Clone)]
enum Overlay {
    None,
    Presets {
        items: Vec<MultiRenamePreset>,
        selected: usize,
    },
    Tokens {
        selected: usize,
    },
    SaveName(String),
}

#[derive(Debug, Clone)]
pub(super) struct MultiRenameScreen {
    fields: [String; 6],
    carets: [usize; 6],
    focus: usize,
    regex: bool,
    case: MultiRenameCase,
    overlay: Overlay,
    preview: Option<MultiRenamePreviewResult>,
    message: Option<String>,
    scroll: usize,
}

impl MultiRenameScreen {
    fn new() -> Self {
        let defaults = MultiRenameRulesSnapshot::default();
        let mut screen = Self {
            fields: Default::default(),
            carets: [0; 6],
            focus: MASK,
            regex: false,
            case: MultiRenameCase::None,
            overlay: Overlay::None,
            preview: None,
            message: None,
            scroll: 0,
        };
        screen.set_rules(&defaults);
        screen
    }

    fn set_rules(&mut self, rules: &MultiRenameRulesSnapshot) {
        self.fields = [
            rules.mask.clone(),
            rules.search.clone(),
            rules.replace.clone(),
            rules.counter_start.to_string(),
            rules.counter_step.to_string(),
            rules.counter_width.to_string(),
        ];
        self.carets = std::array::from_fn(|i| self.fields[i].chars().count());
        self.regex = rules.regex;
        self.case = rules.case;
    }

    /// The rules the fields describe, or why a numeric field is unusable.
    fn rules(&self) -> Result<MultiRenameRulesSnapshot, String> {
        let number = |index: usize| {
            self.fields[index]
                .trim()
                .parse::<u64>()
                .map_err(|_| format!("{} must be a whole number.", FIELD_LABELS[index]))
        };
        Ok(MultiRenameRulesSnapshot {
            mask: self.fields[MASK].clone(),
            search: self.fields[1].clone(),
            replace: self.fields[2].clone(),
            regex: self.regex,
            counter_start: number(3)?,
            counter_step: number(4)?,
            counter_width: usize::try_from(number(5)?)
                .map_err(|_| "Counter width is too large.".to_owned())?,
            case: self.case,
        })
    }

    fn insert(&mut self, text: &str) {
        let field = self.focus;
        let at = byte_index(&self.fields[field], self.carets[field]);
        self.fields[field].insert_str(at, text);
        self.carets[field] += text.chars().count();
    }

    fn backspace(&mut self) {
        let field = self.focus;
        if self.carets[field] == 0 {
            return;
        }
        self.carets[field] -= 1;
        let at = byte_index(&self.fields[field], self.carets[field]);
        self.fields[field].remove(at);
    }

    fn delete(&mut self) {
        let field = self.focus;
        let at = byte_index(&self.fields[field], self.carets[field]);
        if at < self.fields[field].len() {
            self.fields[field].remove(at);
        }
    }

    fn blocks_apply(&self) -> Option<&'static str> {
        let preview = self.preview.as_ref()?;
        if preview.editor_import_failed {
            Some("Reload corrected names (F5) before applying.")
        } else if preview.metadata_pending {
            Some("Image metadata is still loading; try again in a moment.")
        } else {
            None
        }
    }
}

fn byte_index(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(at, _)| at)
}

fn next_case(case: MultiRenameCase) -> MultiRenameCase {
    match case {
        MultiRenameCase::None => MultiRenameCase::Upper,
        MultiRenameCase::Upper => MultiRenameCase::Lower,
        MultiRenameCase::Lower => MultiRenameCase::Title,
        MultiRenameCase::Title => MultiRenameCase::None,
    }
}

fn case_label(case: MultiRenameCase) -> &'static str {
    match case {
        MultiRenameCase::None => "none",
        MultiRenameCase::Upper => "upper",
        MultiRenameCase::Lower => "lower",
        MultiRenameCase::Title => "title",
    }
}

fn clip(text: &str, width: usize) -> String {
    let mut clipped: String = text.chars().take(width).collect();
    if text.chars().count() > width && width > 0 {
        clipped.pop();
        clipped.push('…');
    }
    clipped
}

impl App {
    /// Open the screen for the current selection. Called from the resolved
    /// `file.multi_rename.preview` command (Ctrl+M or the command palette).
    pub(super) fn open_multi_rename_screen(&mut self) -> FeedOutcome {
        let mut screen = MultiRenameScreen::new();
        if let Err(message) = self.multi_rename_preview(&mut screen) {
            return self.record_outcome(FeedOutcome::Failed { message });
        }
        self.multi_rename = Some(screen);
        self.mode = UiMode::MultiRename;
        self.record_outcome(FeedOutcome::Executed {
            id: "file.multi_rename.preview".to_owned(),
        })
    }

    /// Run core's preview for the screen's rules and refresh the shown rows.
    fn multi_rename_preview(&mut self, screen: &mut MultiRenameScreen) -> Result<(), String> {
        let rules = screen.rules()?;
        let args = serde_json::to_value(&rules).map_err(|e| e.to_string())?;
        self.dispatch_execute("file.multi_rename.preview", args)
            .map_err(|e| format_api_error(&e))?;
        screen.scroll = 0;
        self.multi_rename_refresh(screen)
    }

    /// Re-read core's preview (rows, notes, pending and editor state).
    fn multi_rename_refresh(&mut self, screen: &mut MultiRenameScreen) -> Result<(), String> {
        let result = self.shell.with_workspace(|ws, reg, km| {
            match handle_query(Some(ws), reg, km, Query::MultiRenamePreview) {
                Ok(QueryResult::MultiRenamePreview(preview)) => Ok(preview),
                Ok(other) => Err(api_internal(format!(
                    "expected MultiRenamePreview, got {other:?}"
                ))),
                Err(err) => Err(err),
            }
        });
        screen.preview = Some(result.map_err(|e| format_api_error(&e))?);
        Ok(())
    }

    fn multi_rename_presets(&mut self) -> Result<Vec<MultiRenamePreset>, String> {
        self.shell
            .with_workspace(|ws, reg, km| {
                match handle_query(Some(ws), reg, km, Query::MultiRenamePresets) {
                    Ok(QueryResult::MultiRenamePresets(snapshot)) => Ok(snapshot.presets),
                    Ok(other) => Err(api_internal(format!(
                        "expected MultiRenamePresets, got {other:?}"
                    ))),
                    Err(err) => Err(err),
                }
            })
            .map_err(|e| format_api_error(&e))
    }

    /// Redraw-time refresh so background image metadata shows up.
    pub(super) fn refresh_multi_rename_view(&mut self) {
        let Some(mut screen) = self.multi_rename.take() else {
            return;
        };
        if let Err(message) = self.multi_rename_refresh(&mut screen) {
            screen.message = Some(message);
        }
        self.multi_rename = Some(screen);
    }

    pub(super) fn handle_multi_rename_key(&mut self, event: KeyEvent) -> FeedOutcome {
        let Some(mut screen) = self.multi_rename.take() else {
            self.mode = UiMode::Normal;
            return FeedOutcome::Ignored;
        };
        let keep_open = self.multi_rename_key(&mut screen, event);
        if keep_open {
            self.multi_rename = Some(screen);
        } else {
            self.mode = UiMode::Normal;
        }
        FeedOutcome::Ignored
    }

    /// Returns false once the screen closed (cancelled or applied).
    fn multi_rename_key(&mut self, screen: &mut MultiRenameScreen, event: KeyEvent) -> bool {
        if !matches!(screen.overlay, Overlay::None) {
            self.multi_rename_overlay_key(screen, event);
            return true;
        }
        let plain = event.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        let ctrl = event.modifiers == KeyModifiers::CONTROL;
        let mut edited = false;
        let mut cleared = false;
        match event.code {
            KeyCode::Esc => {
                let _ = self.dispatch_execute("file.multi_rename.cancel", serde_json::Value::Null);
                return false;
            }
            KeyCode::F(9) => return !self.multi_rename_apply(screen),
            KeyCode::F(2) => match self.multi_rename_presets() {
                Ok(items) => {
                    screen.overlay = Overlay::Presets { items, selected: 0 };
                    screen.message = None;
                }
                Err(message) => screen.message = Some(message),
            },
            KeyCode::F(3) => screen.overlay = Overlay::SaveName(String::new()),
            KeyCode::F(7) => screen.overlay = Overlay::Tokens { selected: 0 },
            KeyCode::F(4) => {
                screen.message = Some(
                    match self.dispatch_execute(
                        "file.multi_rename.edit_names_begin",
                        serde_json::Value::Null,
                    ) {
                        Ok(()) => {
                            "Names opened in your editor. Save, then press F5 to reload.".to_owned()
                        }
                        Err(err) => format_api_error(&err),
                    },
                );
                self.multi_rename_refresh_into(screen);
            }
            KeyCode::F(5) => {
                screen.message = Some(
                    match self.dispatch_execute(
                        "file.multi_rename.edit_names_import",
                        serde_json::Value::Null,
                    ) {
                        Ok(()) => "Edited names reloaded.".to_owned(),
                        Err(err) => format_api_error(&err),
                    },
                );
                self.multi_rename_refresh_into(screen);
            }
            KeyCode::F(6) => {
                edited = true;
                cleared = true;
            }
            KeyCode::Char('r') if ctrl => {
                screen.regex = !screen.regex;
                edited = true;
            }
            KeyCode::Char('l') if ctrl => {
                screen.case = next_case(screen.case);
                edited = true;
            }
            KeyCode::Tab | KeyCode::Down => screen.focus = (screen.focus + 1) % 6,
            KeyCode::BackTab | KeyCode::Up => screen.focus = (screen.focus + 5) % 6,
            KeyCode::Left => {
                screen.carets[screen.focus] = screen.carets[screen.focus].saturating_sub(1);
            }
            KeyCode::Right => {
                let len = screen.fields[screen.focus].chars().count();
                screen.carets[screen.focus] = (screen.carets[screen.focus] + 1).min(len);
            }
            KeyCode::Home => screen.carets[screen.focus] = 0,
            KeyCode::End => {
                screen.carets[screen.focus] = screen.fields[screen.focus].chars().count();
            }
            KeyCode::PageDown => screen.scroll += 1,
            KeyCode::PageUp => screen.scroll = screen.scroll.saturating_sub(1),
            KeyCode::Backspace => {
                screen.backspace();
                edited = true;
            }
            KeyCode::Delete => {
                screen.delete();
                edited = true;
            }
            KeyCode::Char(c) if plain && (screen.focus < FIRST_NUMERIC || c.is_ascii_digit()) => {
                screen.insert(c.encode_utf8(&mut [0; 4]));
                edited = true;
            }
            _ => {}
        }
        if edited {
            screen.message = None;
            self.multi_rename_repreview(screen);
            if cleared && screen.message.is_none() {
                screen.message = Some("Edited names cleared; the mask applies again.".to_owned());
            }
        }
        true
    }

    fn multi_rename_refresh_into(&mut self, screen: &mut MultiRenameScreen) {
        if let Err(message) = self.multi_rename_refresh(screen) {
            screen.message = Some(message);
        }
    }

    fn multi_rename_repreview(&mut self, screen: &mut MultiRenameScreen) {
        if let Err(message) = self.multi_rename_preview(screen) {
            screen.message = Some(message);
        }
    }

    /// Apply the displayed names. Returns true when the screen should close.
    fn multi_rename_apply(&mut self, screen: &mut MultiRenameScreen) -> bool {
        self.multi_rename_refresh_into(screen);
        if let Some(reason) = screen.blocks_apply() {
            screen.message = Some(reason.to_owned());
            return false;
        }
        let rules = match screen.rules() {
            Ok(rules) => rules,
            Err(message) => {
                screen.message = Some(message);
                return false;
            }
        };
        let Ok(args) = serde_json::to_value(&rules) else {
            return false;
        };
        match self.dispatch_execute("file.multi_rename.apply", args) {
            Ok(()) => {
                self.record_outcome(FeedOutcome::Executed {
                    id: "file.multi_rename.apply".to_owned(),
                });
                true
            }
            Err(err) => {
                screen.message = Some(format_api_error(&err));
                self.multi_rename_refresh_into(screen);
                false
            }
        }
    }

    fn multi_rename_overlay_key(&mut self, screen: &mut MultiRenameScreen, event: KeyEvent) {
        let overlay = std::mem::replace(&mut screen.overlay, Overlay::None);
        screen.overlay = match overlay {
            Overlay::None => Overlay::None,
            Overlay::Tokens { selected } => match event.code {
                KeyCode::Esc => Overlay::None,
                KeyCode::Up => Overlay::Tokens {
                    selected: selected.saturating_sub(1),
                },
                KeyCode::Down => Overlay::Tokens {
                    selected: (selected + 1).min(TOKENS.len() - 1),
                },
                KeyCode::Enter => {
                    screen.focus = MASK;
                    screen.insert(TOKENS[selected].0);
                    self.multi_rename_repreview(screen);
                    Overlay::None
                }
                _ => Overlay::Tokens { selected },
            },
            Overlay::SaveName(mut name) => match event.code {
                KeyCode::Esc => Overlay::None,
                KeyCode::Backspace => {
                    name.pop();
                    Overlay::SaveName(name)
                }
                KeyCode::Char(c) if event.modifiers.difference(KeyModifiers::SHIFT).is_empty() => {
                    name.push(c);
                    Overlay::SaveName(name)
                }
                KeyCode::Enter => {
                    screen.message = Some(self.multi_rename_save_preset(screen, &name));
                    Overlay::None
                }
                _ => Overlay::SaveName(name),
            },
            Overlay::Presets {
                mut items,
                mut selected,
            } => match event.code {
                KeyCode::Esc => Overlay::None,
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                    Overlay::Presets { items, selected }
                }
                KeyCode::Down => {
                    selected = (selected + 1).min(items.len().saturating_sub(1));
                    Overlay::Presets { items, selected }
                }
                KeyCode::Enter if !items.is_empty() => {
                    let preset = items.swap_remove(selected);
                    match self.dispatch_execute(
                        "file.multi_rename.preset_load",
                        serde_json::json!({ "name": preset.name }),
                    ) {
                        Ok(()) => {
                            // Core loaded the preset from disk; show those
                            // rules, not the list captured when F2 opened.
                            let rules = self
                                .multi_rename_presets()
                                .ok()
                                .and_then(|all| all.into_iter().find(|p| p.name == preset.name))
                                .map_or(preset.rules, |fresh| fresh.rules);
                            screen.set_rules(&rules);
                            screen.scroll = 0;
                            screen.message = Some(format!("Loaded preset {}.", preset.name));
                        }
                        Err(err) => screen.message = Some(format_api_error(&err)),
                    }
                    self.multi_rename_refresh_into(screen);
                    Overlay::None
                }
                KeyCode::Delete if !items.is_empty() => {
                    let name = items[selected].name.clone();
                    match self.dispatch_execute(
                        "file.multi_rename.preset_delete",
                        serde_json::json!({ "name": name }),
                    ) {
                        Ok(()) => screen.message = Some(format!("Deleted preset {name}.")),
                        Err(err) => screen.message = Some(format_api_error(&err)),
                    }
                    match self.multi_rename_presets() {
                        Ok(items) => {
                            let selected = selected.min(items.len().saturating_sub(1));
                            Overlay::Presets { items, selected }
                        }
                        Err(message) => {
                            screen.message = Some(message);
                            Overlay::None
                        }
                    }
                }
                _ => Overlay::Presets { items, selected },
            },
        };
    }

    fn multi_rename_save_preset(&mut self, screen: &MultiRenameScreen, name: &str) -> String {
        let rules = match screen.rules() {
            Ok(rules) => rules,
            Err(message) => return message,
        };
        match self.dispatch_execute(
            "file.multi_rename.preset_save",
            serde_json::json!({ "name": name, "rules": rules }),
        ) {
            Ok(()) => format!("Saved preset {name}."),
            Err(err) => format_api_error(&err),
        }
    }

    pub(super) fn draw_multi_rename(&mut self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        // Keys refresh the preview themselves, so a frame has to ask again only
        // while core is still filling it in: with many files it costs ~100 ms.
        if self.multi_rename.as_ref().is_some_and(|screen| {
            screen
                .preview
                .as_ref()
                .is_none_or(|preview| preview.metadata_pending)
        }) {
            self.refresh_multi_rename_view();
        }
        frame.render_widget(Clear, area);
        if area.width < 40 || area.height < 14 {
            frame.render_widget(
                Paragraph::new("Resize to 40x14\nEsc Cancel").style(theme.warning),
                area,
            );
            return;
        }
        let Some(screen) = self.multi_rename.as_mut() else {
            return;
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .title("Multi-rename")
            .style(theme.surface);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let width = usize::from(inner.width);

        let mut lines: Vec<Line> = Vec::new();
        for (index, label) in FIELD_LABELS.iter().enumerate() {
            let focused = index == screen.focus && matches!(screen.overlay, Overlay::None);
            let text = &screen.fields[index];
            let prefix = format!("{label:>13}: ");
            if focused {
                let caret = screen.carets[index];
                let before: String = text.chars().take(caret).collect();
                let at: String = text
                    .chars()
                    .nth(caret)
                    .map_or_else(|| " ".to_owned(), String::from);
                let after: String = text.chars().skip(caret + 1).collect();
                lines.push(Line::from(vec![
                    Span::styled(prefix, theme.muted),
                    Span::styled(before, theme.primary),
                    Span::styled(at, theme.cursor),
                    Span::styled(after, theme.primary),
                ]));
            } else {
                lines.push(Line::from(vec![
                    Span::styled(prefix, theme.muted),
                    Span::styled(clip(text, width.saturating_sub(15)), theme.primary),
                ]));
            }
        }
        lines.push(Line::styled(
            clip(
                &format!(
                    "Regex: {} (Ctrl+R)   Case: {} (Ctrl+L)",
                    if screen.regex { "on" } else { "off" },
                    case_label(screen.case)
                ),
                width,
            ),
            theme.muted,
        ));
        lines.push(Line::styled(
            clip(
                "Tokens (F7): [N] [E] [C] [N1-5] [N-4] [P] [YMD] [hms] [Y] [M] [D] [h] [m] [s] [exif.*]",
                width,
            ),
            theme.muted,
        ));
        lines.push(Line::styled(
            clip(
                &format!("{:<28} {:<28} Status", "Old name", "New name"),
                width,
            ),
            theme.muted,
        ));
        let header = lines.len();
        let reserved = header + 3;
        let row_space = usize::from(inner.height).saturating_sub(reserved);
        if let Some(preview) = &screen.preview {
            let total = preview.rows.len();
            screen.scroll = screen.scroll.min(total.saturating_sub(row_space));
            for row in preview.rows.iter().skip(screen.scroll).take(row_space) {
                let (status, style) = match row.status {
                    MultiRenamePreviewStatus::Ok => ("ok", theme.primary),
                    MultiRenamePreviewStatus::Unchanged => ("unchanged", theme.muted),
                    MultiRenamePreviewStatus::Collision => ("collision", theme.failure),
                    MultiRenamePreviewStatus::Invalid => ("invalid", theme.failure),
                };
                let note = row
                    .note
                    .as_deref()
                    .map(|note| format!(" ({note})"))
                    .unwrap_or_default();
                lines.push(Line::styled(
                    clip(
                        &format!(
                            "{:<28} {:<28} {status}{note}",
                            clip(&row.source, 28),
                            clip(&row.destination, 28)
                        ),
                        width,
                    ),
                    style,
                ));
            }
        }
        frame.render_widget(Paragraph::new(lines), inner);

        let status_y = inner.bottom().saturating_sub(3);
        let mut notices = Vec::new();
        if screen.preview.as_ref().is_some_and(|p| p.metadata_pending) {
            notices.push("Reading image metadata…".to_owned());
        }
        if let Some(message) = &screen.message {
            notices.push(message.clone());
        }
        for (offset, notice) in notices.iter().take(2).enumerate() {
            frame.render_widget(
                Paragraph::new(clip(notice, width)).style(theme.warning),
                Rect::new(inner.x, status_y + offset as u16, inner.width, 1),
            );
        }
        frame.render_widget(
            Paragraph::new(clip(
                "F2 Presets | F3 Save | F4 Edit names | F5 Reload | F6 Clear | F7 Tokens | F9 Apply | Esc Cancel",
                width,
            ))
            .style(theme.muted),
            Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1),
        );

        draw_overlay(frame, area, theme, &screen.overlay);
    }
}

fn draw_overlay(frame: &mut Frame, area: Rect, theme: &TuiTheme, overlay: &Overlay) {
    let (title, lines, selected): (&str, Vec<String>, Option<usize>) = match overlay {
        Overlay::None => return,
        Overlay::Presets { items, selected } => (
            "Presets (Enter load, Del delete, Esc close)",
            if items.is_empty() {
                vec!["No saved presets".to_owned()]
            } else {
                items.iter().map(|p| p.name.clone()).collect()
            },
            (!items.is_empty()).then_some(*selected),
        ),
        Overlay::Tokens { selected } => (
            "Tokens (Enter insert, Esc close)",
            TOKENS
                .iter()
                .map(|(token, hint)| format!("{token:<14} {hint}"))
                .collect(),
            Some(*selected),
        ),
        Overlay::SaveName(name) => (
            "Save preset as (Enter save, Esc close)",
            vec![format!("{name}▏")],
            None,
        ),
    };
    let height = (lines.len() as u16 + 2).min(area.height);
    let width = area.width.min(64);
    let outer = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .style(theme.surface);
    let inner = block.inner(outer);
    frame.render_widget(Clear, outer);
    frame.render_widget(block, outer);
    let visible = usize::from(inner.height);
    let first = selected.map_or(0, |s| s.saturating_sub(visible.saturating_sub(1)));
    let rows: Vec<Line> = lines
        .iter()
        .enumerate()
        .skip(first)
        .take(visible)
        .map(|(index, line)| {
            let style = if Some(index) == selected {
                theme.cursor
            } else {
                theme.primary
            };
            Line::styled(clip(line, usize::from(inner.width)), style)
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), inner);
}
