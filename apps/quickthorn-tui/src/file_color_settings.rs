//! Keyboard editor for the ordered rules held by core.

use super::{
    api_internal, file_row_styles, format_actionable_api_error, visible_window_git, App, ShellState,
};
use crate::presentation::{clip, escape, wrap};
use crate::theme::{TuiTheme, FILE_COLOR_SLOTS};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    ApiError, ApiErrorKind, Command, FileColorKind, FileColorLoadState, FileColorRule,
    FileColorRulesResult, FileColorSlot, FileColorValidationIssue, PaneRoute, PaneSide, Query,
    QueryResult, TabId, WindowResult,
};
use quickthorn_core::file_colors::{FileColorStore, STORE_FILE_NAME};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

const FIELDS: [(&str, &str); 13] = [
    ("Name", "Give the rule a short label."),
    (
        "Colour",
        "Type a named colour or choose one with Left/Right.",
    ),
    (
        "Whole names",
        "Use * or ? in patterns. Separate items with commas. Use \\, for a literal comma.",
    ),
    (
        "Extensions",
        "Separate suffixes with commas, for example zip,7z.",
    ),
    (
        "Kind",
        "Use file, dir or symlink. Leave blank for any kind.",
    ),
    (
        "Hidden",
        "Use true, false or blank to ignore this attribute.",
    ),
    (
        "Read-only",
        "Use true (Yes), false (No), or blank.\nWindows uses the read-only flag. Unix uses mode bits only.\nUnknown matches neither Yes nor No.",
    ),
    (
        "System",
        "Use true (Yes), false (No), or blank.\nSystem is known on Windows.\nUnknown matches neither Yes nor No.",
    ),
    (
        "Executable",
        "Use true (Yes), false (No), or blank.\nExecutable is unknown on Windows. Match the exe extension instead.\nUnknown matches neither Yes nor No.",
    ),
    (
        "At least this size",
        "Include files at this size, for example 1 GiB.",
    ),
    (
        "Smaller than",
        "Exclude files at this size, for example 10 MiB.",
    ),
    ("Modified within", "Use an age such as 30m, 1h or 7d."),
    (
        "Modified at least this long ago",
        "Use an age such as 30m, 1h or 7d.",
    ),
];

struct Form {
    index: usize,
    new: bool,
    id: String,
    enabled: bool,
    fields: [String; FIELDS.len()],
    focus: usize,
}

impl Form {
    fn new(index: usize, id: String) -> Self {
        let mut fields = std::array::from_fn(|_| String::new());
        fields[1] = "red".into();
        Self {
            index,
            new: true,
            id,
            enabled: true,
            fields,
            focus: 0,
        }
    }

    fn edit(index: usize, rule: &FileColorRule) -> Self {
        let kind = match rule.kind {
            None => "",
            Some(FileColorKind::File) => "file",
            Some(FileColorKind::Dir) => "dir",
            Some(FileColorKind::Symlink) => "symlink",
        };
        let attribute =
            |value: Option<bool>| value.map(|value| value.to_string()).unwrap_or_default();
        Self {
            index,
            new: false,
            id: rule.id.clone(),
            enabled: rule.enabled,
            fields: [
                rule.name.clone(),
                slot_name(rule.color).into(),
                join_items(&rule.names),
                join_items(&rule.extensions),
                kind.into(),
                attribute(rule.hidden),
                attribute(rule.readonly),
                attribute(rule.system),
                attribute(rule.executable),
                rule.min_size.clone().unwrap_or_default(),
                rule.max_size.clone().unwrap_or_default(),
                rule.newer_than.clone().unwrap_or_default(),
                rule.older_than.clone().unwrap_or_default(),
            ],
            focus: 0,
        }
    }

    fn rule(&self, store: &FileColorStore) -> Result<FileColorRule, ApiError> {
        let [name, color, names, extensions, kind, hidden, readonly, system, executable, min_size, max_size, newer_than, older_than] =
            self.fields.each_ref().map(String::as_str);
        let index = self.index + 1;
        let id = &self.id;
        let invalid = |error| ApiError::from(quickthorn_core::CoreError::from(error));
        let attribute = |field, value| {
            optional(value)
                .map(|value| store.parse_attribute(index, id, field, value))
                .transpose()
                .map_err(invalid)
        };
        Ok(FileColorRule {
            id: id.clone(),
            name: name.into(),
            color: store
                .parse_color(index, id, color.trim())
                .map_err(invalid)?,
            enabled: self.enabled,
            names: split_items(names),
            extensions: split_items(extensions),
            kind: optional(kind)
                .map(|value| store.parse_kind(index, id, value))
                .transpose()
                .map_err(invalid)?,
            hidden: attribute("hidden", hidden)?,
            readonly: attribute("readonly", readonly)?,
            system: attribute("system", system)?,
            executable: attribute("executable", executable)?,
            min_size: optional(min_size).map(str::to_owned),
            max_size: optional(max_size).map(str::to_owned),
            newer_than: optional(newer_than).map(str::to_owned),
            older_than: optional(older_than).map(str::to_owned),
        })
    }

    fn candidate(
        &self,
        store: &FileColorStore,
        rules: &[FileColorRule],
    ) -> Result<Vec<FileColorRule>, ApiError> {
        let rule = self.rule(store)?;
        let mut draft = rules.to_vec();
        if self.new {
            draft.insert(self.index, rule);
        } else {
            draft[self.index] = rule;
        }
        Ok(draft)
    }

    fn input(&mut self, event: KeyEvent) -> bool {
        match event.code {
            KeyCode::Down | KeyCode::Tab => self.focus = (self.focus + 1) % FIELDS.len(),
            KeyCode::Up | KeyCode::BackTab => {
                self.focus = (self.focus + FIELDS.len() - 1) % FIELDS.len()
            }
            KeyCode::Left | KeyCode::Right if self.focus == 1 => {
                let current = FILE_COLOR_SLOTS
                    .iter()
                    .position(|(_, name, _)| *name == self.fields[1]);
                let step = if event.code == KeyCode::Right {
                    1
                } else {
                    FILE_COLOR_SLOTS.len() - 1
                };
                let next = current.map_or(0, |index| (index + step) % FILE_COLOR_SLOTS.len());
                self.fields[1] = FILE_COLOR_SLOTS[next].1.into();
                return true;
            }
            KeyCode::Char('u') if event.modifiers == KeyModifiers::CONTROL => {
                self.fields[self.focus].clear();
                return true;
            }
            KeyCode::Backspace => return self.fields[self.focus].pop().is_some(),
            KeyCode::Char(ch)
                if event.modifiers.is_empty() || event.modifiers == KeyModifiers::SHIFT =>
            {
                self.fields[self.focus].push(ch);
                return true;
            }
            _ => {}
        }
        false
    }
}

fn optional(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

fn slot_name(slot: FileColorSlot) -> &'static str {
    FILE_COLOR_SLOTS
        .iter()
        .find(|(value, _, _)| *value == slot)
        .map_or("", |(_, name, _)| name)
}

fn join_items(items: &[String]) -> String {
    items
        .iter()
        .map(|s| s.replace('\\', "\\\\").replace(',', "\\,"))
        .collect::<Vec<_>>()
        .join(",")
}

fn split_items(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut item = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if matches!(chars.peek(), Some(',' | '\\')) => item.extend(chars.next()),
            ',' => items.push(std::mem::take(&mut item)),
            _ => item.push(ch),
        }
    }
    items.push(item);
    items.into_iter().filter(|item| !item.is_empty()).collect()
}

fn conditions(rule: &FileColorRule) -> Vec<String> {
    let mut parts = Vec::new();
    if !rule.names.is_empty() {
        parts.push(format!("Names {}", rule.names.join(", ")));
    }
    if !rule.extensions.is_empty() {
        parts.push(format!("Extensions {}", rule.extensions.join(", ")));
    }
    if let Some(kind) = rule.kind {
        parts.push(
            match kind {
                FileColorKind::File => "Files",
                FileColorKind::Dir => "Folders",
                FileColorKind::Symlink => "Links",
            }
            .into(),
        );
    }
    for (name, value) in [
        ("hidden", rule.hidden),
        ("read-only", rule.readonly),
        ("system", rule.system),
        ("executable", rule.executable),
    ] {
        if let Some(value) = value {
            parts.push(format!("{}{name}", if value { "" } else { "Not " }));
        }
    }
    for (name, value) in [
        ("At least", &rule.min_size),
        ("Smaller than", &rule.max_size),
        ("Modified within", &rule.newer_than),
        ("Modified at least this long ago", &rule.older_than),
    ] {
        if let Some(value) = value {
            parts.push(format!("{name} {value}"));
        }
    }
    parts
}

#[derive(Clone, Copy)]
enum Confirm {
    Reload,
    Leave,
    Reset,
}

impl Confirm {
    fn prompt(self) -> &'static str {
        match self {
            Self::Reload => "Discard draft and reload from disk? Y / N",
            Self::Leave => "Discard draft and return to Settings? Y / N",
            Self::Reset => "Clear all rules in the draft? Ctrl+S writes the change. Y / N",
        }
    }
}

enum SaveNotice {
    Saved,
    Failed(String),
    Conflict(String),
}

pub(super) struct Screen {
    snapshot: FileColorRulesResult,
    store: FileColorStore,
    rules: Vec<FileColorRule>,
    selected: usize,
    form: Option<Form>,
    target: Option<(TabId, u64, u32)>,
    visible_window: Option<WindowResult>,
    preview: Option<WindowResult>,
    validation: Option<String>,
    notice: Option<SaveNotice>,
    confirm: Option<Confirm>,
    replace: bool,
}

impl App {
    pub(super) fn open_file_colors_settings(&mut self) -> Result<(), ApiError> {
        let snapshot = load_rules(&self.shell)?;
        let workspace = self.workspace_snapshot()?;
        let (pane, top) = match workspace.active_side {
            PaneSide::Left => (&workspace.left, self.left_scroll.top),
            PaneSide::Right => (&workspace.right, self.right_scroll.top),
        };
        let target = pane
            .tabs
            .iter()
            .find(|tab| tab.tab == pane.active_tab && matches!(tab.route, PaneRoute::File { .. }))
            .map(|tab| (tab.tab, top, self.page_rows.get()));
        let store = self
            .shell
            .with_workspace(|ws, _, _| match &snapshot.status {
                FileColorLoadState::LoadFailed { path, .. } => FileColorStore::at(path),
                _ => ws.settings_store().map_or_else(
                    || FileColorStore::at(STORE_FILE_NAME),
                    |settings| FileColorStore::beside_settings(settings.path()),
                ),
            });
        let mut editor = Screen {
            rules: snapshot.rules.clone(),
            snapshot,
            store,
            target,
            visible_window: None,
            selected: 0,
            form: None,
            preview: None,
            validation: None,
            notice: None,
            confirm: None,
            replace: false,
        };
        if let Some((tab, _, _)) = target {
            editor.refresh_git_markers(&self.shell, tab);
        }
        editor.refresh_preview(&self.shell);
        self.file_colors_settings = Some(editor);
        Ok(())
    }
}

fn load_rules(shell: &ShellState) -> Result<FileColorRulesResult, ApiError> {
    shell.with_workspace(|ws, reg, km| {
        match quickthorn_core::handle_query(Some(ws), reg, km, Query::FileColorRules)? {
            QueryResult::FileColorRules(snapshot) => Ok(snapshot),
            other => Err(api_internal(format!(
                "expected FileColorRules, got {other:?}"
            ))),
        }
    })
}

impl Screen {
    pub(super) fn refresh_git_markers(&mut self, shell: &ShellState, changed: TabId) {
        let Some((tab, offset, visible)) = self.target.filter(|target| target.0 == changed) else {
            return;
        };
        let len = visible.min(self.snapshot.limits.max_preview_rows);
        self.visible_window =
            shell.with_workspace(|ws, reg, km| {
                match quickthorn_core::handle_query(
                    Some(ws),
                    reg,
                    km,
                    Query::ListWindow { tab, offset, len },
                ) {
                    Ok(QueryResult::Window(window)) => Some(window),
                    _ => None,
                }
            });
    }

    fn issue_message(&self, issue: &FileColorValidationIssue, rules: &[FileColorRule]) -> String {
        let position = issue.rule_index.or_else(|| {
            let id = issue.rule_id.as_deref()?;
            rules
                .iter()
                .position(|rule| rule.id == id)
                .map(|index| index + 1)
        });
        let rule = position.map_or_else(String::new, |position| {
            let form = self.form.as_ref().filter(|form| {
                form.index + 1 == position && Some(form.id.as_str()) == issue.rule_id.as_deref()
            });
            let name = form
                .map(|form| form.fields[0].as_str())
                .or_else(|| rules.get(position - 1).map(|rule| rule.name.as_str()));
            name.filter(|name| !name.trim().is_empty())
                .or(issue.rule_id.as_deref())
                .map_or_else(
                    || format!("Rule {position} · "),
                    |name| format!("Rule {position} ({}) · ", escape(name)),
                )
        });
        format!("{rule}{} · {}\n{}", issue.field, issue.message, issue.fix)
    }

    fn validation_message(&self, error: &ApiError, rules: &[FileColorRule]) -> String {
        if let ApiErrorKind::FileColorRuleInvalid { issue } = &error.kind {
            return self.issue_message(issue, rules);
        }
        format_actionable_api_error(error)
    }

    fn dirty(&self) -> bool {
        self.replace || self.rules != self.snapshot.rules
    }

    fn broken(&self) -> bool {
        matches!(self.snapshot.status, FileColorLoadState::LoadFailed { .. })
    }

    fn draft(&self) -> Result<Vec<FileColorRule>, ApiError> {
        match &self.form {
            Some(form) => form.candidate(&self.store, &self.rules),
            None => Ok(self.rules.clone()),
        }
    }

    /// Validate in core on every form change. Retain the last valid preview
    /// while an incomplete edit is being typed.
    fn refresh_preview(&mut self, shell: &ShellState) {
        if self.broken() && !self.replace {
            return;
        }
        let rules = match self.draft() {
            Ok(rules) => rules,
            Err(error) => {
                self.validation = Some(self.validation_message(&error, &self.rules));
                return;
            }
        };
        let result = (|| {
            let Some((tab, offset, visible)) = self.target else {
                self.store
                    .validate(&rules)
                    .map_err(quickthorn_core::CoreError::from)?;
                return Ok(None);
            };
            let len = visible.min(self.snapshot.limits.max_preview_rows);
            shell.with_workspace(|ws, reg, km| {
                match quickthorn_core::handle_query(
                    Some(ws),
                    reg,
                    km,
                    Query::FileColorPreview {
                        rules: rules.clone(),
                        tab,
                        offset,
                        len,
                    },
                )? {
                    QueryResult::FileColorPreview(result) => Ok(Some(result)),
                    other => Err(api_internal(format!(
                        "expected FileColorPreview, got {other:?}"
                    ))),
                }
            })
        })();
        self.validation = match result {
            Ok(Some(result)) => match result.issues.first() {
                Some(issue) => Some(self.issue_message(issue, &rules)),
                None => {
                    self.preview = result.window;
                    None
                }
            },
            Ok(None) => None,
            Err(error) => Some(self.validation_message(&error, &rules)),
        };
    }

    fn save(&mut self, shell: &ShellState) {
        if !self.dirty() || self.validation.is_some() {
            return;
        }
        self.notice = Some(
            match shell.dispatch_command(Command::SetFileColorRules {
                expected_revision: self.snapshot.revision.clone(),
                rules: self.rules.clone(),
                replace_unloadable: self.replace,
                dry_run: false,
            }) {
                Ok(Some(QueryResult::FileColorRulesSaved(saved))) => {
                    self.snapshot.revision = saved.revision;
                    self.snapshot.rules = saved.rules;
                    self.snapshot.status = FileColorLoadState::Loaded;
                    self.replace = false;
                    SaveNotice::Saved
                }
                Ok(_) => SaveNotice::Failed(
                    "The rules store did not confirm the write. Reload to check the file.".into(),
                ),
                Err(error) if matches!(error.kind, ApiErrorKind::FileColorRulesConflict { .. }) => {
                    SaveNotice::Conflict(format_actionable_api_error(&error))
                }
                Err(error) => SaveNotice::Failed(self.validation_message(&error, &self.rules)),
            },
        );
    }

    fn reload(&mut self, shell: &ShellState) {
        match load_rules(shell) {
            Ok(snapshot) => {
                self.rules.clone_from(&snapshot.rules);
                self.snapshot = snapshot;
                self.selected = 0;
                self.replace = false;
                self.preview = None;
                self.validation = None;
                self.notice = None;
                self.refresh_preview(shell);
            }
            Err(error) => {
                self.notice = Some(SaveNotice::Failed(format_actionable_api_error(&error)))
            }
        }
    }

    pub(super) fn handle_key(&mut self, event: KeyEvent, shell: &ShellState) -> bool {
        if let Some(confirm) = self.confirm {
            match event.code {
                KeyCode::Char('y' | 'Y') => {
                    self.confirm = None;
                    match confirm {
                        Confirm::Reload => self.reload(shell),
                        Confirm::Leave => return true,
                        Confirm::Reset => {
                            self.rules.clear();
                            self.selected = 0;
                            self.draft_changed(shell);
                        }
                    }
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => self.confirm = None,
                _ => {}
            }
            return false;
        }
        if let Some(form) = self.form.as_mut() {
            match event.code {
                KeyCode::Esc => {
                    self.form = None;
                    self.refresh_preview(shell);
                }
                KeyCode::Enter if self.validation.is_none() => {
                    if let Ok(draft) = form.candidate(&self.store, &self.rules) {
                        self.selected = form.index;
                        self.rules = draft;
                        self.form = None;
                        self.draft_changed(shell);
                    }
                }
                _ => {
                    if form.input(event) {
                        self.draft_changed(shell);
                    }
                }
            }
            return false;
        }

        if event.modifiers == KeyModifiers::CONTROL {
            match event.code {
                KeyCode::Char('s') => self.save(shell),
                KeyCode::Char('r') if self.dirty() => self.confirm = Some(Confirm::Reload),
                KeyCode::Char('r') => self.reload(shell),
                _ => {}
            }
            return false;
        }
        if event.code == KeyCode::Esc {
            if self.dirty() {
                self.confirm = Some(Confirm::Leave);
            }
            return self.confirm.is_none();
        }
        if self.broken() && !self.replace {
            if event.code == KeyCode::Char('r') {
                self.replace = true;
                self.draft_changed(shell);
            }
            return false;
        }

        let last = self.rules.len().saturating_sub(1);
        match event.code {
            KeyCode::Up | KeyCode::Down if event.modifiers == KeyModifiers::ALT => {
                let next = if event.code == KeyCode::Up {
                    self.selected.saturating_sub(1)
                } else {
                    (self.selected + 1).min(last)
                };
                if next != self.selected {
                    self.rules.swap(self.selected, next);
                    self.selected = next;
                    self.draft_changed(shell);
                }
            }
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(last),
            KeyCode::Char('a') if self.rules.len() < self.snapshot.limits.max_rules => {
                // Make space before an existing catch-all rule, which core
                // requires to stay last. New conditional rules follow the rest.
                let fallback = self
                    .rules
                    .last()
                    .is_some_and(|rule| conditions(rule).is_empty());
                let index = self.rules.len() - usize::from(fallback);
                let id = (1..)
                    .map(|n| format!("rule-{n}"))
                    .find(|id| self.rules.iter().all(|rule| &rule.id != id));
                if let Some(id) = id {
                    self.form = Some(Form::new(index, id));
                    self.refresh_preview(shell);
                }
            }
            KeyCode::Enter | KeyCode::Char('e') => {
                if let Some(rule) = self.rules.get(self.selected) {
                    self.form = Some(Form::edit(self.selected, rule));
                    self.refresh_preview(shell);
                }
            }
            KeyCode::Char(' ') => {
                if let Some(rule) = self.rules.get_mut(self.selected) {
                    rule.enabled = !rule.enabled;
                    self.draft_changed(shell);
                }
            }
            KeyCode::Delete if !self.rules.is_empty() => {
                self.rules.remove(self.selected);
                self.selected = self.selected.min(self.rules.len().saturating_sub(1));
                self.draft_changed(shell);
            }
            KeyCode::Char('0') if !self.rules.is_empty() => self.confirm = Some(Confirm::Reset),
            _ => {}
        }
        false
    }

    fn draft_changed(&mut self, shell: &ShellState) {
        if matches!(self.notice, Some(SaveNotice::Saved)) {
            self.notice = None;
        }
        self.refresh_preview(shell);
    }

    pub(super) fn draw(&self, frame: &mut Frame, area: Rect, theme: &TuiTheme, dim_ignored: bool) {
        let [header, body, status] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(5),
        ])
        .areas(area);
        let subtitle = if self.form.is_some() {
            "Enter Apply to draft · Esc Cancel · Tab/↑↓ Move · Ctrl+U Clear field"
        } else if self.broken() && !self.replace {
            "R Replace with my edits · Ctrl+R Reload · Esc Settings"
        } else {
            "A Add · Enter Edit · Space Enable/disable · Alt+↑↓ Reorder · Delete Remove\nCtrl+S Save rules · Ctrl+R Reload · 0 Reset to default · Esc Settings"
        };
        frame.render_widget(
            Paragraph::new(format!("Settings / File colours\n{subtitle}"))
                .style(theme.primary)
                .wrap(Wrap { trim: true }),
            header,
        );
        let [editor, preview] = if area.width >= 82 {
            Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(body)
        } else {
            Layout::vertical([Constraint::Min(1), Constraint::Length(4)]).areas(body)
        };

        if let Some(form) = &self.form {
            let help = FIELDS[form.focus]
                .1
                .lines()
                .flat_map(|line| wrap(line, usize::from(editor.width)))
                .take(usize::from(editor.height.saturating_sub(1)))
                .map(|line| Line::styled(line, theme.muted))
                .collect::<Vec<_>>();
            let visible = usize::from(editor.height) - help.len();
            let start = form.focus.saturating_sub(visible.saturating_sub(1));
            let lines = help
                .into_iter()
                .chain(
                    FIELDS
                        .iter()
                        .zip(&form.fields)
                        .enumerate()
                        .skip(start)
                        .take(visible)
                        .map(|(index, ((label, _), value))| {
                            let active = index == form.focus;
                            Line::styled(
                                format!(
                                    "{} {label}  {}",
                                    if active { ">" } else { " " },
                                    escape(value)
                                ),
                                if active {
                                    theme.selection
                                } else {
                                    theme.primary
                                },
                            )
                        }),
                )
                .collect::<Vec<_>>();
            frame.render_widget(Paragraph::new(lines), editor);
        } else {
            let visible = usize::from(editor.height);
            let start = self.selected.saturating_sub(visible.saturating_sub(1));
            let mut lines = self
                .rules
                .iter()
                .enumerate()
                .skip(start)
                .take(visible)
                .map(|(index, rule)| {
                    let active = index == self.selected;
                    let parts = conditions(rule);
                    let summary = if parts.is_empty() {
                        "Everything else".into()
                    } else {
                        parts.join(" · ")
                    };
                    let style = if active {
                        theme.selection
                    } else {
                        theme.primary
                    };
                    let slot_style = if active {
                        style
                    } else {
                        theme
                            .file_color(rule.color)
                            .map_or(style, |color| style.fg(color))
                    };
                    Line::from(vec![
                        Span::styled(
                            format!(
                                "{} {}. {}  ",
                                if active { ">" } else { " " },
                                index + 1,
                                escape(&rule.name)
                            ),
                            style,
                        ),
                        Span::styled(slot_name(rule.color), slot_style),
                        Span::styled(
                            format!(
                                "  {} · {}",
                                if rule.enabled { "On" } else { "Off" },
                                escape(&summary)
                            ),
                            style,
                        ),
                    ])
                })
                .collect::<Vec<_>>();
            if lines.is_empty() && (!self.broken() || self.replace) {
                lines.push(Line::styled(
                    "No rules. Press A to choose which file names to colour.",
                    theme.muted,
                ));
            }
            frame.render_widget(Paragraph::new(lines), editor);
        }

        let mut rows = vec![Line::styled("Preview · Active pane", theme.muted)];
        if let Some(window) = &self.preview {
            let git = self
                .visible_window
                .as_ref()
                .filter(|visible| {
                    visible.source_id == window.source_id && visible.generation == window.generation
                })
                .and_then(visible_window_git);
            for (index, row) in window
                .rows
                .iter()
                .take(usize::from(preview.height.saturating_sub(1)))
                .enumerate()
            {
                let color = row.file_color.as_ref();
                let marker = git.and_then(|git| git.markers.get(index).copied().flatten());
                let (base, slot) = file_row_styles(row, marker, dim_ignored, theme);
                let style = slot.map_or(base, |color| base.fg(color));
                let label = clip(&escape(&row.name), usize::from(preview.width) / 2, "…");
                let rule = color.map_or_else(String::new, |color| {
                    format!("  {} · {}", slot_name(color.slot), escape(&color.rule_id))
                });
                rows.push(Line::from(vec![
                    Span::styled(label, style),
                    Span::styled(rule, theme.muted),
                ]));
            }
        } else {
            rows.push(Line::styled("No preview available.", theme.muted));
        }
        frame.render_widget(Paragraph::new(rows), preview);

        let notice = match (
            &self.confirm,
            &self.validation,
            &self.notice,
            &self.snapshot.status,
        ) {
            (Some(confirm), _, _, _) => (confirm.prompt().to_owned(), theme.warning),
            (_, Some(message), _, _) => (message.clone(), theme.failure),
            (_, _, Some(SaveNotice::Failed(message)), _) => {
                (format!("Rules not saved · {message}"), theme.failure)
            }
            (_, _, Some(SaveNotice::Conflict(message)), _) => (
                format!("Save conflict · {message} Ctrl+R to reload."),
                theme.failure,
            ),
            (_, _, Some(SaveNotice::Saved), _) => ("Rules saved".into(), theme.success),
            (_, _, _, FileColorLoadState::LoadFailed { path, message }) => (
                format!(
                    "Could not load {path}\n{message}\n{}",
                    if self.replace {
                        "Replacement draft · Ctrl+S replaces the broken file."
                    } else {
                        "Press R to allow replacement."
                    }
                ),
                theme.warning,
            ),
            _ if self.dirty() => ("Unsaved rule changes".into(), theme.warning),
            _ => (String::new(), theme.muted),
        };
        let message = notice.0.lines().map(escape).collect::<Vec<_>>().join("\n");
        frame.render_widget(
            Paragraph::new(message)
                .style(notice.1)
                .wrap(Wrap { trim: true }),
            status,
        );
    }
}
