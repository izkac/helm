//! Cross-platform directory links for managed-folder intake (`move_and_link`).
//!
//! - On **Windows**, creates NTFS directory junctions (`IO_REPARSE_TAG_MOUNT_POINT`)
//!   using `FSCTL_SET_REPARSE_POINT` — no administrator privileges or Developer Mode
//!   are required.
//! - On **Unix**, creates standard directory symbolic links (`symlink`).
//!
//! Removing a directory link ALWAYS verifies the final component is a directory
//! link before unlinking, so it can never delete a real directory or its target's
//! contents.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum DirLinkError {
    #[error("path {path} must be absolute")]
    NotAbsolute { path: String },

    #[error("cannot create directory link at {path}: an entry already exists there")]
    LinkAlreadyExists { path: String },

    #[error("link target {path} does not exist or is not a real directory")]
    TargetNotDirectory { path: String },

    #[error("refusing to remove {path}: it is not a directory link")]
    NotADirLink { path: String },

    #[error("directory link unsupported for {path}: {reason}")]
    Unsupported { path: String, reason: String },

    #[error("{operation} failed for {path}: {source}")]
    Io {
        path: PathBuf,
        operation: &'static str,
        #[source]
        source: io::Error,
    },
}

/// Portable OS seam for creating, inspecting, and safely removing directory links.
pub trait DirLinkOps: Send + Sync {
    fn create_dir_link(&self, link: &Path, target: &Path) -> Result<(), DirLinkError>;
    fn remove_dir_link(&self, link: &Path) -> Result<(), DirLinkError>;
    fn is_dir_link(&self, path: &Path) -> Result<bool, DirLinkError>;
    fn read_dir_link(&self, path: &Path) -> Result<PathBuf, DirLinkError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct OsDirLinkOps;

impl OsDirLinkOps {
    pub fn new() -> Self {
        Self
    }
}

impl DirLinkOps for OsDirLinkOps {
    fn create_dir_link(&self, link: &Path, target: &Path) -> Result<(), DirLinkError> {
        create_dir_link(link, target)
    }

    fn remove_dir_link(&self, link: &Path) -> Result<(), DirLinkError> {
        remove_dir_link(link)
    }

    fn is_dir_link(&self, path: &Path) -> Result<bool, DirLinkError> {
        is_dir_link(path)
    }

    fn read_dir_link(&self, path: &Path) -> Result<PathBuf, DirLinkError> {
        read_dir_link(path)
    }
}

/// Create a directory link at `link` pointing to existing local directory `target`.
///
/// On Windows this creates an NTFS directory junction without requiring admin
/// privileges; on Unix it creates a symbolic link.
pub fn create_dir_link(link: &Path, target: &Path) -> Result<(), DirLinkError> {
    if !link.is_absolute() {
        return Err(DirLinkError::NotAbsolute {
            path: link.display().to_string(),
        });
    }
    if !target.is_absolute() {
        return Err(DirLinkError::NotAbsolute {
            path: target.display().to_string(),
        });
    }
    match crate::fs_no_follow::metadata(link) {
        Ok(_) => {
            return Err(DirLinkError::LinkAlreadyExists {
                path: link.display().to_string(),
            });
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(DirLinkError::Io {
                path: link.into(),
                operation: "inspect directory link path",
                source: error,
            });
        }
    }
    let (target_meta, target_is_link) = crate::fs_no_follow::metadata(target).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            DirLinkError::TargetNotDirectory {
                path: target.display().to_string(),
            }
        } else {
            DirLinkError::Io {
                path: target.into(),
                operation: "inspect link target",
                source: error,
            }
        }
    })?;
    if !target_meta.is_dir() || target_is_link {
        return Err(DirLinkError::TargetNotDirectory {
            path: target.display().to_string(),
        });
    }

    #[cfg(windows)]
    {
        create_windows_junction(link, target, true)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).map_err(|source| DirLinkError::Io {
            path: link.into(),
            operation: "create directory symlink",
            source,
        })
    }
    #[cfg(not(any(windows, unix)))]
    {
        Err(DirLinkError::Unsupported {
            path: link.display().to_string(),
            reason: "directory links are not supported on this operating system".into(),
        })
    }
}

/// Returns `true` if `path` exists and is a directory link (NTFS junction or
/// symlink on Windows; symlink on Unix). Returns `false` if `path` does not exist
/// or is an ordinary file/directory.
pub fn is_dir_link(path: &Path) -> Result<bool, DirLinkError> {
    match crate::fs_no_follow::metadata(path) {
        Ok((meta, is_link)) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
                Ok(is_link && (meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0) != 0)
            }
            #[cfg(not(windows))]
            {
                let _ = meta;
                // Exclude symlinks that resolve to a non-directory (e.g. regular file),
                // while still accepting dangling symlinks so broken links can be removed.
                Ok(is_link && !fs::metadata(path).is_ok_and(|target| !target.is_dir()))
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(DirLinkError::Io {
            path: path.into(),
            operation: "inspect directory link",
            source: error,
        }),
    }
}

/// Read the target path recorded in the directory link at `path`.
pub fn read_dir_link(path: &Path) -> Result<PathBuf, DirLinkError> {
    if !is_dir_link(path)? {
        return Err(DirLinkError::NotADirLink {
            path: path.display().to_string(),
        });
    }
    fs::read_link(path).map_err(|source| DirLinkError::Io {
        path: path.into(),
        operation: "read directory link target",
        source,
    })
}

/// Safely remove a directory link without touching the target directory or its
/// contents. Refuses real directories and regular files.
pub fn remove_dir_link(link: &Path) -> Result<(), DirLinkError> {
    if !is_dir_link(link)? {
        return Err(DirLinkError::NotADirLink {
            path: link.display().to_string(),
        });
    }
    #[cfg(windows)]
    {
        fs::remove_dir(link).map_err(|source| DirLinkError::Io {
            path: link.into(),
            operation: "remove directory junction",
            source,
        })
    }
    #[cfg(unix)]
    {
        fs::remove_file(link).map_err(|source| DirLinkError::Io {
            path: link.into(),
            operation: "remove directory symlink",
            source,
        })
    }
    #[cfg(not(any(windows, unix)))]
    {
        Err(DirLinkError::Unsupported {
            path: link.display().to_string(),
            reason: "directory links are not supported on this operating system".into(),
        })
    }
}

#[cfg(windows)]
pub fn create_windows_junction(
    link: &Path,
    target: &Path,
    canonicalize: bool,
) -> Result<(), DirLinkError> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES,
        FILE_WRITE_DATA,
    };
    use windows::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows::Win32::System::IO::DeviceIoControl;

    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const MAXIMUM_REPARSE_DATA_BUFFER_SIZE: usize = 16 * 1024;

    let canonical = if canonicalize {
        dunce::canonicalize(target)
    } else {
        std::path::absolute(target).map(|p| dunce::simplified(&p).to_owned())
    }
    .map_err(|source| DirLinkError::Io {
        path: target.into(),
        operation: "canonicalize junction target",
        source,
    })?;
    let print_str = canonical.to_string_lossy();
    if print_str.starts_with(r"\\") {
        return Err(DirLinkError::Unsupported {
            path: target.display().to_string(),
            reason: "NTFS directory junctions require a local drive target, not a UNC path".into(),
        });
    }
    if !canonicalize {
        use windows::Win32::Storage::FileSystem::GetDriveTypeW;
        let root: Vec<u16> = canonical
            .as_os_str()
            .encode_wide()
            .take(3)
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: root is a nul-terminated drive root, alive for this call.
        if unsafe { GetDriveTypeW(windows::core::PCWSTR(root.as_ptr())) }
            == crate::drives::WINDOWS_DRIVE_REMOTE
        {
            return Err(DirLinkError::Unsupported {
                path: target.display().to_string(),
                reason: "Choose a local folder instead of a mapped network drive.".into(),
            });
        }
    }
    let print_units: Vec<u16> = canonical.as_os_str().encode_wide().collect();
    let mut sub_units: Vec<u16> = r"\??\".encode_utf16().collect();
    sub_units.extend_from_slice(&print_units);

    let sub_len_bytes = u16::try_from(sub_units.len().saturating_mul(2)).map_err(|_| {
        DirLinkError::Unsupported {
            path: target.display().to_string(),
            reason: "junction target path is too long".into(),
        }
    })?;
    let print_len_bytes = u16::try_from(print_units.len().saturating_mul(2)).map_err(|_| {
        DirLinkError::Unsupported {
            path: target.display().to_string(),
            reason: "junction target path is too long".into(),
        }
    })?;
    let print_offset_bytes = u16::try_from((sub_units.len().saturating_add(1)).saturating_mul(2))
        .map_err(|_| DirLinkError::Unsupported {
        path: target.display().to_string(),
        reason: "junction target path is too long".into(),
    })?;
    let path_buffer_bytes = (sub_units.len() + 1 + print_units.len() + 1) * 2;
    let reparse_data_length =
        u16::try_from(8 + path_buffer_bytes).map_err(|_| DirLinkError::Unsupported {
            path: target.display().to_string(),
            reason: "junction reparse buffer exceeds NTFS limit".into(),
        })?;
    let total_len = 8 + usize::from(reparse_data_length);
    if total_len > MAXIMUM_REPARSE_DATA_BUFFER_SIZE {
        return Err(DirLinkError::Unsupported {
            path: target.display().to_string(),
            reason: "junction reparse buffer exceeds 16 KiB NTFS limit".into(),
        });
    }

    let mut buffer = Vec::with_capacity(total_len);
    buffer.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer.extend_from_slice(&reparse_data_length.to_le_bytes());
    buffer.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    buffer.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    buffer.extend_from_slice(&sub_len_bytes.to_le_bytes());
    buffer.extend_from_slice(&print_offset_bytes.to_le_bytes());
    buffer.extend_from_slice(&print_len_bytes.to_le_bytes());
    for unit in &sub_units {
        buffer.extend_from_slice(&unit.to_le_bytes());
    }
    buffer.extend_from_slice(&0u16.to_le_bytes());
    for unit in &print_units {
        buffer.extend_from_slice(&unit.to_le_bytes());
    }
    buffer.extend_from_slice(&0u16.to_le_bytes());

    fs::create_dir(link).map_err(|source| {
        if source.kind() == io::ErrorKind::AlreadyExists {
            DirLinkError::LinkAlreadyExists {
                path: link.display().to_string(),
            }
        } else {
            DirLinkError::Io {
                path: link.into(),
                operation: "create directory for NTFS junction",
                source,
            }
        }
    })?;

    let apply_result = (|| -> io::Result<()> {
        let handle = fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES.0 | FILE_WRITE_DATA.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(link)?;
        let mut bytes_returned = 0u32;
        // SAFETY: `handle` is an open directory handle, `buffer` is valid for
        // `buffer.len()` bytes with the exact Win32 `REPARSE_DATA_BUFFER` layout
        // for `IO_REPARSE_TAG_MOUNT_POINT`, and `bytes_returned` is a valid out ptr.
        unsafe {
            DeviceIoControl(
                HANDLE(handle.as_raw_handle()),
                FSCTL_SET_REPARSE_POINT,
                Some(buffer.as_ptr().cast()),
                buffer.len() as u32,
                None,
                0,
                Some(&mut bytes_returned),
                None,
            )
        }
        .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
        Ok(())
    })();

    if let Err(source) = apply_result {
        let _ = fs::remove_dir(link);
        return Err(DirLinkError::Io {
            path: link.into(),
            operation: "set NTFS directory junction reparse point",
            source,
        });
    }
    Ok(())
}
