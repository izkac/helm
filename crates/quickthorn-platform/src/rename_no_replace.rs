//! Atomic same-filesystem rename that refuses an occupied destination.

use std::io;
use std::path::Path;

#[cfg(all(test, windows))]
#[path = "rename_checked_directory_tests.rs"]
mod checked_directory_tests;

/// Whether this build has a native no-replace rename primitive.
pub const fn supported() -> bool {
    cfg!(any(target_os = "linux", target_os = "macos", windows))
}

/// Atomically move `source` to a vacant `destination` without replacement.
///
/// An occupied destination returns [`io::ErrorKind::AlreadyExists`] and both
/// entries stay unchanged. A filesystem that offers no way to refuse
/// replacement atomically — a macOS volume that rejects `RENAME_EXCL`, a
/// Linux filesystem with neither `RENAME_NOREPLACE` nor hard links — returns
/// [`io::ErrorKind::Unsupported`], again with both entries unchanged, so a
/// caller can tell "cannot be done here" from a failure. The operation is
/// limited to one filesystem, like an ordinary rename.
pub fn rename(source: &Path, destination: &Path) -> io::Result<()> {
    platform_rename(source, destination)
}

/// Rename the identified NTFS directory into the identified destination parent.
/// A stale name can never redirect this rename to a replacement directory.
#[cfg(windows)]
pub fn rename_checked_directory(
    source: &Path,
    destination: &Path,
    expected_source: &crate::folder_identity::FolderIdentity,
    expected_parent: &crate::folder_identity::FolderIdentity,
    expected_source_birth: u64,
) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt as _;
    use windows::Win32::Storage::FileSystem::{DELETE, FILE_READ_DATA};

    let source_chain = bind_windows_parent(source, FILE_READ_DATA.0)?;
    let destination_chain = bind_windows_parent(destination, FILE_READ_DATA.0)?;
    let to_parent = destination_chain
        .last()
        .ok_or(io::ErrorKind::InvalidInput)?;
    verify_windows_identity(to_parent, expected_parent)?;
    let source_name = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let destination_name = destination.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    // Both complete routes stay pinned while Win32 resolves the absolute
    // destination. The relative-handle form rejects this invocation on NTFS.
    let bound_source_path =
        final_windows_directory_path(source_chain.last().ok_or(io::ErrorKind::InvalidInput)?)?
            .join(source_name);
    let bound_destination_path = final_windows_directory_path(to_parent)?.join(destination_name);
    let from = open_windows_directory(&bound_source_path, DELETE.0)?;
    verify_windows_identity(&from, expected_source)?;
    if from.metadata()?.creation_time() != expected_source_birth {
        return Err(io::Error::other(
            "The source folder's creation time changed.",
        ));
    }
    set_windows_rename_name(&from, &bound_destination_path)?;
    let verify = || -> io::Result<()> {
        let moved = crate::fs_no_follow::open_node(&bound_destination_path, false)?;
        verify_windows_identity(&moved, expected_source)?;
        if moved.metadata()?.creation_time() != expected_source_birth {
            return Err(io::Error::other("The published folder changed identity."));
        }
        Ok(())
    };
    if let Err(error) = verify() {
        set_windows_rename_name(&from, &bound_source_path).map_err(|rollback| {
            io::Error::other(format!(
                "Could not verify or put back {}. Check {}. {error} ({rollback})",
                source.display(),
                destination.display()
            ))
        })?;
        return Err(error);
    }
    Ok(())
}

#[cfg(windows)]
fn open_windows_directory(path: &Path, access: u32) -> io::Result<std::fs::File> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let directory = std::fs::OpenOptions::new()
        .access_mode(access | FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let attributes = directory.metadata()?.file_attributes();
    if attributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0
        || attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    {
        return Err(io::Error::other(format!(
            "{} is a link or is not a directory.",
            path.display()
        )));
    }
    Ok(directory)
}

#[cfg(windows)]
pub(crate) fn bind_windows_parent(path: &Path, access: u32) -> io::Result<Vec<std::fs::File>> {
    use std::path::Component;
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if !parent.is_absolute()
        || parent
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut ancestors: Vec<_> = parent.ancestors().collect();
    ancestors.reverse();
    let mut handles = Vec::with_capacity(ancestors.len());
    for ancestor in ancestors {
        // Keep every already-checked ancestor pinned before opening its child.
        handles.push(open_windows_directory(ancestor, access)?);
    }
    Ok(handles)
}

#[cfg(windows)]
pub(crate) fn verify_windows_identity(
    directory: &std::fs::File,
    expected: &crate::folder_identity::FolderIdentity,
) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let actual = crate::fs_no_follow::node_info(directory)?;
    if actual.attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
        && actual.attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
        && expected.volume() == actual.volume_serial.to_le_bytes()
        && expected.object() == actual.file_id.to_le_bytes()
    {
        Ok(())
    } else {
        Err(io::Error::other("The directory changed identity."))
    }
}

#[cfg(windows)]
pub(crate) fn final_windows_directory_path(
    directory: &std::fs::File,
) -> io::Result<std::path::PathBuf> {
    use std::os::windows::{ffi::OsStringExt as _, io::AsRawHandle as _};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED, GETFINALPATHNAMEBYHANDLE_FLAGS,
        VOLUME_NAME_DOS,
    };
    let mut buffer = vec![0; 512];
    loop {
        // SAFETY: the owned file handle and UTF-16 output buffer stay live.
        let count = unsafe {
            GetFinalPathNameByHandleW(
                HANDLE(directory.as_raw_handle()),
                &mut buffer,
                GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_NORMALIZED.0 | VOLUME_NAME_DOS.0),
            )
        } as usize;
        if count == 0 {
            return Err(io::Error::last_os_error());
        }
        if count < buffer.len() {
            return Ok(std::ffi::OsString::from_wide(&buffer[..count]).into());
        }
        if count >= 32767 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        buffer.resize(count + 1, 0);
    }
}

/// Open an existing file for sequential reading with full share modes so bulk
/// copies give NTFS cache-manager read-ahead hints without blocking concurrent
/// readers/renames.
#[cfg(windows)]
pub fn open_sequential_read(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)
        .open(path)
}

/// Create a brand-new staging file with write, attribute-read, and `DELETE`
/// access so the same handle can write bytes, preserve timestamps, read its
/// identity, and publish itself atomically via
/// [`rename_open_handle_no_replace`] without opening a second handle.
#[cfg(windows)]
pub fn create_staging_file(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };

    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(FILE_GENERIC_WRITE.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .open(path)
}

/// Create a brand-new staging file with read, write, attribute-read, and
/// `DELETE` access so verified small-file batches can write bytes, seek and
/// read them back independently through the OS handle for SHA-256 verification,
/// publish atomically via [`rename_open_handle_no_replace`], and capture the
/// open-handle proof without opening a second handle.
#[cfg(windows)]
pub fn create_staging_file_rw(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .access_mode(FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .open(path)
}

/// Atomically rename an already-open file handle (opened with `DELETE` access)
/// to a vacant `destination` without replacing an existing entry.
///
/// Reuses a thread-local scratch buffer so bulk small-file publication performs
/// zero heap allocations and avoids `MoveFileExW`'s extra open/close roundtrip.
#[cfg(windows)]
pub fn rename_open_handle_no_replace(source: &std::fs::File, destination: &Path) -> io::Result<()> {
    use std::cell::RefCell;
    use std::mem::{offset_of, size_of};
    use std::os::windows::{ffi::OsStrExt as _, io::AsRawHandle as _};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileRenameInfo, SetFileInformationByHandle, FILE_RENAME_INFO,
    };

    thread_local! {
        static RENAME_SCRATCH: RefCell<(Vec<u16>, Vec<u64>)> = const { RefCell::new((Vec::new(), Vec::new())) };
    }

    RENAME_SCRATCH.with(|scratch| {
        let mut guard = scratch.borrow_mut();
        let (name, buffer) = &mut *guard;
        name.clear();
        name.extend(destination.as_os_str().encode_wide());
        let name_bytes = name.len() * size_of::<u16>();
        name.push(0);
        let buffer_bytes = (offset_of!(FILE_RENAME_INFO, FileName) + name.len() * size_of::<u16>())
            .max(size_of::<FILE_RENAME_INFO>());
        let words = buffer_bytes.div_ceil(size_of::<u64>());
        buffer.clear();
        buffer.resize(words, 0);
        let rename = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: `buffer` is 8-byte aligned, zeroed (setting `ReplaceIfExists`
        // to FALSE and `RootDirectory` to NULL), and sized to hold the complete
        // `FILE_RENAME_INFO` plus NUL-terminated UTF-16 `FileName`. `source`
        // stays live for the duration of the syscall.
        unsafe {
            (*rename).FileNameLength = u32::try_from(name_bytes)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            std::ptr::copy_nonoverlapping(
                name.as_ptr(),
                std::ptr::addr_of_mut!((*rename).FileName).cast::<u16>(),
                name.len(),
            );
            SetFileInformationByHandle(
                HANDLE(source.as_raw_handle()),
                FileRenameInfo,
                rename.cast(),
                u32::try_from(buffer_bytes)
                    .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?,
            )
        }
        .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
    })
}

#[cfg(windows)]
pub(crate) fn set_windows_rename_name(
    source: &std::fs::File,
    destination: &Path,
) -> io::Result<()> {
    use std::mem::{offset_of, size_of};
    use std::os::windows::{ffi::OsStrExt as _, io::AsRawHandle as _};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileRenameInfo, SetFileInformationByHandle, FILE_RENAME_INFO,
    };

    let mut name: Vec<u16> = destination.as_os_str().encode_wide().collect();
    let name_bytes = name.len() * size_of::<u16>();
    name.push(0);
    let buffer_bytes = (offset_of!(FILE_RENAME_INFO, FileName) + name.len() * size_of::<u16>())
        .max(size_of::<FILE_RENAME_INFO>());
    let mut buffer = vec![0_u64; buffer_bytes.div_ceil(size_of::<u64>())];
    let rename = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: the aligned, zeroed backing storage holds the entire rename
    // record and its UTF-16 name. The source handle stays live through the call.
    unsafe {
        (*rename).FileNameLength =
            u32::try_from(name_bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*rename).FileName).cast::<u16>(),
            name.len(),
        );
        SetFileInformationByHandle(
            HANDLE(source.as_raw_handle()),
            FileRenameInfo,
            rename.cast(),
            u32::try_from(buffer_bytes)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
}

/// The filesystem has no primitive that refuses replacement atomically.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn no_primitive(error: io::Error) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("this filesystem cannot rename without replacement atomically: {error}"),
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn c_path(path: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;

    std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "filesystem path contains an interior NUL byte",
        )
    })
}

#[cfg(target_os = "linux")]
fn platform_rename(source: &Path, destination: &Path) -> io::Result<()> {
    let source = c_path(source)?;
    let destination = c_path(destination)?;
    // Direct syscall: rustc's bundled musl (used for static quickthorn-tui) does
    // not export a `renameat2` libc symbol even though the `libc` crate
    // declares one. `SYS_renameat2` is the kernel interface on every Linux.
    // SAFETY: both pointers come from live `CString`s and remain valid for
    // the call. `AT_FDCWD` makes both paths relative to the current process,
    // exactly as `std::fs::rename` would resolve relative inputs.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD as libc::c_long,
            source.as_ptr() as libc::c_long,
            libc::AT_FDCWD as libc::c_long,
            destination.as_ptr() as libc::c_long,
            libc::RENAME_NOREPLACE as libc::c_long,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        // The kernel predates `renameat2` (ENOSYS) or the filesystem does not
        // implement `RENAME_NOREPLACE` (EINVAL — e.g. some network and FUSE
        // filesystems). A hard link is the other atomic "create only if
        // vacant" a POSIX filesystem offers, so publish through it — for
        // non-directories only: a directory cannot be hard-linked, and an
        // EINVAL on a directory rename means something else entirely (moving
        // it beneath itself), which must be reported as the kernel said.
        Some(libc::EINVAL | libc::ENOSYS) if !is_directory(&source) => {
            link_then_unlink(&source, &destination)
        }
        _ => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn is_directory(path: &std::ffi::CStr) -> bool {
    use std::os::unix::ffi::OsStrExt;

    std::fs::symlink_metadata(std::ffi::OsStr::from_bytes(path.to_bytes()))
        .is_ok_and(|meta| meta.is_dir())
}

/// No-replace move through `link(2)` + `unlink(2)`.
///
/// `link` fails with `EEXIST` when `destination` is occupied, so the vacancy
/// check and the publication are one step, exactly as with
/// `RENAME_NOREPLACE`. If the old name then cannot be removed, the new link is
/// withdrawn again so the call either moved the entry or changed nothing.
#[cfg(target_os = "linux")]
fn link_then_unlink(source: &std::ffi::CStr, destination: &std::ffi::CStr) -> io::Result<()> {
    // SAFETY: both pointers come from live NUL-terminated strings that
    // outlive each call.
    if unsafe { libc::link(source.as_ptr(), destination.as_ptr()) } != 0 {
        let error = io::Error::last_os_error();
        return Err(match error.raw_os_error() {
            // No hard links here either (FAT and similar answer `EPERM` for a
            // regular file; some FUSE and network mounts `EOPNOTSUPP`/
            // `ENOSYS`): no primitive is left that refuses replacement.
            Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS) => no_primitive(error),
            _ => error,
        });
    }
    // SAFETY: as above.
    if unsafe { libc::unlink(source.as_ptr()) } != 0 {
        let error = io::Error::last_os_error();
        // SAFETY: as above. Best effort: the link we just made is ours.
        unsafe { libc::unlink(destination.as_ptr()) };
        return Err(error);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn platform_rename(source: &Path, destination: &Path) -> io::Result<()> {
    let source = c_path(source)?;
    let destination = c_path(destination)?;
    // SAFETY: both pointers come from live `CString`s and remain valid for
    // the call. `RENAME_EXCL` asks the kernel to refuse replacement.
    let result =
        unsafe { libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        // The volume does not implement `RENAME_EXCL` (some network
        // filesystems).
        Some(libc::ENOTSUP | libc::EOPNOTSUPP) => Err(no_primitive(error)),
        _ => Err(error),
    }
}

#[cfg(windows)]
fn platform_rename(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(existing: *const u16, destination: *const u16, flags: u32) -> i32;
    }

    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: both inputs are live NUL-terminated UTF-16 buffers.
    //
    // Flags `0`: no `MOVEFILE_REPLACE_EXISTING`, so an occupied destination
    // fails with `ERROR_ALREADY_EXISTS`/`ERROR_FILE_EXISTS` (both
    // `ErrorKind::AlreadyExists`); and no `MOVEFILE_COPY_ALLOWED`, so a move
    // that would cross volumes fails instead of degrading into a
    // non-atomic copy-then-delete. `\\?\` paths are passed through as-is.
    let result = unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0) };
    if result != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn platform_rename(_source: &Path, _destination: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic rename without replacement is unsupported on this platform",
    ))
}
