//! OS-specific adapters for tri-state file attribute mutation (timestamps,
//! Windows file attribute flags, and POSIX mode bits).

use std::io;
use std::path::Path;

/// Whether this platform supports setting file modification/access timestamps.
pub const fn supports_timestamps() -> bool {
    cfg!(any(unix, windows))
}

/// Whether this platform supports Windows file attribute flags
/// (`read_only`, `hidden`, `archive`).
pub const fn supports_windows_attrs() -> bool {
    cfg!(windows)
}

/// Whether this platform supports POSIX mode bits (`chmod`).
pub const fn supports_posix_mode() -> bool {
    cfg!(unix)
}

/// Tri-state patch for Windows file attribute flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowsAttrsPatch {
    pub read_only: Option<bool>,
    pub hidden: Option<bool>,
    pub archive: Option<bool>,
}

impl WindowsAttrsPatch {
    /// True when no Windows attribute bit is requested.
    pub const fn is_empty(&self) -> bool {
        self.read_only.is_none() && self.hidden.is_none() && self.archive.is_none()
    }
}

/// Snapshot of Windows file attribute flags read from disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsAttrs {
    pub read_only: bool,
    pub hidden: bool,
    pub archive: bool,
}

/// What a copy carries besides the bytes: the modified time and, on Windows,
/// the read-only, hidden and system flags, as the platform's own copy does. On
/// Unix, the read, write and execute permissions; not setuid, setgid or sticky,
/// as the copy may belong to someone else.
#[derive(Debug, Clone, Copy)]
pub struct FileFacts {
    pub(crate) modified: Option<std::time::SystemTime>,
    #[cfg(windows)]
    pub(crate) flags: u32,
    /// Known on every platform: a Windows machine can copy from one Unix
    /// server to another.
    mode: Option<u32>,
}

impl FileFacts {
    pub fn of(source: &std::fs::Metadata) -> Self {
        Self {
            modified: source.modified().ok(),
            #[cfg(windows)]
            flags: windows_impl::carried_flags(source),
            #[cfg(unix)]
            mode: Some(std::os::unix::fs::PermissionsExt::mode(&source.permissions()) & 0o777),
            #[cfg(not(unix))]
            mode: None,
        }
    }

    /// From a Windows file's own numbers: 100 ns ticks since 1601 and its flags.
    #[cfg(windows)]
    pub(crate) fn of_windows(modified: i64, attributes: u32) -> Self {
        const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
        let since = modified - UNIX_EPOCH_TICKS;
        let distance = std::time::Duration::from_nanos(since.unsigned_abs().saturating_mul(100));
        Self {
            modified: if since >= 0 {
                std::time::UNIX_EPOCH.checked_add(distance)
            } else {
                std::time::UNIX_EPOCH.checked_sub(distance)
            },
            flags: windows_impl::carried(attributes),
            mode: None,
        }
    }

    /// A file on a server: its time in Unix seconds and its Unix permissions,
    /// as far as the server tells them. Zero is what servers send when they do
    /// not know, not a date in 1970 or a file nobody may open.
    pub fn on_server(modified: Option<i64>, mode: Option<u32>) -> Option<Self> {
        let modified = modified
            .and_then(|seconds| u64::try_from(seconds).ok())
            .filter(|&seconds| seconds != 0)
            .and_then(|seconds| {
                std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(seconds))
            });
        let mode = mode.map(|mode| mode & 0o777).filter(|&mode| mode != 0);
        (modified.is_some() || mode.is_some()).then_some(Self {
            modified,
            #[cfg(windows)]
            flags: 0,
            mode,
        })
    }

    /// The modified time in Unix seconds, for a copy on a server.
    pub fn modified_seconds(&self) -> Option<u64> {
        let since_epoch = self.modified?.duration_since(std::time::UNIX_EPOCH);
        since_epoch.ok().map(|time| time.as_secs())
    }

    /// The Unix permissions (`0o777`), when the source has them.
    pub fn mode(&self) -> Option<u32> {
        self.mode
    }

    /// Options that create the copy as a new file. On Unix it is never open to
    /// more people than its source is, not even while the bytes arrive.
    pub fn new_copy(self) -> std::fs::OpenOptions {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(mode) = self.mode {
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
        }
        options
    }

    /// Set them on the open copy. Works through the handle, so the copy may
    /// still be written and renamed through it once it is read-only. Flags and
    /// permissions are best effort (some drives refuse them); the result is the
    /// time's.
    pub fn apply(self, copy: &std::fs::File) -> io::Result<()> {
        #[cfg(windows)]
        if self.flags != 0 {
            let _ = windows_impl::set_open_flags(copy, self.flags);
        }
        #[cfg(unix)]
        if let Some(mode) = self.mode {
            let _ = copy.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode));
        }
        match self.modified {
            Some(modified) => copy.set_modified(modified),
            None => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}

/// Validate that any supplied Unix epoch timestamps can be represented by the
/// current platform before performing any mutation.
pub fn validate_times(atime: Option<i64>, mtime: Option<i64>) -> io::Result<()> {
    #[cfg(windows)]
    {
        if let Some(ts) = atime {
            let _ = unix_secs_to_filetime(ts)?;
        }
        if let Some(ts) = mtime {
            let _ = unix_secs_to_filetime(ts)?;
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        for ts in [atime, mtime].into_iter().flatten() {
            libc::time_t::try_from(ts).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("timestamp {ts} overflows platform time_t"),
                )
            })?;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (atime, mtime);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "setting file timestamps is unsupported on this platform",
        ))
    }
}

/// Update `atime` and/or `mtime` (Unix epoch seconds) on `path` without
/// disturbing omitted timestamps. Works on both files and directories.
pub fn set_times(path: &Path, atime: Option<i64>, mtime: Option<i64>) -> io::Result<()> {
    if atime.is_none() && mtime.is_none() {
        std::fs::symlink_metadata(path)?;
        return Ok(());
    }
    #[cfg(windows)]
    {
        windows_impl::set_times(path, atime, mtime)
    }
    #[cfg(unix)]
    {
        unix_impl::set_times(path, atime, mtime)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, atime, mtime);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "setting file timestamps is unsupported on this platform",
        ))
    }
}

/// Read Windows file attribute flags (`read_only`, `hidden`, `archive`) for `path`.
pub fn read_windows_attrs(path: &Path) -> io::Result<WindowsAttrs> {
    #[cfg(windows)]
    {
        windows_impl::read_attrs(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows file attributes are unsupported on this platform",
        ))
    }
}

/// Apply a tri-state Windows file attribute patch to `path`, preserving all
/// unrequested attribute bits (including `FILE_ATTRIBUTE_DIRECTORY`).
pub fn set_windows_attrs(path: &Path, patch: WindowsAttrsPatch) -> io::Result<()> {
    #[cfg(windows)]
    {
        windows_impl::set_attrs(path, patch)
    }
    #[cfg(not(windows))]
    {
        let _ = (path, patch);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows file attributes are unsupported on this platform",
        ))
    }
}

/// Set POSIX permission/special mode bits (`0o0000..=0o7777`) on `path`.
pub fn set_posix_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        unix_impl::set_posix_mode(path, mode)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "POSIX mode is unsupported on this platform",
        ))
    }
}

#[cfg(windows)]
const WINDOWS_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;
#[cfg(windows)]
const WINDOWS_TICKS_PER_SEC: u64 = 10_000_000;

#[cfg(windows)]
fn unix_secs_to_filetime(secs: i64) -> io::Result<windows::Win32::Foundation::FILETIME> {
    let windows_secs = secs.checked_add(WINDOWS_EPOCH_OFFSET_SECS).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("timestamp {secs} overflows Windows FILETIME"),
        )
    })?;
    let windows_secs = u64::try_from(windows_secs).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("timestamp {secs} predates Windows FILETIME epoch (1601-01-01)"),
        )
    })?;
    let ticks = windows_secs
        .checked_mul(WINDOWS_TICKS_PER_SEC)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("timestamp {secs} overflows Windows FILETIME"),
            )
        })?;
    Ok(windows::Win32::Foundation::FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    })
}

#[cfg(windows)]
mod windows_impl {
    use std::fs::OpenOptions;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileAttributesW, SetFileAttributesW, SetFileInformationByHandle,
        SetFileTime, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM, FILE_BASIC_INFO, FILE_FLAGS_AND_ATTRIBUTES,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, INVALID_FILE_ATTRIBUTES,
    };

    use super::{unix_secs_to_filetime, WindowsAttrs, WindowsAttrsPatch};

    pub(super) fn carried_flags(source: &std::fs::Metadata) -> u32 {
        use std::os::windows::fs::MetadataExt as _;
        carried(source.file_attributes())
    }

    pub(super) fn carried(attributes: u32) -> u32 {
        attributes & (FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0)
    }

    pub(super) fn set_open_flags(file: &std::fs::File, flags: u32) -> io::Result<()> {
        // Zero times mean "leave unchanged". A new file is due for archiving.
        let info = FILE_BASIC_INFO {
            FileAttributes: flags | FILE_ATTRIBUTE_ARCHIVE.0,
            ..Default::default()
        };
        // SAFETY: the handle is open and `info` matches `FileBasicInfo`.
        unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileBasicInfo,
                std::ptr::from_ref(&info).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        }
        .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
    }

    fn encode_wide_path(path: &Path) -> io::Result<Vec<u16>> {
        let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "filesystem path contains an interior NUL code unit",
            ));
        }
        units.push(0);
        Ok(units)
    }

    fn get_raw_attrs(wide: &[u16]) -> io::Result<u32> {
        // SAFETY: `wide` is a live NUL-terminated UTF-16 path string.
        let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
        if attrs == INVALID_FILE_ATTRIBUTES {
            Err(io::Error::last_os_error())
        } else {
            Ok(attrs)
        }
    }

    pub(super) fn read_attrs(path: &Path) -> io::Result<WindowsAttrs> {
        let wide = encode_wide_path(path)?;
        let raw = get_raw_attrs(&wide)?;
        Ok(WindowsAttrs {
            read_only: raw & FILE_ATTRIBUTE_READONLY.0 != 0,
            hidden: raw & FILE_ATTRIBUTE_HIDDEN.0 != 0,
            archive: raw & FILE_ATTRIBUTE_ARCHIVE.0 != 0,
        })
    }

    pub(super) fn set_attrs(path: &Path, patch: WindowsAttrsPatch) -> io::Result<()> {
        let wide = encode_wide_path(path)?;
        let current = get_raw_attrs(&wide)?;
        if patch.is_empty() {
            return Ok(());
        }
        let mut updated = current & !FILE_ATTRIBUTE_NORMAL.0;
        if let Some(read_only) = patch.read_only {
            if read_only {
                updated |= FILE_ATTRIBUTE_READONLY.0;
            } else {
                updated &= !FILE_ATTRIBUTE_READONLY.0;
            }
        }
        if let Some(hidden) = patch.hidden {
            if hidden {
                updated |= FILE_ATTRIBUTE_HIDDEN.0;
            } else {
                updated &= !FILE_ATTRIBUTE_HIDDEN.0;
            }
        }
        if let Some(archive) = patch.archive {
            if archive {
                updated |= FILE_ATTRIBUTE_ARCHIVE.0;
            } else {
                updated &= !FILE_ATTRIBUTE_ARCHIVE.0;
            }
        }
        if updated == 0 {
            updated = FILE_ATTRIBUTE_NORMAL.0;
        }
        // SAFETY: `wide` is a live NUL-terminated UTF-16 path string.
        unsafe { SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(updated)) }
            .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
    }

    pub(super) fn set_times(path: &Path, atime: Option<i64>, mtime: Option<i64>) -> io::Result<()> {
        let atime_ft = atime.map(unix_secs_to_filetime).transpose()?;
        let mtime_ft = mtime.map(unix_secs_to_filetime).transpose()?;

        // `FILE_WRITE_ATTRIBUTES` + `FILE_FLAG_BACKUP_SEMANTICS` works on both
        // regular files and directories without requiring content-write access;
        // `FILE_FLAG_OPEN_REPARSE_POINT` targets a symlink/reparse point itself
        // rather than following to its target, matching `symlink_metadata` and
        // `SetFileAttributesW`.
        let file = OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)?;

        // SAFETY: `file` owns a live Win32 handle; `atime_ft` and `mtime_ft`
        // live on the stack for the duration of `SetFileTime`.
        unsafe {
            SetFileTime(
                HANDLE(file.as_raw_handle()),
                None,
                atime_ft.as_ref().map(std::ptr::from_ref),
                mtime_ft.as_ref().map(std::ptr::from_ref),
            )
        }
        .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
    }
}

#[cfg(unix)]
mod unix_impl {
    use std::ffi::CString;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    pub(super) fn set_times(path: &Path, atime: Option<i64>, mtime: Option<i64>) -> io::Result<()> {
        let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "filesystem path contains an interior NUL byte",
            )
        })?;
        let to_timespec = |ts: Option<i64>| -> io::Result<libc::timespec> {
            match ts {
                Some(secs) => {
                    let tv_sec = libc::time_t::try_from(secs).map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("timestamp {secs} overflows platform time_t"),
                        )
                    })?;
                    Ok(libc::timespec { tv_sec, tv_nsec: 0 })
                }
                None => Ok(libc::timespec {
                    tv_sec: 0,
                    tv_nsec: libc::UTIME_OMIT,
                }),
            }
        };
        let times = [to_timespec(atime)?, to_timespec(mtime)?];
        // SAFETY: `c_path` is a live NUL-terminated path and `times` is a
        // 2-element `[atime, mtime]` array matching `utimensat(2)`.
        // `AT_SYMLINK_NOFOLLOW` updates the link node itself rather than
        // following to its target, matching `symlink_metadata`.
        let rc = unsafe {
            libc::utimensat(
                libc::AT_FDCWD,
                c_path.as_ptr(),
                times.as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) fn set_posix_mode(path: &Path, mode: u32) -> io::Result<()> {
        if mode > 0o7777 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("POSIX mode {mode:#o} exceeds 0o7777"),
            ));
        }
        // POSIX `chmod` always follows symlinks and Linux rejects
        // `fchmodat(..., AT_SYMLINK_NOFOLLOW)` with ENOTSUP. Refuse symlinks
        // explicitly so we never silently mutate the link's target.
        if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "changing POSIX mode bits on a symlink without following it is unsupported",
            ));
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn secs(time: std::time::SystemTime) -> i64 {
        i64::try_from(
            time.duration_since(UNIX_EPOCH)
                .expect("after epoch")
                .as_secs(),
        )
        .expect("fits i64")
    }

    #[test]
    fn set_times_updates_only_requested_component() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("sample.txt");
        std::fs::write(&path, b"hello").expect("write");

        set_times(&path, Some(1_650_000_000), Some(1_700_000_000)).expect("set both");
        let meta = std::fs::metadata(&path).expect("meta");
        assert_eq!(secs(meta.accessed().expect("atime")), 1_650_000_000);
        assert_eq!(secs(meta.modified().expect("mtime")), 1_700_000_000);

        set_times(&path, None, Some(1_710_000_000)).expect("set mtime only");
        let meta = std::fs::metadata(&path).expect("meta");
        assert_eq!(secs(meta.accessed().expect("atime")), 1_650_000_000);
        assert_eq!(secs(meta.modified().expect("mtime")), 1_710_000_000);
    }

    #[cfg(windows)]
    #[test]
    fn windows_attrs_patch_preserves_unrequested_bits_and_rejects_pre_1601() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("flags.txt");
        std::fs::write(&path, b"x").expect("write");

        set_windows_attrs(
            &path,
            WindowsAttrsPatch {
                read_only: Some(true),
                hidden: Some(true),
                archive: Some(false),
            },
        )
        .expect("set attrs");
        assert_eq!(
            read_windows_attrs(&path).expect("read"),
            WindowsAttrs {
                read_only: true,
                hidden: true,
                archive: false,
            }
        );

        set_windows_attrs(
            &path,
            WindowsAttrsPatch {
                read_only: Some(false),
                hidden: None,
                archive: None,
            },
        )
        .expect("clear read_only");
        assert_eq!(
            read_windows_attrs(&path).expect("read"),
            WindowsAttrs {
                read_only: false,
                hidden: true,
                archive: false,
            }
        );

        let err = validate_times(None, Some(-20_000_000_000)).expect_err("pre-1601 rejected");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
