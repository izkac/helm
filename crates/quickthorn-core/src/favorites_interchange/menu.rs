use std::sync::Arc;

use quickthorn_api::{
    ConnectionKind, FavoritePlaceTarget, FavoriteViewPreset, FavoritesImportBound,
    FavoritesImportNote, FavoritesImportNoteKind as NoteKind, FavoritesImportSource,
    FavoritesImportStatus, FavoritesImportUnsupportedReason, FavoritesInterchangeError,
};

use super::{note, sanitize_label, SafeImportText};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportConnectionDescriptor {
    pub kind: ConnectionKind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub share: Option<String>,
    pub nickname: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportTarget {
    Text(SafeImportText),
    /// Exact OS path fact; shared classification still decides route support.
    Native(std::path::PathBuf),
    Typed(FavoritePlaceTarget),
    Remote {
        descriptor: Box<ImportConnectionDescriptor>,
        relative_path: String,
        template: Option<String>,
        view: Option<FavoriteViewPreset>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFavoriteEntry {
    pub id: String,
    pub label: String,
    /// Shared between consecutive records in the same source submenu.
    pub menus: Arc<[String]>,
    pub primary: Option<ImportTarget>,
    pub secondary: Option<ImportTarget>,
    pub alias: Option<SafeImportText>,
    pub quick_key: Option<u8>,
    pub accelerators: Vec<char>,
    pub notes: Vec<FavoritesImportNote>,
    /// Only parser-known unsupported/skipped states; shared classification owns New.
    pub status: Option<FavoritesImportStatus>,
    pub reason: Option<FavoritesImportUnsupportedReason>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFavoritesSource {
    pub source: FavoritesImportSource,
    /// Portable declarations in source order, limited to groups used by safe rows.
    /// Foreign menu formats derive their group order from the entries instead.
    pub groups: Vec<String>,
    pub entries: Vec<ParsedFavoriteEntry>,
    pub reports: Vec<FavoritesImportNote>,
}

struct Menu {
    name: String,
    notes: Vec<FavoritesImportNote>,
}

pub(super) struct MenuBuilder {
    pub parsed: ParsedFavoritesSource,
    stack: Vec<Menu>,
    menus: Arc<[String]>,
}

impl MenuBuilder {
    pub fn new(source: FavoritesImportSource) -> Self {
        Self {
            parsed: ParsedFavoritesSource {
                source,
                groups: Vec::new(),
                entries: Vec::new(),
                reports: Vec::new(),
            },
            stack: Vec::new(),
            menus: Arc::from([]),
        }
    }

    fn refresh_menus(&mut self) {
        self.menus = self
            .stack
            .iter()
            .map(|menu| menu.name.clone())
            .collect::<Vec<_>>()
            .into();
    }

    pub fn push(
        &mut self,
        id: String,
        label: Result<String, ()>,
        value: Result<String, ()>,
        secondary: Option<Result<String, ()>>,
        tc_command: bool,
        sort_ignored: bool,
    ) -> Result<(), FavoritesInterchangeError> {
        let bad_encoding =
            label.is_err() || value.is_err() || secondary.as_ref().is_some_and(Result::is_err);
        let label = label.unwrap_or_else(|()| "Unreadable label".into());
        if label == "-" {
            return Ok(());
        }
        if label == "--" {
            self.stack.pop();
            self.refresh_menus();
            return Ok(());
        }
        if let Some(name) = label.strip_prefix('-') {
            if self.stack.len() == 32 {
                return Err(FavoritesInterchangeError::LimitExceeded {
                    bound: FavoritesImportBound::MenuDepth,
                    limit: 32,
                });
            }
            let (name, accelerators) = strip_accelerators(name);
            let (name, notes) = sanitize_label(&name, "Imported group", &[]);
            if !accelerators.is_empty() {
                self.parsed.reports.push(note(
                    NoteKind::AcceleratorRemoved,
                    Some(accelerators.len().to_string()),
                ));
            }
            self.stack.push(Menu { name, notes });
            self.refresh_menus();
            return Ok(());
        }
        if self.parsed.entries.len() == quickthorn_api::FAVORITES_IMPORT_MAX_CANDIDATES {
            return Err(FavoritesInterchangeError::LimitExceeded {
                bound: FavoritesImportBound::Candidates,
                limit: quickthorn_api::FAVORITES_IMPORT_MAX_CANDIDATES as u64,
            });
        }
        let value = value.unwrap_or_default();
        let secondary = secondary
            .and_then(Result::ok)
            .filter(|value| !value.is_empty());
        let (label, accelerators) = strip_accelerators(&label);
        let safe_fallback = SafeImportText::new(&value);
        let (label, mut notes) =
            sanitize_label(&label, fallback_label(safe_fallback.as_str()), &[]);
        for menu in &self.stack {
            merge_notes(&mut notes, &menu.notes);
        }
        let letters = accelerators
            .iter()
            .filter(|character| !matches!(character, '1'..='9'))
            .count();
        if letters != 0 {
            notes.push(note(
                NoteKind::AcceleratorRemoved,
                Some(letters.to_string()),
            ));
        }
        if sort_ignored {
            notes.push(note(NoteKind::SortIgnored, None));
        }
        let mut entry = ParsedFavoriteEntry {
            id,
            label,
            menus: self.menus.clone(),
            primary: None,
            secondary: None,
            alias: None,
            quick_key: None,
            accelerators,
            notes,
            status: None,
            reason: None,
        };
        let command_target = if tc_command {
            value
                .get(..3)
                .filter(|prefix| prefix.eq_ignore_ascii_case("cd "))
                .map(|_| value[3..].trim_start())
        } else if value
            .get(..3)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("cm_"))
        {
            None
        } else {
            Some(value.as_str())
        };
        if bad_encoding {
            entry.status = Some(FavoritesImportStatus::Unsupported);
            entry.reason = Some(FavoritesImportUnsupportedReason::Encoding);
        } else if let Some(target) = command_target {
            let target = unquote(target);
            let primary = SafeImportText::new(target);
            let secondary = secondary.as_deref().map(unquote).map(SafeImportText::new);
            if primary.had_credentials()
                || secondary
                    .as_ref()
                    .is_some_and(SafeImportText::had_credentials)
            {
                entry.status = Some(FavoritesImportStatus::Unsupported);
                entry.reason = Some(FavoritesImportUnsupportedReason::Credentials);
            } else {
                let reason = unsupported_form(primary.as_str()).or_else(|| {
                    secondary
                        .as_ref()
                        .and_then(|text| unsupported_form(text.as_str()))
                });
                if let Some(reason) = reason {
                    entry.status = Some(FavoritesImportStatus::Unsupported);
                    entry.reason = Some(reason);
                } else {
                    entry.primary = Some(ImportTarget::Text(primary));
                    entry.secondary = secondary.map(ImportTarget::Text);
                }
            }
        } else {
            entry.status = Some(FavoritesImportStatus::SkippedCommand);
            let token = value.split_whitespace().next().unwrap_or("");
            let token = SafeImportText::new(token)
                .as_str()
                .chars()
                .take(80)
                .collect();
            entry
                .notes
                .push(note(NoteKind::SkippedCommand, Some(token)));
        }
        if entry.reason == Some(FavoritesImportUnsupportedReason::Credentials)
            || safe_fallback.had_credentials()
            || secondary
                .as_deref()
                .is_some_and(|text| SafeImportText::new(text).had_credentials())
        {
            entry.label = "Imported folder".into();
            entry.menus = Arc::from([]);
            // Rejected rows still participate in whole-source digit collisions.
            entry.accelerators.retain(|key| matches!(key, '1'..='9'));
            entry.primary = None;
            entry.secondary = None;
            entry.status = Some(FavoritesImportStatus::Unsupported);
            entry.reason = Some(FavoritesImportUnsupportedReason::Credentials);
            for note in &mut entry.notes {
                if note.kind == NoteKind::SkippedCommand {
                    note.detail = None;
                }
            }
        }
        self.parsed.entries.push(entry);
        Ok(())
    }

    pub fn finish(mut self) -> ParsedFavoritesSource {
        if !self.stack.is_empty() {
            self.parsed.reports.push(note(
                NoteKind::UnclosedSubmenu,
                Some(self.stack.len().to_string()),
            ));
        }
        self.parsed
    }
}

fn fallback_label(value: &str) -> &str {
    value
        .rsplit(['/', '\\'])
        .find(|part| !part.trim().is_empty())
        .unwrap_or("Imported folder")
}

fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value)
}

fn merge_notes(into: &mut Vec<FavoritesImportNote>, notes: &[FavoritesImportNote]) {
    for incoming in notes {
        if let Some(old) = into.iter_mut().find(|old| old.kind == incoming.kind) {
            if let (Some(a), Some(b)) = (
                old.detail.as_deref().and_then(|v| v.parse::<u64>().ok()),
                incoming
                    .detail
                    .as_deref()
                    .and_then(|v| v.parse::<u64>().ok()),
            ) {
                old.detail = Some(a.saturating_add(b).to_string());
            }
        } else {
            into.push(incoming.clone());
        }
    }
}

fn strip_accelerators(value: &str) -> (String, Vec<char>) {
    let mut label = String::new();
    let mut accelerators = Vec::new();
    let mut chars = value.chars();
    while let Some(character) = chars.next() {
        if character == '&' {
            match chars.next() {
                Some('&') => label.push('&'),
                Some(next) => {
                    accelerators.push(next);
                    label.push(next);
                }
                None => label.push('&'),
            }
        } else {
            label.push(character);
        }
    }
    (label, accelerators)
}

fn unsupported_form(value: &str) -> Option<FavoritesImportUnsupportedReason> {
    use FavoritesImportUnsupportedReason as R;
    if value.starts_with("::{") {
        return Some(R::ShellNamespace);
    }
    if value.starts_with("\\\\\\") {
        return Some(R::FilesystemPlugin);
    }
    if let Some(scheme) = value.split_once("://").map(|(scheme, _)| scheme) {
        return if scheme.eq_ignore_ascii_case("sftp") || scheme.eq_ignore_ascii_case("smb") {
            None
        } else {
            Some(R::UnsupportedScheme)
        };
    }
    let bytes = value.as_bytes();
    if bytes.get(1) == Some(&b':') && bytes[0].is_ascii_alphabetic() {
        return if matches!(bytes.get(2), Some(b'/' | b'\\')) {
            None
        } else {
            Some(R::DriveRelative)
        };
    }
    if value.starts_with('/') || value.starts_with("\\\\") || value.starts_with('%') {
        None
    } else {
        Some(R::RelativePath)
    }
}
