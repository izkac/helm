use std::collections::HashSet;
use std::ffi::OsString;

use super::{
    directory_exists, hash_file_sha256, ignore_missing, open_regular, remove_private_session_dir,
    safe_dir, safe_file, unsafe_path, validate_file_name, validate_session_id, EditSessionManifest,
    EditTempError, Path, PathBuf, MANIFEST,
};
use std::fs;
use std::io::{self, BufReader};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct OrphanScanReport {
    pub swept_clean: Vec<String>,
    pub recoverable_dirty: Vec<RecoverableOrphan>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RecoverableOrphan {
    pub session_id: String,
    pub session_dir: PathBuf,
    /// The canonical path when a valid manifest exists, even if it is missing.
    pub file_path: PathBuf,
    pub manifest: Option<EditSessionManifest>,
    pub current_sha256: Option<String>,
    pub reason: String,
}

/// Sweep clean leftovers and report unsynced files without following links.
pub fn scan_and_sweep_orphans(
    base_dir: &Path,
    active_session_ids: &HashSet<String>,
) -> Result<OrphanScanReport, EditTempError> {
    let mut report = OrphanScanReport::default();
    if !directory_exists(base_dir)? {
        return Ok(report);
    }
    for entry in fs::read_dir(base_dir)? {
        scan_entry(base_dir, entry?, active_session_ids, &mut report)?;
    }
    report.swept_clean.sort_unstable();
    report
        .recoverable_dirty
        .sort_unstable_by(|a, b| a.session_id.cmp(&b.session_id));
    Ok(report)
}

fn scan_entry(
    base_dir: &Path,
    entry: fs::DirEntry,
    active_session_ids: &HashSet<String>,
    report: &mut OrphanScanReport,
) -> Result<(), EditTempError> {
    let Ok(id) = entry.file_name().into_string() else {
        return Ok(());
    };
    if active_session_ids.contains(&id) || validate_session_id(&id).is_err() {
        return Ok(());
    }
    let path = entry.path();
    if !ignore_missing(fs::symlink_metadata(&path))?.is_some_and(|meta| safe_dir(&meta)) {
        return Ok(());
    }
    match classify(&id, &path) {
        Ok(Some(orphan)) => report.recoverable_dirty.push(orphan),
        Ok(None) => {
            remove_private_session_dir(base_dir, &id)?;
            report.swept_clean.push(id);
        }
        Err(EditTempError::UnsafePath { .. }) => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

fn classify(id: &str, path: &Path) -> Result<Option<RecoverableOrphan>, EditTempError> {
    match load_manifest(id, &path.join(MANIFEST)) {
        Ok(manifest) => classify_with_manifest(path, manifest),
        Err(EditTempError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            recover_without_manifest(id, path, "edit session manifest is missing".into())
        }
        Err(error @ EditTempError::CorruptManifest { .. }) => {
            recover_without_manifest(id, path, error.to_string())
        }
        Err(error) => Err(error),
    }
}

fn classify_with_manifest(
    session_dir: &Path,
    manifest: EditSessionManifest,
) -> Result<Option<RecoverableOrphan>, EditTempError> {
    let file_path = session_dir.join(&manifest.file_name);
    let current = match hash_file_sha256(&file_path) {
        Ok(hash) => Some(hash),
        Err(EditTempError::Io(error)) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let reason = if current
        .as_deref()
        .is_some_and(|hash| hash != manifest.base_sha256)
    {
        "local file has unsynced changes".into()
    } else {
        let siblings = unexpected_siblings(session_dir, &manifest.file_name)?;
        if siblings.is_empty() {
            return Ok(None);
        }
        format!("unexpected sibling entries may contain unsynced editor data: {siblings:?}")
    };
    Ok(Some(RecoverableOrphan {
        session_id: manifest.session_id.clone(),
        session_dir: session_dir.to_owned(),
        file_path,
        manifest: Some(manifest),
        current_sha256: current,
        reason,
    }))
}

fn unexpected_siblings(path: &Path, canonical_name: &str) -> io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        let name = entry?.file_name();
        if name != MANIFEST && name != canonical_name {
            names.push(name);
        }
    }
    names.sort_unstable();
    Ok(names)
}

fn recover_without_manifest(
    id: &str,
    session_dir: &Path,
    reason: String,
) -> Result<Option<RecoverableOrphan>, EditTempError> {
    let Some(file_path) = find_recovery_file(session_dir)? else {
        return Ok(None);
    };
    let current_sha256 = match hash_file_sha256(&file_path) {
        Ok(hash) => Some(hash),
        Err(error @ EditTempError::UnsafePath { .. }) => return Err(error),
        Err(_) => None,
    };
    Ok(Some(RecoverableOrphan {
        session_id: id.into(),
        session_dir: session_dir.to_owned(),
        file_path,
        manifest: None,
        current_sha256,
        reason,
    }))
}

fn find_recovery_file(path: &Path) -> Result<Option<PathBuf>, EditTempError> {
    let mut first: Option<PathBuf> = None;
    let mut unclassified = None;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(MANIFEST)
        {
            continue;
        }
        let candidate = entry.path();
        let Some(metadata) = ignore_missing(fs::symlink_metadata(&candidate))? else {
            continue;
        };
        if !safe_file(&metadata) {
            unclassified = Some(candidate);
            continue;
        }
        if first.as_ref().is_none_or(|first| candidate < *first) {
            first = Some(candidate);
        }
    }
    // An unknown entry might hold editor data. Only sweep a truly empty
    // directory (apart from the manifest) when no recovery file was found.
    if let (None, Some(other)) = (&first, unclassified) {
        return Err(unsafe_path(&other));
    }
    Ok(first)
}

fn load_manifest(id: &str, path: &Path) -> Result<EditSessionManifest, EditTempError> {
    if !safe_file(&fs::symlink_metadata(path)?) {
        return Err(unsafe_path(path));
    }
    let manifest: EditSessionManifest =
        serde_json::from_reader(BufReader::new(open_regular(path)?)).map_err(|error| {
            if error.is_io() {
                EditTempError::Io(error.into())
            } else {
                corrupt(path, error.to_string())
            }
        })?;
    if manifest.session_id != id || validate_file_name(&manifest.file_name).is_err() {
        return Err(corrupt(path, "invalid session ID or file name".into()));
    }
    if manifest.base_sha256.len() != 64
        || !manifest
            .base_sha256
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(corrupt(path, "invalid SHA-256 digest".into()));
    }
    Ok(manifest)
}

fn corrupt(path: &Path, reason: String) -> EditTempError {
    EditTempError::CorruptManifest {
        path: path.into(),
        reason,
    }
}
