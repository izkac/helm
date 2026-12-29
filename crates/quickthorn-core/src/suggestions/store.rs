//! Synchronous v1 load and save.
//!
//! These functions do not take the process lock and do not debounce. Task 3.4
//! holds `folder-suggestions.toml.lock` and then calls them, so recovery can
//! sit inside that lock without this module learning about locking.

use std::path::{Path, PathBuf};

use crate::atomic_file;
use quickthorn_api::FavoriteTarget;
use serde::Deserialize;
use thiserror::Error;

use super::rank::format_visits;
use super::{
    admit_visit, prune_expired, round_visits, AdmitOutcome, SuggestionDay, SuggestionDocument,
    SuggestionFolder, SuggestionPath, UtcDaySource, VisitRecord, CORRUPT_FILE_NAME,
    MAX_ENCODED_PATH_BYTES, MAX_FILE_BYTES, RECORD_CAP, SCHEMA_VERSION,
};

/// Why a suggestions file cannot be used as v1 data.
///
/// A newer `version` is [`ReadStore::Newer`], not one of these reasons.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CorruptReason {
    #[error("suggestions file is {bytes} bytes, over the limit")]
    Oversize { bytes: u64 },
    #[error("suggestions file could not be read: {message}")]
    Unreadable { message: String },
    #[error("suggestions file is not valid TOML: {message}")]
    Toml { message: String },
    #[error("suggestions file has an unknown field: {message}")]
    UnknownField { message: String },
    #[error("suggestions file version {found} is not supported")]
    InvalidVersion { found: u32 },
    #[error("suggestions file has {count} folder records, over the limit")]
    TooManyRecords { count: usize },
    #[error("suggestions file repeats a folder path")]
    DuplicatePath,
    #[error("a visit value is not a finite number")]
    VisitsNotFinite,
    #[error("a visit value is outside the allowed range")]
    VisitsOutOfRange,
    #[error("last_visit {year:04}-{month:02}-{day:02} is not a calendar date")]
    InvalidDate { year: u16, month: u8, day: u8 },
    #[error("a folder path is not a local folder: {message}")]
    PathNotLocal { message: String },
    #[error("a folder path encodes to {bytes} bytes, over the limit")]
    PathTooLong { bytes: usize },
}

/// The in-memory document [`write_store`] publishes.
#[derive(Debug, Clone, PartialEq)]
pub struct StoreSnapshot {
    pub instance: String,
    pub epoch: u64,
    pub records: Vec<VisitRecord>,
}

/// What [`read_store`] found. A missing file does not create one.
#[derive(Debug, Clone, PartialEq)]
pub enum ReadStore {
    Missing,
    Ready(StoreSnapshot),
    Newer { version: u32 },
    Corrupt(CorruptReason),
}

/// A save failed before the target was replaced.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum StoreWriteError {
    #[error("folder suggestions are inactive for this process")]
    Inactive,
    #[error("could not write suggestions file {path}: {message}")]
    Io { path: String, message: String },
    #[error("could not encode suggestions file: {message}")]
    Encode { message: String },
}

/// Opaque id from the favorites record-id generator (`c` plus 16 hex digits).
pub fn new_instance_id() -> String {
    crate::connections::generate_record_id(&std::collections::HashSet::new())
}

/// JSON byte length of the favorites `Local` target. This is the encoded-path
/// limit, the same measurement the favorites store uses for a target.
pub fn encoded_path_len(path: &SuggestionPath) -> Option<usize> {
    let SuggestionPath::Local { segments } = path;
    let target = FavoriteTarget::Local {
        segments: segments.clone(),
    };
    serde_json::to_vec(&target).ok().map(|bytes| bytes.len())
}

/// Load `path`. Records below the score floor are omitted. The file is not
/// rewritten, and a temp sibling is not read.
pub fn read_store(path: &Path, today: i64) -> ReadStore {
    let bytes = match read_bounded(path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return ReadStore::Missing,
        Err(reason) => return ReadStore::Corrupt(reason),
    };
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            return ReadStore::Corrupt(CorruptReason::Toml {
                message: "suggestions file is not UTF-8".into(),
            })
        }
    };
    match classify(&text, today) {
        Ok(store) => store,
        Err(reason) => ReadStore::Corrupt(reason),
    }
}

/// Prune, then publish through a uniquely named temp sibling in the same
/// directory. Visit values are written with two decimals and dates as TOML
/// local dates.
pub fn write_store(
    path: &Path,
    snapshot: &mut StoreSnapshot,
    today: i64,
) -> Result<(), StoreWriteError> {
    prune_expired(&mut snapshot.records, today);
    for record in &mut snapshot.records {
        record.visits = round_visits(record.visits).ok_or_else(|| StoreWriteError::Encode {
            message: "visit value is not a finite number".into(),
        })?;
    }
    let document = to_document(snapshot)?;
    let encoded = toml::to_string_pretty(&document).map_err(|error| StoreWriteError::Encode {
        message: error.to_string(),
    })?;
    let visits: Vec<f64> = snapshot
        .records
        .iter()
        .map(|record| record.visits)
        .collect();
    let encoded = with_visit_decimals(&encoded, &visits)?;
    atomic_file::write(path, encoded.as_bytes()).map_err(|error| StoreWriteError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    })
}

/// `Ok(None)` is a missing file. Oversize is decided from the metadata length
/// before the bytes are read.
fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, CorruptReason> {
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(CorruptReason::Unreadable {
                message: error.to_string(),
            })
        }
        Ok(metadata) if metadata.len() > MAX_FILE_BYTES => {
            return Err(CorruptReason::Oversize {
                bytes: metadata.len(),
            })
        }
        Ok(_) => {}
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(CorruptReason::Unreadable {
                message: error.to_string(),
            })
        }
    };
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(CorruptReason::Oversize {
            bytes: bytes.len() as u64,
        });
    }
    Ok(Some(bytes))
}

#[derive(Deserialize)]
struct VersionProbe {
    version: u32,
}

fn classify(text: &str, today: i64) -> Result<ReadStore, CorruptReason> {
    let version = match toml::from_str::<VersionProbe>(text) {
        Ok(probe) => probe.version,
        // The probe parses every value, so an impossible date fails here.
        // A newer version is still newer: a parse failure must not turn it
        // into corruption.
        Err(error) => {
            return match declared_version(text) {
                Some(version) if version > SCHEMA_VERSION => Ok(ReadStore::Newer { version }),
                Some(version) if version != SCHEMA_VERSION => {
                    Err(CorruptReason::InvalidVersion { found: version })
                }
                _ => Err(invalid_calendar_date(text).unwrap_or_else(|| parse_reason(error))),
            }
        }
    };
    if version > SCHEMA_VERSION {
        return Ok(ReadStore::Newer { version });
    }
    if version != SCHEMA_VERSION {
        return Err(CorruptReason::InvalidVersion { found: version });
    }
    if let Some(reason) = invalid_calendar_date(text) {
        return Err(reason);
    }
    let document = toml::from_str::<SuggestionDocument>(text).map_err(parse_reason)?;
    if document.folder.len() > RECORD_CAP {
        return Err(CorruptReason::TooManyRecords {
            count: document.folder.len(),
        });
    }
    let mut records = Vec::with_capacity(document.folder.len());
    let mut seen = Vec::with_capacity(document.folder.len());
    for folder in &document.folder {
        records.push(validate_folder(folder, &seen)?);
        seen.push(folder.path.clone());
    }
    prune_expired(&mut records, today);
    Ok(ReadStore::Ready(StoreSnapshot {
        instance: document.instance,
        epoch: document.epoch,
        records,
    }))
}

fn validate_folder(
    folder: &SuggestionFolder,
    seen: &[SuggestionPath],
) -> Result<VisitRecord, CorruptReason> {
    if !folder.visits.is_finite() {
        return Err(CorruptReason::VisitsNotFinite);
    }
    if folder.visits <= 0.0 || folder.visits > f64::from(super::VISIT_SATURATION) {
        return Err(CorruptReason::VisitsOutOfRange);
    }
    let last_visit = folder
        .last_visit
        .to_utc_day()
        .ok_or(CorruptReason::InvalidDate {
            year: folder.last_visit.year,
            month: folder.last_visit.month,
            day: folder.last_visit.day,
        })?;
    let encoded = encoded_path_len(&folder.path).ok_or_else(|| CorruptReason::PathNotLocal {
        message: "path could not be encoded".into(),
    })?;
    if encoded > MAX_ENCODED_PATH_BYTES {
        return Err(CorruptReason::PathTooLong { bytes: encoded });
    }
    decode_local(&folder.path)?;
    if seen.iter().any(|path| path == &folder.path) {
        return Err(CorruptReason::DuplicatePath);
    }
    Ok(VisitRecord {
        path: folder.path.clone(),
        visits: folder.visits,
        last_visit,
    })
}

fn decode_local(path: &SuggestionPath) -> Result<(), CorruptReason> {
    let SuggestionPath::Local { segments } = path;
    let target = FavoriteTarget::Local {
        segments: segments.clone(),
    };
    crate::favorite_local_path(&target)
        .map(|_| ())
        .map_err(|error| CorruptReason::PathNotLocal {
            message: error.to_string(),
        })
}

fn declared_version(text: &str) -> Option<u32> {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("version") else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        if let Ok(version) = rest.trim().parse::<u32>() {
            return Some(version);
        }
    }
    None
}

/// TOML rejects impossible dates such as February 31 before [`SuggestionDay`]
/// sees them. A `last_visit` line that is a real `YYYY-MM-DD` shape but not a
/// calendar day is that date reason; anything else stays a parse error.
fn invalid_calendar_date(text: &str) -> Option<CorruptReason> {
    for line in text.lines() {
        let Some(token) = last_visit_token(line) else {
            continue;
        };
        let Some((year, month, day)) = parse_ymd(token) else {
            continue;
        };
        let date = SuggestionDay { year, month, day };
        if date.to_utc_day().is_none() {
            return Some(CorruptReason::InvalidDate { year, month, day });
        }
    }
    None
}

fn last_visit_token(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("last_visit")?.trim_start();
    let rest = rest.strip_prefix('=')?.trim();
    Some(rest.trim_matches('"'))
}

fn parse_ymd(token: &str) -> Option<(u16, u8, u8)> {
    let mut parts = token.split('-');
    let year = parts.next()?.parse().ok()?;
    let month = parts.next()?.parse().ok()?;
    let day = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((year, month, day))
}

fn parse_reason(error: toml::de::Error) -> CorruptReason {
    let message = error.to_string();
    if message.to_ascii_lowercase().contains("unknown field") {
        CorruptReason::UnknownField { message }
    } else {
        CorruptReason::Toml { message }
    }
}

fn to_document(snapshot: &StoreSnapshot) -> Result<SuggestionDocument, StoreWriteError> {
    let mut folder = Vec::with_capacity(snapshot.records.len());
    for record in &snapshot.records {
        let last_visit = SuggestionDay::from_utc_day(record.last_visit).ok_or_else(|| {
            StoreWriteError::Encode {
                message: format!("visit day {} is not a calendar date", record.last_visit),
            }
        })?;
        folder.push(SuggestionFolder {
            path: record.path.clone(),
            visits: record.visits,
            last_visit,
        });
    }
    Ok(SuggestionDocument {
        version: SCHEMA_VERSION,
        instance: snapshot.instance.clone(),
        epoch: snapshot.epoch,
        folder,
    })
}

fn with_visit_decimals(text: &str, visits: &[f64]) -> Result<String, StoreWriteError> {
    let mut index = 0;
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("visits = ") {
            let formatted = visits
                .get(index)
                .copied()
                .and_then(format_visits)
                .ok_or_else(|| StoreWriteError::Encode {
                    message: "could not write visit values to two decimals".into(),
                })?;
            let indent = line.len() - trimmed.len();
            out.push_str(&line[..indent]);
            out.push_str("visits = ");
            out.push_str(&formatted);
            out.push('\n');
            index += 1;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if index != visits.len() {
        return Err(StoreWriteError::Encode {
            message: "encoded document did not list every visit value".into(),
        });
    }
    Ok(out)
}

/// Why this process is showing, hiding, or refusing suggestions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreStatus {
    Ready,
    RecoveredFromCorruption {
        backup: PathBuf,
        reason: CorruptReason,
    },
    InactiveNewerVersion {
        version: u32,
    },
    InactiveBackupFailed {
        reason: CorruptReason,
    },
}

/// A store opened for this process. Corrupt files are recovered here.
///
/// [`open_store`] does not take the process lock. Task 3.4 holds
/// `folder-suggestions.toml.lock` around the call, so recovery runs under
/// that lock without this type knowing how the lock works.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenedStore {
    path: PathBuf,
    body: StoreBody,
}

#[derive(Debug, Clone, PartialEq)]
enum StoreBody {
    Active {
        instance: Option<String>,
        epoch: u64,
        records: Vec<VisitRecord>,
        status: StoreStatus,
    },
    Inactive {
        status: StoreStatus,
    },
}

/// Load `path` and, when the file is corrupt, move it to the single backup.
pub fn open_store(path: &Path, today: i64) -> OpenedStore {
    let path = path.to_path_buf();
    match read_store(&path, today) {
        ReadStore::Missing => OpenedStore::active(path, None, 0, Vec::new(), StoreStatus::Ready),
        ReadStore::Ready(snapshot) => OpenedStore::active(
            path,
            Some(snapshot.instance),
            snapshot.epoch,
            snapshot.records,
            StoreStatus::Ready,
        ),
        ReadStore::Newer { version } => {
            OpenedStore::inactive(path, StoreStatus::InactiveNewerVersion { version })
        }
        ReadStore::Corrupt(reason) => recover(path, reason),
    }
}

impl OpenedStore {
    pub fn status(&self) -> &StoreStatus {
        match &self.body {
            StoreBody::Active { status, .. } | StoreBody::Inactive { status } => status,
        }
    }

    pub fn records(&self) -> &[VisitRecord] {
        match &self.body {
            StoreBody::Active { records, .. } => records,
            StoreBody::Inactive { .. } => &[],
        }
    }

    pub fn instance(&self) -> Option<&str> {
        match &self.body {
            StoreBody::Active { instance, .. } => instance.as_deref(),
            StoreBody::Inactive { .. } => None,
        }
    }

    pub fn epoch(&self) -> u64 {
        match &self.body {
            StoreBody::Active { epoch, .. } => *epoch,
            StoreBody::Inactive { .. } => 0,
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self.body, StoreBody::Active { .. })
    }

    /// The wire diagnostic for a damaged or newer file. A ready store has none.
    pub fn wire_status(&self) -> Option<quickthorn_api::FolderSuggestionsStatus> {
        match self.status() {
            StoreStatus::Ready => None,
            StoreStatus::RecoveredFromCorruption { backup, .. } => Some(
                quickthorn_api::FolderSuggestionsStatus::RecoveredFromCorruption {
                    backup: backup.display().to_string(),
                },
            ),
            StoreStatus::InactiveNewerVersion { .. } => {
                Some(quickthorn_api::FolderSuggestionsStatus::InactiveNewerVersion {})
            }
            StoreStatus::InactiveBackupFailed { .. } => {
                Some(quickthorn_api::FolderSuggestionsStatus::InactiveBackupFailed {})
            }
        }
    }

    pub fn record_visit(
        &mut self,
        path: SuggestionPath,
        today: &dyn UtcDaySource,
    ) -> Result<AdmitOutcome, StoreWriteError> {
        let StoreBody::Active { records, .. } = &mut self.body else {
            return Err(StoreWriteError::Inactive);
        };
        admit_visit(records, path, today).ok_or_else(|| StoreWriteError::Encode {
            message: "visit value is not a finite number".into(),
        })
    }

    pub fn save(&mut self, today: &dyn UtcDaySource) -> Result<(), StoreWriteError> {
        if !self.is_active() {
            return Err(StoreWriteError::Inactive);
        }
        let mut snapshot = self.snapshot_for_save();
        write_store(&self.path, &mut snapshot, today.utc_day())?;
        self.keep_saved(&snapshot);
        Ok(())
    }

    fn snapshot_for_save(&mut self) -> StoreSnapshot {
        let StoreBody::Active {
            instance,
            epoch,
            records,
            ..
        } = &mut self.body
        else {
            return StoreSnapshot {
                instance: String::new(),
                epoch: 0,
                records: Vec::new(),
            };
        };
        let instance = instance.get_or_insert_with(new_instance_id).clone();
        StoreSnapshot {
            instance,
            epoch: *epoch,
            records: records.clone(),
        }
    }

    fn keep_saved(&mut self, snapshot: &StoreSnapshot) {
        if let StoreBody::Active { epoch, records, .. } = &mut self.body {
            *epoch = snapshot.epoch;
            *records = snapshot.records.clone();
        }
    }

    fn active(
        path: PathBuf,
        instance: Option<String>,
        epoch: u64,
        records: Vec<VisitRecord>,
        status: StoreStatus,
    ) -> Self {
        Self {
            path,
            body: StoreBody::Active {
                instance,
                epoch,
                records,
                status,
            },
        }
    }

    fn inactive(path: PathBuf, status: StoreStatus) -> Self {
        Self {
            path,
            body: StoreBody::Inactive { status },
        }
    }
}

fn recover(path: PathBuf, reason: CorruptReason) -> OpenedStore {
    let backup = backup_path(&path);
    match move_to_backup(&path, &backup) {
        Ok(()) => OpenedStore::active(
            path,
            Some(new_instance_id()),
            0,
            Vec::new(),
            StoreStatus::RecoveredFromCorruption { backup, reason },
        ),
        Err(_) => OpenedStore::inactive(path, StoreStatus::InactiveBackupFailed { reason }),
    }
}

fn backup_path(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(CORRUPT_FILE_NAME),
        _ => PathBuf::from(CORRUPT_FILE_NAME),
    }
}

/// Replace the one backup with `source`. A directory is left in place: this
/// store never deletes a directory, and renaming a file onto one fails.
fn move_to_backup(source: &Path, backup: &Path) -> Result<(), String> {
    if let Ok(metadata) = std::fs::metadata(backup) {
        if metadata.is_dir() {
            return Err("backup path is a directory".into());
        }
    }
    // `rename` replaces an existing file on Windows and Unix. Removing the
    // backup first would drop it if this rename then failed.
    std::fs::rename(source, backup).map_err(|error| error.to_string())
}
