use super::*;
use crate::{fs_no_follow::node_info, rename_no_replace::final_windows_directory_path};
use std::mem::{offset_of, size_of};
use std::os::windows::{
    ffi::OsStrExt,
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle},
};
use windows_sys::{
    Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem as nt},
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{
            SystemServices::FILE_NAMED_STREAMS,
            WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
            IO::IO_STATUS_BLOCK,
        },
    },
};

fn status(code: NTSTATUS) -> Result<()> {
    if code == 0 {
        return Ok(());
    }
    // SAFETY: converts an NT status value without accessing caller memory.
    let error = unsafe { RtlNtStatusToDosError(code) };
    Err(io::Error::from_raw_os_error(error as i32).into())
}

pub(super) fn root(path: &Path) -> Result<File> {
    let drive = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    // SAFETY: drive is NUL terminated and remains live.
    if !matches!(
        unsafe { GetDriveTypeW(drive.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE
    ) {
        return Err(changed("non-local volume"));
    }
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_TRAVERSE | READ_CONTROL)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if dunce::simplified(&final_windows_directory_path(&file)?) != path
        || node_info(&file)?.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(Outcome::LinkOnPath);
    }
    Ok(file)
}

pub(super) fn open(parent: &File, name: &str, access: Access) -> Result<File> {
    let mut buffer: Vec<_> = name.encode_utf16().collect();
    let len = u16::try_from(buffer.len() * 2).map_err(|_| changed("name length"))?;
    let leaf = UNICODE_STRING {
        Length: len,
        MaximumLength: len,
        Buffer: buffer.as_mut_ptr(),
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &leaf,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let (rights, disposition, flags) = match access {
        Access::Inspect => (0, nt::FILE_OPEN, 0),
        Access::Read => (FILE_READ_DATA, nt::FILE_OPEN, nt::FILE_NON_DIRECTORY_FILE),
        Access::Change => (FILE_WRITE_ATTRIBUTES, nt::FILE_OPEN, 0),
        Access::Delete => (DELETE, nt::FILE_OPEN, 0),
        Access::Traverse => (FILE_TRAVERSE, nt::FILE_OPEN, 0),
        Access::CreateFile => (
            FILE_GENERIC_WRITE | DELETE,
            nt::FILE_CREATE,
            nt::FILE_NON_DIRECTORY_FILE,
        ),
        Access::CreateDirectory => (0, nt::FILE_CREATE, nt::FILE_DIRECTORY_FILE),
    };
    let mut raw = std::ptr::null_mut();
    let mut ios = IO_STATUS_BLOCK::default();
    // SAFETY: parent, name and object attributes outlive this synchronous open.
    // The returned handle is transferred to File only on success.
    status(unsafe {
        nt::NtCreateFile(
            &mut raw,
            rights | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
            &attrs,
            &mut ios,
            std::ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            // Rename opens the target directory for an add. Keep delete sharing
            // off throughout the walk so a checked ancestor cannot be moved.
            if matches!(access, Access::Traverse) {
                FILE_SHARE_READ | FILE_SHARE_WRITE
            } else {
                FILE_SHARE_READ
            },
            disposition,
            flags | nt::FILE_OPEN_REPARSE_POINT | nt::FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    })?;
    // SAFETY: NtCreateFile returned a new owned handle above.
    let file = unsafe { File::from_raw_handle(raw) };
    let attributes = node_info(&file)?.attributes;
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Outcome::LinkOnPath);
    }
    if matches!(access, Access::Traverse) && attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(changed("parent"));
    }
    if final_windows_directory_path(&file)? != final_windows_directory_path(parent)?.join(name) {
        return Err(changed("resolved path"));
    }
    Ok(file)
}

pub(super) fn identity(file: &File) -> Result<Fingerprint> {
    let info = node_info(file)?;
    let mut standard = FILE_STANDARD_INFO::default();
    // SAFETY: the live file handle and output structure match FileStandardInfo.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            std::ptr::from_mut(&mut standard).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(Fingerprint {
        volume: info.volume_serial,
        id: [info.file_id as u64, (info.file_id >> 64) as u64],
        directory: standard.Directory,
        links: standard.NumberOfLinks.into(),
        size: info.length,
        modified: info.last_write_time,
    })
}

pub(super) fn remove(_: &File, _: &str, file: &File, _: bool) -> Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the live handle identifies the checked leaf and info is exactly the required structure.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

pub(super) fn rename(_: &File, _: &str, file: &File, target: &Entry, replace: bool) -> Result<()> {
    type Rename = nt::FILE_RENAME_INFORMATION;
    let name: Vec<_> = target.name.encode_utf16().collect();
    let len = name.len() * 2;
    let size = (offset_of!(Rename, FileName) + len).max(size_of::<Rename>());
    let mut buffer = vec![0u64; size.div_ceil(8)];
    let rename = buffer.as_mut_ptr().cast::<Rename>();
    let mut ios = IO_STATUS_BLOCK::default();
    // SAFETY: backing storage is aligned and holds the header and counted
    // UTF-16 leaf. Both handles stay live through the synchronous call.
    status(unsafe {
        (*rename).Anonymous.ReplaceIfExists = replace;
        (*rename).RootDirectory = target.parent.as_raw_handle();
        (*rename).FileNameLength = len as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*rename).FileName).cast(),
            name.len(),
        );
        nt::NtSetInformationFile(
            file.as_raw_handle(),
            &mut ios,
            rename.cast(),
            size as u32,
            nt::FileRenameInformation,
        )
    })
}

pub(super) fn attributes(file: &File, a: &Attributes) -> Result<()> {
    if a.posix_mode.is_some() {
        return Err(changed("unsupported mode"));
    }
    let mut bits = node_info(file)?.attributes;
    for (flag, value) in [
        (FILE_ATTRIBUTE_HIDDEN, a.hidden),
        (FILE_ATTRIBUTE_ARCHIVE, a.archive),
        (FILE_ATTRIBUTE_READONLY, a.read_only),
    ] {
        match value {
            Some(true) => bits |= flag,
            Some(false) => bits &= !flag,
            None => {}
        }
    }
    bits &= !FILE_ATTRIBUTE_NORMAL;
    let ticks = |secs: Option<i64>| match secs {
        Some(s) => s
            .checked_add(11644473600)
            .and_then(|v| v.checked_mul(10_000_000))
            .filter(|v| *v > 0)
            .ok_or_else(|| changed("timestamp")),
        None => Ok(0),
    };
    let info = FILE_BASIC_INFO {
        LastWriteTime: ticks(a.mtime)?,
        LastAccessTime: ticks(a.atime)?,
        FileAttributes: if bits == 0 {
            FILE_ATTRIBUTE_NORMAL
        } else {
            bits
        },
        ..Default::default()
    };
    // SAFETY: the input buffer contains exactly FILE_BASIC_INFO and the handle remains open.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileBasicInfo,
            std::ptr::from_ref(&info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

/// Carry the named streams and the attributes to a new copy. The streams
/// include the mark that a file came from the internet.
pub(super) fn carry(input: &File, stage: &File, proceed: &mut impl FnMut() -> bool) -> Result<()> {
    if has_named_streams(input)? && has_named_streams(stage)? {
        for name in crate::named_streams::names(input)? {
            let mut from = stream(input, &name, false)?;
            let mut to = stream(stage, &name, true)?;
            let mut buffer = vec![0; 128 * 1024];
            loop {
                let n = from.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                to.write_all(&buffer[..n])?;
                if !proceed() {
                    return Err(Outcome::NotAttempted);
                }
            }
        }
    }
    Ok(stage.set_permissions(input.metadata()?.permissions())?)
}

/// Windows refuses to delete a read-only file, so clear that first.
pub(super) fn discard(parent: &File, name: &str, stage: &File) -> Result<()> {
    let writable = Attributes {
        read_only: Some(false),
        ..Attributes::default()
    };
    attributes(stage, &writable)?;
    remove(parent, name, stage, false)
}

fn has_named_streams(file: &File) -> Result<bool> {
    let mut flags = 0;
    // SAFETY: the handle is live, flags is writable and every other output is optional.
    if unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            std::ptr::null_mut(),
            0,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(flags & FILE_NAMED_STREAMS != 0)
}

/// Open one stream of an already verified file, never by path.
fn stream(file: &File, name: &[u16], create: bool) -> Result<File> {
    if name.first() != Some(&u16::from(b':')) {
        return Err(changed("stream name"));
    }
    let mut name = name.to_vec();
    let len = u16::try_from(name.len() * 2).map_err(|_| changed("name length"))?;
    let leaf = UNICODE_STRING {
        Length: len,
        MaximumLength: len,
        Buffer: name.as_mut_ptr(),
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: file.as_raw_handle(),
        ObjectName: &leaf,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let (rights, disposition) = if create {
        (FILE_WRITE_DATA, nt::FILE_CREATE)
    } else {
        (FILE_READ_DATA, nt::FILE_OPEN)
    };
    let mut raw = std::ptr::null_mut();
    let mut ios = IO_STATUS_BLOCK::default();
    // SAFETY: the file, name and object attributes outlive this synchronous
    // open. The returned handle is transferred to File only on success.
    status(unsafe {
        nt::NtCreateFile(
            &mut raw,
            rights | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attrs,
            &mut ios,
            std::ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            disposition,
            nt::FILE_NON_DIRECTORY_FILE | nt::FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    })?;
    // SAFETY: NtCreateFile returned a new owned handle above.
    Ok(unsafe { File::from_raw_handle(raw) })
}

pub(super) fn protect_replacement(parent: &File, file: &File) -> Result<()> {
    if !protected(parent, false)? || !protected(file, false)? {
        return Err(Outcome::StillDenied);
    }
    Ok(())
}

pub(super) fn protected(file: &File, volume_root: bool) -> Result<bool> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Security::{Authorization::*, *};
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: output pointers are writable and point into the returned descriptor.
    let code = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32).into());
    }

    // SAFETY: all pointers are owned by the returned descriptor until LocalFree.
    unsafe {
        let safe = trusted_acl(owner, acl, volume_root);
        LocalFree(descriptor);
        Ok(safe)
    }
}

unsafe fn trusted_acl(
    owner: windows_sys::Win32::Security::PSID,
    acl: *mut windows_sys::Win32::Security::ACL,
    volume_root: bool,
) -> bool {
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Security::{Authorization::*, *},
        System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
    };
    // Well-known Windows Modules Installer service SID (TrustedInstaller).
    let installer =
        windows::core::w!("S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464");
    let mut service = null_mut();
    // SAFETY: the OS returned an intact descriptor. The SID literal is
    // NUL terminated. Both allocations remain live through the comparison. Its owner and ACL remain
    // valid until LocalFree below. Unknown access grants fail closed.
    unsafe {
        let known = ConvertStringSidToSidW(installer.as_ptr(), &mut service) != 0;
        let trusted = |sid| {
            (known && EqualSid(sid, service) != 0)
                || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
        };
        let result = !owner.is_null()
            && trusted(owner)
            && !acl.is_null()
            && (0..(*acl).AceCount).all(|index| {
                let mut raw = null_mut();
                if GetAce(acl, index.into(), &mut raw) == 0 {
                    return false;
                }
                let header = &*raw.cast::<ACE_HEADER>();
                if header.AceFlags as u32 & INHERIT_ONLY_ACE != 0
                    || header.AceType == ACCESS_DENIED_ACE_TYPE as u8
                {
                    return true;
                }
                if header.AceType != ACCESS_ALLOWED_ACE_TYPE as u8 {
                    return false;
                }
                let ace = raw.cast::<ACCESS_ALLOWED_ACE>();
                let writes = GENERIC_ALL
                    | GENERIC_WRITE
                    | WRITE_DAC
                    | WRITE_OWNER
                    | DELETE
                    | FILE_WRITE_DATA
                    // The drive root may allow creating unrelated subdirectories.
                    // That right cannot change or delete an existing ancestor.
                    | (if volume_root {0} else { FILE_APPEND_DATA })
                    | FILE_WRITE_EA
                    | FILE_WRITE_ATTRIBUTES
                    | FILE_DELETE_CHILD;
                (*ace).Mask & writes == 0 || trusted(std::ptr::addr_of_mut!((*ace).SidStart).cast())
            });
        if known {
            LocalFree(service);
        }

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::{Authorization::*, *};
    #[test]
    fn only_volume_root_allows_users_to_add_subdirectories() {
        for (mask, root, expected) in [
            (4, true, true),
            (4, false, false),
            (2, true, false),
            (0x40000000, false, false),
            (1, false, true),
        ] {
            let text = format!("O:BAD:(A;;0x{mask:x};;;BU)")
                .encode_utf16()
                .chain([0])
                .collect::<Vec<_>>();
            let mut sd = std::ptr::null_mut();
            let mut owner = std::ptr::null_mut();
            let mut acl = std::ptr::null_mut();
            let (mut present, mut defaulted) = (0, 0);
            // SAFETY: the UTF-16 descriptor is terminated and the output pointers
            // stay valid for the duration of the checks.
            unsafe {
                assert_ne!(
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        text.as_ptr(),
                        1,
                        &mut sd,
                        std::ptr::null_mut()
                    ),
                    0
                );
                assert_ne!(
                    GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted),
                    0
                );
                assert_ne!(
                    GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted),
                    0
                );
                assert_ne!(present, 0);
                let safe = trusted_acl(owner, acl, root);
                LocalFree(sd);
                assert_eq!(safe, expected);
            }
        }
    }
}
