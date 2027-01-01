//! V2/V3/V4 favorites transactions, v1 migration and exclusive rollback backups.
//!
//! Every write publishes the lowest version its content needs: v4 for dynamic
//! targets, v3 for pairs/presets, otherwise v2. Before raising the version,
//! preserve the prior document exclusively as `<file>.vN.bak`.
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteMutation, FavoriteMutationResult, FavoritePlace, FavoriteRecord, FavoriteTarget,
};
use quickthorn_vfs::VPath;
use serde::Deserialize;

use crate::favorites::{
    favorite_local_target, invalid, FavoriteError, FavoriteSnapshot, MAX_FAVORITES_FILE_BYTES,
};

mod import;
pub(crate) use import::selection_limits;

const LOCK_WAIT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone)]
pub struct FavoriteStore {
    path: PathBuf,
    #[cfg(test)]
    pub(crate) lock_waits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    pub(crate) lock_wait_gate: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

pub(crate) struct FavoriteTransactionFailure {
    pub error: FavoriteError,
    pub store_invalid: bool,
}

impl From<FavoriteError> for FavoriteTransactionFailure {
    fn from(error: FavoriteError) -> Self {
        Self {
            store_invalid: matches!(
                &error,
                FavoriteError::Syntax { .. }
                    | FavoriteError::UnsupportedVersion { .. }
                    | FavoriteError::Io { .. }
            ),
            error,
        }
    }
}

/// Cheap invalidation data observed from the same open file as its contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FavoriteFileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
}

impl FavoriteFileStamp {
    fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
        }
    }
}

impl FavoriteStore {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            #[cfg(test)]
            lock_waits: std::sync::Arc::default(),
            #[cfg(test)]
            lock_wait_gate: std::sync::Arc::default(),
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn backup_path(&self) -> PathBuf {
        sibling(&self.path, ".v1.bak")
    }
    pub fn open_default() -> Result<Self, FavoriteError> {
        Ok(Self::at(crate::hotlist_default_path()?))
    }

    /// Legacy Rust entry point: labels no longer overwrite another target.
    pub fn upsert(
        &self,
        name: impl Into<String>,
        path: VPath,
    ) -> Result<FavoriteSnapshot, FavoriteError> {
        self.mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(String::new(), name, favorite_local_target(&path)),
            },
        )
        .map(|(snapshot, _)| snapshot)
    }

    /// V2 reads need no writer lock. Legacy conversion re-reads under the lock;
    /// another migrating process's already-published IDs are then authoritative.
    pub fn load(&self) -> Result<FavoriteSnapshot, FavoriteError> {
        self.load_observed().map(|(snapshot, _)| snapshot)
    }

    /// State writers validate current metadata without migrating legacy data,
    /// acquiring the favorites lock, or publishing a favorites backup/revision.
    pub(crate) fn load_current_snapshot(&self) -> Result<FavoriteSnapshot, FavoriteError> {
        let Some(body) = self.read()? else {
            return Ok(FavoriteSnapshot::default());
        };
        if self.version(&body)? == 1 {
            return Err(invalid(
                "version",
                "Migrate favorites before recording machine-local observations",
            ));
        }
        self.parse_current(&body)
    }

    /// Import inspection never migrates, locks, creates IDs or publishes files.
    pub fn load_import_snapshot(
        &self,
    ) -> Result<FavoriteSnapshot, quickthorn_api::FavoritesInterchangeError> {
        use quickthorn_api::FavoritesInterchangeError as Error;
        let Some(body) = self.read().map_err(|error| match error {
            FavoriteError::Limit { field, max } if field == "file" => Error::LimitExceeded {
                bound: quickthorn_api::FavoritesImportBound::StoreBytes,
                limit: max,
            },
            _ => Error::StoreLoadFailed,
        })?
        else {
            return Ok(FavoriteSnapshot::default());
        };
        if self.version(&body).map_err(|_| Error::StoreLoadFailed)? < 2 {
            return Err(Error::StoreLoadFailed);
        }
        self.parse_current(&body)
            .map_err(|_| Error::StoreLoadFailed)
    }

    /// One-shot alias readers never migrate, acquire a writer lock or publish.
    /// Reuse the bounded read and current-document validation used by `load`.
    pub fn load_alias_index(&self) -> Result<crate::AliasIndex, quickthorn_api::AliasPathError> {
        use quickthorn_api::{AliasPathError, AliasUnavailableCause};
        let unavailable = |cause, diagnostic| AliasPathError::AliasUnavailable {
            text: String::new(),
            cause,
            diagnostic,
        };
        let failed = |error: FavoriteError| {
            unavailable(AliasUnavailableCause::LoadFailed, Some(error.to_string()))
        };
        let Some(body) = self.read().map_err(failed)? else {
            return Err(unavailable(AliasUnavailableCause::NoStore, None));
        };
        if self.version(&body).map_err(failed)? == 1 {
            return Err(unavailable(
                AliasUnavailableCause::MigrationRequired,
                Some("Open Quickthorn or run quickthorn-cli workspace to migrate the favorites store, then retry.".into()),
            ));
        }
        self.parse_current(&body)
            .map(|snapshot| crate::AliasIndex::new(&snapshot))
            .map_err(failed)
    }

    pub(crate) fn stamp(&self) -> Result<Option<FavoriteFileStamp>, FavoriteError> {
        match std::fs::metadata(&self.path) {
            Ok(metadata) => Ok(Some(FavoriteFileStamp::from_metadata(&metadata))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(self.io(&self.path, error)),
        }
    }

    pub(crate) fn load_observed(
        &self,
    ) -> Result<(FavoriteSnapshot, Option<FavoriteFileStamp>), FavoriteError> {
        let Some((body, stamp)) = self.read_observed()? else {
            return Ok((FavoriteSnapshot::default(), None));
        };
        if self.version(&body)? >= 2 {
            return Ok((self.parse_current(&body)?, Some(stamp)));
        }
        let _lock = self.lock()?;
        self.load_locked()?;
        // Reopen the published v2 file while serialized. Its contents and
        // marker must describe the same file, even across atomic replacement.
        let Some((body, stamp)) = self.read_observed()? else {
            return Ok((FavoriteSnapshot::default(), None));
        };
        Ok((self.parse_current(&body)?, Some(stamp)))
    }

    pub fn mutate(
        &self,
        expected_revision: Option<&str>,
        mutation: FavoriteMutation,
    ) -> Result<(FavoriteSnapshot, FavoriteMutationResult), FavoriteError> {
        self.transaction(expected_revision, mutation)
            .map(|(snapshot, _, result)| (snapshot, result))
            .map_err(|failure| failure.error)
    }

    pub(crate) fn transaction(
        &self,
        expected_revision: Option<&str>,
        mutation: FavoriteMutation,
    ) -> Result<
        (FavoriteSnapshot, FavoriteSnapshot, FavoriteMutationResult),
        FavoriteTransactionFailure,
    > {
        self.transaction_inner(expected_revision, mutation, || true, true)
    }

    pub(crate) fn transaction_admitted(
        &self,
        expected_revision: Option<&str>,
        mutation: FavoriteMutation,
        admit: impl FnOnce() -> bool,
    ) -> Result<
        (FavoriteSnapshot, FavoriteSnapshot, FavoriteMutationResult),
        FavoriteTransactionFailure,
    > {
        self.transaction_inner(expected_revision, mutation, admit, false)
    }

    fn transaction_inner(
        &self,
        expected_revision: Option<&str>,
        mutation: FavoriteMutation,
        admit: impl FnOnce() -> bool,
        migrate: bool,
    ) -> Result<
        (FavoriteSnapshot, FavoriteSnapshot, FavoriteMutationResult),
        FavoriteTransactionFailure,
    > {
        let _lock = self.lock()?;
        let mut snapshot = (if migrate {
            self.load_locked()
        } else {
            self.load_current_snapshot()
        })
        .map_err(|error| FavoriteTransactionFailure {
            error,
            store_invalid: true,
        })?;
        if expected_revision.is_some_and(|expected| snapshot.revision() != expected) {
            return Err(FavoriteError::Conflict.into());
        }
        let before = snapshot.clone();
        let record_id = self.apply(&mut snapshot, mutation)?;
        snapshot.validate()?;
        let changed = snapshot != before;
        if changed {
            snapshot.revision = snapshot
                .revision
                .checked_add(1)
                .ok_or_else(|| invalid("revision", "Store revision exhausted"))?;
            self.publish_lowest_version_admitted(&mut snapshot, before.version, admit)?;
        }
        let result = FavoriteMutationResult {
            revision: snapshot.revision(),
            record_id,
            changed,
            undo_token: None,
        };
        Ok((snapshot, before, result))
    }

    /// Undo restores metadata only, and never rewinds the store's revision.
    pub fn restore(
        &self,
        expected_revision: &str,
        previous: &FavoriteSnapshot,
    ) -> Result<FavoriteSnapshot, FavoriteError> {
        self.restore_transaction(expected_revision, previous)
            .map_err(|failure| failure.error)
    }

    pub(crate) fn restore_transaction(
        &self,
        expected_revision: &str,
        previous: &FavoriteSnapshot,
    ) -> Result<FavoriteSnapshot, FavoriteTransactionFailure> {
        self.restore_transaction_observed(expected_revision, previous)
            .map(|(snapshot, _)| snapshot)
    }

    pub(crate) fn restore_transaction_observed(
        &self,
        expected_revision: &str,
        previous: &FavoriteSnapshot,
    ) -> Result<(FavoriteSnapshot, FavoriteSnapshot), FavoriteTransactionFailure> {
        let _lock = self.lock()?;
        let current = self
            .load_locked()
            .map_err(|error| FavoriteTransactionFailure {
                error,
                store_invalid: true,
            })?;
        if current.revision() != expected_revision {
            return Err(FavoriteError::Conflict.into());
        }
        let mut restored = previous.clone();
        restored.revision = current
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("revision", "Store revision exhausted"))?;
        restored.validate()?;
        self.publish_lowest_version(&mut restored, current.version)?;
        Ok((restored, current))
    }

    fn apply(
        &self,
        snapshot: &mut FavoriteSnapshot,
        mutation: FavoriteMutation,
    ) -> Result<Option<String>, FavoriteError> {
        match mutation {
            FavoriteMutation::Add { mut record } => {
                validate_new_alias(record.alias.as_deref())?;
                crate::favorites::normalize_place(&mut record.place);
                // A new pair names the offending side; a folder keeps `target`.
                if let Some(FavoriteTarget::UnresolvedLegacy { .. }) = record.folder_target() {
                    return Err(invalid("target", "Choose a durable local folder or saved connection; unresolved targets are retained only by migration"));
                }
                // Validate before the duplicate reveal, so an invalid preset or
                // side on an already saved target is never "unchanged".
                crate::favorites::validate_place(&record.place)
                    .map_err(|error| error.with_record_id(&record.id))?;
                // Same kind and the same typed targets (presets and metadata
                // never take part); the first saved match wins. A pair and a
                // folder that share a target stay independent records.
                if let Some(existing) = snapshot
                    .favorite
                    .iter()
                    .find(|saved| same_place_identity(&saved.place, &record.place))
                {
                    return Ok(Some(existing.id.clone()));
                }
                if record.id.is_empty() {
                    let used = snapshot
                        .favorite
                        .iter()
                        .map(|record| record.id.clone())
                        .collect();
                    record.id = crate::connections::generate_record_id(&used);
                }
                let id = record.id.clone();
                snapshot.favorite.push(record);
                Ok(Some(id))
            }
            FavoriteMutation::Edit { mut record } => {
                crate::favorites::normalize_place(&mut record.place);
                let existing = snapshot
                    .favorite
                    .iter_mut()
                    .find(|saved| saved.id == record.id)
                    .ok_or_else(|| FavoriteError::NotFound {
                        id: record.id.clone(),
                    })?;
                if record.alias != existing.alias {
                    validate_new_alias(record.alias.as_deref())?;
                }
                let id = record.id.clone();
                *existing = record;
                Ok(Some(id))
            }
            FavoriteMutation::Remove { id } => {
                let index = snapshot
                    .favorite
                    .iter()
                    .position(|record| record.id == id)
                    .ok_or_else(|| FavoriteError::NotFound { id: id.clone() })?;
                snapshot.favorite.remove(index);
                Ok(Some(id))
            }
            FavoriteMutation::Reorder { id, before } => {
                reorder(&mut snapshot.favorite, &id, before.as_deref(), |record| {
                    &record.id
                })?;
                Ok(Some(id))
            }
            FavoriteMutation::ReorderGroup { id, before } => {
                reorder(&mut snapshot.group, &id, before.as_deref(), |group| {
                    &group.id
                })?;
                Ok(None)
            }
            FavoriteMutation::SaveGroup { mut group } => {
                if group.id.is_empty() {
                    let used = snapshot
                        .group
                        .iter()
                        .map(|group| group.id.clone())
                        .collect();
                    group.id = crate::connections::generate_record_id(&used);
                    snapshot.group.push(group);
                } else {
                    let existing = snapshot
                        .group
                        .iter_mut()
                        .find(|saved| saved.id == group.id)
                        .ok_or_else(|| FavoriteError::NotFound {
                            id: group.id.clone(),
                        })?;
                    *existing = group;
                }
                Ok(None)
            }
            FavoriteMutation::RemoveGroup { id } => {
                let index = snapshot
                    .group
                    .iter()
                    .position(|group| group.id == id)
                    .ok_or_else(|| FavoriteError::NotFound { id: id.clone() })?;
                snapshot.group.remove(index);
                for record in &mut snapshot.favorite {
                    if record.group_id.as_deref() == Some(&id) {
                        record.group_id = None;
                    }
                }
                Ok(None)
            }
            FavoriteMutation::Undo { .. } => Err(invalid(
                "undo",
                "Undo requires the workspace's retained token",
            )),
        }
    }

    fn read(&self) -> Result<Option<String>, FavoriteError> {
        self.read_observed()
            .map(|observed| observed.map(|(body, _)| body))
    }

    fn read_observed(&self) -> Result<Option<(String, FavoriteFileStamp)>, FavoriteError> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(self.io(&self.path, error)),
        };
        let stamp = FavoriteFileStamp::from_metadata(
            &file
                .metadata()
                .map_err(|error| self.io(&self.path, error))?,
        );
        if stamp.len > MAX_FAVORITES_FILE_BYTES {
            return Err(FavoriteError::Limit {
                field: "file".into(),
                max: MAX_FAVORITES_FILE_BYTES,
            });
        }
        let mut bytes = Vec::new();
        file.take(MAX_FAVORITES_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| self.io(&self.path, error))?;
        if bytes.len() as u64 > MAX_FAVORITES_FILE_BYTES {
            return Err(FavoriteError::Limit {
                field: "file".into(),
                max: MAX_FAVORITES_FILE_BYTES,
            });
        }
        String::from_utf8(bytes)
            .map(|body| Some((body, stamp)))
            .map_err(|error| self.syntax(error.to_string()))
    }

    fn version(&self, body: &str) -> Result<u64, FavoriteError> {
        let value: toml::Value =
            toml::from_str(body).map_err(|error| self.syntax(error.to_string()))?;
        let version = match value.get("version") {
            None => 1,
            Some(value) => value
                .as_integer()
                .and_then(|value| u64::try_from(value).ok())
                .ok_or_else(|| self.syntax("version must be a nonnegative integer".into()))?,
        };
        if !(1..=u64::from(crate::hotlist_store::SCHEMA_VERSION)).contains(&version) {
            return Err(FavoriteError::UnsupportedVersion {
                found: version,
                supported: crate::hotlist_store::SCHEMA_VERSION,
            });
        }
        Ok(version)
    }

    /// Parses v2 through v4: places need v3, dynamic targets need v4.
    fn parse_current(&self, body: &str) -> Result<FavoriteSnapshot, FavoriteError> {
        let mut snapshot: FavoriteSnapshot =
            toml::from_str(body).map_err(|error| self.syntax(error.to_string()))?;
        if snapshot.version == 2 && snapshot.has_places() {
            // Same typed rejection as before the model could hold places.
            return Err(self
                .syntax("a version 2 document cannot hold pair favorites or view presets".into()));
        }
        for record in &mut snapshot.favorite {
            crate::favorites::normalize_place(&mut record.place);
        }
        snapshot.validate()?;
        if snapshot.version < 4 && snapshot.has_dynamic_targets() {
            return Err(self.syntax(format!(
                "a version {} document cannot hold dynamic favorites; version 4 is required",
                snapshot.version
            )));
        }
        Ok(snapshot)
    }

    fn load_locked(&self) -> Result<FavoriteSnapshot, FavoriteError> {
        let Some(body) = self.read()? else {
            return Ok(FavoriteSnapshot::default());
        };
        if self.version(&body)? >= 2 {
            return self.parse_current(&body);
        }
        let legacy: LegacyDocument =
            toml::from_str(&body).map_err(|error| self.syntax(error.to_string()))?;
        let mut names = HashSet::new();
        let mut ids = HashSet::new();
        let mut snapshot = FavoriteSnapshot::default();
        for entry in legacy.entry {
            if !names.insert(entry.name.clone()) {
                return Err(self.syntax(format!("duplicate hotlist entry name `{}`", entry.name)));
            }
            let path = VPath::parse(&entry.path).map_err(|error| self.syntax(error.to_string()))?;
            let target = if path
                .segments()
                .first()
                .is_some_and(|name| name.as_os_str() == "remote")
            {
                FavoriteTarget::UnresolvedLegacy { path: entry.path, reason: "Legacy runtime mount has no saved connection ID. Choose its connection to repair it.".into() }
            } else if path
                .segments()
                .iter()
                .any(|name| quickthorn_vfs::is_archive_extension(&name.display()))
            {
                FavoriteTarget::UnresolvedLegacy { path: entry.path, reason: "Legacy path may refer to a runtime archive. Edit it to an explicit local folder or remove it.".into() }
            } else {
                favorite_local_target(&path)
            };
            let id = crate::connections::generate_record_id(&ids);
            ids.insert(id.clone());
            snapshot
                .favorite
                .push(FavoriteRecord::folder(id, entry.name, target));
        }
        snapshot.validate()?;
        self.write_backup(
            &self.backup_path(),
            body.as_bytes(),
            ExistingBackup::MustMatch,
        )?;
        self.publish(&snapshot)?;
        Ok(snapshot)
    }

    /// Creates `backup` holding `body`, exclusively; an existing backup is
    /// never overwritten. `existing` decides whether one must hold `body`.
    fn write_backup(
        &self,
        backup: &Path,
        body: &[u8],
        existing: ExistingBackup,
    ) -> Result<(), FavoriteError> {
        match OpenOptions::new().write(true).create_new(true).open(backup) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(body).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = std::fs::remove_file(backup);
                    return Err(self.io(backup, error));
                }
            }
            // A directory at the path is not a backup: creating it failed.
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists
                    && existing == ExistingBackup::Keep
                    && backup.is_file() => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let file = File::open(backup).map_err(|error| self.io(backup, error))?;
                let mut bytes = Vec::new();
                file.take(MAX_FAVORITES_FILE_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|error| self.io(backup, error))?;
                if bytes != body {
                    return Err(self.io(backup, std::io::Error::new(std::io::ErrorKind::AlreadyExists, "The rollback backup contains different data; keep it and choose another store path")));
                }
            }
            Err(error) => return Err(self.io(backup, error)),
        }
        Ok(())
    }

    /// Publishes `snapshot` as the lowest version its content needs. The
    /// first raise backs the prior document up under the caller's lock; if
    /// the backup fails nothing is published. A regular backup kept from an
    /// earlier upgrade is left untouched.
    /// `on_disk` is the version of the document the caller loaded.
    fn publish_lowest_version(
        &self,
        snapshot: &mut FavoriteSnapshot,
        on_disk: u32,
    ) -> Result<(), FavoriteError> {
        self.publish_lowest_version_admitted(snapshot, on_disk, || true)
    }

    fn publish_lowest_version_admitted(
        &self,
        snapshot: &mut FavoriteSnapshot,
        on_disk: u32,
        admit: impl FnOnce() -> bool,
    ) -> Result<(), FavoriteError> {
        snapshot.version = snapshot.required_version();
        if snapshot.version > on_disk {
            // No file means no prior document to keep.
            if let Some(body) = self.read()? {
                self.write_backup(
                    &sibling(&self.path, &format!(".v{on_disk}.bak")),
                    body.as_bytes(),
                    ExistingBackup::Keep,
                )?;
            }
        }
        self.publish_admitted(snapshot, admit)
    }

    fn publish(&self, snapshot: &FavoriteSnapshot) -> Result<(), FavoriteError> {
        self.publish_admitted(snapshot, || true)
    }

    fn publish_admitted(
        &self,
        snapshot: &FavoriteSnapshot,
        admit: impl FnOnce() -> bool,
    ) -> Result<(), FavoriteError> {
        let body =
            toml::to_string_pretty(snapshot).map_err(|error| self.syntax(error.to_string()))?;
        if body.len() as u64 > MAX_FAVORITES_FILE_BYTES {
            return Err(FavoriteError::Limit {
                field: "file".into(),
                max: MAX_FAVORITES_FILE_BYTES,
            });
        }
        crate::atomic_file::write_admitted(&self.path, body.as_bytes(), admit)
            .map_err(|error| self.io(&self.path, error))
    }

    /// The persistent lock inode is never removed. The OS releases the lock if
    /// a process dies; age-based stale lock stealing is unnecessary and unsafe.
    fn lock(&self) -> Result<File, FavoriteError> {
        if let Some(parent) = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|error| self.io(parent, error))?;
        }
        let path = sibling(&self.path, ".lock");
        match crate::store_lock::acquire_store_lock(&path, LOCK_WAIT, Instant::now, |wait| {
            #[cfg(test)]
            self.lock_waits
                .fetch_add(1, std::sync::atomic::Ordering::Release);
            #[cfg(test)]
            while self
                .lock_wait_gate
                .load(std::sync::atomic::Ordering::Acquire)
            {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            std::thread::sleep(wait);
        }) {
            Ok(file) => Ok(file),
            Err(crate::store_lock::StoreLockError::Busy) => Err(FavoriteError::Busy),
            Err(crate::store_lock::StoreLockError::Io { path, message }) => {
                Err(FavoriteError::Io {
                    path,
                    reason: message,
                })
            }
        }
    }

    fn io(&self, path: &Path, error: std::io::Error) -> FavoriteError {
        FavoriteError::Io {
            path: path.display().to_string(),
            reason: error.to_string(),
        }
    }
    fn syntax(&self, reason: String) -> FavoriteError {
        FavoriteError::Syntax {
            path: self.path.display().to_string(),
            reason,
        }
    }
}

/// Only newly assigned tokens are strict; document validation and Undo retain
/// older aliases so metadata edits never make those records unmanageable.
fn validate_new_alias(alias: Option<&str>) -> Result<(), FavoriteError> {
    let Some(alias) = alias else { return Ok(()) };
    let Some(reason) = crate::alias_token_reason(alias) else {
        return Ok(());
    };
    use quickthorn_api::AliasPathInvalidReason;
    let reason = match reason {
        AliasPathInvalidReason::Empty => "An alias must contain at least one character".into(),
        AliasPathInvalidReason::TooLong => "An alias must be at most 64 UTF-8 bytes".into(),
        _ => match alias
            .chars()
            .find(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\'))
        {
            Some(character) => {
                format!("An alias cannot contain {character:?}; choose one path token")
            }
            None => "An alias cannot begin with @ or be . or ..".into(),
        },
    };
    Err(invalid("alias", reason))
}

fn reorder<T>(
    entries: &mut Vec<T>,
    id: &str,
    before: Option<&str>,
    identity: impl Fn(&T) -> &str,
) -> Result<(), FavoriteError> {
    let from = entries
        .iter()
        .position(|entry| identity(entry) == id)
        .ok_or_else(|| FavoriteError::NotFound { id: id.into() })?;
    if before == Some(id) {
        return Ok(());
    }
    if before.is_some_and(|before| !entries.iter().any(|entry| identity(entry) == before)) {
        return Err(invalid("order", "The destination record no longer exists"));
    }
    let entry = entries.remove(from);
    let to = before
        .and_then(|before| entries.iter().position(|entry| identity(entry) == before))
        .unwrap_or(entries.len());
    entries.insert(to, entry);
    Ok(())
}

/// Identity for Add's reveal: records of the same kind with equal typed
/// targets, each on its own side for a pair.
fn same_place_identity(saved: &FavoritePlace, requested: &FavoritePlace) -> bool {
    match (saved, requested) {
        (FavoritePlace::Folder(saved), FavoritePlace::Folder(requested)) => {
            saved.target == requested.target
        }
        (
            FavoritePlace::Pair {
                left: saved_left,
                right: saved_right,
            },
            FavoritePlace::Pair { left, right },
        ) => saved_left.target == left.target && saved_right.target == right.target,
        _ => false,
    }
}

/// What an already existing backup file means to [`FavoriteStore::write_backup`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExistingBackup {
    /// v1 migration: the existing backup must hold the same bytes.
    MustMatch,
    /// v2/v3 before an upgrade: any existing regular backup is kept as it is.
    Keep,
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map_or_else(Default::default, |name| name.to_os_string());
    name.push(suffix);
    path.with_file_name(name)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyDocument {
    #[serde(default, rename = "version")]
    _version: Option<u64>,
    #[serde(default)]
    entry: Vec<LegacyEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyEntry {
    name: String,
    path: String,
}
