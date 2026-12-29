use super::*;
use std::fs::File;
use std::mem::size_of;
use std::os::windows::{
    ffi::OsStrExt,
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::ptr::{null, null_mut};
use windows::{
    core::{w, PCWSTR},
    Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    },
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::ConvertSidToStringSidW, *},
    Storage::FileSystem::*,
    System::{LibraryLoader::*, Pipes::*, StationsAndDesktops::*, Threading::*},
};

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
fn token(process: HANDLE) -> io::Result<OwnedHandle> {
    let mut raw = null_mut();
    // SAFETY: process is an open process handle and raw is an output slot.
    check(unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) })?;
    // SAFETY: on success the token is a new owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}
fn elevated() -> io::Result<bool> {
    // SAFETY: returns a borrowed pseudo handle for the current process.
    let token = token(unsafe { GetCurrentProcess() })?;
    let mut data = TOKEN_ELEVATION::default();
    let mut len = 0;
    // SAFETY: the live token is queried into the matching output type.
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            std::ptr::from_mut(&mut data).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    })?;
    Ok(data.TokenIsElevated != 0)
}
fn sid(pid: u32) -> io::Result<String> {
    // SAFETY: requests a query-only process handle.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcess returned an owned process handle.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let token = token(process.as_raw_handle())?;
    let mut words = [0u64; 32];
    let mut length = 0;
    let mut text = null_mut();
    // SAFETY: storage is aligned and holds TOKEN_USER plus the maximum SID.
    // The returned string stays valid until LocalFree.
    unsafe {
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            words.as_mut_ptr().cast(),
            std::mem::size_of_val(&words) as u32,
            &mut length,
        ))?;
        let user = &*words.as_ptr().cast::<TOKEN_USER>();
        check(ConvertSidToStringSidW(user.User.Sid, &mut text))?;
        let value = PCWSTR(text).to_string();
        LocalFree(text.cast());
        value.map_err(io::Error::other)
    }
}

pub(super) fn requester() -> Result<String, Unavailable> {
    if elevated().map_err(|_| Unavailable::EvidenceUnavailable)? {
        return Err(Unavailable::AlreadyElevated);
    }
    let mut flags = USEROBJECTFLAGS::default();
    // SAFETY: current station is borrowed, output buffer matches UOI_FLAGS.
    let ok = unsafe {
        GetUserObjectInformationW(
            GetProcessWindowStation(),
            UOI_FLAGS,
            std::ptr::from_mut(&mut flags).cast(),
            size_of::<USEROBJECTFLAGS>() as u32,
            null_mut(),
        )
    };
    const WSF_VISIBLE: u32 = 1;
    if ok == 0 || flags.dwFlags & WSF_VISIBLE == 0 {
        return Err(Unavailable::NoInteractiveSession);
    }
    sid(std::process::id()).map_err(|_| Unavailable::EvidenceUnavailable)
}
pub(super) fn protected(path: &Path) -> bool {
    crate::elevation::executor::protected_install(path)
}

fn pipe_name(nonce: &str) -> String {
    format!(r"\\.\pipe\quickthorn-elevate-{nonce}")
}

pub(super) fn helper() -> io::Result<()> {
    // SAFETY: restricts further dynamic library resolution to the system directory.
    check(unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) })?;
    if !elevated()? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let args = std::env::args_os()
        .skip(1)
        .map(|a| a.into_string().map_err(|_| io::ErrorKind::InvalidInput))
        .collect::<Result<Vec<_>, _>>()?;
    let [flag, digest, nonce, pid] = args.as_slice() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    if flag != "--digest" || nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let expected = pid
        .parse::<u32>()
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    // A caller-controlled server must never impersonate this elevated client.
    let pipe = File::options()
        .read(true)
        .write(true)
        .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS)
        .open(pipe_name(nonce))?;
    let mut actual = 0;
    // SAFETY: pipe is live and actual is a writable u32.
    check(unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut actual) })?;
    if actual != expected {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    serve(&pipe, &pipe, digest, &sid(actual)?)
}
fn server(name: &str) -> io::Result<File> {
    let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
    // SAFETY: NUL terminated name, default DACL, one local synchronous instance.
    let raw = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
            1,
            65536,
            65536,
            0,
            null(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call created a new owned pipe.
    Ok(unsafe { File::from_raw_handle(raw) })
}
fn connect(pipe: &File, process: &OwnedHandle, deadline: u64) -> io::Result<()> {
    let raw = pipe.as_raw_handle();
    loop {
        // SAFETY: pipe is synchronous with PIPE_NOWAIT, no overlapped state is needed.
        if unsafe { ConnectNamedPipe(raw, null_mut()) } != 0 {
            break;
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error().map(|v| v as u32) {
            Some(ERROR_PIPE_CONNECTED) => break,
            Some(ERROR_PIPE_LISTENING) => {}
            _ => return Err(err),
        }
        // SAFETY: process is owned for the duration of the wait.
        if now() >= deadline
            || unsafe { WaitForSingleObject(process.as_raw_handle(), 20) } != WAIT_TIMEOUT
        {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
    }
    let mut pid = 0;
    // SAFETY: live pipe, process handle, and writable pid output.
    unsafe {
        check(GetNamedPipeClientProcessId(raw, &mut pid))?;
        if pid == 0 || pid != GetProcessId(process.as_raw_handle()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        check(SetNamedPipeHandleState(raw, &PIPE_WAIT, null(), null()))
    }
}
pub(super) fn launch(
    path: &Path,
    digest: &str,
    m: &Manifest,
    channel: &mut dyn Channel,
) -> io::Result<Consent> {
    let nonce = format!("{:032x}", rand::random::<u128>());
    let pipe = server(&pipe_name(&nonce))?;
    let exe: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let args: Vec<_> = format!("--digest {digest} {nonce} {}", std::process::id())
        .encode_utf16()
        .chain([0])
        .collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        ..Default::default()
    };
    // SAFETY: all pointers refer to NUL-terminated strings kept live until return.
    if let Err(err) = unsafe { ShellExecuteExW(&mut info) } {
        if err.code().0 as u32 & 0xffff == ERROR_CANCELLED {
            return Ok(Consent::ConsentDeclined);
        }
        return Err(io::Error::other(err));
    }
    if info.hProcess.is_invalid() {
        return Err(io::ErrorKind::BrokenPipe.into());
    }
    // SAFETY: NOCLOSEPROCESS transfers the successful launch handle to this owner.
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess.0) };
    connect(&pipe, &process, m.deadline)?;
    let result = transact(&pipe, &pipe, m, channel);
    drop(pipe);
    // SAFETY: wait only on the owned helper handle after closing both directions.
    if unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
        return Err(io::Error::last_os_error());
    }
    result
}
