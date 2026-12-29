//! Ordered file colour rules in version 1 of file-colors.toml.
//!
//! The schema is a required version and an ordered array of rule tables.
//! See file-colors.toml.example for each field and its units. Readers keep
//! the last loaded snapshot in memory; writers lock, check the revision,
//! then publish an entire validated document atomically.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quickthorn_api::{
    FileColor, FileColorLimits, FileColorLoadState, FileColorRulesResult, FileColorValidationIssue,
    Row,
};
pub use quickthorn_api::{FileColorKind, FileColorRule, FileColorSlot};
use quickthorn_vfs::EntryAttributes;
use serde::{de::DeserializeOwned, Serialize};
use thiserror::Error;
use toml::{Table, Value};

use crate::listing::extension_of;
use crate::name_filter::glob_match;
use crate::store_lock::{acquire_store_lock, StoreLockError};

pub const STORE_FILE_NAME: &str = "file-colors.toml";
pub const MAX_FILE_BYTES: usize = 64 * 1024;
pub const MAX_RULES: usize = 128;
pub const MAX_NAME_PATTERNS: usize = 256;
pub const MAX_PATTERN_CHARS: usize = 255;
pub(crate) const MAX_PREVIEW_ROWS: u32 = 200;

const VERSION: i64 = 1;
const MISSING_REVISION: &str = "missing";
const UNREADABLE_REVISION: &str = "unreadable";
const OVERSIZED_UNCHECKED_REVISION: &str = "oversized-unchecked";
const ID_FIX: &str = "Use 1 to 40 lowercase ASCII letters, digits or hyphens.";
const NAME_FIX: &str = "Use a nonempty plain-text name.";
const COLOR_FIX: &str = "Choose red, orange, yellow, green, teal, blue, purple, pink, or muted.";
const KIND_FIX: &str = "Choose file, dir or symlink.";
const BOOL_FIX: &str = "Use true or false.";
const SIZE_FIX: &str = "Use a whole number with B, KB, MB, GB, TB, KiB, MiB, GiB or TiB.";
const AGE_FIX: &str = "Use a whole number with m, h, d or w, from 1 minute to 3650 days.";
const VERSION_FIX: &str =
    "Use version = 1 or open the file in a Quickthorn version that supports it.";
const FILE_LIMIT_FIX: &str = "Reduce the file to 64 KiB or less.";

#[derive(Serialize)]
struct Document<'a> {
    version: i64,
    #[serde(rename = "rule", skip_serializing_if = "<[FileColorRule]>::is_empty")]
    rules: &'a [FileColorRule],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileColorLoadStatus {
    Missing,
    Loaded,
    LoadFailed { path: PathBuf, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileColorIssue {
    pub path: PathBuf,
    /// One-based index into the ordered rule list.
    pub rule_index: Option<usize>,
    pub rule_id: Option<String>,
    pub field: String,
    pub message: String,
    pub fix: String,
}

impl std::fmt::Display for FileColorIssue {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "File colours `{}`", self.path.display())?;
        if let Some(index) = self.rule_index {
            write!(out, ", rule {index}")?;
            if let Some(id) = &self.rule_id {
                write!(out, " ({id})")?;
            }
        }
        write!(out, ", {}: {}. {}", self.field, self.message, self.fix)
    }
}

impl std::error::Error for FileColorIssue {}

impl From<&FileColorIssue> for FileColorValidationIssue {
    fn from(issue: &FileColorIssue) -> Self {
        Self {
            path: issue.path.to_string_lossy().into_owned(),
            rule_index: issue.rule_index,
            rule_id: issue.rule_id.clone(),
            field: issue.field.clone(),
            message: crate::error::sanitize_display_text(&issue.message),
            fix: issue.fix.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FileColorError {
    #[error(transparent)]
    Invalid(Box<FileColorIssue>),
    #[error("File colours `{}` changed. Reload the rules and try again.", path.display())]
    Conflict {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    #[error(
        "File colours `{}` could not be loaded. Choose Replace with my edits to overwrite it.",
        path.display()
    )]
    ReplaceRequired { path: PathBuf },
    #[error("File colours `{}`: {message}", path.display())]
    Io { path: PathBuf, message: String },
}

#[derive(Debug)]
pub struct FileColorSnapshot {
    rules: Vec<FileColorRule>,
    revision: String,
    status: FileColorLoadStatus,
    compiled: Vec<CompiledRule>,
    #[cfg(test)]
    evaluations: std::sync::atomic::AtomicUsize,
}

impl Default for FileColorSnapshot {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            revision: MISSING_REVISION.into(),
            status: FileColorLoadStatus::Missing,
            compiled: Vec::new(),
            #[cfg(test)]
            evaluations: Default::default(),
        }
    }
}

impl FileColorSnapshot {
    pub fn rules(&self) -> &[FileColorRule] {
        &self.rules
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn status(&self) -> &FileColorLoadStatus {
        &self.status
    }

    /// The clock is sampled only when a window has rules to evaluate.
    pub(crate) fn for_window(&self, now: impl FnOnce() -> i64) -> Option<FileColorEvaluator<'_>> {
        (!self.compiled.is_empty()).then(|| FileColorEvaluator {
            rules: self,
            now: now(),
            recheck_at: None,
            name_chars: Vec::new(),
            folded_extension: String::new(),
        })
    }

    #[cfg(test)]
    pub(crate) fn evaluation_count(&self) -> usize {
        self.evaluations.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl From<&FileColorSnapshot> for FileColorRulesResult {
    fn from(snapshot: &FileColorSnapshot) -> Self {
        let status = match snapshot.status() {
            FileColorLoadStatus::Missing => FileColorLoadState::Missing,
            FileColorLoadStatus::Loaded => FileColorLoadState::Loaded,
            FileColorLoadStatus::LoadFailed { path, message } => FileColorLoadState::LoadFailed {
                path: path.to_string_lossy().into_owned(),
                message: crate::error::sanitize_display_text(message),
            },
        };
        Self {
            rules: snapshot.rules().to_vec(),
            revision: snapshot.revision().to_owned(),
            status,
            limits: FileColorLimits {
                max_file_bytes: MAX_FILE_BYTES,
                max_rules: MAX_RULES,
                max_name_patterns: MAX_NAME_PATTERNS,
                max_pattern_chars: MAX_PATTERN_CHARS,
                max_preview_rows: MAX_PREVIEW_ROWS,
            },
        }
    }
}

#[derive(Debug)]
struct CompiledRule {
    rule_index: usize,
    names: Vec<Vec<char>>,
    extensions: HashSet<String>,
    min_size: Option<u64>,
    max_size: Option<u64>,
    older_than: Option<i64>,
    newer_than: Option<i64>,
}

/// One bounded window's evaluation and earliest pending age boundary.
pub(crate) struct FileColorEvaluator<'a> {
    rules: &'a FileColorSnapshot,
    now: i64,
    recheck_at: Option<i128>,
    name_chars: Vec<char>,
    folded_extension: String,
}

impl FileColorEvaluator<'_> {
    pub(crate) fn color_for(
        &mut self,
        row: &Row,
        basename: &str,
        attributes: EntryAttributes,
    ) -> Option<FileColor> {
        if row.is_parent {
            return None;
        }
        #[cfg(test)]
        self.rules
            .evaluations
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        let kind = if row.is_symlink {
            FileColorKind::Symlink
        } else if row.is_dir {
            FileColorKind::Dir
        } else {
            FileColorKind::File
        };
        let age = row
            .mtime
            .map(|mtime| (i128::from(self.now) - i128::from(mtime)).max(0));
        let rules = self.rules;
        let mut prepared_name = false;
        for compiled in &rules.compiled {
            let rule = &rules.rules[compiled.rule_index];
            if rule.kind.is_some_and(|required| kind != required)
                || rule
                    .hidden
                    .is_some_and(|required| row.is_hidden != required)
                || rule
                    .readonly
                    .is_some_and(|required| attributes.readonly != Some(required))
                || rule
                    .system
                    .is_some_and(|required| attributes.system != Some(required))
                || rule
                    .executable
                    .is_some_and(|required| attributes.executable != Some(required))
            {
                continue;
            }

            if (compiled.min_size.is_some() || compiled.max_size.is_some())
                && (kind != FileColorKind::File
                    || compiled.min_size.is_some_and(|min| row.size < min)
                    || compiled.max_size.is_some_and(|max| row.size >= max))
            {
                continue;
            }

            if !compiled.names.is_empty() || !compiled.extensions.is_empty() {
                if !prepared_name {
                    self.prepare_name(basename);
                    prepared_name = true;
                }
                let extension_matches = compiled.extensions.contains(&self.folded_extension);
                if !extension_matches
                    && !compiled
                        .names
                        .iter()
                        .any(|pattern| glob_match(pattern, &self.name_chars))
                {
                    continue;
                }
            }

            if compiled.older_than.is_some() || compiled.newer_than.is_some() {
                let (Some(age), Some(mtime)) = (age, row.mtime) else {
                    continue;
                };
                if let Some(min) = compiled.older_than.filter(|min| age < i128::from(*min)) {
                    self.record_boundary(mtime, min);
                    continue;
                }
                if let Some(max) = compiled.newer_than {
                    if age >= i128::from(max) {
                        continue;
                    }
                    self.record_boundary(mtime, max);
                }
            }

            return Some(FileColor {
                slot: rule.color,
                rule_id: rule.id.clone(),
            });
        }
        None
    }

    fn prepare_name(&mut self, basename: &str) {
        self.name_chars.clear();
        if basename.is_ascii() {
            self.name_chars.extend(
                basename
                    .bytes()
                    .map(|byte| char::from(byte.to_ascii_lowercase())),
            );
        } else {
            self.name_chars.extend(basename.to_lowercase().chars());
        }

        // Lowercase the suffix independently. Unicode casing can depend on
        // letters before the dot when it runs over the full name.
        let extension = std::str::from_utf8(extension_of(basename.as_bytes())).unwrap_or_default();
        self.folded_extension.clear();
        if extension.is_ascii() {
            self.folded_extension.push_str(extension);
            self.folded_extension.make_ascii_lowercase();
        } else {
            self.folded_extension.push_str(&extension.to_lowercase());
        }
    }

    fn record_boundary(&mut self, mtime: i64, age_limit: i64) {
        let boundary = i128::from(mtime) + i128::from(age_limit);
        self.recheck_at = Some(self.recheck_at.map_or(boundary, |old| old.min(boundary)));
    }

    pub(crate) fn recheck_at(&self) -> Option<i64> {
        let boundary = self.recheck_at?;
        let rounded = (boundary + 59).div_euclid(60) * 60;
        i64::try_from(rounded).ok()
    }
}

pub fn default_path() -> Result<PathBuf, FileColorError> {
    quickthorn_platform::paths::data_dir()
        .map(|dir| dir.join(STORE_FILE_NAME))
        .map_err(|error| FileColorError::Io {
            path: "<platform data directory>".into(),
            message: error.to_string(),
        })
}

#[derive(Debug, Clone)]
pub struct FileColorStore {
    path: PathBuf,
}

enum OversizedRevision {
    Skip,
    Read,
}

impl FileColorStore {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn beside_settings(path: &Path) -> Self {
        Self::at(path.with_file_name(STORE_FILE_NAME))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Parse a text colour choice with the same diagnostics as the rules file.
    /// `index` is the one-based position in the proposed rule list.
    pub fn parse_color(
        &self,
        index: usize,
        id: &str,
        value: &str,
    ) -> Result<FileColorSlot, FileColorError> {
        self.decode_field((index, Some(id)), "color", value.into(), COLOR_FIX)
    }

    /// Parse a text entry kind for the given one-based rule position.
    pub fn parse_kind(
        &self,
        index: usize,
        id: &str,
        value: &str,
    ) -> Result<FileColorKind, FileColorError> {
        self.decode_field((index, Some(id)), "kind", value.into(), KIND_FIX)
    }

    /// Parse a text attribute choice for the given one-based rule position.
    pub fn parse_attribute(
        &self,
        index: usize,
        id: &str,
        field: &str,
        value: &str,
    ) -> Result<bool, FileColorError> {
        let value = match value.parse::<bool>() {
            Ok(value) => Value::Boolean(value),
            Err(_) => Value::String(value.to_owned()),
        };
        self.decode_field((index, Some(id)), field, value, BOOL_FIX)
    }

    /// Strict loading for check commands. A missing file is an empty store.
    pub fn read(&self) -> Result<FileColorSnapshot, FileColorError> {
        self.read_snapshot(OversizedRevision::Skip)
            .map_err(|(_, error)| error)
    }

    /// Load the browsing snapshot with bounded I/O. Use [`Self::load_for_edit`]
    /// to obtain a revision for replacing an oversized store.
    pub fn load(&self) -> FileColorSnapshot {
        self.load_snapshot(OversizedRevision::Skip)
    }

    /// Load the editor snapshot, including a complete revision of an oversized file.
    pub fn load_for_edit(&self) -> FileColorSnapshot {
        self.load_snapshot(OversizedRevision::Read)
    }

    fn load_snapshot(&self, oversized_revision: OversizedRevision) -> FileColorSnapshot {
        self.read_snapshot(oversized_revision)
            .unwrap_or_else(|(revision, error)| FileColorSnapshot {
                revision,
                status: FileColorLoadStatus::LoadFailed {
                    path: self.path.clone(),
                    message: error.to_string(),
                },
                ..FileColorSnapshot::default()
            })
    }

    /// Validate a draft using the same rules and serialized size limit as a save.
    pub fn validate(&self, rules: &[FileColorRule]) -> Result<(), FileColorError> {
        self.prepare(rules).map(|_| ())
    }

    pub(crate) fn draft(
        &self,
        rules: &[FileColorRule],
    ) -> Result<FileColorSnapshot, FileColorError> {
        self.prepare(rules).map(|(draft, _)| draft)
    }

    pub fn save(
        &self,
        expected_revision: &str,
        rules: &[FileColorRule],
        dry_run: bool,
        replace_unloadable: bool,
    ) -> Result<FileColorSnapshot, FileColorError> {
        self.apply(expected_revision, rules, dry_run, replace_unloadable)
            .map(|(draft, _)| draft)
    }

    pub(crate) fn apply(
        &self,
        expected_revision: &str,
        rules: &[FileColorRule],
        dry_run: bool,
        replace_unloadable: bool,
    ) -> Result<(FileColorSnapshot, Option<FileColorSnapshot>), FileColorError> {
        let (draft, body) = self.prepare(rules)?;
        if dry_run {
            let current = self.check_write(expected_revision, replace_unloadable)?;
            return Ok((draft, Some(current)));
        }

        if let Some(parent) = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(|error| self.io(error))?;
        }
        let mut lock_name = self.path.as_os_str().to_os_string();
        lock_name.push(".lock");
        let _lock = acquire_store_lock(
            Path::new(&lock_name),
            Duration::from_millis(500),
            Instant::now,
            std::thread::sleep,
        )
        .map_err(|error| match error {
            StoreLockError::Busy => {
                self.io("Another Quickthorn process is updating these rules. Try again.")
            }
            StoreLockError::Io { path, message } => FileColorError::Io {
                path: path.into(),
                message,
            },
        })?;
        self.check_write(expected_revision, replace_unloadable)?;
        crate::atomic_file::write(&self.path, body.as_bytes()).map_err(|error| self.io(error))?;
        Ok((draft, None))
    }

    fn check_write(
        &self,
        expected_revision: &str,
        replace_unloadable: bool,
    ) -> Result<FileColorSnapshot, FileColorError> {
        let current = self.load_for_edit();
        if current.revision != expected_revision {
            return Err(FileColorError::Conflict {
                path: self.path.clone(),
                expected: expected_revision.to_owned(),
                actual: current.revision,
            });
        }
        if let FileColorLoadStatus::LoadFailed { message, .. } = &current.status {
            if !replace_unloadable {
                return Err(FileColorError::ReplaceRequired {
                    path: self.path.clone(),
                });
            }
            if current.revision == UNREADABLE_REVISION {
                return Err(self.io(message));
            }
        }
        Ok(current)
    }

    fn prepare(
        &self,
        rules: &[FileColorRule],
    ) -> Result<(FileColorSnapshot, String), FileColorError> {
        let compiled = self.compile(rules)?;
        let body = toml::to_string_pretty(&Document {
            version: VERSION,
            rules,
        })
        .map_err(|error| self.io(error))?;
        if body.len() > MAX_FILE_BYTES {
            return Err(self.file_limit());
        }
        let snapshot = FileColorSnapshot {
            rules: rules.to_vec(),
            revision: revision(body.as_bytes()),
            status: FileColorLoadStatus::Loaded,
            compiled,
            #[cfg(test)]
            evaluations: Default::default(),
        };
        Ok((snapshot, body))
    }

    fn read_snapshot(
        &self,
        oversized_revision: OversizedRevision,
    ) -> Result<FileColorSnapshot, (String, FileColorError)> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(FileColorSnapshot::default());
            }
            Err(error) => return Err((UNREADABLE_REVISION.into(), self.io(error))),
        };
        #[cfg(test)]
        let file = crate::file_colors_store_tests::CountedRead(file);
        let mut file = file;
        let mut bytes = Vec::new();
        (&mut file)
            .take((MAX_FILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| (UNREADABLE_REVISION.into(), self.io(error)))?;
        if bytes.len() > MAX_FILE_BYTES {
            if matches!(oversized_revision, OversizedRevision::Skip) {
                return Err((OVERSIZED_UNCHECKED_REVISION.into(), self.file_limit()));
            }
            // Explicit replacement must be fenced against edits anywhere in the file.
            let mut hash = blake3::Hasher::new();
            hash.update(&bytes);
            hash.update_reader(file)
                .map_err(|error| (UNREADABLE_REVISION.into(), self.io(error)))?;
            return Err((hash.finalize().to_hex().to_string(), self.file_limit()));
        }
        let revision = revision(&bytes);
        let parsed = (|| {
            let source = std::str::from_utf8(&bytes)
                .map_err(|error| self.issue(None, "file", error, "Save the TOML file as UTF-8."))?;
            let rules = self.parse(source)?;
            let compiled = self.compile(&rules)?;
            Ok((rules, compiled))
        })();
        match parsed {
            Ok((rules, compiled)) => Ok(FileColorSnapshot {
                rules,
                revision,
                status: FileColorLoadStatus::Loaded,
                compiled,
                #[cfg(test)]
                evaluations: Default::default(),
            }),
            Err(error) => Err((revision, error)),
        }
    }

    fn parse(&self, source: &str) -> Result<Vec<FileColorRule>, FileColorError> {
        let mut doc: Table = toml::from_str(source).map_err(|error| {
            self.issue(
                None,
                "file",
                error,
                "Fix the TOML syntax at the indicated line.",
            )
        })?;
        if doc.remove("version").and_then(|v| v.as_integer()) != Some(VERSION) {
            return Err(self.issue(
                None,
                "version",
                "Missing or unsupported version",
                VERSION_FIX,
            ));
        }
        let rules = match doc.remove("rule") {
            Some(Value::Array(rules)) => rules,
            Some(_) => {
                return Err(self.issue(
                    None,
                    "rule",
                    "Expected an array of rules",
                    "Use [[rule]] tables.",
                ))
            }
            None => Vec::new(),
        };
        if let Some(field) = doc.keys().next() {
            return Err(self.issue(None, field, "Unknown field", "Remove this field."));
        }
        self.check_rule_count(rules.len())?;
        rules
            .into_iter()
            .enumerate()
            .map(|(index, value)| {
                let Value::Table(table) = value else {
                    return Err(self.issue(
                        Some((index + 1, None)),
                        "rule",
                        "Expected a rule table",
                        "Use [[rule]] tables.",
                    ));
                };
                let id = table.get("id").and_then(Value::as_str).map(str::to_owned);
                let mut fields = RuleFields {
                    store: self,
                    table,
                    index: index + 1,
                    id,
                };
                fields.parse()
            })
            .collect()
    }

    fn compile(&self, rules: &[FileColorRule]) -> Result<Vec<CompiledRule>, FileColorError> {
        self.check_rule_count(rules.len())?;
        let mut ids = HashSet::new();
        let mut pattern_count = 0;
        let mut compiled = Vec::with_capacity(rules.len());
        for (index, rule) in rules.iter().enumerate() {
            let error = |field, message, fix| {
                self.issue(Some((index + 1, Some(&rule.id))), field, message, fix)
            };
            if rule.id.is_empty()
                || rule.id.len() > 40
                || !rule
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                return Err(error("id", "Invalid rule id", ID_FIX));
            }
            if !ids.insert(&rule.id) {
                return Err(error("id", "Duplicate id", "Choose a unique id."));
            }
            if rule.name.trim().is_empty() || rule.name.chars().any(char::is_control) {
                return Err(error("name", "Invalid rule name", NAME_FIX));
            }
            pattern_count += rule.names.len();
            if pattern_count > MAX_NAME_PATTERNS {
                return Err(error(
                    "names",
                    "Too many name patterns",
                    "Keep at most 256 patterns across all rules.",
                ));
            }
            if rule.names.iter().any(|name| {
                name.is_empty() || name.chars().count() > MAX_PATTERN_CHARS || name.contains('\0')
            }) {
                return Err(error(
                    "names",
                    "Invalid name pattern",
                    "Use nonempty patterns of up to 255 characters, without NUL.",
                ));
            }
            if rule
                .extensions
                .iter()
                .any(|ext| ext.is_empty() || ext.contains(['.', '/', '\\', '\0']))
            {
                return Err(error(
                    "extensions",
                    "Invalid extension",
                    "Use a suffix such as zip, without a dot or path separator.",
                ));
            }
            let parse_size_bound = |value: &Option<String>, field| {
                value
                    .as_deref()
                    .map(|value| {
                        parse_size(value)
                            .ok_or_else(|| error(field, "Invalid size or size too large", SIZE_FIX))
                    })
                    .transpose()
            };
            let min_size = parse_size_bound(&rule.min_size, "min_size")?;
            let max_size = parse_size_bound(&rule.max_size, "max_size")?;
            if min_size.zip(max_size).is_some_and(|(min, max)| min >= max) || max_size == Some(0) {
                return Err(error(
                    "min_size/max_size",
                    "No size can meet both bounds",
                    "Make min_size smaller than max_size (with a positive max_size).",
                ));
            }
            let parse_age_bound = |value: &Option<String>, field| {
                value
                    .as_deref()
                    .map(|value| {
                        parse_age(value).ok_or_else(|| {
                            error(field, "Invalid age or age outside the limits", AGE_FIX)
                        })
                    })
                    .transpose()
            };
            let older_than = parse_age_bound(&rule.older_than, "older_than")?;
            let newer_than = parse_age_bound(&rule.newer_than, "newer_than")?;
            if older_than
                .zip(newer_than)
                .is_some_and(|(min, max)| min >= max)
            {
                return Err(error(
                    "older_than/newer_than",
                    "No age can meet both bounds",
                    "Make older_than smaller than newer_than.",
                ));
            }
            let has_condition = !rule.names.is_empty()
                || !rule.extensions.is_empty()
                || rule.kind.is_some()
                || rule.hidden.is_some()
                || rule.readonly.is_some()
                || rule.system.is_some()
                || rule.executable.is_some()
                || min_size.is_some()
                || max_size.is_some()
                || older_than.is_some()
                || newer_than.is_some();
            if !has_condition && index + 1 < rules.len() {
                return Err(error(
                    "conditions",
                    "A rule without conditions matches every entry",
                    "Add a condition or move this rule to the last position.",
                ));
            }
            if rule.enabled {
                compiled.push(CompiledRule {
                    rule_index: index,
                    names: rule
                        .names
                        .iter()
                        .map(|name| name.to_lowercase().chars().collect())
                        .collect(),
                    extensions: rule
                        .extensions
                        .iter()
                        .map(|ext| ext.to_lowercase())
                        .collect(),
                    min_size,
                    max_size,
                    older_than,
                    newer_than,
                });
            }
        }
        Ok(compiled)
    }

    fn check_rule_count(&self, count: usize) -> Result<(), FileColorError> {
        if count > MAX_RULES {
            return Err(self.issue(
                None,
                "rule",
                "Too many rules",
                format!("Keep at most {MAX_RULES} rules."),
            ));
        }
        Ok(())
    }

    fn file_limit(&self) -> FileColorError {
        self.issue(None, "file", "File exceeds the size limit", FILE_LIMIT_FIX)
    }

    fn decode_field<T: DeserializeOwned>(
        &self,
        rule: (usize, Option<&str>),
        field: &str,
        value: Value,
        fix: &str,
    ) -> Result<T, FileColorError> {
        value
            .try_into()
            .map_err(|error: toml::de::Error| self.issue(Some(rule), field, error.message(), fix))
    }

    fn issue(
        &self,
        rule: Option<(usize, Option<&str>)>,
        field: &str,
        message: impl ToString,
        fix: impl Into<String>,
    ) -> FileColorError {
        FileColorError::Invalid(Box::new(FileColorIssue {
            path: self.path.clone(),
            rule_index: rule.map(|(index, _)| index),
            rule_id: rule.and_then(|(_, id)| id).map(str::to_owned),
            field: field.to_owned(),
            message: message.to_string(),
            fix: fix.into(),
        }))
    }

    fn io(&self, error: impl ToString) -> FileColorError {
        FileColorError::Io {
            path: self.path.clone(),
            message: error.to_string(),
        }
    }
}

struct RuleFields<'a> {
    store: &'a FileColorStore,
    table: Table,
    index: usize,
    id: Option<String>,
}

impl RuleFields<'_> {
    fn parse(&mut self) -> Result<FileColorRule, FileColorError> {
        let rule = FileColorRule {
            id: self.required("id", ID_FIX)?,
            name: self.required("name", NAME_FIX)?,
            color: self.required("color", COLOR_FIX)?,
            enabled: self.optional("enabled", BOOL_FIX)?.unwrap_or(true),
            names: self
                .optional("names", "Use an array of whole-name patterns.")?
                .unwrap_or_default(),
            extensions: self
                .optional("extensions", "Use an array of suffixes without a dot.")?
                .unwrap_or_default(),
            kind: self.optional("kind", KIND_FIX)?,
            hidden: self.optional("hidden", BOOL_FIX)?,
            readonly: self.optional("readonly", BOOL_FIX)?,
            system: self.optional("system", BOOL_FIX)?,
            executable: self.optional("executable", BOOL_FIX)?,
            min_size: self.optional("min_size", SIZE_FIX)?,
            max_size: self.optional("max_size", SIZE_FIX)?,
            newer_than: self.optional("newer_than", AGE_FIX)?,
            older_than: self.optional("older_than", AGE_FIX)?,
        };
        if let Some(field) = self.table.keys().next() {
            return Err(self.error(field, "Unknown field", "Remove this field."));
        }
        Ok(rule)
    }

    fn required<T: DeserializeOwned>(
        &mut self,
        field: &str,
        fix: &str,
    ) -> Result<T, FileColorError> {
        self.optional(field, fix)?
            .ok_or_else(|| self.error(field, "Missing field", fix))
    }

    fn optional<T: DeserializeOwned>(
        &mut self,
        field: &str,
        fix: &str,
    ) -> Result<Option<T>, FileColorError> {
        self.table
            .remove(field)
            .map(|value| {
                self.store
                    .decode_field((self.index, self.id.as_deref()), field, value, fix)
            })
            .transpose()
    }

    fn error(&self, field: &str, message: &str, fix: &str) -> FileColorError {
        self.store
            .issue(Some((self.index, self.id.as_deref())), field, message, fix)
    }
}

fn revision(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn quantity(value: &str) -> Option<(u64, &str)> {
    let value = value.trim();
    let unit_start = value.find(|c: char| !c.is_ascii_digit())?;
    Some((
        value.get(..unit_start)?.parse().ok()?,
        value.get(unit_start..)?.trim(),
    ))
}

fn parse_size(value: &str) -> Option<u64> {
    let (amount, unit) = quantity(value)?;
    let factor = match unit {
        "B" => 1,
        "KB" => 1_000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        "TB" => 1_000_000_000_000,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        "TiB" => 1 << 40,
        _ => return None,
    };
    amount.checked_mul(factor)
}

fn parse_age(value: &str) -> Option<i64> {
    let (amount, unit) = quantity(value)?;
    let factor = match unit {
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        "w" => 7 * 24 * 60 * 60,
        _ => return None,
    };
    let seconds = i64::try_from(amount.checked_mul(factor)?).ok()?;
    (60..=3650 * 24 * 60 * 60)
        .contains(&seconds)
        .then_some(seconds)
}
