use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::windows::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows::Win32::System::SystemServices::{FILE_PERSISTENT_ACLS, SECURITY_DESCRIPTOR_REVISION};
use windows_sys::Win32::{
    Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE},
    Security::{
        AddAccessAllowedAceEx,
        Authorization::{SetSecurityInfo, SE_FILE_OBJECT},
        GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
        SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TokenUser, ACCESS_ALLOWED_ACE,
        ACL, ACL_REVISION, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
        PROTECTED_DACL_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
        SECURITY_MAX_SID_SIZE, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, GetVolumeInformationByHandleW, CREATE_NEW, FILE_ALL_ACCESS,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, WRITE_DAC,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

pub(super) fn create_dir(path: &Path) -> io::Result<()> {
    let path = native_path(path)?;
    with_attributes(true, |attrs| {
        // SAFETY: path is NUL-terminated and attrs refers to a live security descriptor.
        check(unsafe { CreateDirectoryW(path.as_ptr(), attrs) })
    })
}

pub(super) fn secure_dir(path: &Path) -> io::Result<()> {
    let dir = OpenOptions::new()
        // SetSecurityInfo enumerates children to propagate inheritable ACEs.
        .access_mode(WRITE_DAC | FILE_GENERIC_READ)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|error| acl_error("open directory for ACL update", error))?;
    let metadata = dir.metadata()?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err(io::Error::other("expected an ordinary directory"));
    }
    require_acl_support(&dir)?;
    with_acl(true, |acl| {
        // SAFETY: dir owns the handle; ACL is live for this call and no other fields are set.
        let code = unsafe {
            SetSecurityInfo(
                dir.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null(),
            )
        };
        if code == 0 {
            Ok(())
        } else {
            Err(acl_error(
                "apply protected directory DACL",
                io::Error::from_raw_os_error(code as i32),
            ))
        }
    })
}

pub(super) fn create_file(path: &Path) -> io::Result<File> {
    let path = native_path(path)?;
    with_attributes(false, |attrs| {
        // SAFETY: path and attrs refer to live data. CREATE_NEW cannot open an existing node.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ,
                attrs,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a successful CreateFileW returns a new handle owned by this caller.
        Ok(unsafe { File::from_raw_handle(handle) })
    })
}

fn require_acl_support(dir: &File) -> io::Result<()> {
    let mut flags = 0;
    // SAFETY: dir owns the handle and flags is the only requested output.
    check(unsafe {
        GetVolumeInformationByHandleW(
            dir.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    })
    .map_err(|error| acl_error("query volume ACL support", error))?;
    if flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "volume does not support persistent ACLs",
        ));
    }
    Ok(())
}

fn with_attributes<T>(
    directory: bool,
    operation: impl FnOnce(&SECURITY_ATTRIBUTES) -> io::Result<T>,
) -> io::Result<T> {
    with_acl(directory, |acl| {
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let ptr = std::ptr::from_mut(&mut descriptor).cast();
        // SAFETY: ptr points to an aligned descriptor and the initialized ACL stays live
        // while the security attributes borrow the descriptor.
        unsafe {
            check(InitializeSecurityDescriptor(
                ptr,
                SECURITY_DESCRIPTOR_REVISION,
            ))?;
            check(SetSecurityDescriptorDacl(ptr, 1, acl, 0))?;
            check(SetSecurityDescriptorControl(
                ptr,
                SE_DACL_PROTECTED,
                SE_DACL_PROTECTED,
            ))?;
        }
        operation(&SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: ptr,
            bInheritHandle: 0,
        })
    })
}

fn with_acl<T>(
    directory: bool,
    operation: impl FnOnce(*mut ACL) -> io::Result<T>,
) -> io::Result<T> {
    // An ACL header plus one ACE with a maximum-length SID, in DWORD-aligned storage.
    const WORDS: usize =
        (size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() + SECURITY_MAX_SID_SIZE as usize)
            .div_ceil(size_of::<u32>());
    let mut buffer = [0_u32; WORDS];
    let acl = buffer.as_mut_ptr().cast();
    let flags = if directory {
        OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
    } else {
        0
    };
    with_user_sid(|sid| {
        // SAFETY: ACL storage is aligned, large enough for the single ACE, and sid is live.
        unsafe {
            check(InitializeAcl(
                acl,
                size_of::<[u32; WORDS]>() as u32,
                ACL_REVISION,
            ))?;
            check(AddAccessAllowedAceEx(
                acl,
                ACL_REVISION,
                flags,
                FILE_ALL_ACCESS,
                sid,
            ))?;
        }
        operation(acl)
    })
}

pub(super) fn with_user_sid<T>(operation: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    #[repr(C)]
    struct TokenUserBuffer {
        user: TOKEN_USER,
        _sid: [u32; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()],
    }

    let mut token = null_mut();
    // SAFETY: the process pseudo-handle is valid and token points to writable storage.
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    // SAFETY: OpenProcessToken succeeded and returned a new owned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut buffer = TokenUserBuffer {
        user: TOKEN_USER::default(),
        _sid: [0; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()],
    };
    let mut length = 0;
    // SAFETY: storage is aligned for TOKEN_USER and also fits a maximum-sized SID.
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            std::ptr::from_mut(&mut buffer).cast(),
            size_of::<TokenUserBuffer>() as u32,
            &mut length,
        )
    })?;
    // The returned SID points into buffer, so borrow it only during this call.
    operation(buffer.user.User.Sid)
}

fn native_path(path: &Path) -> io::Result<Vec<u16>> {
    let path = std::path::absolute(path)?;
    let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
    if name.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains NUL",
        ));
    }
    name.push(0);
    Ok(name)
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn acl_error(operation: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{operation}: {error}"))
}

pub(super) fn is_link(metadata: &Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

pub(super) fn valid_name(name: &str) -> bool {
    if name.ends_with(['.', ' ']) || name.chars().any(|c| c < ' ' || ":<>|*?\"".contains(c)) {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !matches!(
        port,
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}
