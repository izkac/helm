//! Final-component probes and regular-file opens that never resolve a link.

use std::fs::{self, File, Metadata};
use std::io;
use std::path::Path;

/// The one place that asks a volume for the ID of an open file. Some network
/// servers, FAT and exFAT do not answer it.
#[cfg(windows)]
fn file_id_info(file: &File) -> io::Result<windows::Win32::Storage::FileSystem::FILE_ID_INFO> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };

    #[cfg(debug_assertions)]
    if no_file_ids::covers(file).is_some() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let mut id = FILE_ID_INFO::default();
    // SAFETY: `file` owns a live handle; `id` matches `FileIdInfo`.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileIdInfo,
            std::ptr::from_mut(&mut id).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
    Ok(id)
}

/// [`file_id_info`], or on a network share the 64-bit ID that servers answered
/// before it. That one is as good at telling files apart, but such a server
/// was seen to report old change times, and Undo rests on those. So
/// [`node_identity`], which decides where Undo works, does not use it. FAT and
/// exFAT are left out, because their old IDs change with a rename.
#[cfg(windows)]
fn file_id_info_or_old(
    file: &File,
) -> io::Result<windows::Win32::Storage::FileSystem::FILE_ID_INFO> {
    file_id_info(file).or_else(|error| old_network_file_id(file).ok_or(error))
}

/// Whether an open file is on a network share.
#[cfg(windows)]
fn on_network(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileRemoteProtocolInfo, GetFileInformationByHandleEx, FILE_REMOTE_PROTOCOL_INFO,
    };

    /// Windows refuses this buffer with "Invalid access to memory location"
    /// unless it starts at a multiple of 8, which the structure does not ask for.
    #[repr(C, align(8))]
    #[derive(Default)]
    struct Aligned(FILE_REMOTE_PROTOCOL_INFO);

    #[cfg(debug_assertions)]
    if let Some(server) = no_file_ids::covers(file) {
        return server == no_file_ids::Server::WithOldIds;
    }
    let mut protocol = Aligned::default();
    // SAFETY: `file` owns a live handle; the buffer matches the class.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileRemoteProtocolInfo,
            std::ptr::from_mut(&mut protocol.0).cast(),
            std::mem::size_of::<FILE_REMOTE_PROTOCOL_INFO>() as u32,
        )
    }
    .is_ok()
}

/// [`on_network`] for a file on the volume `serial`, asked once per volume.
#[cfg(windows)]
fn volume_on_network(file: &File, serial: u64) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, PoisonError};
    static KNOWN: Mutex<Option<HashMap<u64, bool>>> = Mutex::new(None);

    #[cfg(debug_assertions)]
    if no_file_ids::covers(file).is_some() {
        return on_network(file);
    }
    *KNOWN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(HashMap::new)
        .entry(serial)
        .or_insert_with(|| on_network(file))
}

#[cfg(windows)]
fn old_network_file_id(file: &File) -> Option<windows::Win32::Storage::FileSystem::FILE_ID_INFO> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ID_128, FILE_ID_INFO,
    };

    if !on_network(file) {
        return None;
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` owns a live handle; `info` is the structure asked for.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.ok()?;
    let id = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    // Servers without IDs answer with one of these for every file.
    if id == 0 || id == u64::MAX {
        return None;
    }
    let mut identifier = [0; 16];
    identifier[..8].copy_from_slice(&id.to_le_bytes());
    Some(FILE_ID_INFO {
        VolumeSerialNumber: info.dwVolumeSerialNumber.into(),
        FileId: FILE_ID_128 {
            Identifier: identifier,
        },
    })
}

/// Makes one test folder behave like a server that reports no file IDs. It is
/// kept by path, so it holds on every thread and no other test notices.
#[cfg(all(windows, debug_assertions))]
pub mod no_file_ids {
    use std::path::{Path, PathBuf};
    use std::sync::RwLock;

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Server {
        /// Reports no file IDs at all.
        WithoutIds,
        /// Knows only the older question, like some servers do.
        WithOldIds,
    }

    static FOLDERS: RwLock<Vec<(PathBuf, Server)>> = RwLock::new(Vec::new());

    /// Treat `folder` and everything in it as if it was on that `server`.
    pub fn pretend_for_test(folder: &Path, server: Server) -> std::io::Result<()> {
        let folder = folder.canonicalize()?;
        FOLDERS
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((folder, server));
        Ok(())
    }

    pub(super) fn covers(file: &std::fs::File) -> Option<Server> {
        let folders = FOLDERS
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if folders.is_empty() {
            return None;
        }
        let path = crate::rename_no_replace::final_windows_directory_path(file).ok()?;
        folders
            .iter()
            .find(|(folder, _)| path.starts_with(folder))
            .map(|(_, server)| *server)
    }
}

/// A rename-stable identity for one explicitly observed Windows node.
/// Attribute access and no-follow flags keep this usable for files, folders
/// and links without reading contents. Listing enumeration does not call it.
#[cfg(windows)]
pub fn entry_identity(path: &Path) -> io::Result<[u64; 4]> {
    identify(path).map(|(_, identity)| identity)
}

/// [`entry_identity`], and whether the entry is [`opened_in_place`].
#[cfg(windows)]
pub fn entry_identity_in_place(path: &Path) -> io::Result<([u64; 4], bool)> {
    identify(path).map(|(file, identity)| (identity, opened_in_place(&file, path)))
}

#[cfg(windows)]
fn identify(path: &Path) -> io::Result<(File, [u64; 4])> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_DELETE.0 | FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let info = file_id_info_or_old(&file)?;
    let birth = file.metadata()?.creation_time();
    if birth == 0 || info.FileId.Identifier.iter().all(|byte| *byte == 0) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native entry identity is unavailable",
        ));
    }
    let mut low = [0; 8];
    low.copy_from_slice(&info.FileId.Identifier[..8]);
    let mut high = [0; 8];
    high.copy_from_slice(&info.FileId.Identifier[8..]);
    let identity = [
        info.VolumeSerialNumber,
        u64::from_le_bytes(low),
        u64::from_le_bytes(high),
        birth,
    ];
    Ok((file, identity))
}

/// Open an existing node without following a final link for an in-handle
/// no-replace rename, reading its `FILE_ATTRIBUTE_*` bitmask and optional
/// rename-stable identity (`[volume, low, high, birth]`, identical to
/// [`entry_identity`]) from the same handle without a second open.
#[cfg(windows)]
pub fn open_for_rename(path: &Path) -> io::Result<(File, u32, Option<[u64; 4]>)> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandleEx, DELETE, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let file = fs::OpenOptions::new()
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_DELETE.0 | FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;

    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: `file` owns a live handle; `basic` matches `FileBasicInfo`.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileBasicInfo,
            std::ptr::from_mut(&mut basic).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;

    let birth = u64::try_from(basic.CreationTime).unwrap_or(0);
    let identity = file_id_info(&file)
        .ok()
        .filter(|info| birth != 0 && info.FileId.Identifier.iter().any(|byte| *byte != 0))
        .map(|info| {
            let mut low = [0; 8];
            low.copy_from_slice(&info.FileId.Identifier[..8]);
            let mut high = [0; 8];
            high.copy_from_slice(&info.FileId.Identifier[8..]);
            [
                info.VolumeSerialNumber,
                u64::from_le_bytes(low),
                u64::from_le_bytes(high),
                birth,
            ]
        });

    Ok((file, basic.FileAttributes, identity))
}

/// What a Windows mutation proof records about one node, read from one open
/// handle: identity (volume serial number plus the 128-bit file ID), the
/// attribute bits, the length, and the NTFS last-write and change times in
/// 100 ns ticks since 1601. The change time moves on every content, attribute
/// or name change, the way POSIX `ctime` does.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeInfo {
    /// On a network share, where the server may set the hidden attribute from
    /// the name alone: every name that starts with a dot is hidden.
    pub network: bool,
    pub links: u32,
    pub volume_serial: u64,
    pub file_id: u128,
    pub attributes: u32,
    pub length: u64,
    pub last_write_time: i64,
    pub change_time: i64,
}

/// Open `path` for attribute reads only, sharing everything, so the handle
/// never blocks another rename or delete. `follow == false` opens a link or
/// junction itself rather than its target.
#[cfg(windows)]
pub fn open_node(path: &Path, follow: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let mut flags = FILE_FLAG_BACKUP_SEMANTICS.0;
    if !follow {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT.0;
    }
    fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_DELETE.0 | FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(flags)
        .open(path)
}

/// Read the raw Windows `FILE_ATTRIBUTE_*` bitmask for `path` without
/// following symlinks or junctions, using a single `GetFileAttributesW` call
/// (no handle open or close).
#[cfg(windows)]
pub fn windows_file_attributes(path: &Path) -> io::Result<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    // SAFETY: `wide` is NUL-terminated UTF-16 valid for the duration of the call.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(io::Error::last_os_error());
    }
    Ok(attrs)
}

/// The file-system name of the volume holding an open handle (`"NTFS"`,
/// `"ReFS"`, `"FAT32"`, `"exFAT"`, …).
#[cfg(windows)]
pub fn volume_file_system(file: &File) -> io::Result<String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;

    let mut name = [0_u16; 64];
    // SAFETY: file owns a live handle; the only buffer passed is `name`,
    // whose length the binding passes alongside it.
    unsafe {
        GetVolumeInformationByHandleW(
            HANDLE(file.as_raw_handle()),
            None,
            None,
            None,
            None,
            Some(&mut name),
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
    let len = name
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(name.len());
    Ok(String::from_utf16_lossy(&name[..len]))
}

/// Everything Windows tells about an open file in one answer. The path at its
/// end is cut off, which does not matter to anyone here.
#[cfg(windows)]
pub(crate) fn query_all(
    file: &File,
) -> io::Result<windows_sys::Wdk::Storage::FileSystem::FILE_ALL_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Wdk::Storage::FileSystem::{
        FileAllInformation, NtQueryInformationFile, FILE_ALL_INFORMATION,
    };
    use windows_sys::Win32::Foundation::{RtlNtStatusToDosError, STATUS_BUFFER_OVERFLOW};

    // SAFETY: zeroes are a valid value of this plain structure.
    let mut all: FILE_ALL_INFORMATION = unsafe { std::mem::zeroed() };
    let mut status = windows_sys::Win32::System::IO::IO_STATUS_BLOCK::default();
    // SAFETY: the handle is open, and the buffer matches `FileAllInformation`.
    let code = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut status,
            std::ptr::from_mut(&mut all).cast(),
            std::mem::size_of::<FILE_ALL_INFORMATION>() as u32,
            FileAllInformation,
        )
    };
    if code < 0 && code != STATUS_BUFFER_OVERFLOW {
        // SAFETY: turns a status value into an error number.
        let error = unsafe { RtlNtStatusToDosError(code) };
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    Ok(all)
}

/// Read [`NodeInfo`] from an open handle. A volume that reports no file ID
/// (all zero) is refused as unsupported rather than given a fake identity.
#[cfg(windows)]
pub fn node_info(file: &File) -> io::Result<NodeInfo> {
    let id = file_id_info_or_old(file)?;
    let all = query_all(file)?;
    let (basic, standard) = (all.BasicInformation, all.StandardInformation);
    let file_id = u128::from_le_bytes(id.FileId.Identifier);
    if file_id == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this volume reports no file ID",
        ));
    }
    Ok(NodeInfo {
        network: volume_on_network(file, id.VolumeSerialNumber),
        links: standard.NumberOfLinks,
        volume_serial: id.VolumeSerialNumber,
        file_id,
        attributes: basic.FileAttributes,
        length: u64::try_from(standard.EndOfFile).unwrap_or(0),
        last_write_time: basic.LastWriteTime,
        change_time: basic.ChangeTime,
    })
}

/// Lightweight handle identity (`(volume_serial, file_id, attributes)`) on
/// Windows using only `FileIdInfo` and `FileBasicInfo` (skipping
/// `FileStandardInfo` and separate metadata/reparse queries).
#[cfg(windows)]
pub fn node_identity(file: &File) -> io::Result<(u64, u128, u32)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO, FILE_INFO_BY_HANDLE_CLASS,
    };

    fn query<T: Default>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS) -> io::Result<T> {
        let mut info = T::default();
        // SAFETY: `file` owns a live handle; `info` matches `class`.
        unsafe {
            GetFileInformationByHandleEx(
                HANDLE(file.as_raw_handle()),
                class,
                std::ptr::from_mut(&mut info).cast(),
                std::mem::size_of::<T>() as u32,
            )
        }
        .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
        Ok(info)
    }

    let id = file_id_info(file)?;
    let basic: FILE_BASIC_INFO = query(file, FileBasicInfo)?;
    let file_id = u128::from_le_bytes(id.FileId.Identifier);
    if file_id == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this volume reports no file ID",
        ));
    }
    Ok((id.VolumeSerialNumber, file_id, basic.FileAttributes))
}

/// Minimal handle file identity (`(volume_serial, file_id)`) on Windows using
/// a single `GetFileInformationByHandleEx(FileIdInfo)` call.
#[cfg(windows)]
pub fn file_id_only(file: &File) -> io::Result<(u64, u128)> {
    let id = file_id_info_or_old(file)?;
    let file_id = u128::from_le_bytes(id.FileId.Identifier);
    if file_id == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this volume reports no file ID",
        ));
    }
    Ok((id.VolumeSerialNumber, file_id))
}

/// Why a no-follow regular-file open was refused.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("link refused")]
    Link,
    #[error("is a directory")]
    Directory,
    #[error("not a regular file")]
    SpecialFile,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Remove one regular file or non-directory symlink using a NUL-terminated
/// UTF-16 path buffer, avoiding per-file `PathBuf`/UTF-16 allocations in batch
/// deletes.
///
/// Opens the final node with `DELETE` access and `FILE_FLAG_OPEN_REPARSE_POINT`
/// (without `FILE_FLAG_BACKUP_SEMANTICS`, so directories are refused rather
/// than unlinked) and sets `FileDispositionInfoEx` with
/// `FILE_DISPOSITION_FLAG_POSIX_SEMANTICS` so NTFS removes the directory entry
/// immediately on handle close. Falls back to `DeleteFileW` when the volume
/// refuses `FileDispositionInfoEx` (for example FAT32/exFAT or older SMB).
#[cfg(windows)]
pub fn remove_file_fast_wide(wide_nul: &[u16]) -> io::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
        INVALID_HANDLE_VALUE, WIN32_ERROR,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, DeleteFileW, FileDispositionInfoEx, SetFileInformationByHandle, DELETE,
        FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    const FILE_DISPOSITION_DELETE: u32 = 0x0000_0001;
    const FILE_DISPOSITION_POSIX_SEMANTICS: u32 = 0x0000_0002;

    if wide_nul.last() != Some(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "wide path buffer must be NUL-terminated",
        ));
    }
    // SAFETY: `wide_nul` is NUL-terminated UTF-16 valid for the call.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide_nul.as_ptr()),
            DELETE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;

    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }

    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_DELETE | FILE_DISPOSITION_POSIX_SEMANTICS,
        ),
    };
    // SAFETY: `handle` is valid and owned here; `info` matches `FileDispositionInfoEx`.
    let set_result = unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfoEx,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };
    // SAFETY: closes handle returned by `CreateFileW`.
    let _ = unsafe { CloseHandle(handle) };

    match set_result {
        Ok(()) => Ok(()),
        Err(error) => {
            let code = WIN32_ERROR::from_error(&error);
            if matches!(
                code,
                Some(ERROR_INVALID_FUNCTION | ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED)
            ) {
                // SAFETY: `wide_nul` is NUL-terminated UTF-16 valid for the call.
                unsafe { DeleteFileW(PCWSTR(wide_nul.as_ptr())) }
                    .map_err(|err| io::Error::from_raw_os_error(err.code().0 & 0xffff))
            } else {
                Err(io::Error::from_raw_os_error(error.code().0 & 0xffff))
            }
        }
    }
}

/// Remove one empty directory using a NUL-terminated UTF-16 path buffer without
/// a preceding stat.
#[cfg(windows)]
pub fn remove_empty_dir_fast_wide(wide_nul: &[u16]) -> io::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::RemoveDirectoryW;

    if wide_nul.last() != Some(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "wide path buffer must be NUL-terminated",
        ));
    }
    // SAFETY: `wide_nul` is NUL-terminated UTF-16 valid for the call.
    unsafe { RemoveDirectoryW(PCWSTR(wide_nul.as_ptr())) }
        .map_err(|err| io::Error::from_raw_os_error(err.code().0 & 0xffff))
}

/// Remove one regular file or non-directory symlink without a preceding stat.
///
/// On Windows this delegates to [`remove_file_fast_wide`].
pub fn remove_file_fast(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        remove_file_fast_wide(&wide)
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(path)
    }
}

/// Metadata of the final node and whether it is a link-type node.
/// No following target-kind lookup is performed, including for reparse points.
pub fn metadata(path: &Path) -> io::Result<(Metadata, bool)> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;

        let file = windows_options()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .open(path)?;
        let link = windows_link(&file)?;
        Ok((file.metadata()?, link))
    }
    #[cfg(not(windows))]
    {
        let metadata = fs::symlink_metadata(path)?;
        let link = metadata.file_type().is_symlink();
        Ok((metadata, link))
    }
}

/// Whether `file`, which was opened at `path`, lies on a local drive at exactly
/// that path, with no link or junction on the way. One question to Windows
/// instead of one for each folder above the file.
///
/// Only a yes means something: another spelling of the same path (letter case,
/// short names, a substituted drive) also gives `false`. Neither does it notice
/// a junction to the same path on another drive, so the caller must know the
/// drive the file is on.
#[cfg(windows)]
pub fn opened_in_place(file: &File, path: &Path) -> bool {
    use std::os::windows::{ffi::OsStringExt as _, io::AsRawHandle as _};
    use std::path::{Component, Prefix};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        GetFinalPathNameByHandleW, FILE_NAME_OPENED, GETFINALPATHNAMEBYHANDLE_FLAGS,
        VOLUME_NAME_NONE,
    };
    let mut parts = path.components();
    if !matches!(
        parts.next(),
        Some(Component::Prefix(drive))
            if matches!(drive.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    ) {
        return false;
    }
    let mut name = [0_u16; 1024];
    // SAFETY: the file is open and the output buffer stays live.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            HANDLE(file.as_raw_handle()),
            &mut name,
            GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_OPENED.0 | VOLUME_NAME_NONE.0),
        )
    } as usize;
    // Zero is an error, and a longer name than fits is left to the slow way.
    (1..name.len()).contains(&length)
        && parts.as_path() == Path::new(&std::ffi::OsString::from_wide(&name[..length]))
}

/// Open and validate the same handle before any content is read.
pub fn open_regular_file(path: &Path) -> Result<File, OpenError> {
    #[cfg(unix)]
    let opened = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
    };
    #[cfg(windows)]
    let opened = windows_options().open(path);
    #[cfg(not(any(unix, windows)))]
    let opened: io::Result<File> = Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no-follow regular-file open is unavailable",
    ));

    let file = opened.map_err(|error| {
        #[cfg(unix)]
        {
            if error.raw_os_error() == Some(libc::ELOOP) {
                return OpenError::Link;
            }
            // Sockets can fail at open, before there is a handle to classify.
            // lstat on this error path never follows a target.
            if let Ok(metadata) = fs::symlink_metadata(path) {
                if !metadata.file_type().is_symlink() && !metadata.is_dir() && !metadata.is_file() {
                    return OpenError::SpecialFile;
                }
            }
        }
        OpenError::Io(error)
    })?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK};

        // SAFETY: the borrowed handle stays open throughout the OS call.
        if unsafe { GetFileType(HANDLE(file.as_raw_handle())) } != FILE_TYPE_DISK {
            return Err(OpenError::SpecialFile);
        }
        if windows_link(&file)? {
            return Err(OpenError::Link);
        }
    }
    let metadata = file.metadata()?;
    if metadata.is_dir() {
        return Err(OpenError::Directory);
    }
    if !metadata.is_file() {
        return Err(OpenError::SpecialFile);
    }
    Ok(file)
}

#[cfg(windows)]
fn windows_options() -> fs::OpenOptions {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };

    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0);
    options
}

/// Whether an already-open Windows node handle refers to a link-type reparse point
/// (symbolic link, NTFS directory junction, or other name surrogate).
#[cfg(windows)]
pub fn is_link_handle(file: &File) -> io::Result<bool> {
    windows_link(file)
}

#[cfg(windows)]
fn windows_link(file: &File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_TAG_INFO,
    };

    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: the output buffer has the requested size, and file owns a live handle.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileAttributeTagInfo,
            std::ptr::from_mut(&mut info).cast(),
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
    // IsReparseTagNameSurrogate: storage placeholders lack this bit and remain
    // ordinary files/directories. Symlinks, junctions and other redirectors have it.
    Ok(info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        && info.ReparseTag & 0x2000_0000 != 0)
}

#[cfg(all(test, windows))]
mod identity_tests {
    #[test]
    fn node_info_keeps_identity_across_rename_and_tracks_content_changes() {
        use std::io::Write;

        let dir = tempfile::tempdir().expect("owned fixture");
        let first = dir.path().join("first.txt");
        let second = dir.path().join("second.txt");
        std::fs::write(&first, b"one").expect("write");
        let info = |path: &std::path::Path| {
            super::node_info(&super::open_node(path, false).expect("open")).expect("info")
        };
        let before = info(&first);
        assert_eq!(before.length, 3);
        let volume = super::open_node(dir.path(), true).expect("open directory");
        assert!(!super::volume_file_system(&volume)
            .expect("file system name")
            .is_empty());
        std::fs::rename(&first, &second).expect("rename");
        let renamed = info(&second);
        assert_eq!(
            (renamed.volume_serial, renamed.file_id),
            (before.volume_serial, before.file_id)
        );
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&second)
            .expect("append");
        file.write_all(b"two").expect("append bytes");
        drop(file);
        let changed = info(&second);
        assert_eq!(changed.file_id, before.file_id);
        assert_eq!(changed.length, 6);
        std::fs::write(&first, b"one").expect("replacement");
        assert_ne!(info(&first).file_id, before.file_id);
    }

    #[test]
    fn phase4_native_identity_survives_rename_and_rejects_replacement() {
        let dir = tempfile::tempdir().expect("owned fixture");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::create_dir(&first).expect("mkdir");
        let identity = super::entry_identity(&first).expect("identity");
        std::fs::rename(&first, &second).expect("rename");
        assert_eq!(
            super::entry_identity(&second).expect("renamed identity"),
            identity
        );
        std::fs::create_dir(&first).expect("replacement");
        assert_ne!(
            super::entry_identity(&first).expect("replacement identity"),
            identity
        );
    }

    #[test]
    fn remove_file_fast_unlinks_files_and_refuses_directories() {
        let dir = tempfile::tempdir().expect("owned fixture");
        let file = dir.path().join("victim.txt");
        let subdir = dir.path().join("folder");
        std::fs::write(&file, b"payload").expect("write");
        std::fs::create_dir(&subdir).expect("mkdir");

        super::remove_file_fast(&file).expect("remove file");
        assert!(!file.exists());
        assert!(super::remove_file_fast(&subdir).is_err());
        assert!(subdir.exists());
    }

    #[test]
    fn node_identity_matches_node_info() {
        let dir = tempfile::tempdir().expect("owned fixture");
        let file_path = dir.path().join("id.txt");
        std::fs::write(&file_path, b"hello").expect("write");
        let handle = super::open_node(&file_path, false).expect("open");
        let full = super::node_info(&handle).expect("node_info");
        let light = super::node_identity(&handle).expect("node_identity");
        assert_eq!(light, (full.volume_serial, full.file_id, full.attributes));
    }

    #[test]
    fn open_for_rename_identity_matches_entry_identity() {
        let dir = tempfile::tempdir().expect("owned fixture");
        let file_path = dir.path().join("move-me.txt");
        std::fs::write(&file_path, b"payload").expect("write");
        let expected = super::entry_identity(&file_path).expect("entry_identity");
        let (handle, attrs, identity) =
            super::open_for_rename(&file_path).expect("open_for_rename");
        assert_eq!(attrs & 0x10, 0, "regular file must not carry directory bit");
        assert_eq!(identity, Some(expected));
        drop(handle);
    }
}
