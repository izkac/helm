//! Private local copies of non-local files opened in an external editor.

use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::fs_no_follow::{self, OpenError};

mod orphans;
#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod platform;
#[cfg(test)]
mod tests;

pub use orphans::{scan_and_sweep_orphans, OrphanScanReport, RecoverableOrphan};

pub(crate) const MANIFEST: &str = ".quickthorn-edit-session.json";

#[derive(Debug, thiserror::Error)]
pub enum EditTempError {
    #[error("edit session I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("invalid edit session file name: {name:?}")]
    InvalidFileName { name: String },
    #[error("invalid edit session ID: {id:?}")]
    InvalidSessionId { id: String },
    #[error("cannot secure edit session storage at {path}: {source}")]
    PermissionSetup { path: PathBuf, source: io::Error },
    #[error("corrupt edit session manifest at {path}: {reason}")]
    CorruptManifest { path: PathBuf, reason: String },
    #[error("unsafe edit session path (link or unexpected file type): {path}")]
    UnsafePath { path: PathBuf },
    #[error("staged edit file path must be absolute: {path}")]
    NonAbsolutePath { path: PathBuf },
    #[error("edit session exceeds the {limit}-byte limit (read at least {observed} bytes)")]
    SizeLimitExceeded { limit: u64, observed: u64 },
}

/// An opaque reference to the private snapshot queued for edit write-back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedEditFile(PathBuf);

impl StagedEditFile {
    /// Validate the path form without opening the file.
    pub fn from_absolute(path: PathBuf) -> Result<Self, EditTempError> {
        if !path.is_absolute() {
            return Err(EditTempError::NonAbsolutePath { path });
        }
        Ok(Self(path))
    }

    /// Open the snapshot without following a final-component link.
    pub fn open_with_len(&self) -> Result<(Box<dyn Read + Send>, u64), EditTempError> {
        let file = open_regular(&self.0)?;
        let len = file.metadata()?.len();
        Ok((Box::new(file), len))
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EditSessionManifest {
    pub session_id: String,
    pub source_path: String,
    pub source_route: Option<String>,
    pub file_name: String,
    pub base_sha256: String,
    pub base_source_size: u64,
    pub base_source_mtime_nanos: Option<i128>,
    pub owner_pid: u32,
    pub created_at_unix_secs: u64,
}

#[derive(Debug)]
pub struct MaterializedSession {
    pub session_id: String,
    pub session_dir: PathBuf,
    pub file_path: PathBuf,
    pub manifest_path: PathBuf,
    pub base_sha256: String,
    pub bytes_written: u64,
}

/// Stream a source into a new private session, without replacing an existing one.
// why: the caller supplies the source fingerprint and stream as separate inputs.
#[allow(clippy::too_many_arguments)]
pub fn create_private_session_file<R: Read>(
    base_dir: &Path,
    session_id: &str,
    file_name: &str,
    source_path: &str,
    source_route: Option<&str>,
    source_size: u64,
    source_mtime_nanos: Option<i128>,
    max_bytes: u64,
    reader: R,
) -> Result<MaterializedSession, EditTempError> {
    validate_session_id(session_id)?;
    validate_file_name(file_name)?;
    ensure_base(base_dir)?;
    let session_dir = base_dir.join(session_id);
    platform::create_dir(&session_dir)?;
    let manifest = EditSessionManifest {
        session_id: session_id.into(),
        source_path: source_path.into(),
        source_route: source_route.map(str::to_owned),
        file_name: file_name.into(),
        base_sha256: String::new(),
        base_source_size: source_size,
        base_source_mtime_nanos: source_mtime_nanos,
        owner_pid: std::process::id(),
        created_at_unix_secs: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs()),
    };
    match materialize(&session_dir, manifest, max_bytes, reader) {
        Ok(session) => Ok(session),
        Err(error) => {
            remove_private_session_dir(base_dir, session_id)?;
            Err(error)
        }
    }
}

fn materialize(
    session_dir: &Path,
    mut manifest: EditSessionManifest,
    max_bytes: u64,
    reader: impl Read,
) -> Result<MaterializedSession, EditTempError> {
    secure_dir(session_dir)?;
    let file_path = session_dir.join(&manifest.file_name);
    let (base_sha256, bytes_written) = {
        let mut file = create_file(&file_path)?;
        copy_and_hash(reader, &mut file, max_bytes)?
    };
    manifest.base_sha256.clone_from(&base_sha256);
    let manifest_path = session_dir.join(MANIFEST);
    serialize_manifest(create_file(&manifest_path)?, &manifest)?;
    Ok(MaterializedSession {
        session_id: manifest.session_id,
        session_dir: session_dir.to_owned(),
        file_path,
        manifest_path,
        base_sha256,
        bytes_written,
    })
}

fn copy_and_hash(
    mut reader: impl Read,
    out: &mut File,
    limit: u64,
) -> Result<(String, u64), EditTempError> {
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut buf = [0; 16 * 1024];
    loop {
        let remaining = limit - bytes;
        let chunk = remaining.saturating_add(1).min(buf.len() as u64) as usize;
        let read = match reader.read(&mut buf[..chunk]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if read == 0 {
            return Ok((format!("{:x}", hash.finalize()), bytes));
        }
        if read as u64 > remaining {
            return Err(EditTempError::SizeLimitExceeded {
                limit,
                observed: bytes.saturating_add(read as u64),
            });
        }
        out.write_all(&buf[..read])?;
        hash.update(&buf[..read]);
        bytes += read as u64;
    }
}

/// Replace the manifest atomically using a private staging file in the same directory.
pub fn write_private_manifest(
    session_dir: &Path,
    manifest: &EditSessionManifest,
) -> Result<(), EditTempError> {
    validate_session_id(&manifest.session_id)?;
    validate_file_name(&manifest.file_name)?;
    if !directory_exists(session_dir)? {
        return Err(io::Error::from(io::ErrorKind::NotFound).into());
    }
    let staging = session_dir.join(format!(
        ".quickthorn-edit-manifest-{:032x}.tmp",
        rand::random::<u128>()
    ));
    let file = create_file(&staging)?;
    let result = serialize_manifest(file, manifest)
        .and_then(|()| fs::rename(&staging, session_dir.join(MANIFEST)));
    if result.is_err() {
        let _ = fs::remove_file(&staging);
    }
    Ok(result?)
}

fn serialize_manifest(file: File, manifest: &EditSessionManifest) -> io::Result<()> {
    serde_json::to_writer(file, manifest).map_err(io::Error::other)
}

/// Hash a regular file without following its final path component.
pub fn hash_file_sha256(path: &Path) -> Result<String, EditTempError> {
    let mut file = open_regular(path)?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn open_regular(path: &Path) -> Result<File, EditTempError> {
    let file = fs_no_follow::open_regular_file(path).map_err(|error| match error {
        OpenError::Io(error) => EditTempError::Io(error),
        _ => unsafe_path(path),
    })?;
    if platform::is_link(&file.metadata()?) {
        return Err(unsafe_path(path));
    }
    Ok(file)
}

/// Remove a session by its validated ID, or succeed if it is already absent.
pub fn remove_private_session_dir(base_dir: &Path, session_id: &str) -> Result<(), EditTempError> {
    validate_session_id(session_id)?;
    if directory_exists(base_dir)? {
        let path = base_dir.join(session_id);
        if directory_exists(&path)? {
            ignore_missing(fs::remove_dir_all(path))?;
        }
    }
    Ok(())
}

fn ensure_base(path: &Path) -> Result<(), EditTempError> {
    if directory_exists(path)? {
        return secure_dir(path);
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    match platform::create_dir(path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            directory_exists(path)?;
        }
        result => result?,
    }
    secure_dir(path)
}

fn secure_dir(path: &Path) -> Result<(), EditTempError> {
    platform::secure_dir(path).map_err(|source| permission_error(path, source))
}

fn create_file(path: &Path) -> Result<File, EditTempError> {
    platform::create_file(path).map_err(|source| permission_error(path, source))
}

fn permission_error(path: &Path, source: io::Error) -> EditTempError {
    EditTempError::PermissionSetup {
        path: path.into(),
        source,
    }
}

fn directory_exists(path: &Path) -> Result<bool, EditTempError> {
    match ignore_missing(fs::symlink_metadata(path))? {
        Some(metadata) if safe_dir(&metadata) => Ok(true),
        Some(_) => Err(unsafe_path(path)),
        None => Ok(false),
    }
}

fn safe_dir(metadata: &Metadata) -> bool {
    metadata.is_dir() && !platform::is_link(metadata)
}

fn safe_file(metadata: &Metadata) -> bool {
    metadata.is_file() && !platform::is_link(metadata)
}

fn unsafe_path(path: &Path) -> EditTempError {
    EditTempError::UnsafePath { path: path.into() }
}

fn ignore_missing<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn validate_session_id(id: &str) -> Result<(), EditTempError> {
    if !id.is_empty()
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        && platform::valid_name(id)
    {
        Ok(())
    } else {
        Err(EditTempError::InvalidSessionId { id: id.into() })
    }
}

fn validate_file_name(name: &str) -> Result<(), EditTempError> {
    if name.is_empty()
        || matches!(name, "." | "..")
        || name.contains(['/', '\\', '\0'])
        || name.eq_ignore_ascii_case(MANIFEST)
        || !platform::valid_name(name)
    {
        Err(EditTempError::InvalidFileName { name: name.into() })
    } else {
        Ok(())
    }
}
