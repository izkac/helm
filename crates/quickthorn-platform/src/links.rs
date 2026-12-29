//! No-follow NTFS link inspection.
use std::{io, os::windows::io::AsRawHandle, path::Path};
use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};

pub fn facts(path: &Path, junction: bool) -> io::Result<([u64; 4], u64, bool)> {
    let file = crate::fs_no_follow::open_node(path, false)?;
    let handle = HANDLE(file.as_raw_handle());
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns the handle and both output buffers have the requested type.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileAttributeTagInfo,
            std::ptr::from_mut(&mut tag).cast(),
            std::mem::size_of_val(&tag) as u32,
        )?;
        GetFileInformationByHandle(handle, &mut info)?;
    }
    if junction != (tag.ReparseTag == 0xa0000003)
        || (!junction && tag.ReparseTag != 0 && tag.ReparseTag != 0xa000000c)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((
        crate::fs_no_follow::entry_identity(path)?,
        info.nNumberOfLinks.into(),
        tag.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
    ))
}

/// Hold the no-follow node without delete/write sharing until disposition.
/// The caller can still read attributes and the reparse target by name.
pub fn pin(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
}

pub fn dispose(file: &std::fs::File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the live file handle has DELETE access and the input matches the class.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
}

pub fn discard_junction(path: &Path) -> io::Result<()> {
    let file = pin(path)?;
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: pin keeps this exact entry open for query and disposition.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileAttributeTagInfo,
            std::ptr::from_mut(&mut tag).cast(),
            std::mem::size_of_val(&tag) as u32,
        )?;
    }
    // A crash between mkdir and FSCTL_SET_REPARSE_POINT leaves an empty
    // plain directory. Disposition refuses nonempty directories atomically.
    if tag.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0
        || !matches!(tag.ReparseTag, 0 | 0xa0000003)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    dispose(&file)
}

/// Advisory only. The actual creation call remains authoritative.
pub fn symlink_privilege() -> bool {
    use windows::core::{w, BOOL, PCWSTR};
    use windows::Win32::{
        Foundation::{CloseHandle, LUID},
        Security::{LookupPrivilegeValueW, PrivilegeCheck, PRIVILEGE_SET, TOKEN_QUERY},
        System::{
            Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    };
    let mut enabled = 0u32;
    let mut length = 4u32;
    // SAFETY: the registry value is restricted to DWORD and the buffer is four bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AppModelUnlock"),
            w!("AllowDevelopmentWithoutDevLicense"),
            RRF_RT_REG_DWORD,
            None,
            Some(std::ptr::from_mut(&mut enabled).cast()),
            Some(&mut length),
        )
    };
    if status.is_ok() && enabled == 1 {
        return true;
    }
    let mut token = HANDLE::default();
    let mut id = LUID::default();
    // SAFETY: query this process only. The set has room for exactly one privilege.
    unsafe {
        if LookupPrivilegeValueW(PCWSTR::null(), w!("SeCreateSymbolicLinkPrivilege"), &mut id)
            .is_err()
            || OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err()
        {
            return false;
        }
        let mut set = PRIVILEGE_SET {
            PrivilegeCount: 1,
            ..Default::default()
        };
        set.Privilege[0].Luid = id;
        let mut result = BOOL::default();
        let checked = PrivilegeCheck(token, &mut set, &mut result);
        let _ = CloseHandle(token);
        checked.is_ok() && result.as_bool()
    }
}
