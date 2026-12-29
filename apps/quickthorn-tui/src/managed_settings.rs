//! Keyboard editing and preview state for the Managed Folders Settings section.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use quickthorn_api::{
    ManagedConfigEdit, ManagedLocationDraft, ManagedLocationKind, ManagedProfileInfo,
    ManagedReportWindow, ManagedRootMode, ManagedSettingDescription, ManagedSettingSource,
    ManagedSettingValue, ManagedSettingsSnapshot, ManagedWiringAction, ManagedWiringItem,
    ManagedWiringReport, ManagedWiringRequest, ManagedWiringState, Query,
};
use serde_json::Value;
mod storage;

const PREVIEW_SIZE: usize = 15;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    Storage(Box<quickthorn_api::StorageRequest>),
    Validate(ManagedConfigEdit, bool),
    Save(ManagedConfigEdit),
    SetSchedule(bool),
    /// Check, preview or apply the tool wiring.
    Wiring(ManagedWiringRequest),
    Reload,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ManagedSettings {
    snapshot: Option<ManagedSettingsSnapshot>,
    load_error: Option<String>,
    editor: Option<Editor>,
    notice: Option<String>,
    error: Option<String>,
    details: bool,
    validate_at: Option<Instant>,
    /// The last tool wiring status (or applied result).
    wiring: Option<ManagedWiringReport>,
}

#[derive(Debug, Clone)]
enum Editor {
    Storage(Box<storage::Storage>),
    Location(Location),
    Value(ValueEdit),
    Retention {
        edit: ManagedConfigEdit,
        preview: ReportPreview,
        previous: Option<ValueEdit>,
    },
    Remove {
        id: String,
        path: Option<String>,
    },
    ConfirmAuto {
        setting: String,
        root_id: String,
        label: String,
        consequence: String,
    },
    /// Tool wiring: status, and a dry-run preview waiting for Enter.
    Wiring {
        index: usize,
        selected: Option<String>,
        preview: Option<ManagedWiringReport>,
    },
}

fn wiring_state_label(state: ManagedWiringState) -> &'static str {
    match state {
        ManagedWiringState::Ok => "OK",
        ManagedWiringState::Missing => "Missing",
        ManagedWiringState::Stale => "Out of date",
        ManagedWiringState::Conflict => "Needs attention",
        ManagedWiringState::Unsupported => "Not available",
        ManagedWiringState::Off => "Off",
    }
}

fn wiring_request(action: ManagedWiringAction, dry_run: bool, selected: Option<String>) -> Action {
    Action::Wiring(ManagedWiringRequest {
        action,
        dry_run,
        only: selected.into_iter().collect(),
        ..ManagedWiringRequest::default()
    })
}

fn needs_repair(item: &ManagedWiringItem) -> bool {
    matches!(
        item.state,
        ManagedWiringState::Missing | ManagedWiringState::Stale | ManagedWiringState::Conflict
    )
}

#[derive(Debug, Clone)]
struct ValueEdit {
    setting: String,
    text: String,
    choices: Vec<(String, String)>,
    replace_on_input: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Folder,
    Name,
    Kind,
    Keep,
    Preview,
}

#[derive(Debug, Clone)]
struct Location {
    step: Step,
    folder: String,
    name: Option<String>,
    kind: usize,
    days: String,
    replace_days: bool,
    preview: ReportPreview,
}

#[derive(Debug, Clone, Default)]
struct ReportPreview {
    offset: usize,
    scroll: usize,
    page: Option<ManagedReportWindow>,
    refresh: bool,
}

impl ReportPreview {
    fn new() -> Self {
        Self {
            refresh: true,
            ..Self::default()
        }
    }

    fn next_query(&mut self) -> Option<(usize, bool)> {
        if self.page.is_some() {
            return None;
        }
        Some((self.offset, std::mem::take(&mut self.refresh)))
    }

    fn handle_key(&mut self, code: KeyCode) {
        let Some(page) = &self.page else { return };
        match code {
            KeyCode::PageUp | KeyCode::PageDown => {
                let offset = if code == KeyCode::PageUp {
                    self.offset.saturating_sub(PREVIEW_SIZE)
                } else {
                    self.offset + PREVIEW_SIZE
                };
                if offset != self.offset && offset < page.total {
                    self.offset = offset;
                    self.scroll = 0;
                    self.page = None;
                }
            }
            KeyCode::Up | KeyCode::Down => {
                self.scroll = shift(
                    self.scroll,
                    page.rows.len() + page.issues.len(),
                    code == KeyCode::Down,
                );
            }
            _ => {}
        }
    }

    fn retention_lines(&self) -> Vec<String> {
        use super::app::managed_folders::{native_path, GROUPS};
        let mut lines = vec![
            "Review proposed keep time".into(),
            "Saving this setting only updates the configuration.".into(),
        ];
        let Some(page) = &self.page else {
            lines.push("Reading affected folders…".into());
            return lines;
        };
        if page.total == 0 {
            lines.push("No folders currently match this change.".into());
        } else {
            lines.push(format!(
                "{}–{} of {} affected folders",
                page.offset + 1,
                page.offset + page.rows.len(),
                page.total
            ));
        }
        for row in page.rows.iter().skip(self.scroll) {
            let group = GROUPS
                .iter()
                .find(|(group, _)| *group == row.group)
                .map_or("Folder", |(_, label)| *label);
            lines.push(format!("{group}  {}", native_path(&row.folder.path)));
            lines.push(row.folder.retain_until.as_deref().map_or_else(
                || "No keep date".into(),
                |date| format!("Keep until {date}"),
            ));
            lines.extend(row.folder.reasons.iter().map(|reason| native_path(reason)));
        }
        lines.extend(
            page.issues
                .iter()
                .skip(self.scroll.saturating_sub(page.rows.len()))
                .cloned(),
        );
        lines
    }
}

impl Location {
    fn new(snapshot: &ManagedSettingsSnapshot) -> Self {
        let kind = snapshot
            .kinds
            .iter()
            .position(|kind| kind.id == "tmp")
            .unwrap_or(0);
        Self {
            step: Step::Folder,
            folder: String::new(),
            name: None,
            kind,
            days: suggested_days(snapshot.kinds.get(kind)),
            replace_days: true,
            preview: ReportPreview::new(),
        }
    }

    fn name(&self) -> String {
        self.name.clone().unwrap_or_else(|| {
            self.folder
                .trim()
                .split(['/', '\\'])
                .rfind(|part| !part.is_empty())
                .unwrap_or("Location")
                .chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                        ch
                    } else {
                        '-'
                    }
                })
                .take(64)
                .collect()
        })
    }

    fn draft(&self, snapshot: &ManagedSettingsSnapshot) -> Result<ManagedLocationDraft, String> {
        let kind = snapshot.kinds.get(self.kind);
        let retain_days = if kind.is_some_and(|kind| kind.retain_days.is_some())
            && !self.days.is_empty()
        {
            Some(self.days.parse::<u32>().map_err(|_| {
                "Enter a whole number of days or leave it blank for the type default.".to_string()
            })?)
        } else {
            None
        };
        Ok(ManagedLocationDraft {
            id: self.name(),
            path: self.folder.trim().into(),
            mode: ManagedRootMode::Observe,
            kind: kind.map(|kind| kind.id.clone()),
            kinds: None,
            layout: None,
            retain_days,
            auto_quarantine: None,
            auto_purge: None,
            auto_configure_tools: false,
        })
    }

    fn advance(&mut self) {
        self.step = match self.step {
            Step::Folder | Step::Name => Step::Kind,
            Step::Kind => Step::Keep,
            Step::Keep | Step::Preview => Step::Preview,
        };
        self.preview = ReportPreview::new();
    }
}

fn suggested_days(kind: Option<&ManagedLocationKind>) -> String {
    kind.and_then(|kind| kind.retain_days)
        .map_or_else(String::new, |days| days.to_string())
}

pub(crate) enum Entry<'a> {
    Storage,
    Add,
    Schedule(
        &'a quickthorn_api::ManagedScheduleState,
        &'a ManagedSettingDescription,
    ),
    Remove(&'a str),
    Value(&'a ManagedSettingValue, &'a ManagedSettingDescription),
    Tool(
        &'a ManagedProfileInfo,
        Option<&'a ManagedSettingDescription>,
        Option<&'a ManagedSettingSource>,
    ),
    /// Tool wiring, with the last status when it was checked.
    Wiring(Option<&'a ManagedWiringReport>),
}

fn is_automatic_cleanup_setting(value: &ManagedSettingValue) -> bool {
    matches!(
        value.description_id.as_str(),
        "root.<id>.auto_quarantine" | "root.<id>.auto_purge"
    )
}

fn automatic_setting_label(
    snapshot: &ManagedSettingsSnapshot,
    value: &ManagedSettingValue,
    description: &ManagedSettingDescription,
) -> String {
    if value.description_id == "root.<id>.auto_purge" {
        if let Some(root_id) = value.key.split('.').nth(1) {
            let days_key = format!("root.{root_id}.quarantine_days");
            if let Some(days) = snapshot
                .values
                .iter()
                .find(|entry| entry.key == days_key)
                .and_then(|entry| entry.value.as_u64())
            {
                return format!("Delete set-aside folders after {days} days");
            }
        }
    }
    description.label.clone()
}

impl Entry<'_> {
    fn matches(&self, query: &str) -> bool {
        match self {
            Self::Storage => "developer storage protect free space".contains(query),
            Self::Add => [
                "add a managed location",
                "managed.add-location",
                "setup",
                "folder",
            ]
            .iter()
            .any(|key| key.contains(query)),
            Self::Schedule(_, description) => [&description.id, &description.label]
                .into_iter()
                .chain(description.synonyms.iter())
                .any(|key| key.to_lowercase().contains(query)),
            Self::Remove(id) => format!("stop managing {id} remove location managed.stop.{id}")
                .to_lowercase()
                .contains(query),
            Self::Value(value, description) => [&value.key, &description.id, &description.label]
                .into_iter()
                .chain(description.synonyms.iter())
                .any(|key| key.to_lowercase().contains(query)),
            Self::Tool(tool, _, _) => [
                tool.id.as_str(),
                &format!("profiles.{}", tool.id),
                "tools",
                "enable",
                "profile",
            ]
            .iter()
            .any(|key| key.to_lowercase().contains(query)),
            Self::Wiring(_) => [
                "tool wiring",
                "agents",
                "hooks claude shell",
                "environment temp",
                "repair",
            ]
            .iter()
            .any(|key| key.contains(query)),
        }
    }

    pub(crate) fn label(&self, snapshot: &ManagedSettingsSnapshot) -> String {
        match self {
            Self::Storage => "Developer Storage".into(),
            Self::Add => "Add a managed location".into(),
            Self::Schedule(schedule, description) => {
                let state = if schedule.installed { "On" } else { "Off" };
                match &schedule.backend {
                    Some(backend) => format!("{} · {state} · {backend}", description.label),
                    None => format!("{} · {state}", description.label),
                }
            }
            Self::Remove(id) => format!("Stop managing {id}"),
            Self::Tool(tool, _, _) => format!(
                "{} · {} · {}",
                tool_label(&tool.id),
                if tool.active { "On" } else { "Off" },
                if tool.detected {
                    "Detected"
                } else {
                    "Not detected"
                }
            ),
            Self::Wiring(report) => match report {
                None => "Tool wiring · Not checked".into(),
                Some(report) => match report.items.iter().filter(|i| needs_repair(i)).count() {
                    0 => "Tool wiring · OK".into(),
                    count => format!("Tool wiring · {count} to repair"),
                },
            },
            Self::Value(value, description) => {
                let context = value.key.split('.').nth(1);
                let context = match value.key.split('.').next() {
                    Some("root" | "paths") => context,
                    Some("kind") => context.map(|key| kind_label(snapshot, key)),
                    Some("local") => Some("This machine"),
                    _ => None,
                };
                let base_label = automatic_setting_label(snapshot, value, description);
                let label = context.map_or_else(
                    || base_label.clone(),
                    |context| format!("{base_label} ({context})"),
                );
                format!("{label} · {}", display_value(snapshot, value))
            }
        }
    }

    pub(crate) fn notes(&self, details: bool) -> Vec<String> {
        match self {
            Self::Storage => {
                vec!["Monitor free space and clean idle build output in place.".into()]
            }
            Self::Add => {
                vec!["Choose a folder, a type, and how long to keep folders there.".into()]
            }
            Self::Schedule(schedule, description) => {
                let mut notes = vec![description.description.clone()];
                notes.extend(description.risk_note.iter().cloned());
                if let Some(reason) = &schedule.unavailable_reason {
                    notes.push(reason.clone());
                } else {
                    notes.push(
                        if schedule.installed {
                            "Enter Turn off · 0 Reset to default"
                        } else {
                            "Enter Turn on"
                        }
                        .into(),
                    );
                }
                if details {
                    notes.push("Setting id schedule.daily".into());
                    notes.push(description.allowed_values.clone());
                    notes.push(format!("Default {}", description.default));
                }
                notes
            }
            Self::Remove(_) => {
                vec!["Removes a location from the report and leaves its folders in place.".into()]
            }
            Self::Value(value, description) => {
                let mut notes = vec![description.description.clone(), source_label(&value.source)];
                notes.extend(description.risk_note.iter().cloned());
                if value.description_id == "root.<id>.kind" && !value.value.is_null() {
                    notes.push("Resetting the type also resets Keep for at this location.".into());
                }
                if !matches!(value.source, ManagedSettingSource::Project { .. }) {
                    if is_automatic_cleanup_setting(value) {
                        notes.push(
                            if value.value.as_bool() == Some(true) {
                                "Enter Turn off"
                            } else {
                                "Enter Turn on (requires Check daily and confirmation)"
                            }
                            .into(),
                        );
                    } else if is_editable(value) {
                        notes.push("Enter Edit".into());
                    }
                    if can_reset(value) {
                        notes.push("0 Reset to default".into());
                    }
                }
                if details {
                    notes.push(format!("Setting id {}", value.key));
                    notes.push(description.allowed_values.clone());
                    notes.push(format!("Default {}", description.default));
                }
                notes
            }
            Self::Tool(tool, description, source) => {
                let mut notes = vec![tool.description.clone()];
                notes.extend(description.and_then(|item| item.risk_note.clone()));
                notes.extend(source.map(source_label));
                notes.push(
                    if tool.active {
                        "Enter Turn off · 0 Reset to default"
                    } else {
                        "Enter Turn on"
                    }
                    .into(),
                );
                if details {
                    notes.push(format!("Setting id profiles.{}", tool.id));
                }
                notes
            }
            Self::Wiring(_) => vec![
                "Review previous tool integrations and remove individual hooks.".into(),
                "Enter Open".into(),
            ],
        }
    }
}

fn source_label(source: &ManagedSettingSource) -> String {
    match source {
        ManagedSettingSource::Default => "Default value".into(),
        ManagedSettingSource::Machine { path }
        | ManagedSettingSource::Project { path }
        | ManagedSettingSource::User { path } => format!("From {}", path.display()),
    }
}

fn kind_label<'a>(snapshot: &'a ManagedSettingsSnapshot, key: &'a str) -> &'a str {
    snapshot
        .kinds
        .iter()
        .find(|kind| kind.id == key)
        .map_or(key, |kind| kind.label.as_str())
}

fn tool_label(id: &str) -> &str {
    match id {
        "cargo" => "Cargo",
        "jest" => "Jest",
        other => other,
    }
}

fn display_value(snapshot: &ManagedSettingsSnapshot, value: &ManagedSettingValue) -> String {
    match &value.value {
        Value::String(text) if value.description_id == "root.mode" => match text.as_str() {
            "observe" => "Watch existing folders".into(),
            "allocate" => "Create folders here".into(),
            _ => text.clone(),
        },
        Value::String(text) if value.description_id == "root.<id>.kind" => {
            kind_label(snapshot, text).to_owned()
        }
        Value::String(text) => crate::app::managed_folders::native_path(text),
        Value::Null => match value.description_id.as_str() {
            "kind.retain_days" => "No age-based expiry",
            "root.<id>.retain_days" => "Use the type default",
            "root.<id>.kind" => "Use each folder’s type",
            _ => "Unset",
        }
        .into(),
        Value::Bool(enabled) => if *enabled { "On" } else { "Off" }.into(),
        Value::Array(values) => values
            .iter()
            .map(|value| value.as_str().unwrap_or_default())
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

fn is_editable(value: &ManagedSettingValue) -> bool {
    !matches!(value.description_id.as_str(), "root.id" | "profiles")
        && !matches!(value.source, ManagedSettingSource::Project { .. })
}

fn can_reset(value: &ManagedSettingValue) -> bool {
    value.default_value.is_some()
        && !matches!(
            value.source,
            ManagedSettingSource::Default | ManagedSettingSource::Project { .. }
        )
        && value.has_location_override != Some(false)
}

impl ManagedSettings {
    pub(crate) fn install(&mut self, snapshot: Result<ManagedSettingsSnapshot, String>) {
        match snapshot {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.load_error = None;
            }
            Err(error) => self.load_error = Some(error),
        }
    }

    pub(crate) fn snapshot(&self) -> Option<&ManagedSettingsSnapshot> {
        self.snapshot.as_ref()
    }

    pub(crate) fn entries(&self, query: &str) -> Vec<Entry<'_>> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        let describe = |id: &str| snapshot.descriptions.iter().find(|desc| desc.id == id);
        let profiles_source = snapshot
            .values
            .iter()
            .find(|value| value.key == "profiles")
            .map(|value| &value.source);
        let query = query.trim().to_lowercase();
        [Entry::Storage, Entry::Add]
            .into_iter()
            .chain(describe("schedule.daily").map(|desc| Entry::Schedule(&snapshot.schedule, desc)))
            .chain(snapshot.values.iter().filter_map(|value| {
                describe(&value.description_id).map(|desc| Entry::Value(value, desc))
            }))
            .chain(snapshot.values.iter().filter_map(|value| {
                if value.description_id == "root.id"
                    && !matches!(value.source, ManagedSettingSource::Project { .. })
                {
                    value.value.as_str().map(Entry::Remove)
                } else {
                    None
                }
            }))
            .chain(
                snapshot
                    .tools
                    .iter()
                    .map(|tool| Entry::Tool(tool, describe("profiles"), profiles_source)),
            )
            .chain(std::iter::once(Entry::Wiring(self.wiring.as_ref())))
            .filter(|entry| query.is_empty() || entry.matches(&query))
            .collect()
    }

    pub(crate) fn first_tool(&self) -> Option<usize> {
        self.entries("")
            .iter()
            .position(|entry| matches!(entry, Entry::Tool(..)))
    }

    pub(crate) fn editing(&self) -> bool {
        self.editor.is_some()
    }

    pub(crate) fn activate(&mut self, index: usize, query: &str, reset: bool) -> Option<Action> {
        let snapshot = self.snapshot.as_ref()?;
        let entry = self.entries(query).into_iter().nth(index)?;
        let editor = match entry {
            Entry::Storage if !reset => {
                let mut editor = storage::Storage::default();
                let action = editor.status();
                self.editor = Some(Editor::Storage(Box::new(editor)));
                return Some(action);
            }
            Entry::Add if !reset => Editor::Location(Location::new(snapshot)),
            Entry::Schedule(schedule, _) => {
                if schedule.unavailable_reason.is_some() {
                    return None;
                }
                return Some(Action::SetSchedule(!reset && !schedule.installed));
            }
            Entry::Remove(id) if !reset => {
                let path_key = format!("paths.{id}");
                let path = snapshot
                    .values
                    .iter()
                    .find(|value| value.key == path_key)
                    .and_then(|value| value.value.as_str())
                    .map(str::to_owned);
                Editor::Remove {
                    id: id.into(),
                    path,
                }
            }
            Entry::Wiring(_) if !reset => {
                self.editor = Some(Editor::Wiring {
                    index: 0,
                    selected: None,
                    preview: None,
                });
                self.notice = None;
                self.error = None;
                return Some(wiring_request(ManagedWiringAction::Status, false, None));
            }
            Entry::Tool(tool, _, _) => {
                return Some(Action::Save(ManagedConfigEdit::SetProfile {
                    id: tool.id.clone(),
                    active: !reset && !tool.active,
                }));
            }
            Entry::Value(value, _) if reset && can_reset(value) => {
                let edit = ManagedConfigEdit::Reset {
                    setting: value.key.clone(),
                };
                return Some(if edit.affects_retention() {
                    Action::Validate(edit, true)
                } else {
                    Action::Save(edit)
                });
            }
            Entry::Value(value, description) if !reset && is_automatic_cleanup_setting(value) => {
                if matches!(value.source, ManagedSettingSource::Project { .. }) {
                    return None;
                }
                let currently_on = value.value.as_bool() == Some(true);
                if currently_on {
                    return Some(Action::Save(ManagedConfigEdit::Set {
                        setting: value.key.clone(),
                        value: "false".into(),
                    }));
                }
                if !snapshot.schedule.installed {
                    self.notice = None;
                    self.error =
                        Some("Turn on Check daily first before enabling automatic cleanup.".into());
                    return None;
                }
                let root_id = value.key.split('.').nth(1).unwrap_or_default().to_owned();
                let label = automatic_setting_label(snapshot, value, description);
                let consequence = description
                    .risk_note
                    .clone()
                    .unwrap_or_else(|| description.description.clone());
                let setting = value.key.clone();
                self.editor = Some(Editor::ConfirmAuto {
                    setting: setting.clone(),
                    root_id,
                    label,
                    consequence,
                });
                self.notice = None;
                self.error = None;
                return Some(Action::Validate(
                    ManagedConfigEdit::Set {
                        setting,
                        value: "true".into(),
                    },
                    false,
                ));
            }
            Entry::Value(value, _) if !reset && is_editable(value) => Editor::Value(ValueEdit {
                setting: value.key.clone(),
                text: match &value.value {
                    Value::String(text) => text.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                },
                choices: choices(snapshot, value),
                replace_on_input: true,
            }),
            _ => return None,
        };
        self.editor = Some(editor);
        self.notice = None;
        self.error = None;
        None
    }

    pub(crate) fn toggle_details(&mut self) {
        self.details = !self.details;
    }

    pub(crate) fn show_details(&self) -> bool {
        self.details
    }

    pub(crate) fn messages(&self) -> (Option<&str>, Option<&str>) {
        (
            self.notice.as_deref(),
            self.error.as_deref().or(self.load_error.as_deref()),
        )
    }

    pub(crate) fn handle_key(&mut self, event: KeyEvent) -> Option<Action> {
        let snapshot = self.snapshot.as_ref()?;
        let editor = self.editor.as_mut()?;
        if event.code == KeyCode::Esc {
            if let Editor::Storage(storage) = editor {
                if storage.back() {
                    return None;
                }
            }
            if let Editor::Location(location) = editor {
                let previous = match location.step {
                    Step::Folder => None,
                    Step::Name | Step::Kind => Some(Step::Folder),
                    Step::Keep => Some(Step::Kind),
                    Step::Preview => Some(Step::Keep),
                };
                if let Some(step) = previous {
                    location.step = step;
                    location.preview = ReportPreview::new();
                } else {
                    self.editor = None;
                }
            } else if let Editor::Wiring {
                preview: preview @ Some(_),
                ..
            } = editor
            {
                *preview = None;
            } else if let Editor::Retention { previous, .. } = editor {
                self.editor = previous.take().map(Editor::Value);
            } else {
                self.editor = None;
            }
            self.error = None;
            self.validate_at = None;
            return None;
        }
        if let Editor::Storage(storage) = editor {
            return storage.handle(event);
        }
        if event.code == KeyCode::Enter && event.modifiers.is_empty() {
            self.validate_at = None;
            if event.kind != KeyEventKind::Press
                && matches!(
                    editor,
                    Editor::Retention { .. }
                        | Editor::Remove { .. }
                        | Editor::ConfirmAuto { .. }
                        | Editor::Wiring { .. }
                )
            {
                return None;
            }
            return match editor {
                Editor::Location(location) if location.step == Step::Preview => {
                    if location.preview.page.is_some() {
                        make_location_edit(location, snapshot, &mut self.error).map(Action::Save)
                    } else {
                        None
                    }
                }
                Editor::Location(location) => {
                    make_location_edit(location, snapshot, &mut self.error)
                        .map(|edit| Action::Validate(edit, true))
                }
                Editor::Value(value) => Some(Action::Validate(value.edit(), true)),
                Editor::Retention { edit, preview, .. } => {
                    preview.page.as_ref().map(|_| Action::Save(edit.clone()))
                }
                Editor::Remove { id, .. } => Some(Action::Save(ManagedConfigEdit::RemoveRoot {
                    id: id.clone(),
                })),
                Editor::ConfirmAuto { setting, .. } => {
                    if self.error.is_some() {
                        None
                    } else {
                        Some(Action::Save(ManagedConfigEdit::Set {
                            setting: setting.clone(),
                            value: "true".into(),
                        }))
                    }
                }
                // The same request as the previewed dry run.
                Editor::Wiring {
                    preview: Some(preview),
                    selected: Some(id),
                    ..
                } if preview.action == ManagedWiringAction::Remove => {
                    Some(wiring_request(preview.action, false, Some(id.clone())))
                }
                Editor::Wiring { .. } | Editor::Storage(_) => None,
            };
        }
        if let Editor::Wiring {
            index,
            selected,
            preview: None,
        } = editor
        {
            if !event.modifiers.is_empty() {
                return None;
            }
            match event.code {
                KeyCode::Char('c') => {
                    return Some(wiring_request(ManagedWiringAction::Status, false, None))
                }
                KeyCode::Up => *index = index.saturating_sub(1),
                KeyCode::Down => {
                    *index = (*index + 1).min(self.wiring.as_ref()?.items.len().saturating_sub(1))
                }
                KeyCode::Char('x') => {
                    let item = self.wiring.as_ref()?.items.get(*index)?;
                    if item.id == "user-env"
                        || !matches!(
                            item.state,
                            ManagedWiringState::Ok | ManagedWiringState::Stale
                        )
                    {
                        return None;
                    }
                    *selected = Some(item.id.clone());
                    return Some(wiring_request(
                        ManagedWiringAction::Remove,
                        true,
                        selected.clone(),
                    ));
                }
                _ => {}
            }
            return None;
        }
        let changed = match editor {
            Editor::Value(value) => value.handle_key(event),
            Editor::Location(location) => location.handle_key(event, snapshot),
            Editor::Retention { preview, .. } if event.modifiers.is_empty() => {
                preview.handle_key(event.code);
                false
            }
            Editor::Retention { .. }
            | Editor::Remove { .. }
            | Editor::ConfirmAuto { .. }
            | Editor::Wiring { .. }
            | Editor::Storage(_) => false,
        };
        if changed {
            self.error = None;
            self.validate_at = Some(Instant::now() + Duration::from_millis(175));
        }
        None
    }

    pub(crate) fn validation_due(&mut self) -> Option<Action> {
        if let Some(Editor::Storage(storage)) = &mut self.editor {
            return storage.refresh_due();
        }
        if self
            .validate_at
            .is_none_or(|deadline| Instant::now() < deadline)
        {
            return None;
        }
        self.validate_at = None;
        let snapshot = self.snapshot.as_ref()?;
        let edit = match self.editor.as_ref()? {
            Editor::Location(location) if !location.folder.trim().is_empty() => {
                make_location_edit(location, snapshot, &mut self.error)
            }
            Editor::Location(_)
            | Editor::Retention { .. }
            | Editor::Remove { .. }
            | Editor::ConfirmAuto { .. }
            | Editor::Wiring { .. }
            | Editor::Storage(_) => None,
            Editor::Value(value) => Some(value.edit()),
        };
        edit.map(|edit| Action::Validate(edit, false))
    }

    pub(crate) fn validated(&mut self, advance: bool) {
        self.error = None;
        if advance {
            if let Some(Editor::Location(location)) = &mut self.editor {
                location.advance();
            }
        }
    }

    pub(crate) fn review_retention(&mut self, edit: ManagedConfigEdit) {
        let previous = match self.editor.take() {
            Some(Editor::Value(value)) => Some(value),
            _ => None,
        };
        self.error = None;
        self.notice = None;
        self.editor = Some(Editor::Retention {
            edit,
            preview: ReportPreview::new(),
            previous,
        });
    }

    pub(crate) fn preview_query(&mut self) -> Option<Query> {
        if self.error.is_some() {
            return None;
        }
        match self.editor.as_mut()? {
            Editor::Location(location) if location.step == Step::Preview => {
                let draft = location.draft(self.snapshot.as_ref()?).ok()?;
                let (offset, refresh) = location.preview.next_query()?;
                Some(Query::ManagedSettingsPreview {
                    draft,
                    offset,
                    limit: PREVIEW_SIZE,
                    refresh,
                })
            }
            Editor::Retention { edit, preview, .. } => {
                let (offset, refresh) = preview.next_query()?;
                Some(Query::ManagedRetentionPreview {
                    edit: edit.clone(),
                    offset,
                    limit: PREVIEW_SIZE,
                    refresh,
                })
            }
            _ => None,
        }
    }

    pub(crate) fn preview(&mut self, preview: ManagedReportWindow) {
        if preview.pending {
            return;
        }
        match &mut self.editor {
            Some(Editor::Location(location)) => location.preview.page = Some(preview),
            Some(Editor::Retention {
                preview: current, ..
            }) => current.page = Some(preview),
            _ => {}
        }
    }

    /// A wiring report from Quickthorn: a dry run waits for Enter; anything else is
    /// the new status.
    pub(crate) fn storage_report(&mut self, report: quickthorn_api::StorageReport) {
        self.error = None;
        if let Some(Editor::Storage(storage)) = &mut self.editor {
            storage.report(report);
        }
    }

    pub(crate) fn wiring_report(&mut self, report: ManagedWiringReport) {
        self.error = None;
        if report.dry_run {
            if let Some(Editor::Wiring { preview, .. }) = &mut self.editor {
                *preview = Some(report);
            }
            return;
        }
        self.notice = match report.action {
            ManagedWiringAction::Repair => Some("Tool wiring repaired".into()),
            ManagedWiringAction::Remove => Some("Selected integration removed".into()),
            ManagedWiringAction::Status => None,
        };
        if let Some(Editor::Wiring {
            index,
            selected,
            preview,
        }) = &mut self.editor
        {
            *index = (*index).min(report.items.len().saturating_sub(1));
            *selected = None;
            *preview = None;
        }
        self.wiring = Some(report);
    }

    fn wiring_lines(&self, index: usize, preview: Option<&ManagedWiringReport>) -> Vec<String> {
        if let Some(preview) = preview {
            let mut lines = vec![
                "Remove this integration only? Other tool paths and existing files stay in place."
                    .into(),
            ];
            let changes: Vec<String> = preview
                .items
                .iter()
                .filter(|item| item.changed)
                .map(|item| {
                    let after = wiring_state_label(item.state);
                    match item.previous.filter(|previous| *previous != item.state) {
                        Some(before) => {
                            format!("  {} → {after}  {}", wiring_state_label(before), item.label)
                        }
                        None => format!("  {after}  {}", item.label),
                    }
                })
                .collect();
            if changes.is_empty() {
                lines.push("  Nothing to change.".into());
            }
            lines.extend(changes);
            lines.push("Press Enter to apply, or Esc to cancel.".into());
            return lines;
        }
        let mut lines = vec!["Tool wiring".to_owned()];
        match &self.wiring {
            None => lines.push("Checking…".into()),
            Some(report) => {
                for (i, item) in report
                    .items
                    .iter()
                    .enumerate()
                    .skip(index.saturating_sub(2))
                    .take(5)
                {
                    lines.push(format!(
                        "{} {:<16}{}",
                        if i == index { ">" } else { " " },
                        wiring_state_label(item.state),
                        item.label
                    ));
                    lines.push(format!("                {}", item.detail));
                    if let Some(fix) = &item.fix {
                        lines.push(format!("                Fix: {fix}"));
                    }
                }
                if report.restart_needed {
                    lines.push("Restart programs that are already open (for example T3 Code or your terminal) so they use the managed folders.".into());
                }
            }
        }
        lines.push("Use Developer Storage to restore individual cache paths.".into());
        lines
    }

    pub(crate) fn failed(&mut self, error: String) {
        if let Some(Editor::Storage(storage)) = &mut self.editor {
            storage.failed();
        }
        self.notice = None;
        self.error = Some(error);
    }

    pub(crate) fn schedule_saved(&mut self, enabled: bool) {
        self.editor = None;
        self.validate_at = None;
        self.error = None;
        self.notice = Some(
            if enabled {
                "Daily check installed"
            } else {
                "Daily check removed"
            }
            .into(),
        );
    }

    pub(crate) fn saved(&mut self, edit: &ManagedConfigEdit) {
        self.editor = None;
        self.validate_at = None;
        self.error = None;
        self.notice = Some(
            match edit {
                ManagedConfigEdit::AddLocation { .. } => "Location saved",
                ManagedConfigEdit::RemoveRoot { .. } => "Location removed",
                _ => "Setting saved",
            }
            .into(),
        );
    }

    pub(crate) fn editor_lines(&self) -> Vec<String> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        match &self.editor {
            Some(Editor::Storage(storage)) => storage.lines(),
            Some(Editor::Location(location)) => location.lines(snapshot),
            Some(Editor::Retention { preview, .. }) => preview.retention_lines(),
            Some(Editor::Remove { id, path }) => {
                let mut lines = vec![format!("Stop managing {id}?")];
                lines.extend(path.iter().cloned());
                lines.push("This removes the location from Quickthorn’s managed report.".into());
                lines.push("Your folders and files stay where they are.".into());
                lines
            }
            Some(Editor::ConfirmAuto {
                root_id,
                label,
                consequence,
                ..
            }) => vec![
                format!("Enable {label} for {root_id}?"),
                consequence.clone(),
                "Press Enter to confirm and save, or Esc to cancel.".into(),
            ],
            Some(Editor::Wiring { index, preview, .. }) => {
                self.wiring_lines(*index, preview.as_ref())
            }
            Some(Editor::Value(edit)) => {
                let mut lines = vec![format!("Value  {}", edit.display())];
                if let Some(value) = snapshot
                    .values
                    .iter()
                    .find(|value| value.key == edit.setting)
                {
                    if let Some(description) = snapshot
                        .descriptions
                        .iter()
                        .find(|description| description.id == value.description_id)
                    {
                        lines.insert(0, format!("Edit {}", description.label));
                        lines.push(description.description.clone());
                        lines.push(description.allowed_values.clone());
                        lines.extend(description.risk_note.iter().cloned());
                    }
                    lines.push(source_label(&value.source));
                }
                lines
            }
            None => Vec::new(),
        }
    }

    pub(crate) fn footer(&self) -> &'static str {
        match &self.editor {
            Some(Editor::Storage(storage)) => storage.footer(),
            Some(Editor::Location(location)) => match location.step {
                Step::Folder | Step::Name => "Enter Next  Tab Folder/Name  Ctrl+A Clear  Esc Back",
                Step::Kind => "↑/↓ Choose type  Enter Next  Esc Back",
                Step::Keep => "Enter Preview  Ctrl+A Clear  Esc Back",
                Step::Preview if location.preview.page.is_some() => {
                    "Enter Save location  ↑/↓ Scroll  PgUp/PgDn Pages  Esc Back"
                }
                Step::Preview => "Esc Back",
            },
            Some(Editor::Remove { .. }) => "Enter Confirm stop managing  Esc Cancel",
            Some(Editor::Wiring {
                preview: Some(_), ..
            }) => "Enter Apply  Esc Cancel",
            Some(Editor::Wiring { .. }) => "↑/↓ Choose  x Review removal  c Check again  Esc Back",
            Some(Editor::ConfirmAuto { .. }) => "Enter Confirm automatic cleanup  Esc Cancel",
            Some(Editor::Retention { preview, .. }) if preview.page.is_some() => {
                "Enter Save setting  ↑/↓ Scroll  PgUp/PgDn Pages  Esc Back"
            }
            Some(Editor::Retention { .. }) => "Esc Back",
            Some(Editor::Value(value)) if value.edit().affects_retention() => {
                if value.choices.is_empty() {
                    "Enter Preview  Ctrl+A Clear  Esc Back"
                } else {
                    "↑/↓ Choose value  Enter Preview  Esc Back"
                }
            }
            Some(Editor::Value(value)) if !value.choices.is_empty() => {
                "↑/↓ Choose value  Enter Save  Esc Back"
            }
            Some(Editor::Value(_)) => "Enter Save  Ctrl+A Clear  Esc Back",
            None => "←/→ Sections  ↑/↓ Select  Enter Open  i Setting id  Esc Close",
        }
    }
}

fn make_location_edit(
    location: &Location,
    snapshot: &ManagedSettingsSnapshot,
    error: &mut Option<String>,
) -> Option<ManagedConfigEdit> {
    match location.draft(snapshot) {
        Ok(draft) => Some(ManagedConfigEdit::AddLocation { draft }),
        Err(reason) => {
            *error = Some(reason);
            None
        }
    }
}

impl Location {
    fn handle_key(&mut self, event: KeyEvent, snapshot: &ManagedSettingsSnapshot) -> bool {
        if event.modifiers.is_empty() {
            match (self.step, event.code) {
                (Step::Folder, KeyCode::Tab) => {
                    self.step = Step::Name;
                    return false;
                }
                (Step::Name, KeyCode::Tab) => {
                    self.step = Step::Folder;
                    return false;
                }
                (Step::Kind, KeyCode::Up | KeyCode::Down) => {
                    self.kind = shift(self.kind, snapshot.kinds.len(), event.code == KeyCode::Down);
                    self.days = suggested_days(snapshot.kinds.get(self.kind));
                    self.replace_days = true;
                    return true;
                }
                (Step::Preview, code) => {
                    self.preview.handle_key(code);
                    return false;
                }
                _ => {}
            }
        }
        match self.step {
            Step::Folder => text_key(&mut self.folder, &mut false, event),
            Step::Name => {
                let current = self.name();
                text_key(self.name.get_or_insert(current), &mut false, event)
            }
            Step::Keep
                if snapshot
                    .kinds
                    .get(self.kind)
                    .is_some_and(|kind| kind.retain_days.is_some()) =>
            {
                text_key(&mut self.days, &mut self.replace_days, event)
            }
            _ => false,
        }
    }

    fn lines(&self, snapshot: &ManagedSettingsSnapshot) -> Vec<String> {
        let kind = snapshot.kinds.get(self.kind);
        let mut lines = vec!["Add a managed location".into()];
        match self.step {
            Step::Folder | Step::Name => {
                lines.push("Enter the full path to an existing folder.".into());
                lines.push(format!(
                    "{} Folder  {}",
                    if self.step == Step::Folder { ">" } else { " " },
                    self.folder
                ));
                lines.push(format!(
                    "{} Location name  {}",
                    if self.step == Step::Name { ">" } else { " " },
                    self.name()
                ));
            }
            Step::Kind => {
                lines.push("What does this location hold?".into());
                if let Some(kind) = kind {
                    lines.push(format!(
                        "> {} · {} of {}",
                        kind.label,
                        self.kind + 1,
                        snapshot.kinds.len()
                    ));
                    lines.push(kind.example.clone());
                }
            }
            Step::Keep => {
                lines.push("Keep for · this location".into());
                if let Some(days) = kind.and_then(|kind| kind.retain_days) {
                    lines.push(format!("> {} days", self.days));
                    lines.push(format!(
                        "Suggested {days} days. Leave it blank to follow the type default."
                    ));
                } else {
                    lines.push("Folders of this type have no age-based expiry.".into());
                }
            }
            Step::Preview => {
                lines.push("Preview what Quickthorn will report".into());
                lines.push("Saving watches this location. No folders are moved or deleted.".into());
                if let Some(page) = &self.preview.page {
                    lines.push(if page.total == 0 {
                        "No folders found".into()
                    } else {
                        format!(
                            "{}–{} of {} folders",
                            page.offset + 1,
                            page.offset + page.rows.len(),
                            page.total
                        )
                    });
                    lines.extend(
                        page.rows
                            .iter()
                            .map(|row| {
                                let details =
                                    super::app::managed_folders::folder_details(&row.folder);
                                format!(
                                    "{} · {}",
                                    super::app::managed_folders::native_path(&row.folder.path),
                                    details[0]
                                )
                            })
                            .chain(page.issues.iter().cloned())
                            .skip(self.preview.scroll),
                    );
                } else {
                    lines.push("Reading the folder…".into());
                }
            }
        }
        lines
    }
}

fn choices(
    snapshot: &ManagedSettingsSnapshot,
    value: &ManagedSettingValue,
) -> Vec<(String, String)> {
    match value.description_id.as_str() {
        "root.mode" => vec![
            ("observe".into(), "Watch existing folders".into()),
            ("allocate".into(), "Create folders here".into()),
        ],
        "root.<id>.kind" => std::iter::once((String::new(), "Use each folder’s type".into()))
            .chain(
                snapshot
                    .kinds
                    .iter()
                    .map(|kind| (kind.id.clone(), kind.label.clone())),
            )
            .collect(),
        "sessions.root" | "sessions.caches" | "sessions.scratch" => {
            std::iter::once((String::new(), "Unset".into()))
                .chain(
                    snapshot
                        .values
                        .iter()
                        .filter(|value| value.description_id == "root.id")
                        .filter_map(|value| value.value.as_str().map(|id| (id.into(), id.into()))),
                )
                .collect()
        }
        _ => Vec::new(),
    }
}

impl ValueEdit {
    fn edit(&self) -> ManagedConfigEdit {
        let value = if self.text.is_empty() {
            if self.setting.starts_with("kind.") {
                "none"
            } else {
                "unset"
            }
        } else {
            &self.text
        };
        ManagedConfigEdit::Set {
            setting: self.setting.clone(),
            value: value.into(),
        }
    }

    fn display(&self) -> &str {
        self.choices
            .iter()
            .find(|(id, _)| id == &self.text)
            .map_or(&self.text, |(_, label)| label)
    }

    fn handle_key(&mut self, event: KeyEvent) -> bool {
        if self.choices.is_empty() {
            return text_key(&mut self.text, &mut self.replace_on_input, event);
        }
        if event.modifiers.is_empty() && matches!(event.code, KeyCode::Up | KeyCode::Down) {
            let current = self
                .choices
                .iter()
                .position(|(id, _)| *id == self.text)
                .unwrap_or(0);
            let next = shift(current, self.choices.len(), event.code == KeyCode::Down);
            self.text.clone_from(&self.choices[next].0);
            return true;
        }
        false
    }
}

fn shift(index: usize, len: usize, forward: bool) -> usize {
    if forward {
        (index + 1).min(len.saturating_sub(1))
    } else {
        index.saturating_sub(1)
    }
}

fn text_key(text: &mut String, replace: &mut bool, event: KeyEvent) -> bool {
    match event.code {
        KeyCode::Char('a') if event.modifiers == KeyModifiers::CONTROL => text.clear(),
        KeyCode::Backspace if event.modifiers.is_empty() => {
            text.pop();
        }
        KeyCode::Char(ch)
            if super::app::is_text_input(event.modifiers, ch)
                && text.len() + ch.len_utf8() <= 32_768 =>
        {
            if *replace {
                text.clear();
            }
            text.push(ch);
        }
        _ => return false,
    }
    *replace = false;
    true
}
