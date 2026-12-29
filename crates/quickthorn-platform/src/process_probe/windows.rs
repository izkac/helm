use std::ffi::{c_void, OsString};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::ptr;

use windows_sys::Wdk::System::Threading::{
    ProcessBasicInformation, ProcessWow64Information, PROCESSINFOCLASS,
};
use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE, NTSTATUS};
use windows_sys::Win32::System::Diagnostics::{
    Debug::ReadProcessMemory,
    ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    },
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PEB, PROCESS_ACCESS_RIGHTS, PROCESS_BASIC_INFORMATION,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

use super::{ProcessFact, ProcessProbeError, ProcessSnapshot};
use crate::process_identity::start_time_from_handle;

type NtQuery =
    unsafe extern "system" fn(HANDLE, PROCESSINFOCLASS, *mut c_void, u32, *mut u32) -> NTSTATUS;

pub(super) fn snapshot() -> Result<ProcessSnapshot, ProcessProbeError> {
    let query = nt_query().ok_or(ProcessProbeError::Unsupported)?;
    // SAFETY: the PID is ignored for a process-only snapshot.
    let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: the snapshot handle is valid and newly owned.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut image = vec![0u16; 32_768];
    let mut snapshot = ProcessSnapshot::default();
    // SAFETY: the handle is live and entry is a correctly sized writable record.
    let mut found = unsafe { Process32FirstW(handle.as_raw_handle(), &mut entry) };
    while found != 0 {
        let pid = entry.th32ProcessID;
        let memory = open_process(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ);
        let limited = if memory.is_none() {
            open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)
        } else {
            None
        };
        let identity = memory.as_ref().or(limited.as_ref());
        snapshot.push(ProcessFact {
            pid,
            started: identity.and_then(start_time_from_handle),
            executable: identity.and_then(|handle| executable(handle, &mut image)),
            cwd: memory.as_ref().and_then(|handle| cwd(handle, query)),
        });
        // SAFETY: the same open snapshot and correctly sized record are reused.
        found = unsafe { Process32NextW(handle.as_raw_handle(), &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) || snapshot.processes.is_empty() {
        return Err(error.into());
    }
    Ok(snapshot)
}

fn open_process(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Option<OwnedHandle> {
    // SAFETY: only the supplied query/read rights are requested.
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: the successful call returned a newly owned process handle.
    Some(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn executable(handle: &OwnedHandle, path: &mut [u16]) -> Option<PathBuf> {
    let mut len = path.len() as u32;
    // SAFETY: the handle has query access and path is writable for len characters.
    let found = unsafe {
        QueryFullProcessImageNameW(handle.as_raw_handle(), 0, path.as_mut_ptr(), &mut len)
    };
    if found == 0 || len == 0 {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(
        path.get(..len as usize)?,
    )))
}

fn nt_query() -> Option<NtQuery> {
    let name: Vec<u16> = "ntdll.dll".encode_utf16().chain([0]).collect();
    // SAFETY: name is a NUL-terminated UTF-16 module name. ntdll stays loaded.
    let module = unsafe { GetModuleHandleW(name.as_ptr()) };
    if module.is_null() {
        return None;
    }
    // SAFETY: module is valid and the export name is NUL-terminated.
    let address = unsafe { GetProcAddress(module, c"NtQueryInformationProcess".as_ptr().cast()) }?;
    // SAFETY: this is the named ntdll export with the windows-sys NtQueryInformationProcess ABI.
    Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, NtQuery>(address) })
}

fn query_info<T: Default>(
    handle: &OwnedHandle,
    query: NtQuery,
    class: PROCESSINFOCLASS,
) -> Option<T> {
    let mut result = T::default();
    let mut returned = 0;
    let size = size_of::<T>() as u32;
    // SAFETY: the callers pair the information class with its output type.
    let status = unsafe {
        query(
            handle.as_raw_handle(),
            class,
            ptr::from_mut(&mut result).cast(),
            size,
            &mut returned,
        )
    };
    (status >= 0 && returned == size).then_some(result)
}

fn read_memory(handle: &OwnedHandle, address: usize, output: &mut [u8]) -> Option<()> {
    if address == 0 {
        return None;
    }
    let mut read = 0;
    // SAFETY: Windows checks the remote address and output is writable for output.len() bytes.
    let ok = unsafe {
        ReadProcessMemory(
            handle.as_raw_handle(),
            ptr::without_provenance(address),
            output.as_mut_ptr().cast(),
            output.len(),
            &mut read,
        )
    };
    (ok != 0 && read == output.len()).then_some(())
}

fn read_pointer(bytes: &[u8], width: usize) -> Option<usize> {
    let mut address = [0; size_of::<usize>()];
    address
        .get_mut(..width)?
        .copy_from_slice(bytes.get(..width)?);
    Some(usize::from_le_bytes(address))
}

fn cwd(handle: &OwnedHandle, query: NtQuery) -> Option<PathBuf> {
    let wow64: usize = query_info(handle, query, ProcessWow64Information)?;
    let (peb, parameters_offset, current_directory, width) = if wow64 != 0 {
        // PEB32.ProcessParameters and RTL_USER_PROCESS_PARAMETERS32.CurrentDirectory.
        (wow64, 0x10, 0x24, 4)
    } else {
        let info: PROCESS_BASIC_INFORMATION = query_info(handle, query, ProcessBasicInformation)?;
        let width = size_of::<usize>();
        // Native CurrentDirectory follows four ULONGs, a handle, an ULONG and two handles.
        let current_directory = if width == 8 { 0x38 } else { 0x24 };
        (
            info.PebBaseAddress.addr(),
            offset_of!(PEB, ProcessParameters),
            current_directory,
            width,
        )
    };
    if peb == 0 {
        return None;
    }
    let mut pointer = [0; size_of::<usize>()];
    read_memory(
        handle,
        peb.checked_add(parameters_offset)?,
        pointer.get_mut(..width)?,
    )?;
    let parameters = read_pointer(&pointer, width)?;
    if parameters == 0 {
        return None;
    }
    // CurrentDirectory starts with its DosPath UNICODE_STRING. Its length
    // and capacity are byte counts; Buffer is aligned to the remote pointer size.
    let mut header = [0; 16];
    let address = parameters.checked_add(current_directory)?;
    let header = header.get_mut(..2 * width)?;
    read_memory(handle, address, header)?;
    let len = usize::from(u16::from_le_bytes(header[..2].try_into().ok()?));
    let capacity = usize::from(u16::from_le_bytes(header[2..4].try_into().ok()?));
    if len == 0 || len > capacity || !len.is_multiple_of(2) {
        return None;
    }
    let buffer = read_pointer(&header[width..], width)?;
    let mut bytes = vec![0; len];
    read_memory(handle, buffer, &mut bytes)?;
    let path: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    let path = PathBuf::from(OsString::from_wide(&path));
    path.is_absolute().then_some(path)
}
