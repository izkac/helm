//! Keyboard Help. Rows come from the live command catalog.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{Category, CommandInfo};
use ratatui::layout::Rect;
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::presentation;
use crate::theme::TuiTheme;
use std::cell::Cell;
use std::collections::HashMap;

#[cfg(test)]
#[path = "help_dynamic_tests.rs"]
mod dynamic_help_tests;

#[cfg(test)]
#[path = "help_relocation_tests.rs"]
mod relocation_help_tests;

const VIEWS: [HelpView; 12] = [
    HelpView::All,
    HelpView::Category(Category::File),
    HelpView::Category(Category::Navigation),
    HelpView::Category(Category::Panel),
    HelpView::Unassigned,
    HelpView::Category(Category::Cursor),
    HelpView::Category(Category::Selection),
    HelpView::Category(Category::Tabs),
    HelpView::Category(Category::History),
    HelpView::Category(Category::Hotlist),
    HelpView::Category(Category::Palette),
    HelpView::Category(Category::Ui),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HelpView {
    All,
    Category(Category),
    Unassigned,
}

impl HelpView {
    fn label(self) -> String {
        match self {
            Self::All => "All".to_string(),
            Self::Category(category) => format!("{category:?}"),
            Self::Unassigned => "Unassigned".to_string(),
        }
    }

    fn cycle(self, delta: isize) -> Self {
        let index = VIEWS.iter().position(|view| *view == self).unwrap_or(0);
        let len = VIEWS.len() as isize;
        VIEWS[(index as isize + delta).rem_euclid(len) as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HelpAction {
    Stay,
    Close,
    OpenKeymap,
}

/// Keyboard Help rows for the picker-scoped actions. They are not registry
/// commands, so they come from the effective scoped metadata: a rebound action
/// shows its new key, an unbound one shows no shortcut.
pub(crate) fn picker_scoped_rows(
    bindings: &quickthorn_api::FolderPickerBindings,
) -> Vec<CommandInfo> {
    [
        (
            "folders.copy_here",
            "Copy selection here (picker)",
            &bindings.copy_here,
        ),
        (
            "folders.move_here",
            "Move selection here (picker)",
            &bindings.move_here,
        ),
        (
            "folders.pair_current_tabs",
            "Open pair in current tabs (picker)",
            &bindings.pair_current_tabs,
        ),
        (
            "folders.pair_swapped",
            "Open pair swapped (picker)",
            &bindings.pair_swapped,
        ),
        (
            "folders.add_both_panes",
            "Add both panes as pair (picker)",
            &bindings.add_both_panes,
        ),
        (
            "folders.undo_open",
            "Undo open (picker)",
            &bindings.undo_open,
        ),
        (
            "folders.show_target",
            "Show target (picker)",
            &bindings.show_target,
        ),
    ]
    .into_iter()
    .map(|(id, title, binding)| CommandInfo {
        id: id.to_string(),
        title: title.to_string(),
        description: (id == "folders.show_target").then(|| "Preview a dynamic template, newest child or repo folder. Selecting a file-system favorite does not resolve it. Escape cancels pending resolution; review a changed destination before opening again.".into()),
        category: Category::Hotlist,
        bindings: binding.iter().cloned().collect(),
        binding_details: Vec::new(),
        args_schema: serde_json::Value::Null,
        binding_args_schema: None,
        unavailable_reason: None,
            requires_arguments: false,
            internal: false,
            favorites_import_sources: Vec::new(),
    })
    .collect()
}

/// This terminal has no clipboard writer. The command stays in the catalog.
pub(crate) fn terminal_unsupported(id: &str) -> Option<&'static str> {
    match id {
        "file.clipboard_copy"
        | "file.clipboard_cut"
        | "file.clipboard_paste"
        | "file.copy_path"
        | "file.copy_names" => Some(
            "unsupported: Native clipboard actions require the desktop frontend. F5/F6 still copy or move to the other pane.",
        ),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct HelpScreen {
    query: String,
    view: HelpView,
    selected: Option<String>,
    scroll: usize,
    details: bool,
    commands: Vec<CommandInfo>,
    delivery: HashMap<String, String>,
    detail_scroll: usize,
    detail_rows: Cell<usize>,
}

impl HelpScreen {
    pub(crate) fn from_commands(commands: Vec<CommandInfo>) -> Self {
        let selected = commands.first().map(|command| command.id.clone());
        Self {
            query: String::new(),
            view: HelpView::All,
            selected,
            scroll: 0,
            details: false,
            commands,
            delivery: HashMap::new(),
            detail_scroll: 0,
            detail_rows: Cell::new(0),
        }
    }

    pub(crate) fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub(crate) fn update_delivery(&mut self, keymap: &quickthorn_core::Keymap) {
        self.delivery.clear();
        for command in &self.commands {
            for detail in command
                .binding_details
                .iter()
                .filter(|detail| detail.target.is_some())
            {
                let sequence: Result<Vec<quickthorn_core::Chord>, _> = detail
                    .chord
                    .split(',')
                    .map(|part| part.trim().parse())
                    .collect();
                let Ok(sequence) = sequence else {
                    continue;
                };
                let mut notes = Vec::new();
                if sequence.iter().any(|chord| chord.modifiers.meta) {
                    notes.push("undeliverable: Meta reporting off");
                }
                let mut resolver = keymap.resolver();
                let mut reachable = false;
                for (index, chord) in sequence.iter().enumerate() {
                    match resolver.feed(*chord) {
                        quickthorn_core::Resolution::Pending => {}
                        quickthorn_core::Resolution::Command { id, args } => {
                            reachable = index + 1 == sequence.len()
                                && id == command.id
                                && args == detail.args;
                            break;
                        }
                        quickthorn_core::Resolution::Unbound => break,
                    }
                }
                if !reachable {
                    notes.push("terminal-displaced");
                }
                if !notes.is_empty() {
                    self.delivery.insert(detail.chord.clone(), notes.join("; "));
                }
            }
        }
    }

    pub(crate) fn focus(&mut self, id: &str, body_rows: usize) {
        if self.commands.iter().any(|command| command.id == id) {
            self.selected = Some(id.to_string());
            self.keep_selection(body_rows);
        }
    }

    pub(crate) fn replace_commands(&mut self, commands: Vec<CommandInfo>, body_rows: usize) {
        self.commands = commands;
        self.keep_selection(body_rows);
    }

    pub(crate) fn handle_key(&mut self, event: KeyEvent, body_rows: usize) -> HelpAction {
        if event.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(event.code, KeyCode::Char('k' | 'K'))
        {
            return HelpAction::OpenKeymap;
        }
        if event.code == KeyCode::Esc {
            if self.details {
                self.details = false;
                return HelpAction::Stay;
            }
            return HelpAction::Close;
        }
        if self.details {
            let max_scroll = self.detail_rows.get().saturating_sub(body_rows);
            self.detail_scroll = match event.code {
                KeyCode::Up => self.detail_scroll.saturating_sub(1),
                KeyCode::Down => self.detail_scroll.saturating_add(1),
                KeyCode::PageUp => self.detail_scroll.saturating_sub(body_rows),
                KeyCode::PageDown => self.detail_scroll.saturating_add(body_rows),
                KeyCode::Home => 0,
                KeyCode::End => usize::MAX,
                _ => self.detail_scroll,
            }
            .min(max_scroll);
            return HelpAction::Stay;
        }
        match event.code {
            KeyCode::Left => self.set_view(self.view.cycle(-1), body_rows),
            KeyCode::Right => self.set_view(self.view.cycle(1), body_rows),
            KeyCode::Up => self.move_selection(-1, body_rows),
            KeyCode::Down => self.move_selection(1, body_rows),
            KeyCode::Enter => {
                self.details = self.selected.is_some();
                self.detail_scroll = 0;
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.keep_selection(body_rows);
            }
            KeyCode::Char(ch) if event.modifiers.is_empty() => {
                self.query.push(ch);
                self.keep_selection(body_rows);
            }
            _ => {}
        }
        HelpAction::Stay
    }

    fn set_view(&mut self, view: HelpView, body_rows: usize) {
        self.view = view;
        self.keep_selection(body_rows);
    }

    fn keep_selection(&mut self, body_rows: usize) {
        let ids = self.filtered_ids();
        if !self
            .selected
            .as_ref()
            .is_some_and(|id| ids.iter().any(|row| row == id))
        {
            self.selected = self.first_unbound(&ids).or_else(|| ids.first().cloned());
            self.scroll = 0;
        }
        let index = self
            .selected
            .as_ref()
            .and_then(|id| ids.iter().position(|row| row == id));
        self.reveal_index(index, body_rows);
    }

    fn first_unbound(&self, ids: &[String]) -> Option<String> {
        let prefix = match self.view {
            HelpView::Category(category) => {
                Some(format!("{}.", format!("{category:?}").to_lowercase()))
            }
            HelpView::All | HelpView::Unassigned => None,
        };
        let matches = |command: &CommandInfo| {
            command.bindings.is_empty() && ids.iter().any(|id| id == &command.id)
        };
        if let Some(prefix) = prefix {
            if let Some(command) = self
                .commands
                .iter()
                .find(|command| matches(command) && command.id.starts_with(&prefix))
            {
                return Some(command.id.clone());
            }
        }
        self.commands
            .iter()
            .find(|command| matches(command))
            .map(|command| command.id.clone())
    }

    fn move_selection(&mut self, delta: isize, body_rows: usize) {
        let ids = self.filtered_ids();
        if ids.is_empty() {
            self.selected = None;
            self.scroll = 0;
            return;
        }
        let index = self
            .selected
            .as_ref()
            .and_then(|id| ids.iter().position(|row| row == id))
            .unwrap_or(0);
        let next = (index as isize + delta).clamp(0, ids.len() as isize - 1) as usize;
        self.selected = Some(ids[next].clone());
        self.reveal_index(Some(next), body_rows);
    }

    fn filtered_ids(&self) -> Vec<String> {
        self.filtered()
            .into_iter()
            .map(|command| command.id.clone())
            .collect()
    }

    fn reveal_index(&mut self, index: Option<usize>, body_rows: usize) {
        let Some(index) = index else {
            self.scroll = 0;
            return;
        };
        let window = body_rows.max(1);
        if index < self.scroll {
            self.scroll = index;
        } else if index >= self.scroll + window {
            self.scroll = index + 1 - window;
        }
    }

    fn filtered(&self) -> Vec<&CommandInfo> {
        self.commands
            .iter()
            .filter(|command| shows(command, self.view, &self.query))
            .collect()
    }
}

fn shows(command: &CommandInfo, view: HelpView, query: &str) -> bool {
    let view_ok = match view {
        HelpView::All => true,
        HelpView::Category(category) => command.category == category,
        HelpView::Unassigned => command.bindings.is_empty(),
    };
    view_ok && query_matches(command, query)
}

fn query_matches(command: &CommandInfo, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return true;
    }
    // The description carries the words a command is found under (command-registry spec).
    let haystack = format!(
        "{} {} {} {:?} {}",
        command.id,
        command.title,
        command.description.as_deref().unwrap_or_default(),
        command.category,
        binding_text(command)
    )
    .to_lowercase();
    haystack.contains(&query.to_lowercase())
}

fn binding_text(command: &CommandInfo) -> String {
    if command.bindings.is_empty() {
        "No shortcut".to_string()
    } else {
        command
            .bindings
            .iter()
            .map(|chord| {
                command
                    .binding_details
                    .iter()
                    .find(|detail| &detail.chord == chord)
                    .and_then(|detail| detail.target.as_ref())
                    .map_or_else(
                        || chord.clone(),
                        |target| format!("{chord} -> {}", target_text(target)),
                    )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn target_text(target: &quickthorn_api::FavoriteBindingTarget) -> String {
    use quickthorn_api::FavoriteBindingTarget::*;
    match target {
        Favorite { id, name } => format!("{name} [{id}]"),
        Missing { id } => format!("missing [{id}]"),
        NeedsRepair { id, name, reason } => format!("{name} [{id}] repair: {reason}"),
        Unavailable { id, diagnostic } => format!("unavailable [{id}]: {diagnostic}"),
        Unsupported { reason } => format!("unsupported: {reason}"),
    }
}

fn row_text(command: &CommandInfo, selected: bool) -> String {
    let marker = if selected { '>' } else { ' ' };
    let unsupported = terminal_unsupported(&command.id)
        .map(|_| "  unsupported")
        .unwrap_or("");
    format!(
        "{marker} {}  {:?}  {}{unsupported}",
        command.id,
        command.category,
        binding_text(command)
    )
}

pub(crate) fn draw_help(frame: &mut Frame, area: Rect, theme: &TuiTheme, screen: &HelpScreen) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    paint(frame, area, 0, "Help", theme.primary);
    if area.height == 1 {
        return;
    }
    paint(
        frame,
        area,
        1,
        &format!("Search: {}", screen.query),
        theme.primary,
    );
    if area.height == 2 {
        return;
    }
    paint(
        frame,
        area,
        2,
        &format!("View: {}", screen.view.label()),
        theme.primary,
    );
    let action_y = area.height - 1;
    let body_rows = usize::from(area.height.saturating_sub(4));
    if screen.details {
        paint_details(frame, area, theme, screen, body_rows);
        paint(
            frame,
            area,
            action_y,
            "Up/Down PgUp/PgDn Scroll  Esc Back",
            theme.primary,
        );
        return;
    }
    let rows = screen.filtered();
    if rows.is_empty() {
        paint(frame, area, 3, "No matching commands", theme.primary);
    }
    for (offset, command) in rows
        .into_iter()
        .skip(screen.scroll)
        .take(body_rows)
        .enumerate()
    {
        let selected = screen.selected.as_deref() == Some(command.id.as_str());
        let style = if selected {
            theme.cursor
        } else {
            theme.primary
        };
        paint(
            frame,
            area,
            3 + u16::try_from(offset).unwrap_or(u16::MAX),
            &row_text(command, selected),
            style,
        );
    }
    paint(
        frame,
        area,
        action_y,
        "Left/Right View  Up/Down Move  Enter Details  Ctrl+K Keymap  Esc Close",
        theme.primary,
    );
}

fn paint_details(
    frame: &mut Frame,
    area: Rect,
    theme: &TuiTheme,
    screen: &HelpScreen,
    body_rows: usize,
) {
    let Some(command) = screen
        .selected
        .as_ref()
        .and_then(|id| screen.commands.iter().find(|command| &command.id == id))
    else {
        return;
    };
    let mut lines = vec![command.id.clone(), format!("{:?}", command.category)];
    lines.push(command.title.clone());
    if let Some(description) = &command.description {
        lines.push(description.clone());
    }
    if command.id.starts_with("tree.") {
        lines.extend([
            "+ Collapsed  - Expanded  . No subfolders  ? Not loaded".into(),
            "~ Streaming  : Slow  # Stalled (Left collapses and cancels)".into(),
            "! Failed  x Unavailable  %count Omitted".into(),
            "A leading > marks the cursor. * marks the current folder.".into(),
        ]);
    }
    for chord in &command.bindings {
        let target = command
            .binding_details
            .iter()
            .find(|detail| &detail.chord == chord)
            .and_then(|detail| detail.target.as_ref())
            .map(target_text);
        let note = screen
            .delivery
            .get(chord)
            .map(|note| format!(" ({note})"))
            .unwrap_or_default();
        lines.push(format!(
            "{chord}{}{}",
            note,
            target
                .map(|target| format!(" -> {target}"))
                .unwrap_or_default()
        ));
    }
    if command.bindings.is_empty() {
        lines.push("No shortcut".into());
    }
    if let Some(note) = terminal_unsupported(&command.id) {
        lines.push(note.to_string());
    }
    if command.id == "hotlist.manage_open" || command.id.starts_with("hotlist.import.") {
        lines.extend([
            "Import favorites with quickthorn-cli in another terminal:".into(),
            "quickthorn-cli hotlist import --from tc wincmd.ini --dry-run".into(),
            "Use --store with the same path as QUICKTHORN_HOTLIST_FILE; remove --dry-run to apply.".into(),
            "In Manage Favorites, Ctrl+R reloads externally imported records.".into(),
            "Explorer Quick Access requires Windows; Finder sidebar import is unsupported.".into(),
            "One-shot CLI imports have no cross-process Undo. Import Undo is available only in the same workspace session.".into(),
        ]);
    }
    let lines: Vec<_> = lines
        .iter()
        .flat_map(|line| presentation::wrap(line, usize::from(area.width)))
        .collect();
    screen.detail_rows.set(lines.len());
    let max_scroll = lines.len().saturating_sub(body_rows);
    for (offset, line) in lines
        .into_iter()
        .skip(screen.detail_scroll.min(max_scroll))
        .take(body_rows)
        .enumerate()
    {
        let style = if line.contains("unsupported") {
            theme.failure
        } else {
            theme.primary
        };
        paint(
            frame,
            area,
            3 + u16::try_from(offset).unwrap_or(u16::MAX),
            &line,
            style,
        );
    }
}

fn paint(frame: &mut Frame, area: Rect, row: u16, text: &str, style: ratatui::style::Style) {
    let y = area.y.saturating_add(row);
    if y >= area.bottom() {
        return;
    }
    let text = presentation::clip(text, usize::from(area.width), "");
    frame.render_widget(
        Paragraph::new(text).style(style),
        Rect::new(area.x, y, area.width, 1),
    );
}

#[cfg(test)]
mod suggestions_help_tests {
    // folder-suggestions (command-registry spec, finding F89): Keyboard Help
    // finds the unbound suggestion commands under the words their catalog
    // description carries.
    use super::query_matches;
    use quickthorn_api::{Category, CommandInfo};

    fn command(id: &str, title: &str, description: &str) -> CommandInfo {
        CommandInfo {
            id: id.into(),
            title: title.into(),
            description: Some(description.into()),
            category: Category::Hotlist,
            bindings: Vec::new(),
            binding_details: Vec::new(),
            args_schema: serde_json::json!({}),
            binding_args_schema: None,
            unavailable_reason: None,
            requires_arguments: false,
            internal: false,
            favorites_import_sources: Vec::new(),
        }
    }

    #[test]
    fn suggestions_help_finds_both_commands_under_every_required_word() {
        let forget = command(
            "folders.forget_suggestion",
            "Forget Suggested Folder",
            "Forget a suggested folder kept from frequent recent history.",
        );
        let clear = command(
            "folders.clear_suggestions",
            "Clear Folder Suggestions",
            "Clear suggested folders from frequent recent history, the forget-all for suggestions.",
        );
        for word in ["suggested", "frequent", "recent", "history", "forget"] {
            assert!(query_matches(&forget, word), "forget under {word}");
            assert!(query_matches(&clear, word), "clear under {word}");
        }
    }
}
